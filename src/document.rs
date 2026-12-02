use image::{RgbaImage, imageops};
use rusttype::{Font, Scale};
use serde::{Deserialize, Serialize};

pub type Rgba8 = [u8; 4];

/// 标注图元。所有坐标均为**原图像素坐标**，与窗口 DPI 无关。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Shape {
    Pen {
        points: Vec<(f32, f32)>,
        color: Rgba8,
        width: f32,
    },
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: Rgba8,
        width: f32,
    },
    Ellipse {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: Rgba8,
        width: f32,
    },
    Line {
        from: (f32, f32),
        to: (f32, f32),
        color: Rgba8,
        width: f32,
    },
    Arrow {
        from: (f32, f32),
        to: (f32, f32),
        color: Rgba8,
        width: f32,
    },
    Text {
        x: f32,
        y: f32,
        text: String,
        color: Rgba8,
        size: f32,
    },
    /// 马赛克：对原图局部降采样再放大，导出时才真正生效。
    Blur {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        block: u32,
    },
}

/// 可撤销的标注文档。原图始终不被修改。
#[derive(Debug, Clone)]
pub struct Document {
    pub image: RgbaImage,
    pub shapes: Vec<Shape>,
    /// 已被撤销、可重做的图元。
    pub undo: Vec<Shape>,
}

impl Document {
    pub fn new(image: RgbaImage) -> Self {
        Self {
            image,
            shapes: Vec::new(),
            undo: Vec::new(),
        }
    }

    pub fn push(&mut self, shape: Shape) {
        self.shapes.push(shape);
        self.undo.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(shape) = self.shapes.pop() else {
            return false;
        };
        self.undo.push(shape);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(shape) = self.undo.pop() else {
            return false;
        };
        self.shapes.push(shape);
        true
    }

    /// 把标注烘焙进一张新图，用于保存 / 复制。
    pub fn render(&self) -> RgbaImage {
        let mut out = self.image.clone();
        for shape in &self.shapes {
            match shape {
                Shape::Pen {
                    points,
                    color,
                    width,
                } => {
                    for pair in points.windows(2) {
                        draw_line(&mut out, pair[0], pair[1], *color, *width);
                    }
                }
                Shape::Rect {
                    x,
                    y,
                    w,
                    h,
                    color,
                    width,
                } => {
                    let (x2, y2) = (x + w, y + h);
                    draw_line(&mut out, (*x, *y), (x2, *y), *color, *width);
                    draw_line(&mut out, (x2, *y), (x2, y2), *color, *width);
                    draw_line(&mut out, (x2, y2), (*x, y2), *color, *width);
                    draw_line(&mut out, (*x, y2), (*x, *y), *color, *width);
                }
                Shape::Ellipse {
                    x,
                    y,
                    w,
                    h,
                    color,
                    width,
                } => {
                    let (rx, ry) = ((*w / 2.0).abs(), (*h / 2.0).abs());
                    let (cx, cy) = (*x + *w / 2.0, *y + *h / 2.0);
                    if rx < 1.0 || ry < 1.0 {
                        continue;
                    }
                    let steps = (std::f32::consts::TAU * rx.max(ry)).ceil() as i32;
                    let mut prev = (cx + rx, cy);
                    for i in 1..=steps {
                        let t = std::f32::consts::TAU * i as f32 / steps as f32;
                        let p = (cx + rx * t.cos(), cy + ry * t.sin());
                        draw_line(&mut out, prev, p, *color, *width);
                        prev = p;
                    }
                }
                Shape::Line {
                    from,
                    to,
                    color,
                    width,
                } => {
                    draw_line(&mut out, *from, *to, *color, *width);
                }
                Shape::Arrow {
                    from,
                    to,
                    color,
                    width,
                } => {
                    draw_line(&mut out, *from, *to, *color, *width);
                    let angle = (to.1 - from.1).atan2(to.0 - from.0);
                    let head = (12.0 + *width * 2.0).max(10.0);
                    for delta in [-0.42_f32, 0.42_f32] {
                        let a = angle + delta + std::f32::consts::PI;
                        let tip = (to.0 + a.cos() * head, to.1 + a.sin() * head);
                        draw_line(&mut out, *to, tip, *color, *width);
                    }
                }
                Shape::Text {
                    x,
                    y,
                    text,
                    color,
                    size,
                } => {
                    draw_text(&mut out, *x, *y, text, *color, *size);
                }
                Shape::Blur { x, y, w, h, block } => {
                    pixelate(&mut out, *x, *y, *w, *h, *block);
                }
            }
        }
        out
    }
}

fn set_pixel(img: &mut RgbaImage, x: i32, y: i32, color: Rgba8) {
    if x < 0 || y < 0 || x >= img.width() as i32 || y >= img.height() as i32 {
        return;
    }
    img.put_pixel(x as u32, y as u32, image::Rgba(color));
}

fn draw_line(img: &mut RgbaImage, from: (f32, f32), to: (f32, f32), color: Rgba8, width: f32) {
    let steps = (from.0 - to.0).hypot(from.1 - to.1).ceil() as i32 + 1;
    let r = (width / 2.0).max(0.5);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let cx = from.0 + (to.0 - from.0) * t;
        let cy = from.1 + (to.1 - from.1) * t;
        let x0 = (cx - r).floor() as i32;
        let x1 = (cx + r).ceil() as i32;
        let y0 = (cy - r).floor() as i32;
        let y1 = (cy + r).ceil() as i32;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                if dx * dx + dy * dy <= r * r {
                    set_pixel(img, x, y, color);
                }
            }
        }
    }
}

fn load_font() -> Option<Font<'static>> {
    let mut candidates = Vec::new();
    #[cfg(target_os = "windows")]
    {
        candidates.push(r"C:\Windows\Fonts\msyh.ttc".to_string());
        candidates.push(r"C:\Windows\Fonts\simhei.ttf".to_string());
    }
    #[cfg(target_os = "macos")]
    {
        candidates.push("/System/Library/Fonts/PingFang.ttc".to_string());
        candidates.push("/System/Library/Fonts/STHeiti Light.ttc".to_string());
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(out) = std::process::Command::new("fc-match")
            .args(["-f", "%{file}", ":lang=zh"])
            .output()
            && let Ok(path) = String::from_utf8(out.stdout)
            && !path.trim().is_empty()
        {
            candidates.push(path.trim().to_string());
        }
        candidates.push("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc".into());
        candidates.push("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf".into());
    }

    for path in candidates {
        if let Ok(bytes) = std::fs::read(&path)
            && let Some(font) = Font::try_from_vec(bytes)
        {
            return Some(font);
        }
    }
    None
}

fn draw_text(img: &mut RgbaImage, x: f32, y: f32, text: &str, color: Rgba8, size: f32) {
    let Some(font) = load_font() else {
        log::warn!("未找到可用字体，跳过文字标注渲染");
        return;
    };
    let color = image::Rgba(color);
    // 矢量轮廓 → 逐像素覆盖度混合，避免额外依赖光栅化 crate。
    let scale = Scale::uniform(size);
    let cursor = x;
    let baseline = y + size;
    for glyph in font.layout(text, scale, rusttype::point(cursor, baseline)) {
        if let Some(area) = glyph.pixel_bounding_box() {
            glyph.draw(|gx, gy, coverage| {
                let px = area.min.x + gx as i32;
                let py = area.min.y + gy as i32;
                if px < 0 || py < 0 || px >= img.width() as i32 || py >= img.height() as i32 {
                    return;
                }
                let a = (coverage * color.0[3] as f32 / 255.0).clamp(0.0, 1.0);
                if a <= 0.0 {
                    return;
                }
                let old = img.get_pixel(px as u32, py as u32).0;
                let blended = [
                    ((color.0[0] as f32 * a) + (old[0] as f32 * (1.0 - a))) as u8,
                    ((color.0[1] as f32 * a) + (old[1] as f32 * (1.0 - a))) as u8,
                    ((color.0[2] as f32 * a) + (old[2] as f32 * (1.0 - a))) as u8,
                    255,
                ];
                img.put_pixel(px as u32, py as u32, image::Rgba(blended));
            });
        }
        // `font.layout` 已按字形 advance 自动推进，无需手工累加 cursor。
    }
}

fn pixelate(img: &mut RgbaImage, x: f32, y: f32, w: f32, h: f32, block: u32) {
    let (img_w, img_h) = img.dimensions();
    let x0 = (x as u32).min(img_w - 1);
    let y0 = (y as u32).min(img_h - 1);
    let x1 = ((x + w) as u32).min(img_w);
    let y1 = ((y + h) as u32).min(img_h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let region = image::imageops::crop_imm(img, x0, y0, x1 - x0, y1 - y0).to_image();
    let bw = ((x1 - x0) / block.max(1)).max(1);
    let bh = ((y1 - y0) / block.max(1)).max(1);
    let small = imageops::resize(&region, bw, bh, imageops::FilterType::Nearest);
    let mosaic = imageops::resize(&small, x1 - x0, y1 - y0, imageops::FilterType::Nearest);
    imageops::overlay(img, &mosaic, x0 as i64, y0 as i64);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_redo_roundtrip() {
        let image = RgbaImage::new(10, 10);
        let mut doc = Document::new(image);
        doc.push(Shape::Rect {
            x: 1.0,
            y: 1.0,
            w: 2.0,
            h: 2.0,
            color: [255, 0, 0, 255],
            width: 1.0,
        });
        assert!(doc.undo());
        assert!(!doc.undo.is_empty());
        assert!(doc.redo());
        assert_eq!(doc.shapes.len(), 1);
    }
}
