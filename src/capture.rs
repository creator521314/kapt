#[cfg(target_os = "linux")]
use std::time::Duration;

use image::{RgbaImage, imageops};
use windui::geometry::Rect;
use xcap::{Monitor, Window};

use crate::{
    error::{KaptError, Result},
    geometry::{MonitorInfo, VirtualScreen},
};

#[cfg(target_os = "linux")]
use crate::wayland_frame;

/// 一次屏摄的结果：拼接后的虚拟桌面图像 + 几何映射信息。
#[derive(Debug, Clone)]
pub struct DesktopShot {
    pub image: RgbaImage,
    pub screen: VirtualScreen,
    /// 预留给按显示器精细 DPI 映射；首版统一使用主显示器缩放。
    #[allow(dead_code)]
    pub monitors: Vec<MonitorInfo>,
}

/// 枚举显示器并拼接为一张虚拟桌面截图。
pub fn capture_desktop() -> Result<DesktopShot> {
    let t0 = std::time::Instant::now();
    let monitors = Monitor::all()?;
    if monitors.is_empty() {
        return Err(KaptError::NoMonitor);
    }

    let mut infos = Vec::with_capacity(monitors.len());
    for m in &monitors {
        infos.push(MonitorInfo {
            x: m.x()?,
            y: m.y()?,
            width: m.width()?,
            height: m.height()?,
            scale: m.scale_factor().unwrap_or(1.0).clamp(0.5, 4.0),
            primary: m.is_primary().unwrap_or(false),
            monitor: m.clone(),
        });
    }
    let enum_ms = t0.elapsed().as_millis();

    // GNOME / Wayland：xcap 的静态截图（Shell D-Bus / portal / wayshot）在 GNOME 上
    // 全部不可用，改走 portal ScreenCast 帧流。
    #[cfg(target_os = "linux")]
    if wayland_frame::wayland_session() {
        return capture_via_wayland_frames(infos);
    }

    let screen = VirtualScreen::from_monitors(&infos).ok_or(KaptError::NoMonitor)?;
    let mut canvas = RgbaImage::new(screen.width, screen.height);
    let t1 = std::time::Instant::now();
    for info in &infos {
        let img = info.monitor.capture_image()?;
        imageops::overlay(
            &mut canvas,
            &img,
            (info.x - screen.min_x) as i64,
            (info.y - screen.min_y) as i64,
        );
    }
    log::info!(
        "⏱ 屏摄分解：枚举显示器 {}ms，WGC 取帧+拼屏 {}ms（{} 块屏，{}×{}）",
        enum_ms,
        t1.elapsed().as_millis(),
        infos.len(),
        screen.width,
        screen.height
    );

    Ok(DesktopShot {
        image: canvas,
        screen,
        monitors: infos,
    })
}

/// 把窗口快照转成覆盖层逻辑坐标的吸附矩形；本进程的窗口排除。
/// 必须在枚举它的同一线程里完成转换，只传纯数据跨线程。
pub fn to_snap_rects(
    windows: &[Window],
    screen: &VirtualScreen,
    own_pid: u32,
) -> Vec<Option<Rect>> {
    windows
        .iter()
        .map(|win| {
            if win.pid().ok() == Some(own_pid) {
                return None;
            }
            let (x, y, w, h) = (win.x().ok()?, win.y().ok()?, win.width().ok()?, win.height().ok()?);
            Some(Rect::new(
                screen.to_logical_x(x).round() as i32,
                screen.to_logical_y(y).round() as i32,
                (w as f32 / screen.scale).round() as i32,
                (h as f32 / screen.scale).round() as i32,
            ))
        })
        .collect()
}

/// Wayland：从常驻 portal ScreenCast 帧流取最新一帧。
///
/// 帧对应一块显示器（portal 对话框中用户选择的），多显示器时虚拟桌面取该帧
/// 所属（或主）显示器的几何信息；其余屏幕暂不支持，日志提示。
#[cfg(target_os = "linux")]
fn capture_via_wayland_frames(infos: Vec<MonitorInfo>) -> Result<DesktopShot> {
    let token = crate::config::Config::load_saved().map(|c| c.wayland.restore_token);
    let frames = wayland_frame::acquire(token)?;

    // 首次授权要等用户在对话框上点「共享」，等待窗口放宽到 120s；此后取帧 <50ms。
    let wait = if frames.has_frame() {
        Duration::from_millis(300)
    } else {
        Duration::from_secs(120)
    };
    let image = frames.latest(wait)?;

    // 新 token 回写配置，下次启动免弹窗。
    if let Some(token) = frames.take_restore_token() {
        let mut cfg = crate::config::Config::load_saved().unwrap_or_default();
        if cfg.wayland.restore_token != token {
            cfg.wayland.restore_token = token;
            let _ = cfg.save();
        }
    }

    // 帧是所选显示器的物理像素：按尺寸/位置匹配显示器信息，匹配不到取主显示器。
    let matched = infos
        .iter()
        .find(|m| m.width == image.width() && m.height == image.height())
        .or_else(|| infos.iter().find(|m| m.primary))
        .or_else(|| infos.first())
        .cloned()
        .ok_or(KaptError::NoMonitor)?;
    if infos.len() > 1 {
        log::info!(
            "Wayland 帧源覆盖单块显示器（{}×{}），多显示器下其余屏幕暂不可截",
            matched.width,
            matched.height
        );
    }

    let screen =
        VirtualScreen::from_monitors(std::slice::from_ref(&matched)).ok_or(KaptError::NoMonitor)?;
    Ok(DesktopShot {
        image,
        screen,
        monitors: infos,
    })
}

/// 主显示器全屏截图。
pub fn capture_primary() -> Result<RgbaImage> {
    let monitor = Monitor::all()?
        .into_iter()
        .find(|m| m.is_primary().unwrap_or(false))
        .ok_or(KaptError::NoPrimaryMonitor)?;
    Ok(monitor.capture_image()?)
}

/// 枚举可见窗口，按 z 序返回（越靠前越顶层）。
pub fn list_windows() -> Result<Vec<Window>> {
    let mut windows = Window::all()?;
    windows.retain(|w| !w.is_minimized().unwrap_or(true));
    Ok(windows)
}

impl DesktopShot {
    /// 从拼接图中按**虚拟桌面物理坐标**裁剪。
    pub fn crop_virtual(&self, x: i32, y: i32, w: u32, h: u32) -> Result<RgbaImage> {
        let vx = x - self.screen.min_x;
        let vy = y - self.screen.min_y;
        if vx < 0
            || vy < 0
            || w == 0
            || h == 0
            || vx as u32 + w > self.screen.width
            || vy as u32 + h > self.screen.height
        {
            return Err(KaptError::InvalidRegion { x, y, w, h });
        }
        Ok(image::imageops::crop_imm(&self.image, vx as u32, vy as u32, w, h).to_image())
    }

    /// 逻辑选区（覆盖层坐标系）→ 物理裁剪。
    pub fn crop_logical(&self, x: f32, y: f32, w: f32, h: f32) -> Result<RgbaImage> {
        let scale = self.screen.scale;
        self.crop_virtual(
            (x * scale + self.screen.min_x as f32).round() as i32,
            (y * scale + self.screen.min_y as f32).round() as i32,
            (w * scale).round().max(1.0) as u32,
            (h * scale).round().max(1.0) as u32,
        )
    }
}
