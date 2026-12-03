//! Wayland 下的全局热键：xdg-desktop-portal GlobalShortcuts。
//!
//! 为什么需要它：windui 的全局热键走 X11 `GrabKey`，而 kapt 常驻模式只能以 X11
//! （XWayland）身份运行——Wayland 合成器**不把全局按键投递给 XWayland**，除非恰好
//! 有 X11 客户端持焦点。GNOME 桌面上（应用几乎都是 Wayland 原生）表现为
//! 「热键绑定了但按了没反应」。
//!
//! GlobalShortcuts 是 portal 官方通路：应用声明快捷键（含首选触发键），用户在系统
//! 弹窗里确认（可改触发键），此后合成器全局分发 `Activated` 信号。GNOME 51+ / KDE
//! 6 均支持。会话内绑定由合成器持久化；应用每次启动重新 `BindShortcuts`，已确认过
//! 的绑定不会再弹窗（GNOME 按 app-id 记录）。
//!
//! app-id 要求：非 flatpak 应用需有同名 `.desktop` 文件才能被 portal 识别出
//! app-id（否则 CreateSession 报 "An app id is required"）。kapt 启动时自动
//! 安装（ensure_app_identity），packaging/kapt.desktop 是系统部署模板。

use std::sync::atomic::Ordering;
use std::{fs, path::PathBuf};

use ashpd::desktop::global_shortcuts::{BindShortcutsOptions, GlobalShortcuts, NewShortcut};
use futures_util::StreamExt;
use windui::prelude::Sender;

use crate::{AppMsg, config::HotkeyConfig};

/// 确保 portal 能识别本应用的 app-id（Wayland 会话必需）。
///
/// 非沙箱应用的身份不是应用自己声明的，而是 xdg-desktop-portal 通过扫描
/// `applications` 目录下 `.desktop` 文件的 `Exec` 与当前进程二进制匹配出来的；
/// 匹配不到就报 `org.freedesktop.portal.Error.NotAllowed: An app id is required`。
/// 因此启动时把 desktop 文件自动安装到 `~/.local/share/applications/`（幂等）：
/// `Exec` 跟随当前二进制绝对路径，`cargo run`、release 包、系统安装都能匹配。
pub fn ensure_app_identity() {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return,
    };
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    let Some(data_home) = data_home else { return };

    let target = data_home.join("applications/kapt.desktop");
    // StartupWMClass 与 windui 的 WM_CLASS((exe 基名, 首字母大写)) 对齐，
    // GNOME Shell 才能把窗口归组到这个 desktop 文件上。
    let content = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=kapt\n\
         GenericName=Screenshot Tool\n\
         Comment=轻量跨平台截图 / 标注 / 录屏工具\n\
         Exec={}\n\
         Icon=kapt\n\
         Terminal=false\n\
         Categories=Utility;Graphics;\n\
         StartupWMClass=Kapt\n\
         X-GNOME-UsesNotifications=true\n",
        exe.display()
    );

    match fs::read_to_string(&target) {
        Ok(existing) if existing == content => return, // 已是最新，幂等跳过
        _ => {}
    }
    if let Err(err) = fs::create_dir_all(target.parent().unwrap()) {
        log::warn!("创建 applications 目录失败: {err}");
        return;
    }
    match fs::write(&target, &content) {
        Ok(()) => log::info!(
            "已安装 {}（供门户识别 app-id；Exec={:?}）",
            target.display(),
            exe.display()
        ),
        Err(err) => log::warn!("安装 desktop 文件失败: {err}"),
    }
}

/// portal 状态：0 未尝试 / 1 已注册 / 2 不可用。设置界面据此展示。
pub static PORTAL_STATE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

const STATE_BOUND: u8 = 1;
const STATE_FAILED: u8 = 2;

pub fn state() -> u8 {
    PORTAL_STATE.load(Ordering::Relaxed)
}

pub fn state_label() -> &'static str {
    match state() {
        STATE_BOUND => "已通过系统门户注册（合成器全局生效）",
        STATE_FAILED => "门户不可用，回退 X11 抓键（Wayland 桌面下可能收不到）",
        _ => "未启用",
    }
}

/// 应用内快捷键 id → AppMsg 的映射。
fn dispatch(tx: &Sender<AppMsg>, id: &str) {
    let msg = match id {
        "capture" => AppMsg::StartCapture,
        "fullscreen" => AppMsg::StartCaptureFull,
        "record" => AppMsg::ToggleRecording,
        _ => return,
    };
    let _ = tx.send(msg);
}

/// 启动 portal 绑定与监听线程。失败只记日志并置状态位，不阻塞启动。
pub fn start(tx: Sender<AppMsg>, hotkeys: &HotkeyConfig) {
    let shortcuts: Vec<NewShortcut> = vec![
        ("capture", "框选截图", &hotkeys.capture),
        ("fullscreen", "全屏截图", &hotkeys.fullscreen),
        ("record", "开始 / 停止录制", &hotkeys.record),
    ]
    .into_iter()
    .map(|(id, desc, trigger)| {
        let trigger = crate::config::gtk_trigger(trigger);
        NewShortcut::new(id, desc).preferred_trigger(Some(trigger.as_str()))
    })
    .collect();

    std::thread::Builder::new()
        .name("kapt-portal-shortcuts".into())
        .spawn(move || {
            let outcome = pollster::block_on(async {
                let portal = GlobalShortcuts::new()
                    .await
                    .map_err(|e| format!("portal 不可用: {e}"))?;
                let session = portal
                    .create_session(Default::default())
                    .await
                    .map_err(|e| format!("create_session: {e}"))?;

                let bound = portal
                    .bind_shortcuts(&session, &shortcuts, None, BindShortcutsOptions::default())
                    .await
                    .map_err(|e| format!("bind_shortcuts: {e}"))?
                    .response()
                    .map_err(|e| format!("绑定被拒绝: {e}"))?;
                for s in bound.shortcuts() {
                    log::info!(
                        "portal 快捷键已确认: {} → {}",
                        s.id(),
                        s.trigger_description()
                    );
                }

                let _ = tx.send(AppMsg::PortalShortcutsBound(true));

                // 监听 Activated：会话存活期间持续分发。
                let mut stream = portal
                    .receive_activated()
                    .await
                    .map_err(|e| format!("监听 Activated 失败: {e}"))?;
                while let Some(activated) = stream.next().await {
                    dispatch(&tx, activated.shortcut_id());
                }
                Err::<(), String>("会话已结束".into())
            });

            match outcome {
                Ok(()) => {}
                Err(err) => {
                    log::warn!("GlobalShortcuts portal: {err}");
                    PORTAL_STATE.store(STATE_FAILED, Ordering::Relaxed);
                    let _ = tx.send(AppMsg::PortalShortcutsBound(false));
                }
            }
        })
        .ok();

    // bind 是否成功无法同步得知（在后台线程里）——先标记为已注册，
    // 失败时线程会把状态位改回 FAILED。设置界面读的是这一位。
    PORTAL_STATE.store(STATE_BOUND, Ordering::Relaxed);
}
