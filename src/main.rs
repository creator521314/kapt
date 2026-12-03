mod annotation;
mod capture;
mod clipboard;
mod config;
mod document;
mod error;
mod exporter;
mod geometry;
mod overlay;
mod pin;
#[cfg(target_os = "linux")]
mod portal_shortcuts;
mod recorder;
mod settings;
mod tray;
#[cfg(target_os = "linux")]
mod wayland_frame;

use std::{cell::RefCell, rc::Rc, thread, time::Duration};

use clap::Parser;
use image::RgbaImage;
use windui::{
    core::EventCtx,
    platform::{Renderer, TrayHandle},
    prelude::{Sender, *},
};
use xcap::Window;

use crate::{
    config::{Config, parse_hotkey},
    error::Result,
    geometry::VirtualScreen,
    recorder::{RecordFormat, RecordRequest, RecordingSession},
    settings::{HotkeySet, settings_window},
};

#[derive(Debug, Clone)]
pub(crate) enum AppMsg {
    StartCapture,
    /// 全屏截图：覆盖层直接进入编辑态，选区即整屏。
    StartCaptureFull,
    ToggleRecording,
    /// 打开设置窗口（单例）。
    OpenSettings,
    /// 后台截图线程完成：UI 线程据此构建并打开覆盖层。
    CaptureReady(RgbaImage, VirtualScreen, bool),
    CaptureFailed(String),
    /// 覆盖层内标注完成后直接保存 / 复制，不再经过独立标注窗口。
    SaveCapture(RgbaImage),
    /// 把已标注（或原始）的图片钉到桌面；第二个参数是平台的原生屏幕坐标。
    PinCapture(RgbaImage, Option<(i32, i32)>),
    Cancelled,
    /// GlobalShortcuts 门户绑定结果（Linux Wayland）。
    #[cfg(target_os = "linux")]
    PortalShortcutsBound(bool),
    /// 设置窗口选好保存目录（FileChooser 门户回传的 URI）。
    SaveDirPicked(String),
    SaveDirPickFailed(String),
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
    /// 运行期可变的配置（设置窗口即时修改，截图 / 导出即时读取）。
    config: Rc<RefCell<Config>>,
    shot: RefCell<Option<capture::DesktopShot>>,
    windows: RefCell<Vec<Window>>,
    recording: RefCell<Option<RecordingSession>>,
    /// 全局热键改绑句柄；App 构建完成后填充，设置窗口读取。
    hotkeys: Rc<RefCell<Option<HotkeySet>>>,
}

impl AppState {
    fn new(config: Config) -> Self {
        Self {
            config: Rc::new(RefCell::new(config)),
            shot: RefCell::new(None),
            windows: RefCell::new(Vec::new()),
            recording: RefCell::new(None),
            hotkeys: Rc::new(RefCell::new(None)),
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

/// 单实例守卫：占住本机回环端口。全局热键是系统级独占资源，两个 kapt 同时驻留时
/// 后启动的那个热键全部静默注册失败——用户视角就是「快捷键突然全失灵」，而托盘里
/// 图标看起来一切正常。用端口而非互斥体/锁文件：零依赖、崩溃自动释放、跨平台。
/// 返回的 Listener 必须活到进程结束（丢弃即解锁）。
fn acquire_single_instance() -> Result<std::net::TcpListener> {
    const PORT: u16 = 45117;
    match std::net::TcpListener::bind(("127.0.0.1", PORT)) {
        Ok(listener) => Ok(listener),
        Err(_) => Err(crate::error::KaptError::Screen(
            "kapt 已在运行（请先从托盘图标退出旧实例）。全局热键被旧实例占用，\
             本次启动的热键注册会全部失败"
                .to_string(),
        )),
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
    let _single = acquire_single_instance()?;

    let state = Rc::new(AppState::new(config.clone()));
    // 覆盖层是全屏窗口，软光栅每帧整窗绘制 + 上传都要走 CPU，高分屏必然卡。
    // Auto：Windows 优先 Direct2D（GPU），设备建不起来自动回退软渲染。
    let mut app = App::resident("kapt")
        .icon(brand_icon())
        .renderer(Renderer::Auto);

    let quit_handle = Rc::new(RefCell::new(Some(app.tray_handle())));
    let tx_slot: Rc<RefCell<Option<Sender<AppMsg>>>> = Rc::new(RefCell::new(None));

    let handler_state = state.clone();
    let handler_quit = quit_handle.clone();
    let slot = tx_slot.clone();
    let tx = app.channel::<AppMsg>(move |ctx, msg| {
        let current = slot.borrow().clone();
        if let Some(tx) = current {
            handle_message(ctx, msg, &handler_state, &handler_quit, &tx);
        }
    });
    *tx_slot.borrow_mut() = Some(tx.clone());

    let cap_tx = tx.clone();
    let full_tx = tx.clone();
    let rec_tx = tx.clone();

    let cfg = state.config.borrow().clone();
    let cap_hk = fallback_hotkey(&cfg.hotkeys.capture, "F9");
    let full_hk = fallback_hotkey(&cfg.hotkeys.fullscreen, "F10");
    let rec_hk = fallback_hotkey(&cfg.hotkeys.record, "F8");

    // 全局热键被占用时 WindUI 会静默跳过注册，用户只看到「按了没反应」。
    // 启动时把实际解析出的组合打到日志（RUST_LOG=info 可见），便于排查。
    log::info!(
        "注册全局热键：框选截图={cap_hk:?} 全屏截图={full_hk:?} 录制={rec_hk:?}\n\
         若热键无效，通常是被系统/其他软件占用，或当前是 Wayland 桌面（X11 抓键收不到，\
         由系统门户接管）：请编辑 {:?} 更换组合，或在设置窗口里调整。",
        Config::path()
    );

    let hotkeys = Rc::new(RefCell::new(Some(HotkeySet {
        capture: app.hotkey_handle(cap_hk, move |_| {
            let _ = cap_tx.send(AppMsg::StartCapture);
        }),
        fullscreen: app.hotkey_handle(full_hk, move |_| {
            let _ = full_tx.send(AppMsg::StartCaptureFull);
        }),
        record: app.hotkey_handle(rec_hk, move |_| {
            let _ = rec_tx.send(AppMsg::ToggleRecording);
        }),
    })));
    *state.hotkeys.borrow_mut() = (*hotkeys).borrow().clone();

    // Wayland 桌面：X11 GrabKey 收不到全局按键，改走 GlobalShortcuts 门户。
    // 门户不可用（无后端 / 非 Wayland 会话）时自然回退上面的 X11 抓键。
    #[cfg(target_os = "linux")]
    if wayland_frame::wayland_session() {
        portal_shortcuts::ensure_app_identity();
        portal_shortcuts::start(tx.clone(), &cfg.hotkeys);
    }

    app = app.tray(tray::build_tray(
        tx.clone(),
        config::format_hotkey(&cap_hk),
        config::format_hotkey(&full_hk),
        config::format_hotkey(&rec_hk),
    ));

    log::info!("kapt 已启动，按 {} 开始截图", cfg.hotkeys.capture);
    app.run_resident();
    Ok(())
}

fn fallback_hotkey(raw: &str, fallback: &str) -> Hotkey {
    parse_hotkey(raw)
        .or_else(|_| parse_hotkey(fallback))
        .unwrap_or_else(|_| Hotkey::new(Key::F(9)))
}

fn handle_message(
    ctx: &mut EventCtx,
    msg: AppMsg,
    state: &Rc<AppState>,
    quit: &Rc<RefCell<Option<TrayHandle>>>,
    tx: &Sender<AppMsg>,
) {
    let config = state.config.borrow().clone();
    match msg {
        AppMsg::StartCapture => start_capture(ctx, state, tx, false),
        AppMsg::StartCaptureFull => start_capture(ctx, state, tx, true),
        AppMsg::OpenSettings => {
            ctx.open_window(settings_window(
                state.config.clone(),
                state.hotkeys.clone(),
                tx.clone(),
            ));
        }
        AppMsg::CaptureReady(image, screen, fullscreen) => {
            let shot = capture::DesktopShot {
                image,
                screen,
                monitors: Vec::new(),
            };
            *state.shot.borrow_mut() = Some(shot.clone());
            *state.windows.borrow_mut() = Vec::new();
            open_overlay(ctx, state, &config, tx, fullscreen, shot);
        }
        AppMsg::CaptureFailed(err) => ctx.toast_err(format!("截图失败: {err}")),
        AppMsg::ToggleRecording => toggle_recording(ctx, state, &config),
        AppMsg::SaveCapture(img) => match exporter::save_image(&img, &config, "") {
            Ok(path) => {
                ctx.toast_ok(format!("已保存: {}", path.display()));
                if config.output.copy_to_clipboard
                    && let Err(err) = clipboard::put_image(&img)
                {
                    log::warn!("剪贴板写入失败: {err}");
                }
            }
            Err(err) => ctx.toast_err(format!("保存失败: {err}")),
        },
        AppMsg::PinCapture(img, placement) => match pin::pin_window(img, placement) {
            Ok(req) => ctx.open_window(req),
            Err(err) => ctx.toast_err(format!("贴图失败: {err}")),
        },
        AppMsg::Cancelled => {}
        #[cfg(target_os = "linux")]
        AppMsg::PortalShortcutsBound(ok) => {
            if ok {
                ctx.toast_ok("已通过系统门户注册全局快捷键，请在弹窗中确认");
            } else {
                ctx.toast_err("系统门户不支持全局快捷键，热键可能在 Wayland 下无效");
            }
        }
        AppMsg::SaveDirPicked(uri) => {
            let path = config::uri_to_path(&uri);
            {
                let mut cfg = state.config.borrow_mut();
                cfg.output.dir = path.clone();
                if let Err(err) = cfg.save() {
                    ctx.toast_err(format!("保存配置失败: {err}"));
                    return;
                }
            }
            ctx.toast_ok(format!("保存目录已改为 {path}"));
        }
        AppMsg::SaveDirPickFailed(err) => {
            ctx.toast_err(format!("未修改保存目录: {err}"));
        }
        AppMsg::Quit => {
            if let Some(handle) = quit.borrow().as_ref() {
                handle.quit();
            }
        }
    }
}

/// 异步启动截图：UI 线程只发消息，截屏（含首次 portal 授权等待）在后台线程完成。
/// portal 授权弹窗可能持续几十秒，绝不能阻塞常驻应用的事件循环。
fn start_capture(ctx: &mut EventCtx, _state: &Rc<AppState>, tx: &Sender<AppMsg>, fullscreen: bool) {
    ctx.toast("正在准备截图…");
    let tx = tx.clone();
    thread::spawn(move || match capture::capture_desktop() {
        Ok(shot) => {
            let _ = tx.send(AppMsg::CaptureReady(shot.image, shot.screen, fullscreen));
        }
        Err(err) => {
            let _ = tx.send(AppMsg::CaptureFailed(err.to_string()));
        }
    });
}

/// 在 UI 线程把快照变成覆盖层窗口。窗口枚举放回 UI 线程（xcap 的 Window 非 Send）。
fn open_overlay(
    ctx: &mut EventCtx,
    state: &Rc<AppState>,
    config: &Config,
    tx: &Sender<AppMsg>,
    fullscreen: bool,
    shot: capture::DesktopShot,
) {
    let windows = capture::list_windows().unwrap_or_default();
    *state.windows.borrow_mut() = windows.clone();
    let mask = overlay::parse_mask(&config.overlay.mask);
    // 选区尺寸必须来自这次刚拍到的快照，不能用上一次的尺寸。
    let initial = fullscreen.then(|| overlay::Selection {
        x: 0.0,
        y: 0.0,
        w: shot.screen.logical_width() as f32,
        h: shot.screen.logical_height() as f32,
    });
    match overlay::overlay_window(
        &shot,
        &windows,
        mask,
        config.overlay.show_size_tip,
        tx.clone(),
        initial,
    ) {
        Ok(req) => ctx.open_window(req),
        Err(err) => ctx.toast_err(format!("覆盖层创建失败: {err}")),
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
