use xcap::Monitor;

/// 由所有显示器并集得到的虚拟桌面信息。坐标均为**物理像素**。
#[derive(Debug, Clone)]
pub struct VirtualScreen {
    pub min_x: i32,
    pub min_y: i32,
    pub width: u32,
    pub height: u32,
    /// 覆盖层统一使用的缩放因子（取主显示器），用于物理 ↔ 逻辑坐标换算。
    pub scale: f32,
}

impl VirtualScreen {
    pub fn from_monitors(monitors: &[MonitorInfo]) -> Option<Self> {
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        for m in monitors {
            min_x = min_x.min(m.x);
            min_y = min_y.min(m.y);
            max_x = max_x.max(m.x + m.width as i32);
            max_y = max_y.max(m.y + m.height as i32);
        }
        if min_x == i32::MAX {
            return None;
        }
        let scale = monitors
            .iter()
            .find(|m| m.primary)
            .or_else(|| monitors.first())
            .map(|m| m.scale)
            .unwrap_or(1.0)
            .clamp(0.5, 4.0);

        Some(Self {
            min_x,
            min_y,
            width: (max_x - min_x) as u32,
            height: (max_y - min_y) as u32,
            scale,
        })
    }

    pub fn to_logical_x(&self, phys_x: i32) -> f32 {
        (phys_x - self.min_x) as f32 / self.scale
    }

    pub fn to_logical_y(&self, phys_y: i32) -> f32 {
        (phys_y - self.min_y) as f32 / self.scale
    }

    pub fn logical_width(&self) -> i32 {
        (self.width as f32 / self.scale).round() as i32
    }

    pub fn logical_height(&self) -> i32 {
        (self.height as f32 / self.scale).round() as i32
    }

    pub fn logical_size(&self) -> (i32, i32) {
        (self.logical_width(), self.logical_height())
    }

    /// 覆盖层逻辑坐标 → `Window::position` 需要的平台原生屏幕坐标。
    ///
    /// 覆盖层铺满整个虚拟桌面，窗口内坐标与逻辑桌面坐标一一对应。xcap 在
    /// Windows / X11 上返回物理像素，在 macOS 上返回点；WindUI 的 `position`
    /// 前两者收物理像素、macOS 收点，因此两边口径天然一致，只需在
    /// Windows / X11 上乘一次缩放。
    pub fn native_position(&self, logical_x: f32, logical_y: f32) -> (i32, i32) {
        #[cfg(target_os = "macos")]
        {
            (
                (self.min_x as f32 + logical_x).round() as i32,
                (self.min_y as f32 + logical_y).round() as i32,
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            (
                (self.min_x as f32 + logical_x * self.scale).round() as i32,
                (self.min_y as f32 + logical_y * self.scale).round() as i32,
            )
        }
    }
}

/// 单块显示器的位置与缩放信息。
#[derive(Debug, Clone)]
pub struct MonitorInfo {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub primary: bool,
    pub monitor: Monitor,
}

impl MonitorInfo {
    #[allow(dead_code)]
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x
            && y >= self.y
            && x < self.x + self.width as i32
            && y < self.y + self.height as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_screen_union() {
        let screen = VirtualScreen {
            min_x: -1920,
            min_y: 0,
            width: 3840,
            height: 1080,
            scale: 2.0,
        };
        assert_eq!(screen.logical_size(), (1920, 540));
        assert_eq!(screen.to_logical_x(-1920), 0.0);
        assert_eq!(screen.to_logical_x(0), 960.0);
    }

    #[test]
    fn native_position_follows_platform_units() {
        let screen = VirtualScreen {
            min_x: -1920,
            min_y: 0,
            width: 3840,
            height: 1080,
            scale: 2.0,
        };
        // 逻辑 (100, 50) 落在副屏：Windows/X11 换算成物理像素，macOS 保持点。
        let (x, y) = screen.native_position(100.0, 50.0);
        #[cfg(target_os = "macos")]
        assert_eq!((x, y), (-1820, 50));
        #[cfg(not(target_os = "macos"))]
        assert_eq!((x, y), (-1720, 100));
    }
}
