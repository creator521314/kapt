use image::RgbaImage;
use windui::{
    core::{EventCtx, Widget},
    event::{Event, Key, MouseButton, PointerKind},
    geometry::{Color, Rect, Size},
    prelude::{Sender, *},
    render::{Canvas, Image, Paint},
    spec::Align,
    text::TextStyle,
};
use xcap::Window as XWindow;

use crate::{
    AppMsg,
    annotation::{PALETTE, Tool, WIDTH_LABELS, WIDTHS, clamp_to_image, color_to_rgba8},
    capture::DesktopShot,
    document::{Document, Shape},
    error::Result,
};

/// 给脏矩形扩边，覆盖选区边框与尺寸提示的绘制宽度。
const DIRTY_PAD: i32 = 8;

/// 笔画类脏区在几何外接矩形之外再加的余量：线宽（最大 8）+ 箭头头（12）+ 圆角 AA。
const STROKE_PAD: i32 = 24;

/// 覆盖层的两个阶段：框选中 / 已有选区可批注。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Selecting,
    Editing,
}

/// 当前指针拖拽的语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragMode {
    None,
    NewSelection,
    MoveSelection,
    Draw,
}

/// 工具栏按钮。用索引表示颜色，避免依赖 `Color` 的可比较性。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Tool(usize),
    Color(usize),
    Width(usize),
    Undo,
    Redo,
    Save,
    Cancel,
    Pin,
}

struct ToolbarButton {
    rect: Rect,
    action: Action,
}

struct ToolbarLayout {
    rect: Rect,
    buttons: Vec<ToolbarButton>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Selection {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Selection {
    pub fn normalized(&self) -> Self {
        Self {
            x: self.x.min(self.x + self.w),
            y: self.y.min(self.y + self.h),
            w: self.w.abs(),
            h: self.h.abs(),
        }
    }

    /// 由按下锚点与当前指针位置构造选区。锚点在整次拖拽中保持不变——
    /// 若在 Move 里重置锚点，w/h 会恒为 0（框线消失、松手误判为全屏）。
    fn from_drag(anchor: (f32, f32), pos: (f32, f32)) -> Self {
        Self {
            x: anchor.0,
            y: anchor.1,
            w: pos.0 - anchor.0,
            h: pos.1 - anchor.1,
        }
        .normalized()
    }

    fn contains(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 < self.x + self.w && p.1 >= self.y && p.1 < self.y + self.h
    }

    fn as_rect(&self) -> Rect {
        Rect::new(self.x as i32, self.y as i32, self.w as i32, self.h as i32)
    }

    fn from_rect(r: Rect) -> Self {
        Self {
            x: r.x as f32,
            y: r.y as f32,
            w: r.w as f32,
            h: r.h as f32,
        }
    }
}

fn rect_contains(r: Rect, p: (f32, f32)) -> bool {
    p.0 >= r.x as f32 && p.0 < (r.x + r.w) as f32 && p.1 >= r.y as f32 && p.1 < (r.y + r.h) as f32
}

/// 两点的外接矩形（容忍反向拖动，最小 1×1 保证不会传空矩形）。
fn bbox_of(a: (f32, f32), b: (f32, f32)) -> Rect {
    let x = a.0.min(b.0).floor() as i32;
    let y = a.1.min(b.1).floor() as i32;
    let r = a.0.max(b.0).ceil() as i32;
    let bot = a.1.max(b.1).ceil() as i32;
    Rect::new(x, y, (r - x).max(1), (bot - y).max(1))
}

/// 计算覆盖两次选区（含其遮罩条带）的最小脏矩形。
fn union_dirty(a: Rect, b: Rect, bounds: Rect) -> Rect {
    if a.w <= 0 || a.h <= 0 {
        return b;
    }
    let x = a.x.min(b.x) - DIRTY_PAD;
    let y = a.y.min(b.y) - DIRTY_PAD;
    let r = (a.x + a.w).max(b.x + b.w) + DIRTY_PAD;
    let bot = (a.y + a.h).max(b.y + b.h) + DIRTY_PAD;
    let x = x.max(bounds.x);
    let y = y.max(bounds.y);
    let r = r.min(bounds.x + bounds.w);
    let bot = bot.min(bounds.y + bounds.h);
    Rect::new(x, y, (r - x).max(0), (bot - y).max(0))
}

impl ToolbarLayout {
    /// 工具栏跟随选区，贴在选区下方；下方空间不足时翻到上方。
    /// 条底宽度按内容实测——写死会随按钮增删溢出，尾部按钮悬在条外。
    fn new(sel: Selection, bounds: Rect) -> Self {
        const PAD: i32 = 8;
        const SEP: i32 = 6;
        const BTN: i32 = 28;
        const BAR_H: i32 = 44;

        // 先在局部坐标里排一遍按钮，量出内容宽度再定外框。
        let mut buttons: Vec<ToolbarButton> = Vec::with_capacity(21);
        let mut x = PAD;
        let y = (BAR_H - BTN) / 2;

        fn place(buttons: &mut Vec<ToolbarButton>, x: &mut i32, y: i32, w: i32, action: Action) {
            buttons.push(ToolbarButton {
                rect: Rect::new(*x, y, w, 28),
                action,
            });
            *x += w + 2;
        }

        for i in 0..Tool::ALL.len() {
            place(&mut buttons, &mut x, y, BTN, Action::Tool(i));
        }
        x += SEP - 2;
        for i in 0..PALETTE.len() {
            place(&mut buttons, &mut x, y, 18, Action::Color(i));
        }
        x += SEP - 2;
        for i in 0..WIDTHS.len() {
            place(&mut buttons, &mut x, y, 24, Action::Width(i));
        }
        x += SEP - 2;
        place(&mut buttons, &mut x, y, BTN, Action::Undo);
        place(&mut buttons, &mut x, y, BTN, Action::Redo);
        x += SEP - 2;
        place(&mut buttons, &mut x, y, 60, Action::Save);
        place(&mut buttons, &mut x, y, 48, Action::Cancel);
        place(&mut buttons, &mut x, y, 56, Action::Pin);

        // 最后一个 place 多加了一个 2 的间隔，收掉。
        let bar_w = x - 2 + PAD;

        let mut bx = sel.x + (sel.w - bar_w as f32) / 2.0;
        bx = bx.clamp(
            bounds.x as f32 + 4.0,
            (bounds.x + bounds.w - bar_w - 4).max(bounds.x + 4) as f32,
        );
        let mut by = sel.y + sel.h + 8.0;
        if by + BAR_H as f32 > (bounds.y + bounds.h) as f32 {
            by = sel.y - BAR_H as f32 - 8.0;
        }
        by = by.max(bounds.y as f32 + 4.0);

        let rect = Rect::new(bx as i32, by as i32, bar_w, BAR_H);
        for b in &mut buttons {
            b.rect.x += rect.x;
            b.rect.y += rect.y;
        }
        Self { rect, buttons }
    }

    fn hit(&self, p: (f32, f32)) -> Option<Action> {
        self.buttons
            .iter()
            .find(|b| rect_contains(b.rect, p))
            .map(|b| b.action)
    }

    fn hover_index(&self, p: (f32, f32)) -> Option<usize> {
        self.buttons.iter().position(|b| rect_contains(b.rect, p))
    }
}

/// 覆盖层窗口内容：框选、移动选区、原地位图批注、工具栏一体化。
struct OverlayWidget {
    shot: DesktopShot,
    image: Image,
    mask: Color,
    show_tip: bool,

    phase: Phase,
    selection: Selection,
    doc: Option<Document>,
    /// 点了工具/颜色/线宽后可以开始画第一笔；此前选区内拖动是移动选区。
    armed: bool,
    tool: usize,
    color_idx: usize,
    width_idx: usize,
    text: String,

    drag_mode: DragMode,
    anchor: (f32, f32),
    current: (f32, f32),
    move_origin: Selection,
    /// 按下时记下的窗口点选目标（拖拽后 hover 会被清空）。
    pick_idx: Option<usize>,
    points: Vec<(f32, f32)>,

    hover: Option<usize>,
    hover_btn: Option<usize>,
    window_rects: Vec<Option<Rect>>,
    bounds: Rect,
    tx: Sender<AppMsg>,
}

impl OverlayWidget {
    fn doc_size(&self) -> (u32, u32) {
        self.doc
            .as_ref()
            .map(|d| (d.image.width(), d.image.height()))
            .unwrap_or((1, 1))
    }

    /// 原图像素坐标 → 屏幕逻辑坐标。
    fn to_canvas(&self, p: (f32, f32)) -> (f32, f32) {
        let sel = self.selection;
        let (iw, ih) = self.doc_size();
        (
            sel.x + p.0 * sel.w / iw.max(1) as f32,
            sel.y + p.1 * sel.h / ih.max(1) as f32,
        )
    }

    /// 屏幕逻辑坐标 → 原图像素坐标，并钳制在原图内。
    fn to_image(&self, p: (f32, f32)) -> (f32, f32) {
        let sel = self.selection;
        let (iw, ih) = self.doc_size();
        clamp_to_image(
            (
                (p.0 - sel.x) * iw as f32 / sel.w.max(1.0),
                (p.1 - sel.y) * ih as f32 / sel.h.max(1.0),
            ),
            iw,
            ih,
        )
    }

    fn paint_shape(&self, canvas: &mut dyn Canvas, shape: &Shape) {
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
                    let a = self.to_canvas(pair[0]);
                    let b = self.to_canvas(pair[1]);
                    canvas.draw_line(a.0, a.1, b.0, b.1, width, &paint);
                }
            }
            Shape::Rect { x, y, w, h, .. } => {
                let a = self.to_canvas((*x, *y));
                let b = self.to_canvas((x + w, y + h));
                canvas.stroke_round_rect(a.0, a.1, b.0 - a.0, b.1 - a.1, 0.0, width, &paint);
            }
            Shape::Ellipse { x, y, w, h, .. } => {
                let a = self.to_canvas((*x, *y));
                let b = self.to_canvas((x + w, y + h));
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
                let a = self.to_canvas(*from);
                let b = self.to_canvas(*to);
                canvas.draw_line(a.0, a.1, b.0, b.1, width, &paint);
            }
            Shape::Arrow { from, to, .. } => {
                let a = self.to_canvas(*from);
                let b = self.to_canvas(*to);
                canvas.draw_line(a.0, a.1, b.0, b.1, width, &paint);
                let angle = (b.1 - a.1).atan2(b.0 - a.0);
                for d in [-0.42_f32, 0.42_f32] {
                    let t = angle + d + std::f32::consts::PI;
                    canvas.draw_line(
                        b.0,
                        b.1,
                        b.0 + t.cos() * 12.0,
                        b.1 + t.sin() * 12.0,
                        width,
                        &paint,
                    );
                }
            }
            Shape::Text {
                x, y, text, size, ..
            } => {
                let p = self.to_canvas((*x, *y));
                let sel = self.selection;
                let max_w = (sel.x + sel.w) - p.0;
                let top = p.1 - *size;
                let max_h = (sel.y + sel.h) - top;
                let rect = Rect::new(
                    p.0 as i32,
                    top as i32,
                    600.0f32.min(max_w).max(1.0) as i32,
                    (*size * 1.6).min(max_h).max(1.0) as i32,
                );
                canvas.draw_text(text, rect, c, Align::Start, &TextStyle::new(*size));
            }
            Shape::Blur { x, y, w, h, .. } => {
                let a = self.to_canvas((*x, *y));
                let b = self.to_canvas((x + w, y + h));
                canvas.fill_rect(a.0, a.1, b.0 - a.0, b.1 - a.1, &paint);
            }
        }
    }

    fn draft_shape(&self) -> Option<Shape> {
        let first = *self.points.first()?;
        let cur = self.current;
        let color = color_to_rgba8(PALETTE[self.color_idx]);
        let width = WIDTHS[self.width_idx];
        match Tool::ALL[self.tool] {
            Tool::Pen => Some(Shape::Pen {
                points: self.points.clone(),
                color,
                width,
            }),
            Tool::Rect => Some(Shape::Rect {
                x: first.0.min(cur.0),
                y: first.1.min(cur.1),
                w: (cur.0 - first.0).abs(),
                h: (cur.1 - first.1).abs(),
                color,
                width,
            }),
            Tool::Ellipse => Some(Shape::Ellipse {
                x: first.0.min(cur.0),
                y: first.1.min(cur.1),
                w: (cur.0 - first.0).abs(),
                h: (cur.1 - first.1).abs(),
                color,
                width,
            }),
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
                text: self.text.clone(),
                color,
                size: 22.0,
            }),
            Tool::Blur => Some(Shape::Blur {
                x: first.0.min(cur.0),
                y: first.1.min(cur.1),
                w: (cur.0 - first.0).abs(),
                h: (cur.1 - first.1).abs(),
                block: 12,
            }),
        }
    }

    /// 绘制拖拽的逐帧失效：只让**新增的笔画像素**进脏区，选区边框、
    /// 遮罩与工具栏静止不动，避免在大选区里画一笔就重绘整个选区。
    fn drag_draw(&mut self, pos: (f32, f32), ctx: &mut EventCtx, bounds: Rect) {
        match Tool::ALL[self.tool] {
            Tool::Text => {
                // 文字固定画在落笔点，拖动不产生任何视觉变化。
                self.current = self.to_image(pos);
            }
            Tool::Pen => {
                let pt = self.to_image(pos);
                let last = self.points.last().copied().unwrap_or(pt);
                if (pt.0 - last.0).hypot(pt.1 - last.1) > 1.5 {
                    self.points.push(pt);
                    self.current = pt;
                    // 只画了 last→pt 这一段，之前的段已在持久缓冲里。
                    let seg = bbox_of(self.to_canvas(last), self.to_canvas(pt));
                    self.mark_stroke(ctx, seg, bounds);
                }
            }
            _ => {
                // 矩形 / 椭圆 / 直线 / 箭头 / 马赛克的草稿从落笔点延伸到当前点：
                // 前后两个外接矩形的并集覆盖「擦旧 + 画新」。
                let anchor = self.points.first().copied().unwrap_or(self.current);
                let a = self.to_canvas(anchor);
                let before = bbox_of(a, self.to_canvas(self.current));
                let pt = self.to_image(pos);
                self.current = pt;
                let after = bbox_of(a, self.to_canvas(pt));
                let span = union_dirty(before, after, bounds);
                self.mark_stroke(ctx, span, bounds);
            }
        }
    }

    fn paint_mask(&self, canvas: &mut dyn Canvas, bounds: Rect, hole: Option<Selection>) {
        let paint = Paint::fill(self.mask);
        let (bx, by, bw, bh) = (
            bounds.x as f32,
            bounds.y as f32,
            bounds.w as f32,
            bounds.h as f32,
        );
        let Some(sel) = hole else {
            canvas.fill_rect(bx, by, bw, bh, &paint);
            return;
        };
        let x = sel.x.clamp(bx, bx + bw);
        let y = sel.y.clamp(by, by + bh);
        let r = (sel.x + sel.w).clamp(bx, bx + bw);
        let b = (sel.y + sel.h).clamp(by, by + bh);
        canvas.fill_rect(bx, by, bw, y - by, &paint);
        canvas.fill_rect(bx, b, bw, by + bh - b, &paint);
        canvas.fill_rect(bx, y, x - bx, b - y, &paint);
        canvas.fill_rect(r, y, bx + bw - r, b - y, &paint);
    }

    fn paint_selection_border(&self, canvas: &mut dyn Canvas) {
        let sel = self.selection;
        canvas.stroke_round_rect(
            sel.x,
            sel.y,
            sel.w,
            sel.h,
            0.0,
            1.5,
            &Paint::fill(Color::rgba(64, 158, 255, 255)),
        );
    }

    fn paint_toolbar(&self, canvas: &mut dyn Canvas, bounds: Rect) {
        let layout = ToolbarLayout::new(self.selection, bounds);
        canvas.fill_round_rect(
            layout.rect.x as f32,
            layout.rect.y as f32,
            layout.rect.w as f32,
            layout.rect.h as f32,
            10.0,
            &Paint::fill(Color::rgba(26, 28, 36, 240)),
        );
        for (i, btn) in layout.buttons.iter().enumerate() {
            let selected = match btn.action {
                Action::Tool(idx) => idx == self.tool,
                Action::Color(idx) => idx == self.color_idx,
                Action::Width(idx) => idx == self.width_idx,
                _ => false,
            };
            if selected || self.hover_btn == Some(i) {
                let alpha = if selected { 70 } else { 34 };
                canvas.fill_round_rect(
                    btn.rect.x as f32,
                    btn.rect.y as f32,
                    btn.rect.w as f32,
                    btn.rect.h as f32,
                    6.0,
                    &Paint::fill(Color::rgba(90, 140, 220, alpha)),
                );
            }
            match btn.action {
                Action::Tool(idx) => {
                    canvas.draw_text(
                        Tool::ALL[idx].glyph(),
                        btn.rect,
                        Color::WHITE,
                        Align::Center,
                        &TextStyle::new(16.0),
                    );
                }
                Action::Color(idx) => {
                    let c = PALETTE[idx];
                    let swatch = Rect::new(btn.rect.x + 5, btn.rect.y + 6, 16, 16);
                    canvas.fill_round_rect(
                        swatch.x as f32,
                        swatch.y as f32,
                        swatch.w as f32,
                        swatch.h as f32,
                        3.0,
                        &Paint::fill(c),
                    );
                    if selected {
                        canvas.stroke_round_rect(
                            swatch.x as f32 - 1.0,
                            swatch.y as f32 - 1.0,
                            swatch.w as f32 + 2.0,
                            swatch.h as f32 + 2.0,
                            3.0,
                            1.0,
                            &Paint::fill(Color::WHITE),
                        );
                    }
                }
                Action::Width(idx) => {
                    canvas.draw_text(
                        WIDTH_LABELS[idx],
                        btn.rect,
                        Color::WHITE,
                        Align::Center,
                        &TextStyle::new(12.0),
                    );
                }
                Action::Undo => {
                    canvas.draw_text(
                        "↶",
                        btn.rect,
                        Color::WHITE,
                        Align::Center,
                        &TextStyle::new(16.0),
                    );
                }
                Action::Redo => {
                    canvas.draw_text(
                        "↷",
                        btn.rect,
                        Color::WHITE,
                        Align::Center,
                        &TextStyle::new(16.0),
                    );
                }
                Action::Save => {
                    canvas.draw_text(
                        "完成",
                        btn.rect,
                        Color::WHITE,
                        Align::Center,
                        &TextStyle::new(13.0),
                    );
                }
                Action::Cancel => {
                    canvas.draw_text(
                        "取消",
                        btn.rect,
                        Color::WHITE,
                        Align::Center,
                        &TextStyle::new(13.0),
                    );
                }
                Action::Pin => {
                    canvas.draw_text(
                        "贴图",
                        btn.rect,
                        Color::WHITE,
                        Align::Center,
                        &TextStyle::new(13.0),
                    );
                }
            }
        }
        if Tool::ALL[self.tool] == Tool::Text && !self.text.is_empty() {
            let bubble = Rect::new(layout.rect.x, layout.rect.y - 28, 320, 24);
            canvas.fill_round_rect(
                bubble.x as f32,
                bubble.y as f32,
                bubble.w as f32,
                bubble.h as f32,
                4.0,
                &Paint::fill(Color::rgba(24, 26, 32, 220)),
            );
            canvas.draw_text(
                &format!("文字: {}", self.text),
                bubble,
                Color::WHITE,
                Align::Start,
                &TextStyle::new(12.0),
            );
        }
    }

    fn window_under(&self, x: f32, y: f32) -> Option<usize> {
        for (idx, r) in self.window_rects.iter().enumerate() {
            let Some(r) = r else { continue };
            if rect_contains(*r, (x, y)) {
                return Some(idx);
            }
        }
        None
    }

    fn window_rect(&self, idx: usize) -> Option<Rect> {
        self.window_rects.get(idx).copied().flatten()
    }

    fn rendered(&self) -> Option<RgbaImage> {
        self.doc.as_ref().map(|d| d.render())
    }

    /// 失效一笔画的绘制范围：几何外接矩形 + 线宽/箭头余量，钳制在窗口内。
    fn mark_stroke(&self, ctx: &mut EventCtx, r: Rect, bounds: Rect) {
        let pad = STROKE_PAD + DIRTY_PAD;
        let x = (r.x - pad).max(bounds.x);
        let y = (r.y - pad).max(bounds.y);
        let right = (r.x + r.w + pad).min(bounds.x + bounds.w);
        let bottom = (r.y + r.h + pad).min(bounds.y + bounds.h);
        let rect = Rect::new(x, y, (right - x).max(0), (bottom - y).max(0));
        if rect.w > 0 && rect.h > 0 {
            ctx.mark_dirty_rect(rect);
        }
    }

    /// 选区 + 工具栏的当前视觉区域，用于移动 / 绘制时的局部失效。
    fn visual_dirty(&self, bounds: Rect) -> Rect {
        let sel = self.selection.as_rect();
        let bar = if self.phase == Phase::Editing {
            ToolbarLayout::new(self.selection, bounds).rect
        } else {
            Rect::new(0, 0, 0, 0)
        };
        union_dirty(sel, bar, bounds)
    }

    /// 当前工具栏矩形。
    fn toolbar_rect(&self) -> Rect {
        ToolbarLayout::new(self.selection, self.bounds).rect
    }

    /// 文字回显气泡（工具栏上方 30px）+ 工具栏一起失效。
    fn mark_text_bubble(&self, ctx: &mut EventCtx) {
        let t = ToolbarLayout::new(self.selection, ctx.bounds()).rect;
        let r = Rect::new(t.x, t.y - 30, t.w.max(320), t.h + 30);
        if r.w > 0 && r.h > 0 {
            ctx.mark_dirty_rect(r);
        }
    }

    fn enter_editing(&mut self, sel: Selection, ctx: &mut EventCtx) {
        let sel = sel.normalized();
        match self.shot.crop_logical(sel.x, sel.y, sel.w, sel.h) {
            Ok(img) => {
                self.selection = sel;
                self.doc = Some(Document::new(img));
                self.phase = Phase::Editing;
                self.armed = false;
                self.points.clear();
                self.drag_mode = DragMode::None;
                ctx.mark_dirty_all();
            }
            Err(err) => ctx.toast_err(format!("区域裁剪失败: {err}")),
        }
    }

    fn discard_selection(&mut self) {
        self.phase = Phase::Selecting;
        self.doc = None;
        self.armed = false;
        self.selection = Selection::default();
        self.points.clear();
        self.drag_mode = DragMode::None;
        self.hover_btn = None;
    }

    fn select_fullscreen(&mut self, ctx: &mut EventCtx) {
        let b = self.bounds;
        self.enter_editing(Selection::from_rect(b), ctx);
    }

    fn handle_action(&mut self, ctx: &mut EventCtx, action: Action) {
        match action {
            Action::Tool(idx) => {
                self.tool = idx;
                self.armed = true;
                ctx.mark_dirty_rect(self.toolbar_rect());
            }
            Action::Color(idx) => {
                self.color_idx = idx;
                self.armed = true;
                ctx.mark_dirty_rect(self.toolbar_rect());
            }
            Action::Width(idx) => {
                self.width_idx = idx;
                self.armed = true;
                ctx.mark_dirty_rect(self.toolbar_rect());
            }
            Action::Undo | Action::Redo => {
                let changed = match self.doc.as_mut() {
                    Some(doc) if action == Action::Undo => doc.undo(),
                    Some(doc) => doc.redo(),
                    None => false,
                };
                if changed {
                    ctx.mark_dirty_rect(self.visual_dirty(self.bounds));
                }
            }
            Action::Save => {
                if let Some(img) = self.rendered() {
                    let _ = self.tx.send(AppMsg::SaveCapture(img));
                }
                ctx.request_close();
            }
            Action::Pin => {
                if let Some(img) = self.rendered() {
                    let sel = self.selection;
                    let place = self.shot.screen.native_position(sel.x, sel.y);
                    let _ = self.tx.send(AppMsg::PinCapture(img, Some(place)));
                }
                ctx.request_close();
            }
            Action::Cancel => {
                let _ = self.tx.send(AppMsg::Cancelled);
                ctx.request_close();
            }
        }
    }

    fn finish_drag(&mut self, ctx: &mut EventCtx) {
        match self.drag_mode {
            DragMode::NewSelection => {
                let sel = self.selection;
                if sel.w < 3.0 || sel.h < 3.0 {
                    if let Some(idx) = self.pick_idx
                        && let Some(r) = self.window_rect(idx)
                    {
                        self.enter_editing(Selection::from_rect(r), ctx);
                    } else {
                        self.select_fullscreen(ctx);
                    }
                } else {
                    self.enter_editing(sel, ctx);
                }
            }
            DragMode::MoveSelection => {
                // 选区移动后重新裁剪底图。屏幕像素不变（遮罩洞里露的就是这张截图），
                // 不需要任何失效。
                let sel = self.selection;
                if let Ok(img) = self.shot.crop_logical(sel.x, sel.y, sel.w, sel.h)
                    && let Some(doc) = self.doc.as_mut()
                {
                    doc.image = img;
                }
                self.drag_mode = DragMode::None;
            }
            DragMode::Draw => {
                // 草稿像素在拖拽过程中已经逐帧画上去了，转正不改变任何像素，
                // 整窗重绘只会带来一次可感知的卡顿。
                if let Some(shape) = self.draft_shape()
                    && let Some(doc) = self.doc.as_mut()
                {
                    doc.push(shape);
                }
                // 文字放置后清空，下一次输入不会接上一次的内容。
                if Tool::ALL[self.tool] == Tool::Text {
                    self.text.clear();
                }
                self.points.clear();
                self.drag_mode = DragMode::None;
            }
            DragMode::None => {}
        }
    }
}

impl Widget for OverlayWidget {
    fn measure(
        &self,
        _avail: Size,
        _style: &windui::style::Style,
        _text: &mut dyn windui::text::TextEngine,
    ) -> Size {
        Size::ZERO
    }

    // Widget::focusable 默认 false：焦点树上没有我们，键盘事件整体丢弃
    // （Esc / Ctrl+Z / 文字输入全部失灵）。必须显式声明可聚焦。
    fn focusable(&self) -> bool {
        true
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
        canvas.draw_image(&self.image, bounds, Fit::Fill, 0.0, 1.0);

        match self.phase {
            Phase::Selecting => {
                if self.drag_mode == DragMode::NewSelection {
                    self.paint_mask(canvas, bounds, Some(self.selection));
                    self.paint_selection_border(canvas);
                    if self.show_tip {
                        let text = format!(
                            "{} × {}",
                            self.selection.w.round() as i32,
                            self.selection.h.round() as i32
                        );
                        let tip = Rect::new(
                            (self.selection.x + 6.0) as i32,
                            (self.selection.y + 6.0) as i32,
                            120,
                            24,
                        );
                        canvas.fill_round_rect(
                            tip.x as f32,
                            tip.y as f32,
                            tip.w as f32,
                            tip.h as f32,
                            4.0,
                            &Paint::fill(Color::rgba(24, 26, 32, 220)),
                        );
                        canvas.draw_text(
                            &text,
                            tip,
                            Color::WHITE,
                            Align::Start,
                            &TextStyle::new(13.0),
                        );
                    }
                } else {
                    // 悬停窗体时选框直接吸附过去：遮罩开洞露出原亮度 + 高亮边框，
                    // 与拖拽框选的视觉完全一致。
                    if let Some(r) = self
                        .hover
                        .and_then(|i| self.window_rect(i))
                        .map(Selection::from_rect)
                    {
                        self.paint_mask(canvas, bounds, Some(r));
                        let sel = r;
                        canvas.stroke_round_rect(
                            sel.x,
                            sel.y,
                            sel.w,
                            sel.h,
                            0.0,
                            1.5,
                            &Paint::fill(Color::rgba(64, 158, 255, 255)),
                        );
                    } else {
                        self.paint_mask(canvas, bounds, None);
                    }
                }
            }
            Phase::Editing => {
                // 选区内不画遮罩，恢复原亮度。
                self.paint_mask(canvas, bounds, Some(self.selection));
                self.paint_selection_border(canvas);
                if let Some(doc) = &self.doc {
                    for shape in &doc.shapes {
                        self.paint_shape(canvas, shape);
                    }
                }
                if self.drag_mode == DragMode::Draw
                    && let Some(draft) = self.draft_shape()
                {
                    self.paint_shape(canvas, &draft);
                }
                self.paint_toolbar(canvas, bounds);
            }
        }
    }

    fn on_event(&mut self, ctx: &mut EventCtx, ev: &Event) -> bool {
        match ev {
            Event::Pointer(p) => {
                let pos = (p.pos.x as f32, p.pos.y as f32);
                let bounds = ctx.bounds();
                self.bounds = bounds;
                match p.kind {
                    PointerKind::Down if p.button == MouseButton::Left => {
                        if self.phase == Phase::Editing {
                            let layout = ToolbarLayout::new(self.selection, bounds);
                            if let Some(action) = layout.hit(pos) {
                                self.handle_action(ctx, action);
                                return true;
                            }
                            if self.selection.contains(pos) {
                                let has_shapes =
                                    self.doc.as_ref().is_some_and(|d| !d.shapes.is_empty());
                                if self.armed || has_shapes {
                                    self.drag_mode = DragMode::Draw;
                                    self.points.clear();
                                    let pt = self.to_image(pos);
                                    self.points.push(pt);
                                    self.current = pt;
                                } else {
                                    self.drag_mode = DragMode::MoveSelection;
                                    self.move_origin = self.selection;
                                }
                            } else {
                                // 选区外按下：作废原框选，开始新的。阶段切换必须整窗失效。
                                ctx.mark_dirty_all();
                                self.discard_selection();
                                self.drag_mode = DragMode::NewSelection;
                            }
                            self.anchor = pos;
                            self.current = pos;
                            ctx.capture();
                            return true;
                        }

                        // Selecting 阶段
                        if p.click_count >= 2 {
                            self.select_fullscreen(ctx);
                            return true;
                        }
                        // 0 尺寸选区不可见；hover 命中窗体时选框保持吸附视觉。
                        self.pick_idx = self.hover;
                        self.hover = None;
                        if let Some(r) = self.pick_idx.and_then(|i| self.window_rect(i)) {
                            ctx.mark_dirty_rect(r);
                        }
                        self.anchor = pos;
                        self.current = pos;
                        self.selection = match self.pick_idx.and_then(|i| self.window_rect(i)) {
                            // 吸附态：选框就是窗体矩形，静止时不闪烁。
                            Some(r) => Selection::from_rect(r),
                            None => Selection {
                                x: pos.0,
                                y: pos.1,
                                w: 0.0,
                                h: 0.0,
                            },
                        };
                        self.drag_mode = DragMode::NewSelection;
                        ctx.capture();
                        true
                    }
                    PointerKind::Down if p.button == MouseButton::Right => {
                        let _ = self.tx.send(AppMsg::Cancelled);
                        ctx.request_close();
                        true
                    }
                    PointerKind::Move => {
                        if self.drag_mode != DragMode::None {
                            match self.drag_mode {
                                DragMode::NewSelection | DragMode::MoveSelection => {
                                    let before = self.visual_dirty(bounds);
                                    match self.drag_mode {
                                        DragMode::NewSelection => {
                                            // 吸附态下保持窗体矩形；指针一旦拖出 3px，
                                            // 作废吸附并把锚点**一次性**移到当前点，
                                            // 从这里起一个自定义框选。
                                            // 关键：普通框选（无吸附）的锚点来自 Down，
                                            // 整段拖拽都不能改，否则 w/h 恒为 0。
                                            let was_snapped = self.pick_idx.is_some();
                                            let still_snapped = self
                                                .pick_idx
                                                .and_then(|idx| self.window_rect(idx))
                                                .is_some_and(|_| {
                                                    (pos.0 - self.anchor.0).abs() < 3.0
                                                        && (pos.1 - self.anchor.1).abs() < 3.0
                                                });
                                            if was_snapped && !still_snapped {
                                                // 脱离吸附的这一帧：锚点从按下点改为当前点，
                                                // 只此一次。之后走普通框选分支，锚点不再变。
                                                self.pick_idx = None;
                                                self.anchor = pos;
                                            }
                                            if !still_snapped {
                                                self.current = pos;
                                                self.selection =
                                                    Selection::from_drag(self.anchor, pos);
                                            }
                                        }
                                        DragMode::MoveSelection => {
                                            self.current = pos;
                                            self.selection = Selection {
                                                x: self.move_origin.x + pos.0 - self.anchor.0,
                                                y: self.move_origin.y + pos.1 - self.anchor.1,
                                                w: self.move_origin.w,
                                                h: self.move_origin.h,
                                            };
                                        }
                                        _ => {}
                                    }
                                    let after = self.visual_dirty(bounds);
                                    ctx.mark_dirty_rect(union_dirty(before, after, bounds));
                                }
                                DragMode::Draw => self.drag_draw(pos, ctx, bounds),
                                DragMode::None => {}
                            }
                        } else if self.phase == Phase::Editing {
                            let layout = ToolbarLayout::new(self.selection, bounds);
                            let hit = layout.hover_index(pos);
                            if self.hover_btn != hit {
                                self.hover_btn = hit;
                                ctx.mark_dirty_rect(layout.rect);
                            }
                        } else {
                            let hit = self.window_under(pos.0, pos.1);
                            if self.hover != hit {
                                let before = self.hover.and_then(|i| self.window_rect(i));
                                let after = hit.and_then(|i| self.window_rect(i));
                                self.hover = hit;
                                if let Some(r) = before {
                                    ctx.mark_dirty_rect(r);
                                }
                                if let Some(r) = after {
                                    ctx.mark_dirty_rect(r);
                                }
                            }
                        }
                        true
                    }
                    PointerKind::Up if p.button == MouseButton::Left => {
                        if self.drag_mode != DragMode::None {
                            self.finish_drag(ctx);
                            ctx.release_capture();
                        }
                        true
                    }
                    _ => false,
                }
            }
            Event::Key(k) if k.pressed => {
                if k.key == Key::Escape {
                    let _ = self.tx.send(AppMsg::Cancelled);
                    ctx.request_close();
                    return true;
                }
                if k.ctrl && self.phase == Phase::Editing {
                    match k.key {
                        Key::Char('Z') | Key::Char('z') => {
                            if let Some(doc) = self.doc.as_mut() {
                                doc.undo();
                            }
                            ctx.mark_dirty_rect(self.visual_dirty(ctx.bounds()));
                            true
                        }
                        Key::Char('Y') | Key::Char('y') => {
                            if let Some(doc) = self.doc.as_mut() {
                                doc.redo();
                            }
                            ctx.mark_dirty_rect(self.visual_dirty(ctx.bounds()));
                            true
                        }
                        Key::Char('S') | Key::Char('s') => {
                            if let Some(img) = self.rendered() {
                                let _ = self.tx.send(AppMsg::SaveCapture(img));
                            }
                            ctx.request_close();
                            true
                        }
                        _ => false,
                    }
                } else if self.phase == Phase::Editing
                    && Tool::ALL[self.tool] == Tool::Text
                    && !k.ctrl
                    && !k.alt
                    && !k.meta
                {
                    // 文字工具：先敲内容，再在选区内点击放置。回显气泡贴在工具栏上方。
                    match k.key {
                        Key::Char(c) => {
                            self.text.push(c);
                            self.mark_text_bubble(ctx);
                            true
                        }
                        Key::Backspace => {
                            self.text.pop();
                            self.mark_text_bubble(ctx);
                            true
                        }
                        _ => false,
                    }
                } else {
                    false
                }
            }
            _ => false,
        }
    }
}

/// 根据一次屏摄结果构造覆盖层窗口请求。
pub fn overlay_window(
    shot: &DesktopShot,
    windows: &[XWindow],
    mask: Color,
    show_tip: bool,
    tx: Sender<AppMsg>,
    initial: Option<Selection>,
) -> Result<WindowRequest> {
    // 窗口内容是 'static 闭包，屏摄结果要拿走一份自己的副本。
    let shot = shot.clone();
    let image = Image::from_rgba(shot.image.width(), shot.image.height(), shot.image.as_raw())?;

    // 一次性把窗口几何换成逻辑坐标并缓存。
    let pid = std::process::id();
    let window_rects: Vec<Option<Rect>> = windows
        .iter()
        .map(|win| {
            if win.pid().ok() == Some(pid) {
                return None;
            }
            let (x, y, w, h) = (
                win.x().ok()?,
                win.y().ok()?,
                win.width().ok()?,
                win.height().ok()?,
            );
            Some(Rect::new(
                shot.screen.to_logical_x(x).round() as i32,
                shot.screen.to_logical_y(y).round() as i32,
                (w as f32 / shot.screen.scale).round() as i32,
                (h as f32 / shot.screen.scale).round() as i32,
            ))
        })
        .collect();

    let (w, h) = shot.screen.logical_size();
    let (origin_x, origin_y) = (shot.screen.min_x, shot.screen.min_y);
    Ok(Window::new("kapt — 框选截图", w, h)
        .single("overlay")
        .position(origin_x, origin_y)
        .frameless(true)
        .skip_taskbar(true)
        .resizable(false)
        .content(move || {
            // 全屏截图入口：覆盖层一打开就处于编辑态，选区即整屏。
            let (mut phase, mut selection, mut doc) =
                (Phase::Selecting, Selection::default(), None);
            if let Some(sel) = initial {
                let sel = sel.normalized();
                if let Ok(img) = shot.crop_logical(sel.x, sel.y, sel.w, sel.h) {
                    phase = Phase::Editing;
                    selection = sel;
                    doc = Some(Document::new(img));
                }
            }
            Element::col().fill().child(
                // 热键唤起时窗口可能没有焦点：声明初始焦点夺到本控件，
                // 否则第一下 Esc / 文字输入会被宿主整体丢弃。
                Element::leaf()
                    .fill()
                    .weight(1.0)
                    .autofocus_take()
                    .widget(OverlayWidget {
                        shot: shot.clone(),
                        image: image.clone(),
                        mask,
                        show_tip,
                        phase,
                        selection,
                        doc,
                        armed: false,
                        tool: 0,
                        color_idx: 4,
                        width_idx: 1,
                        text: String::new(),
                        drag_mode: DragMode::None,
                        anchor: (0.0, 0.0),
                        current: (0.0, 0.0),
                        move_origin: Selection::default(),
                        pick_idx: None,
                        points: Vec::new(),
                        hover: None,
                        hover_btn: None,
                        window_rects: window_rects.clone(),
                        bounds: Rect::new(0, 0, 0, 0),
                        tx: tx.clone(),
                    }),
            )
        }))
}

/// 把 #RRGGBBAA 解析为 WindUI 颜色。
pub fn parse_mask(text: &str) -> Color {
    let hex = text.trim().trim_start_matches('#');
    if hex.len() != 8 {
        return Color::rgba(0, 0, 0, 153);
    }
    let parse = |a: usize, b: usize| u8::from_str_radix(&hex[a..b], 16).unwrap_or(0);
    Color::rgba(parse(0, 2), parse(2, 4), parse(4, 6), parse(6, 8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_normalizes_negative_drag() {
        let s = Selection {
            x: 80.0,
            y: 60.0,
            w: -30.0,
            h: -20.0,
        }
        .normalized();
        assert_eq!((s.x, s.y, s.w, s.h), (50.0, 40.0, 30.0, 20.0));
    }

    #[test]
    fn selection_from_drag_keeps_anchor_across_moves() {
        // 回归：锚点固定在按下点，每次 Move 用同一个 anchor 重算，
        // 选区随指针单调增长，而不是每帧把 anchor 重置成 pos 导致 w/h 恒为 0。
        let anchor = (100.0, 100.0);
        let s1 = Selection::from_drag(anchor, (150.0, 160.0));
        assert_eq!((s1.x, s1.y, s1.w, s1.h), (100.0, 100.0, 50.0, 60.0));
        let s2 = Selection::from_drag(anchor, (240.0, 300.0));
        assert_eq!((s2.x, s2.y, s2.w, s2.h), (100.0, 100.0, 140.0, 200.0));
        assert!(s2.w > s1.w && s2.h > s1.h, "选区必须随拖拽增长");
        // 反向拖拽同样以锚点为原点。
        let s3 = Selection::from_drag(anchor, (60.0, 40.0));
        assert_eq!((s3.x, s3.y, s3.w, s3.h), (60.0, 40.0, 40.0, 60.0));
    }

    #[test]
    fn parses_mask() {
        let c = parse_mask("#00000080");
        assert_eq!(c.a, 128);
    }

    #[test]
    fn union_dirty_covers_both_selections_and_clamps_to_bounds() {
        let bounds = Rect::new(0, 0, 1000, 800);
        let a = Rect::new(100, 100, 200, 150);
        let b = Rect::new(400, 300, 200, 150);
        let d = union_dirty(a, b, bounds);
        assert_eq!(d.x, 100 - DIRTY_PAD);
        assert_eq!(d.y, 100 - DIRTY_PAD);
        assert_eq!(d.x + d.w, 400 + 200 + DIRTY_PAD);
        assert_eq!(d.y + d.h, 300 + 150 + DIRTY_PAD);

        let huge = Rect::new(-50, -50, 2000, 2000);
        let d = union_dirty(huge, Rect::new(0, 0, 0, 0), bounds);
        assert_eq!(d.x, bounds.x);
        assert_eq!(d.y, bounds.y);
        assert!(d.x + d.w <= bounds.x + bounds.w);
        assert!(d.y + d.h <= bounds.y + bounds.h);
    }

    #[test]
    fn bbox_of_handles_reverse_drag() {
        let r = bbox_of((120.0, 90.0), (40.0, 30.0));
        assert_eq!((r.x, r.y, r.w, r.h), (40, 30, 80, 60));
        let r = bbox_of((5.5, 6.6), (5.5, 6.6));
        assert_eq!((r.x, r.y, r.w, r.h), (5, 6, 1, 1));
    }

    #[test]
    fn toolbar_sits_below_selection_and_hits_buttons() {
        let bounds = Rect::new(0, 0, 1920, 1080);
        let sel = Selection {
            x: 300.0,
            y: 200.0,
            w: 400.0,
            h: 300.0,
        };
        let layout = ToolbarLayout::new(sel, bounds);
        assert!(layout.rect.y > (sel.y + sel.h) as i32);
        assert!(layout.rect.x <= sel.x as i32);

        let first = layout.buttons.first().unwrap();
        assert_eq!(
            layout.hit((first.rect.x as f32 + 2.0, first.rect.y as f32 + 2.0)),
            Some(Action::Tool(0))
        );
        assert_eq!(
            layout.hit((bounds.x as f32 + 1.0, bounds.y as f32 + 1.0)),
            None
        );
    }

    #[test]
    fn toolbar_flips_above_when_no_room_below() {
        let bounds = Rect::new(0, 0, 1000, 500);
        let sel = Selection {
            x: 100.0,
            y: 350.0,
            w: 300.0,
            h: 100.0,
        };
        let layout = ToolbarLayout::new(sel, bounds);
        assert!(layout.rect.y + layout.rect.h <= (sel.y) as i32);
    }
}
