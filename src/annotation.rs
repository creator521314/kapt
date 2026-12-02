//! 标注工具定义：覆盖层内直接批注时共用。

use windui::geometry::Color;

use crate::document::Rgba8;

/// 标注工具。顺序与工具栏图标一一对应。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Pen,
    Rect,
    Ellipse,
    Line,
    Arrow,
    Text,
    Blur,
}

impl Tool {
    pub const ALL: [Tool; 7] = [
        Tool::Pen,
        Tool::Rect,
        Tool::Ellipse,
        Tool::Line,
        Tool::Arrow,
        Tool::Text,
        Tool::Blur,
    ];

    /// 工具栏上显示的符号，与 PixPin 风格保持一致。
    pub fn glyph(self) -> &'static str {
        match self {
            Tool::Pen => "✎",
            Tool::Rect => "▭",
            Tool::Ellipse => "◯",
            Tool::Line => "╱",
            Tool::Arrow => "↗",
            Tool::Text => "T",
            Tool::Blur => "▦",
        }
    }
}

/// 画笔 / 形状线宽档位。
pub const WIDTHS: [f32; 3] = [2.0, 4.0, 8.0];
pub const WIDTH_LABELS: [&str; 3] = ["细", "中", "粗"];

/// PixPin 风格预设色板。
pub const PALETTE: [Color; 8] = [
    Color::rgb(230, 55, 55),   // 红
    Color::rgb(245, 140, 40),  // 橙
    Color::rgb(245, 205, 55),  // 黄
    Color::rgb(60, 190, 110),  // 绿
    Color::rgb(55, 145, 240),  // 蓝
    Color::rgb(145, 95, 230),  // 紫
    Color::rgb(30, 30, 34),    // 黑
    Color::rgb(250, 250, 252), // 白
];

pub fn color_to_rgba8(c: Color) -> Rgba8 {
    [c.r, c.g, c.b, c.a]
}

/// 把画布上的点限制在原图内。批注不会溢出截图边界，
/// 指针拖到图片外时只沿边缘继续画。
pub fn clamp_to_image(p: (f32, f32), w: u32, h: u32) -> (f32, f32) {
    (p.0.clamp(0.0, w as f32), p.1.clamp(0.0, h as f32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotation_points_never_leave_the_original_image() {
        let (w, h) = (100.0, 80.0);
        assert_eq!(clamp_to_image((50.0, 40.0), 100, 80), (50.0, 40.0));
        assert_eq!(clamp_to_image((-12.0, 40.0), 100, 80), (0.0, 40.0));
        assert_eq!(clamp_to_image((50.0, 999.0), 100, 80), (50.0, h));
        assert_eq!(clamp_to_image((w + 1.0, -1.0), 100, 80), (w, 0.0));
    }
}
