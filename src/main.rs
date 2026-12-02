mod capture;
mod clipboard;
mod config;
mod document;
mod editor;
mod error;
mod exporter;
mod geometry;
mod overlay;
mod pin;
mod recorder;
mod tray;

use std::{cell::RefCell, rc::Rc, time::Duration};

use clap::Parser;
use image::RgbaImage;
use windui::{
    core::EventCtx,
    platform::TrayHandle,
    prelude::{Sender, *},
};
use xcap::Window;

use crate::{
    capture::DesktopShot,
    config::{Config, parse_hotkey},
    document::Document,
    error::Result,
    overlay::Selection,
    recorder::{RecordFormat, RecordRequest, RecordingSession},
};

#[derive(Debug, Clone)]
pub(crate) enum AppMsg {
    StartCapture,
    CaptureRegion(Selection),
    CaptureFull,
    CaptureWindow(usize),
    ToggleRecording,
    EditorDone(bool),
    /// 把已标注（或原始）的图片钉到桌面；第二个参数是平台的原生屏幕坐标。
    PinImage(RgbaImage, Option<(i32, i32)>),
    Cancelled,
    Quit,
}

#[derive(Debug, Clone, Parser)]
#[command(name = "kapt", version, about = "轻量跨平台截图 / 标注 / 录屏工具")]
struct Cli {
    /// 直接截取虚拟桌面全屏
    #[arg(long)]
    fullscreen: bool,
    /// 截图后只复制到剪贴板
    #[arg(long)]
    clip: bool,
    /// 录制指定秒数后自动停止
    #[arg(long, value_name = "SECONDS")]
    record: Option<u64>,
    /// 录制格式：gif 或 mp4
    #[arg(long, default_value = "gif")]
    format: String,
}

struct AppState {
    shot: RefCell<Option<DesktopShot>>,
    windows: RefCell<Vec<Window>>,
    doc: RefCell<Option<Document>>,
    recording: RefCell<Option<RecordingSession>>,
    text: Signal<String>,
    status: Signal<String>,
}

impl AppState {
    fn new() -> Self {
        Self {
            shot: RefCell::new(None),
            windows: RefCell::new(Vec::new()),
            doc: RefCell::new(None),
            recording: RefCell::new(None),
            text: signal(String::new()),
            status: signal("当前工具：画笔".to_string()),
        }
    }
}

fn main() {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("info,kapt=debug,windui=warn"),
    )
    .init();

    let config = Config::load();
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => match err.kind() {
            clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion => {
                let _ = err.print();
                return;
            }
            // 其余参数交给 WindUI（例如 --renderer software）。
            _ => Cli {
                fullscreen: false,
                clip: false,
                record: None,
                format: "gif".into(),
            },
        },
    };

    if cli.fullscreen || cli.clip || cli.record.is_some() {
        if let Err(err) = run_cli(&cli, &config) {
            eprintln!("kapt: {err}");
            std::process::exit(1);
        }
        return;
    }

    if let Err(err) = run_gui(config) {
        eprintln!("kapt: {err}");
        std::process::exit(1);
    }
}

fn run_cli(cli: &Cli, config: &Config) -> Result<()> {
    if let Some(seconds) = cli.record {
        let format = match cli.format.to_ascii_lowercase().as_str() {
            "mp4" => RecordFormat::Mp4,
            _ => RecordFormat::Gif,
        };
        let request = RecordRequest {
            fps: config.recording.fps,
            region: None,
            max_width: config.recording.gif_max_width,
            format,
        };
        let mut session = recorder::start(request, config.clone())?;
        std::thread::sleep(Duration::from_secs(seconds));
        let path = session.stop()?;
        println!("{}", path.display());
        return Ok(());
    }

    let img = if cli.fullscreen {
        capture::capture_desktop()?.image
    } else {
        capture::capture_primary()?
    };
    if cli.clip {
        clipboard::put_image(&img)?;
        println!("截图已复制到剪贴板（{}×{}）", img.width(), img.height());
    } else {
        let path = exporter::save_image(&img, config, "")?;
        println!("{}", path.display());
    }
    Ok(())
}

fn run_gui(config: Config) -> Result<()> {
    let state = Rc::new(AppState::new());
    let mut app = App::resident("kapt").icon(brand_icon());

    let quit_handle = Rc::new(RefCell::new(Some(app.tray_handle())));
    let tx_slot: Rc<RefCell<Option<Sender<AppMsg>>>> = Rc::new(RefCell::new(None));

    let handler_state = state.clone();
    let handler_config = config.clone();
    let handler_quit = quit_handle.clone();
    let slot = tx_slot.clone();
    let tx = app.channel::<AppMsg>(move |ctx, msg| {
        let current = slot.borrow().clone();
        if let Some(tx) = current {
            handle_message(
                ctx,
                msg,
                &handler_state,
                &handler_config,
                &handler_quit,
                &tx,
            );
        }
    });
    *tx_slot.borrow_mut() = Some(tx.clone());

    let cap_tx = tx.clone();
    let full_tx = tx.clone();
    let rec_tx = tx.clone();

    let cap_hk = fallback_hotkey(&config.hotkeys.capture, "F9");
    let full_hk = fallback_hotkey(&config.hotkeys.fullscreen, "F10");
    let rec_hk = fallback_hotkey(&config.hotkeys.record, "F8");

    // 全局热键被占用时 WindUI 会静默跳过注册，用户只看到「按了没反应」。
    // 启动时把实际解析出的组合打到日志（RUST_LOG=info 可见），便于排查。
    log::info!(
        "注册全局热键：框选截图={cap_hk:?} 全屏截图={full_hk:?} 录制={rec_hk:?}\n\
         若热键无效，通常是被系统/其他软件占用：请编辑 {:?} 更换为功能键（如 F9）。",
        Config::path()
    );

    app = app
        .tray(tray::build_tray(
            tx.clone(),
            format_hotkey(&cap_hk),
            format_hotkey(&full_hk),
            format_hotkey(&rec_hk),
        ))
        .hotkey(cap_hk, move |_| {
            let _ = cap_tx.send(AppMsg::StartCapture);
        })
        .hotkey(full_hk, move |_| {
            let _ = full_tx.send(AppMsg::CaptureFull);
        })
        .hotkey(rec_hk, move |_| {
            let _ = rec_tx.send(AppMsg::ToggleRecording);
        });

    log::info!("kapt 已启动，按 {} 开始截图", config.hotkeys.capture);
    app.run_resident();
    Ok(())
}

fn fallback_hotkey(raw: &str, fallback: &str) -> Hotkey {
    parse_hotkey(raw)
        .or_else(|_| parse_hotkey(fallback))
        .unwrap_or_else(|_| Hotkey::new(Key::F(9)))
}

/// 把 Hotkey 渲染为托盘菜单里可读的中文描述。
fn format_hotkey(hk: &Hotkey) -> String {
    let mut parts: Vec<String> = Vec::new();
    if hk.mods.ctrl {
        parts.push("Ctrl".into());
    }
    if hk.mods.alt {
        parts.push("Alt".into());
    }
    if hk.mods.shift {
        parts.push("Shift".into());
    }
    if hk.mods.meta {
        parts.push("Win".into());
    }
    let key = match hk.key {
        Key::Char(c) => c.to_string(),
        Key::F(n) => format!("F{n}"),
        Key::Enter => "Enter".into(),
        Key::Space => "Space".into(),
        Key::Tab => "Tab".into(),
        Key::Escape => "Esc".into(),
        Key::Up => "↑".into(),
        Key::Down => "↓".into(),
        Key::Left => "←".into(),
        Key::Right => "→".into(),
        other => format!("{other:?}"),
    };
    parts.push(key);
    parts.join("+")
}

fn handle_message(
    ctx: &mut EventCtx,
    msg: AppMsg,
    state: &Rc<AppState>,
    config: &Config,
    quit: &Rc<RefCell<Option<TrayHandle>>>,
    tx: &Sender<AppMsg>,
) {
    match msg {
        AppMsg::StartCapture => match capture::capture_desktop() {
            Ok(shot) => {
                let windows = capture::list_windows().unwrap_or_default();
                *state.shot.borrow_mut() = Some(shot.clone());
                *state.windows.borrow_mut() = windows;
                let mask = overlay::parse_mask(&config.overlay.mask);
                match overlay::overlay_window(
                    &shot,
                    &state.windows.borrow(),
                    mask,
                    config.overlay.show_size_tip,
                    tx.clone(),
                ) {
                    Ok(req) => ctx.open_window(req),
                    Err(err) => ctx.toast_err(format!("覆盖层创建失败: {err}")),
                }
            }
            Err(err) => ctx.toast_err(format!("截图失败: {err}")),
        },
        AppMsg::CaptureRegion(sel) => {
            let Some(shot) = state.shot.borrow().clone() else {
                ctx.toast_err("没有可用的屏幕快照");
                return;
            };
            let placement = Some(shot.screen.native_position(sel.x, sel.y));
            match shot.crop_logical(sel.x, sel.y, sel.w, sel.h) {
                Ok(img) => open_editor(ctx, img, state, tx, placement),
                Err(err) => ctx.toast_err(format!("区域裁剪失败: {err}")),
            }
        }
        AppMsg::CaptureFull => {
            let img = match state.shot.borrow().as_ref() {
                Some(shot) => shot.crop_virtual(
                    shot.screen.min_x,
                    shot.screen.min_y,
                    shot.screen.width,
                    shot.screen.height,
                ),
                None => capture::capture_primary(),
            };
            match img {
                Ok(img) => open_editor(ctx, img, state, tx, None),
                Err(err) => ctx.toast_err(format!("全屏截图失败: {err}")),
            }
        }
        AppMsg::CaptureWindow(idx) => {
            let window = state.windows.borrow().get(idx).cloned();
            let Some(window) = window else {
                ctx.toast_err("目标窗口已关闭");
                return;
            };
            match capture::capture_window(&window) {
                Ok(img) => open_editor(ctx, img, state, tx, None),
                Err(err) => ctx.toast_err(format!("窗口截图失败: {err}")),
            }
        }
        AppMsg::ToggleRecording => toggle_recording(ctx, state, config),
        AppMsg::EditorDone(save) => {
            let doc = state.doc.borrow_mut().take();
            let Some(doc) = doc else {
                return;
            };
            if !save {
                ctx.toast("已放弃标注");
                return;
            }
            let img = doc.render();
            match exporter::save_image(&img, config, "") {
                Ok(path) => {
                    ctx.toast_ok(format!("已保存: {}", path.display()));
                    if config.output.copy_to_clipboard
                        && let Err(err) = clipboard::put_image(&img)
                    {
                        log::warn!("剪贴板写入失败: {err}");
                    }
                }
                Err(err) => ctx.toast_err(format!("保存失败: {err}")),
            }
        }
        AppMsg::PinImage(img, placement) => match pin::pin_window(img, placement) {
            Ok(req) => ctx.open_window(req),
            Err(err) => ctx.toast_err(format!("贴图失败: {err}")),
        },
        AppMsg::Cancelled => {}
        AppMsg::Quit => {
            if let Some(handle) = quit.borrow().as_ref() {
                handle.quit();
            }
        }
    }
}

fn open_editor(
    ctx: &mut EventCtx,
    img: RgbaImage,
    state: &Rc<AppState>,
    tx: &Sender<AppMsg>,
    placement: Option<(i32, i32)>,
) {
    let doc = Document::new(img);
    *state.doc.borrow_mut() = Some(doc.clone());
    let text = state.text;
    let status = state.status;
    match editor::editor_window(doc, text, status, tx.clone(), placement) {
        Ok(req) => ctx.open_window(req),
        Err(err) => ctx.toast_err(format!("标注窗口创建失败: {err}")),
    }
}

fn toggle_recording(ctx: &mut EventCtx, state: &Rc<AppState>, config: &Config) {
    let mut slot = state.recording.borrow_mut();
    if let Some(session) = slot.as_mut() {
        match session.stop() {
            Ok(path) => ctx.toast_ok(format!("录制已保存: {}", path.display())),
            Err(err) => ctx.toast_err(format!("录制停止失败: {err}")),
        }
        *slot = None;
        return;
    }

    let format = match config.recording.format.to_ascii_lowercase().as_str() {
        "mp4" => RecordFormat::Mp4,
        _ => RecordFormat::Gif,
    };
    let request = RecordRequest {
        fps: config.recording.fps,
        region: None,
        max_width: config.recording.gif_max_width,
        format,
    };
    match recorder::start(request, config.clone()) {
        Ok(session) => {
            *slot = Some(session);
            ctx.toast("开始录制，再次按热键停止");
        }
        Err(err) => ctx.toast_err(format!("录制启动失败: {err}")),
    }
}
