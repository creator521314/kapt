//! GNOME / Wayland 下的截图帧源：xdg-desktop-portal ScreenCast + PipeWire。
//!
//! 为什么需要它：GNOME 41+ 禁止普通应用直连 `org.gnome.Shell.Screenshot`，portal 的
//! 非交互截图也被拒绝，`libwayshot` 只支持 wlroots 系合成器——xcap 的静态截图三条路
//! 在 GNOME Wayland 上全断。而 portal 的 **ScreenCast**（PipeWire 视频流）是官方许可
//! 的屏幕内容通路，GNOME / KDE 均支持。
//!
//! 设计：常驻应用在首次截图时建立**一个** portal 会话（弹一次授权对话框），此后帧流
//! 持续更新「最新帧」缓存；每次截图直接取缓存，耗时 <50ms。`restore_token` 由
//! GNOME 签发并持久化到配置文件，**下次启动不再弹窗**。
//!
//! 限制：一帧对应一块显示器（用户在 portal 对话框里选的那块）。多显示器下其它屏幕
//! 暂不可截，会在日志中提示。

use std::{
    io::Cursor,
    sync::{
        Mutex,
        atomic::{AtomicU8, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use ashpd::desktop::screencast::{
    CursorMode, Screencast, SelectSourcesOptions, SourceType, StartCastOptions,
};
use image::RgbaImage;
use pipewire::{
    context::ContextRc,
    keys::{MEDIA_CATEGORY, MEDIA_ROLE, MEDIA_TYPE},
    main_loop::MainLoopRc,
    properties,
    spa::{
        param::{
            ParamType,
            format::{FormatProperties, MediaSubtype, MediaType},
            format_utils,
            video::{VideoFormat, VideoInfoRaw},
        },
        pod::{self, Pod, serialize::PodSerializer},
        utils::{Direction, Fraction, Rectangle, SpaTypes},
    },
    stream::{StreamFlags, StreamRc},
};

use crate::error::{KaptError, Result};

/// portal 会话状态：0 未尝试 / 1 运行中 / 2 失败。设置界面据此展示。
pub static SESSION_STATE: AtomicU8 = AtomicU8::new(0);

const STATE_RUNNING: u8 = 1;
const STATE_FAILED: u8 = 2;

/// 全局唯一帧源。`None` = 尚未启动。
static FRAME_SOURCE: Mutex<Option<std::sync::Arc<WaylandFrames>>> = Mutex::new(None);

struct Shared {
    latest: Mutex<Option<RgbaImage>>,
}

/// 常驻 Wayland 帧源：持有一个 portal ScreenCast 会话与对应的 PipeWire 流。
pub struct WaylandFrames {
    shared: std::sync::Arc<Shared>,
    /// 新签发的 restore token（GNOME 每次会话都会给出，持久化可免重复弹窗）。
    restore_token: Mutex<Option<String>>,
}

/// 当前会话是否是 Wayland（WAYLAND_DISPLAY 或 XDG_SESSION_TYPE=wayland）。
pub fn wayland_session() -> bool {
    std::env::var("WAYLAND_DISPLAY")
        .map(|d| d.to_lowercase().contains("wayland"))
        .unwrap_or(false)
        || std::env::var("XDG_SESSION_TYPE")
            .map(|t| t.eq_ignore_ascii_case("wayland"))
            .unwrap_or(false)
}

/// 取全局帧源；没有就启动（会弹一次 portal 授权对话框）。
pub fn acquire(restore_token: Option<String>) -> Result<std::sync::Arc<WaylandFrames>> {
    let mut guard = FRAME_SOURCE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(src) = guard.as_ref() {
        return Ok(src.clone());
    }
    let src = std::sync::Arc::new(WaylandFrames::start(restore_token)?);
    *guard = Some(src.clone());
    Ok(src)
}

/// 关闭帧源（用户在设置里停用或会话失效时调用）。下次截图会重新走授权。
pub fn reset() {
    if let Ok(mut guard) = FRAME_SOURCE.lock() {
        *guard = None;
    }
    SESSION_STATE.store(0, Ordering::Relaxed);
}

impl WaylandFrames {
    fn start(restore_token: Option<String>) -> Result<Self> {
        SESSION_STATE.store(STATE_RUNNING, Ordering::Relaxed);
        let shared = std::sync::Arc::new(Shared {
            latest: Mutex::new(None),
        });
        let token_slot = std::sync::Arc::new(Mutex::new(None::<String>));

        // portal 会话 + pipewire 主循环都在这个线程里活着，直到进程退出。
        // portal 拿 node_id 用阻塞调用；会话对象必须一直持有（drop 会关闭会话）。
        let (node_tx, node_rx) = mpsc::channel::<u32>();
        let shared_for_thread = shared.clone();
        let token_for_thread = token_slot.clone();
        thread::Builder::new()
            .name("kapt-wayland-frames".into())
            .spawn(move || {
                let setup = pollster::block_on(async {
                    let sc = Screencast::new().await.map_err(|e| e.to_string())?;
                    let session = sc
                        .create_session(Default::default())
                        .await
                        .map_err(|e| format!("create_session: {e}"))?;

                    let mut opts = SelectSourcesOptions::default()
                        .set_sources(SourceType::MONITOR)
                        .set_cursor_mode(CursorMode::HIDDEN)
                        .set_multiple(false);
                    if let Some(token) = restore_token.as_deref()
                        && !token.is_empty()
                    {
                        opts = opts.set_restore_token(token);
                    }
                    sc.select_sources(&session, opts)
                        .await
                        .map_err(|e| format!("select_sources: {e}"))?;

                    let streams = sc
                        .start(
                            &session,
                            None,
                            StartCastOptions::default(),
                        )
                        .await
                        .map_err(|e| format!("start: {e}"))?
                        .response()
                        .map_err(|e| format!("授权失败: {e}"))?;

                    let stream = streams
                        .streams()
                        .first()
                        .ok_or_else(|| "未选择任何显示器".to_string())?
                        .pipe_wire_node_id();
                    *token_for_thread.lock().unwrap() =
                        streams.restore_token().map(String::from);
                    let _keep_alive = session;
                    Ok::<u32, String>(stream)
                });

                let node_id = match setup {
                    Ok(id) => id,
                    Err(err) => {
                        log::warn!("portal ScreenCast 会话失败: {err}");
                        SESSION_STATE.store(STATE_FAILED, Ordering::Relaxed);
                        let _ = node_tx.send(u32::MAX);
                        return;
                    }
                };

                if let Err(err) = run_pipewire(node_id, shared_for_thread) {
                    log::warn!("PipeWire 帧流异常退出: {err:?}");
                    SESSION_STATE.store(STATE_FAILED, Ordering::Relaxed);
                }
                let _ = node_tx.send(u32::MAX);
            })
            .map_err(|e| KaptError::Screen(format!("无法启动帧线程: {e}")))?;

        // portal 走 D-Bus + 用户确认对话框，首次可能要等几十秒（等人点「共享」）。
        // 这里只确认流已经建立（node_id 有效），不等待首帧。
        match node_rx.recv_timeout(Duration::from_secs(180)) {
            Ok(id) if id != u32::MAX => Ok(Self {
                shared,
                restore_token: Mutex::new(token_slot.lock().unwrap().clone()),
            }),
            _ => {
                SESSION_STATE.store(STATE_FAILED, Ordering::Relaxed);
                Err(KaptError::Screen(
                    "屏幕共享会话未能建立（对话框被取消或超时）".into(),
                ))
            }
        }
    }

    /// 取最新帧。`wait` 用于首次授权：流建立后到第一帧通常 <1s，
    /// 但给足用户在对话框上操作的时间。
    pub fn latest(&self, wait: Duration) -> Result<RgbaImage> {
        let deadline = Instant::now() + wait;
        loop {
            if let Ok(guard) = self.shared.latest.lock()
                && let Some(img) = guard.as_ref()
            {
                return Ok(img.clone());
            }
            if SESSION_STATE.load(Ordering::Relaxed) == STATE_FAILED {
                return Err(KaptError::Screen("屏幕共享会话已失效".into()));
            }
            if Instant::now() >= deadline {
                return Err(KaptError::Screen(
                    "等待屏幕帧超时（若首次使用，请在系统弹窗中允许共享屏幕）".into(),
                ));
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// 是否已收到过帧（决定后续取帧的等待时长）。
    pub fn has_frame(&self) -> bool {
        self.shared
            .latest
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
    }

    pub fn take_restore_token(&self) -> Option<String> {
        self.restore_token.lock().unwrap().clone()
    }
}

/// 连接 PipeWire 节点，把收到的帧解析为 RGBA 写入最新帧缓存。
fn run_pipewire(node_id: u32, shared: std::sync::Arc<Shared>) -> crate::error::Result<()> {
    let main_loop = MainLoopRc::new(None)?;
    let context = ContextRc::new(&main_loop, None)?;
    let core = context.connect_rc(None)?;

    struct UserData {
        format: VideoInfoRaw,
    }

    let stream = StreamRc::new(
        core.clone(),
        "kapt",
        properties::properties! {
            *MEDIA_TYPE => "Video",
            *MEDIA_CATEGORY => "Capture",
            *MEDIA_ROLE => "Screen",
        },
    )?;

    let shared_for_cb = shared.clone();
    let _listener = stream
        .add_local_listener_with_user_data(UserData {
            format: Default::default(),
        })
        .param_changed(|_, user_data, id, param| {
            let Some(param) = param else { return };
            if id != ParamType::Format.as_raw() {
                return;
            }
            let (media_type, media_subtype) = match format_utils::parse_format(param) {
                Ok(v) => v,
                Err(err) => {
                    log::warn!("PipeWire 格式解析失败: {err:?}");
                    return;
                }
            };
            if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
                return;
            }
            if let Err(err) = user_data.format.parse(param) {
                log::warn!("PipeWire 视频参数解析失败: {err:?}");
            }
        })
        .process(move |stream, user_data| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let datas = buffer.datas_mut();
            if datas.is_empty() {
                return;
            }
            let size = user_data.format.size();
            let Some(frame_data) = datas[0].data() else {
                return;
            };
            let (w, h) = (size.width, size.height);
            if w == 0 || h == 0 {
                return;
            }

            // PipeWire 行间可能带 stride 对齐；按行拷贝最稳妥。
            let bpp = 4usize;
            let tight = w as usize * h as usize * bpp;
            let stride = if frame_data.len() >= tight && frame_data.len() % h as usize == 0 {
                frame_data.len() / h as usize
            } else {
                w as usize * bpp
            };

            let swap_rb = |src: &[u8]| -> Vec<u8> {
                src.as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|px| [px[2], px[1], px[0], px[3]])
                    .collect()
            };
            let expand = |src: &[u8]| -> Vec<u8> {
                src.as_chunks::<3>()
                    .0
                    .iter()
                    .flat_map(|px| [px[0], px[1], px[2], 255])
                    .collect()
            };

            let conv: Vec<u8> = match user_data.format.format() {
                VideoFormat::RGB => expand(frame_data),
                VideoFormat::RGBA | VideoFormat::RGBx => frame_data.to_vec(),
                VideoFormat::BGRx => swap_rb(frame_data),
                other => {
                    log::debug!("忽略不支持的 PipeWire 像素格式: {other:?}");
                    return;
                }
            };

            // 去除 stride 对齐，得到紧密排布的 RGBA。
            let img = if stride == w as usize * bpp {
                RgbaImage::from_raw(w, h, conv)
            } else {
                let mut tight_buf = Vec::with_capacity(tight);
                for row in conv.chunks(stride) {
                    let n = (w as usize * bpp).min(row.len());
                    tight_buf.extend_from_slice(&row[..n]);
                }
                RgbaImage::from_raw(w, h, tight_buf)
            };
            if let Some(img) = img {
                *shared_for_cb.latest.lock().unwrap() = Some(img);
            }
        })
        .register()?;

    // 请求 raw RGB(A) 格式，分辨率上限放宽到 8K。
    let size_min = Rectangle { width: 128, height: 128 };
    let size_lo = Rectangle { width: 1, height: 1 };
    let size_hi = Rectangle { width: 8192, height: 8192 };
    let fps_default = Fraction { num: 24, denom: 1 };
    let fps_zero = Fraction { num: 0, denom: 1 };
    let fps_max = Fraction { num: 1000, denom: 1 };
    let obj = pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
        pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        pod::property!(
            FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::RGB,
            VideoFormat::RGBA,
            VideoFormat::RGBx,
            VideoFormat::BGRx,
        ),
        pod::property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            size_min,
            size_lo,
            size_hi
        ),
        pod::property!(
            FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            fps_default,
            fps_zero,
            fps_max
        ),
    );
    let values = PodSerializer::serialize(Cursor::new(Vec::new()), &pod::Value::Object(obj))
        .map_err(|e| KaptError::Screen(e.to_string()))?
        .0
        .into_inner();

    let mut params = [Pod::from_bytes(&values).ok_or_else(|| {
        KaptError::Screen("Pod 序列化失败".into())
    })?];

    stream.connect(
        Direction::Input,
        Some(node_id),
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;

    main_loop.run();
    Ok(())
}
