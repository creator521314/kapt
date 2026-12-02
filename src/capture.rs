use image::{RgbaImage, imageops};
use xcap::{Monitor, Window};

use crate::{
    error::{KaptError, Result},
    geometry::{MonitorInfo, VirtualScreen},
};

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

    let screen = VirtualScreen::from_monitors(&infos).ok_or(KaptError::NoMonitor)?;
    let mut canvas = RgbaImage::new(screen.width, screen.height);
    for info in &infos {
        let img = info.monitor.capture_image()?;
        imageops::overlay(
            &mut canvas,
            &img,
            (info.x - screen.min_x) as i64,
            (info.y - screen.min_y) as i64,
        );
    }

    Ok(DesktopShot {
        image: canvas,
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

/// 截取指定窗口。
pub fn capture_window(window: &Window) -> Result<RgbaImage> {
    Ok(window.capture_image()?)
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
