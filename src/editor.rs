use std::{cell::RefCell, rc::Rc};

use windui::{
    core::{EventCtx, Widget},
    event::{Event, Key, MouseButton, PointerKind},
    geometry::{Color, Rect, Size},
    prelude::{Sender, *},
    render::{Canvas, Image, Paint},
    spec::Align,
    style::{Role, Shadow},
    text::TextStyle,
};

use crate::{
    AppMsg,
    document::{Document, Rgba8, Shape},
};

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

    pub fn label(self) -> &'static str {
        match self {
            Tool::Pen => "画笔",
            Tool::Rect => "矩形",
            Tool::Ellipse => "椭圆",
            Tool::Line => "直线",
            Tool::Arrow => "箭头",
            Tool::Text => "文字",
            Tool::Blur => "马赛克",
        }
    }
}

/// 画笔/形状线宽档位。
const WIDTHS: [f32; 3] = [2.0, 4.0, 8.0];

/// PixPin 风格预设色板。
const PALETTE: [Color; 8] = [
    Color::rgb(230, 55, 55),   // 红
    Color::rgb(245, 140, 40),  // 橙
    Color::rgb(245, 205, 55),  // 黄
    Color::rgb(60, 190, 110),  // 绿
    Color::rgb(55, 145, 240),  // 蓝
    Color::rgb(145, 95, 230),  // 紫
    Color::rgb(30, 30, 34),    // 黑
    Color::rgb(250, 250, 252), // 白
];

fn color_to_rgba8(c: Color) -> Rgba8 {
    [c.r, c.g, c.b, c.a]
}

/// 把画布上的点限制在原图内。PixPin 的标注不会溢出截图边界，
/// 指针拖到图片外时只沿边缘继续画。
fn clamp_to_image(p: (f32, f32), w: u32, h: u32) -> (f32, f32) {
    (p.0.clamp(0.0, w as f32), p.1.clamp(0.0, h as f32))
}

struct EditorCanvas {
    doc: Rc<RefCell<Document>>,
    tool: Rc<RefCell<Tool>>,
    color: Signal<Color>,
    width: Rc<RefCell<f32>>,
    text: Signal<String>,
    image: Image,
    bounds: Rc<RefCell<Rect>>,
    dragging: Rc<RefCell<bool>>,
    points: Rc<RefCell<Vec<(f32, f32)>>>,
    current: Rc<RefCell<(f32, f32)>>,
}

impl EditorCanvas {
    fn image_rect(&self, bounds: Rect) -> Rect {
        let (iw, ih) = {
            let doc = self.doc.borrow();
            (doc.image.width() as f32, doc.image.height() as f32)
        };
        let scale = (bounds.w as f32 / iw).min(bounds.h as f32 / ih);
        let w = (iw * scale).round() as i32;
        let h = (ih * scale).round() as i32;
        Rect::new(
            bounds.x + (bounds.w - w) / 2,
            bounds.y + (bounds.h - h) / 2,
            w,
            h,
        )
    }

    fn to_image(&self, bounds: Rect, p: (f32, f32)) -> (f32, f32) {
        let r = self.image_rect(bounds);
        let doc = self.doc.borrow();
        let (iw, ih) = (doc.image.width(), doc.image.height());
        clamp_to_image(
            (
                (p.0 - r.x as f32) * iw as f32 / r.w.max(1) as f32,
                (p.1 - r.y as f32) * ih as f32 / r.h.max(1) as f32,
            ),
            iw,
            ih,
        )
    }

    fn to_canvas(&self, bounds: Rect, p: (f32, f32)) -> (f32, f32) {
        let r = self.image_rect(bounds);
        let doc = self.doc.borrow();
        (
            r.x as f32 + p.0 * r.w as f32 / doc.image.width() as f32,
            r.y as f32 + p.1 * r.h as f32 / doc.image.height() as f32,
        )
    }

    fn paint_shape(&self, canvas: &mut dyn Canvas, bounds: Rect, shape: &Shape) {
        let (c, width) = match shape {
            Shape::Pen { color, width, .. }
            | Shape::Rect { color, width, .. }
            | Shape::Ellipse { color, width, .. }
            | Shape::Line { color, width, .. }
            | Shape::Arrow { color, width, .. } => {
                (Color::rgba(color[0], color[1], color[2], color[3]), *width)
            }
            Shape::Text { color, .. } => (Color::rgba(color[0], color[1], color[2], color[3]), 1.0),
            Shape::Blur { .. } => (Color::rgba(90, 90, 90, 180), 1.0),
        };
        let paint = Paint::fill(c);
        match shape {
            Shape::Pen { points, .. } => {
                for pair in points.windows(2) {
                    let a = self.to_canvas(bounds, pair[0]);
                    let b = self.to_canvas(bounds, pair[1]);
                    canvas.draw_line(a.0, a.1, b.0, b.1, width, &paint);
                }
            }
            Shape::Rect { x, y, w, h, .. } => {
                let a = self.to_canvas(bounds, (*x, *y));
                let b = self.to_canvas(bounds, (x + w, y + h));
                canvas.stroke_round_rect(a.0, a.1, b.0 - a.0, b.1 - a.1, 0.0, width, &paint);
            }
            Shape::Ellipse { x, y, w, h, .. } => {
                let a = self.to_canvas(bounds, (*x, *y));
                let b = self.to_canvas(bounds, (x + w, y + h));
                // Canvas 没有原生椭圆描边，用折线近似（96 段，视觉上足够平滑）。
                let rx = (b.0 - a.0).abs() / 2.0;
                let ry = (b.1 - a.1).abs() / 2.0;
                let (cx, cy) = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
                let steps = 96;
                let mut prev = (cx + rx, cy);
                for i in 1..=steps {
                    let t = std::f32::consts::TAU * i as f32 / steps as f32;
                    let p = (cx + rx * t.cos(), cy + ry * t.sin());
                    canvas.draw_line(prev.0, prev.1, p.0, p.1, width, &paint);
                    prev = p;
                }
            }
            Shape::Line { from, to, .. } => {
                let a = self.to_canvas(bounds, *from);
                let b = self.to_canvas(bounds, *to);
                canvas.draw_line(a.0, a.1, b.0, b.1, width, &paint);
            }
            Shape::Arrow { from, to, .. } => {
                let a = self.to_canvas(bounds, *from);
                let b = self.to_canvas(bounds, *to);
                canvas.draw_line(a.0, a.1, b.0, b.1, width, &paint);
                let angle = (b.1 - a.1).atan2(b.0 - a.0);
                let head = 12.0;
                for d in [-0.42_f32, 0.42_f32] {
                    let t = angle + d + std::f32::consts::PI;
                    canvas.draw_line(
                        b.0,
                        b.1,
                        b.0 + t.cos() * head,
                        b.1 + t.sin() * head,
                        width,
                        &paint,
                    );
                }
            }
            Shape::Text {
                x, y, text, size, ..
            } => {
                let p = self.to_canvas(bounds, (*x, *y));
                let img = self.image_rect(bounds);
                // 文字文本框也要裁在原图矩形内，否则贴着右边操作时视觉上会溢出。
                let max_w = (img.x + img.w) as f32 - p.0;
                let top = p.1 - *size;
                let max_h = (img.y + img.h) as f32 - top;
                let rect = Rect::new(
                    p.0 as i32,
                    top as i32,
                    600.0f32.min(max_w).max(1.0) as i32,
                    (*size * 1.6).min(max_h).max(1.0) as i32,
                );
                canvas.draw_text(text, rect, c, Align::Start, &TextStyle::new(*size));
            }
            Shape::Blur { x, y, w, h, .. } => {
                let a = self.to_canvas(bounds, (*x, *y));
                let b = self.to_canvas(bounds, (x + w, y + h));
                canvas.fill_rect(a.0, a.1, b.0 - a.0, b.1 - a.1, &paint);
            }
        }
    }

    fn draft_shape(&self) -> Option<Shape> {
        let tool = *self.tool.borrow();
        let points = self.points.borrow().clone();
        let cur = *self.current.borrow();
        let color = color_to_rgba8(self.color.get());
        let width = *self.width.borrow();
        let first = *points.first()?;
        match tool {
            Tool::Pen => Some(Shape::Pen {
                points,
                color,
                width,
            }),
            Tool::Rect => {
                let x = first.0.min(cur.0);
                let y = first.1.min(cur.1);
                Some(Shape::Rect {
                    x,
                    y,
                    w: (cur.0 - first.0).abs(),
                    h: (cur.1 - first.1).abs(),
                    color,
                    width,
                })
            }
            Tool::Ellipse => {
                let x = first.0.min(cur.0);
                let y = first.1.min(cur.1);
                Some(Shape::Ellipse {
                    x,
                    y,
                    w: (cur.0 - first.0).abs(),
                    h: (cur.1 - first.1).abs(),
                    color,
                    width,
                })
            }
            Tool::Line => Some(Shape::Line {
                from: first,
                to: cur,
                color,
                width,
            }),
            Tool::Arrow => Some(Shape::Arrow {
                from: first,
                to: cur,
                color,
                width,
            }),
            Tool::Text => Some(Shape::Text {
                x: first.0,
                y: first.1,
                text: self.text.get(),
                color,
                size: 22.0,
            }),
            Tool::Blur => {
                let x = first.0.min(cur.0);
                let y = first.1.min(cur.1);
                Some(Shape::Blur {
                    x,
                    y,
                    w: (cur.0 - first.0).abs(),
                    h: (cur.1 - first.1).abs(),
                    block: 12,
                })
            }
        }
    }
}

impl Widget for EditorCanvas {
    fn measure(
        &self,
        _avail: Size,
        _style: &windui::style::Style,
        _text: &mut dyn windui::text::TextEngine,
    ) -> Size {
        Size::ZERO
    }

    fn paint(
        &self,
        bounds: Rect,
        _content: Rect,
        _focused: bool,
        _enabled: bool,
        canvas: &mut dyn Canvas,
        _style: &windui::style::Style,
    ) {
        *self.bounds.borrow_mut() = bounds;
        let r = self.image_rect(bounds);
        canvas.draw_image(&self.image, r, Fit::Contain, 0.0, 1.0);
        for shape in self.doc.borrow().shapes.iter() {
            self.paint_shape(canvas, bounds, shape);
        }
        if *self.dragging.borrow()
            && let Some(draft) = self.draft_shape()
        {
            self.paint_shape(canvas, bounds, &draft);
        }
    }

    fn on_event(&mut self, ctx: &mut EventCtx, ev: &Event) -> bool {
        let Event::Pointer(p) = ev else {
            return false;
        };
        let bounds = *self.bounds.borrow();
        let pos = (p.pos.x as f32, p.pos.y as f32);
        match p.kind {
            PointerKind::Down if p.button == MouseButton::Left => {
                let pt = self.to_image(bounds, pos);
                self.points.borrow_mut().clear();
                self.points.borrow_mut().push(pt);
                *self.current.borrow_mut() = pt;
                *self.dragging.borrow_mut() = true;
                ctx.capture();
                ctx.mark_dirty_all();
                true
            }
            PointerKind::Move if *self.dragging.borrow() => {
                let pt = self.to_image(bounds, pos);
                let last = *self.current.borrow();
                if (pt.0 - last.0).hypot(pt.1 - last.1) > 2.0 {
                    self.points.borrow_mut().push(pt);
                }
                *self.current.borrow_mut() = pt;
                ctx.mark_dirty_all();
                true
            }
            PointerKind::Up if p.button == MouseButton::Left && *self.dragging.borrow() => {
                *self.dragging.borrow_mut() = false;
                ctx.release_capture();
                if let Some(shape) = self.draft_shape() {
                    self.doc.borrow_mut().push(shape);
                }
                ctx.mark_dirty_all();
                true
            }
            _ => false,
        }
    }
}

/// 构造标注窗口请求（PixPin 风格浮动工具栏）。
pub fn editor_window(
    doc: Document,
    text: Signal<String>,
    status: Signal<String>,
    tx: Sender<AppMsg>,
    placement: Option<(i32, i32)>,
) -> crate::error::Result<WindowRequest> {
    let width = doc.image.width().clamp(720, 1500) as i32;
    let height = doc.image.height().clamp(520, 940) as i32 + 130;
    let image = Image::from_rgba(doc.image.width(), doc.image.height(), doc.image.as_raw())?;

    let doc = Rc::new(RefCell::new(doc));
    let tool_idx = signal(0usize);
    let tool = Rc::new(RefCell::new(Tool::Pen));
    let color = signal(PALETTE[4]);
    let width_idx = signal(1usize);
    let pen_width = Rc::new(RefCell::new(WIDTHS[1]));
    let bounds = Rc::new(RefCell::new(Rect::new(0, 0, 0, 0)));
    let dragging = Rc::new(RefCell::new(false));
    let points = Rc::new(RefCell::new(Vec::new()));
    let current = Rc::new(RefCell::new((0.0_f32, 0.0_f32)));

    // 供窗口级快捷键使用（Ctrl+Z/Y/S）：与工具栏按钮共享同一份文档。
    let shortcut_doc = doc.clone();
    let shortcut_status = status;
    let shortcut_tx = tx.clone();

    let mut window = Window::new("kapt — 标注", width, height)
        // PixPin 风格：没有系统标题栏，用顶部的自绘拖动条代替。
        .frameless(true)
        .resizable(true)
        .min_size(420, 340);
    if let Some((x, y)) = placement {
        window = window.position(x, y);
    }

    Ok(window
        .on_shortcut(move |ctx, ev| {
            if !ev.pressed || !ev.ctrl {
                return false;
            }
            match ev.key {
                Key::Char('Z') | Key::Char('z') => {
                    if ev.shift {
                        if shortcut_doc.borrow_mut().redo() {
                            shortcut_status.set("已重做".into());
                        }
                    } else if shortcut_doc.borrow_mut().undo() {
                        shortcut_status.set("已撤销".into());
                    }
                    true
                }
                Key::Char('Y') | Key::Char('y') => {
                    if shortcut_doc.borrow_mut().redo() {
                        shortcut_status.set("已重做".into());
                    }
                    true
                }
                Key::Char('S') | Key::Char('s') => {
                    let _ = shortcut_tx.send(AppMsg::EditorDone(true));
                    ctx.request_close();
                    true
                }
                _ => false,
            }
        })
        .content(move || {
            let d = doc.clone();
            let t = tool.clone();
            let ti = tool_idx;
            let col = color;
            let wi = width_idx;
            let pw = pen_width.clone();
            let s = status;

            // 工具图标按钮：选中态用强调色底高亮（bg_when 读 tool_idx 信号）。
            let tool_button = |glyph: &'static str, idx: usize, tip: &'static str| {
                let t = t.clone();
                Element::icon_button(glyph)
                    .tooltip(tip)
                    .bg_when(move || {
                        let a = windui::theme::current().palette.accent;
                        if ti.get() == idx {
                            Color::rgba(a.r, a.g, a.b, 70)
                        } else {
                            Color::TRANSPARENT
                        }
                    })
                    .on_click(move |ctx| {
                        *t.borrow_mut() = Tool::ALL[idx];
                        ti.set(idx);
                        s.set(format!("当前工具：{}", Tool::ALL[idx].label()));
                        ctx.mark_dirty_all();
                    })
            };

            // 预设色板小方块：点击即设为当前颜色。
            let swatch_button = |c: Color| {
                Element::button("  ")
                    .tooltip(format!("颜色 #{:02X}{:02X}{:02X}", c.r, c.g, c.b))
                    .bg(c)
                    .height(20)
                    .width(20)
                    .on_click(move |ctx| {
                        col.set(c);
                        ctx.mark_dirty_all();
                    })
            };

            Element::col()
                .fill()
                .spacing(0)
                // 无系统标题栏，用自绘拖动条移动窗口。
                .child(
                    Element::row()
                        .height(36)
                        .padding_xy(12, 0)
                        .spacing(6)
                        .window_drag()
                        .bg_role(Role::SurfaceAlt)
                        .child(Element::label("kapt — 标注").fg_role(Role::TextMuted))
                        .child(Element::flex_spacer())
                        .child(Element::icon_button("✕").tooltip("关闭").on_click(|ctx| {
                            ctx.request_close();
                        })),
                )
                // 画布在上：标注被严格限制在原图范围内。
                .child(Element::col().fill().weight(1.0).padding(12).child(
                    Element::leaf().fill().weight(1.0).widget(EditorCanvas {
                        doc: d.clone(),
                        tool: t.clone(),
                        color: col,
                        width: pw.clone(),
                        text,
                        image: image.clone(),
                        bounds: bounds.clone(),
                        dragging: dragging.clone(),
                        points: points.clone(),
                        current: current.clone(),
                    }),
                ))
                // 工具栏在图片下方：Surface 底 + 圆角 + 轻投影。
                .child(
                    Element::col()
                        .spacing(8)
                        .padding(12)
                        .child(
                            Element::row()
                                .spacing(4)
                                .padding_xy(10, 8)
                                .bg_role(Role::SurfaceAlt)
                                .corner(12.0)
                                .shadow(Shadow::new(0.0, 2.0, 10.0, Color::rgba(0, 0, 0, 60)))
                                .child(tool_button("✎", 0, "画笔  ✎"))
                                .child(tool_button("▭", 1, "矩形  ▭"))
                                .child(tool_button("◯", 2, "椭圆  ◯"))
                                .child(tool_button("╱", 3, "直线  ╱"))
                                .child(tool_button("↗", 4, "箭头  ↗"))
                                .child(tool_button("T", 5, "文字  T"))
                                .child(tool_button("▦", 6, "马赛克  ▦"))
                                .child(Element::divider().margin_xy(6, 2))
                                // 颜色色块（可展开完整取色面板）。
                                .child(Element::color_picker_opts(
                                    col,
                                    ColorPickerOpts::default()
                                        .alpha(false)
                                        .hex(false)
                                        .trigger_text(false),
                                ))
                                .child(Element::divider().margin_xy(6, 2))
                                .child(swatch_button(PALETTE[0]))
                                .child(swatch_button(PALETTE[1]))
                                .child(swatch_button(PALETTE[2]))
                                .child(swatch_button(PALETTE[3]))
                                .child(swatch_button(PALETTE[4]))
                                .child(swatch_button(PALETTE[5]))
                                .child(swatch_button(PALETTE[6]))
                                .child(swatch_button(PALETTE[7]))
                                .child(Element::divider().margin_xy(6, 2))
                                // 线宽选择。
                                .child(
                                    Element::segmented(vec!["细", "中", "粗"], wi)
                                        .on_segment_change({
                                            let pw = pw.clone();
                                            move |_ctx, idx| {
                                                *pw.borrow_mut() =
                                                    WIDTHS[idx.min(WIDTHS.len() - 1)];
                                            }
                                        }),
                                )
                                .child(Element::divider().margin_xy(6, 2))
                                .child(Element::icon_button("↶").tooltip("撤销  Ctrl+Z").on_click(
                                    {
                                        let d = d.clone();
                                        move |ctx| {
                                            if d.borrow_mut().undo() {
                                                s.set("已撤销".to_string());
                                                ctx.mark_dirty_all();
                                            }
                                        }
                                    },
                                ))
                                .child(Element::icon_button("↷").tooltip("重做  Ctrl+Y").on_click(
                                    {
                                        let d = d.clone();
                                        move |ctx| {
                                            if d.borrow_mut().redo() {
                                                s.set("已重做".to_string());
                                                ctx.mark_dirty_all();
                                            }
                                        }
                                    },
                                )),
                        )
                        // 第二行：文字输入 + 操作按钮。
                        .child(
                            Element::row()
                                .spacing(8)
                                .child(Element::label("文字：").fg_role(Role::TextMuted))
                                .child(
                                    Element::text_input(text, "输入文字标注后点击画布放置")
                                        .width(300),
                                )
                                .child(Element::label_signal(status).fg_role(Role::TextMuted))
                                .child(Element::flex_spacer())
                                .child(Element::button("取消").outline().on_click({
                                    let tx_cancel = tx.clone();
                                    move |ctx| {
                                        let _ = tx_cancel.send(AppMsg::EditorDone(false));
                                        ctx.request_close();
                                    }
                                }))
                                .child(Element::button("保存并复制").on_click({
                                    let tx_done = tx.clone();
                                    move |ctx| {
                                        let _ = tx_done.send(AppMsg::EditorDone(true));
                                        ctx.request_close();
                                    }
                                })),
                        )
                        .child(Element::button("钉在桌面").on_click({
                            let d = d.clone();
                            let tx_pin = tx.clone();
                            move |ctx| {
                                let img = d.borrow().render();
                                let _ = tx_pin.send(AppMsg::PinImage(img, placement));
                                ctx.request_close();
                            }
                        })),
                )
        }))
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
