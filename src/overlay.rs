use std::{cell::RefCell, rc::Rc};

use windui::{
    core::{EventCtx, Widget},
    event::{Event, Key, MouseButton, PointerKind},
    geometry::{Color, Rect, Size},
    prelude::{Sender, *},
    render::{Canvas, Image, Paint},
    spec::Align,
    text::TextStyle,
};

/// 给脏矩形扩边，覆盖选区边框与尺寸提示的绘制宽度。
const DIRTY_PAD: i32 = 8;

/// 计算覆盖两次选区（含其遮罩条带）的最小脏矩形。
///
/// 遮罩是「选区之外整屏变暗」：选区从 A 移动到 B 时，真正发生颜色变化的只有
/// A 与 B 的对称差区域，其外接矩形就是两个选区矩形并集后再向外扩一点（含边框
/// 与尺寸提示）。用 `mark_dirty_rect` 只失效这一小块，WindUI 的图像绘制会按脏区
/// 裁剪底图，避免每次鼠标移动都整屏重画（4K 下这是卡顿的主因）。
fn union_dirty(a: Rect, b: Rect, bounds: Rect) -> Rect {
    if a.w <= 0 || a.h <= 0 {
        return b;
    }
    let x = a.x.min(b.x) - DIRTY_PAD;
    let y = a.y.min(b.y) - DIRTY_PAD;
    let r = (a.x + a.w).max(b.x + b.w) + DIRTY_PAD;
    let bot = (a.y + a.h).max(b.y + b.h) + DIRTY_PAD;
    // 裁剪到窗口内，避免脏区越界。
    let x = x.max(bounds.x);
    let y = y.max(bounds.y);
    let r = r.min(bounds.x + bounds.w);
    let bot = bot.min(bounds.y + bounds.h);
    Rect::new(x, y, (r - x).max(0), (bot - y).max(0))
}
use xcap::Window as XWindow;

use crate::{AppMsg, capture::DesktopShot, error::Result};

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
}

/// 覆盖层窗口内容：显示屏摄底图，拖出选区，或点选窗口。
struct OverlayWidget {
    image: Image,
    mask: Color,
    show_tip: bool,
    anchor: Rc<RefCell<(f32, f32)>>,
    current: Rc<RefCell<(f32, f32)>>,
    dragging: Rc<RefCell<bool>>,
    hover: Rc<RefCell<Option<usize>>>,
    /// 缓存的窗口逻辑矩形（None 表示该窗口不可见/已关闭）。构造时算一次。
    window_rects: Rc<RefCell<Vec<Option<Rect>>>>,
    /// 上一帧发生视觉变化的区域（选区或窗口高亮），供下一帧做局部失效。
    last_dirty: Rc<RefCell<Rect>>,
    tx: Sender<AppMsg>,
}

impl OverlayWidget {
    fn selection(&self) -> Selection {
        let a = *self.anchor.borrow();
        let c = *self.current.borrow();
        Selection {
            x: a.0,
            y: a.1,
            w: c.0 - a.0,
            h: c.1 - a.1,
        }
        .normalized()
    }

    fn window_under(&self, x: f32, y: f32) -> Option<usize> {
        // 窗口矩形在构造覆盖层时一次性算好并缓存；鼠标移动时只做纯数值比较，
        // 不再逐帧调用 xcap 的 pid()/x()/y()/width()/height()（这些是跨平台系统调用，
        // 在窗口多的机器上每帧几十次调用是框选卡顿的另一主因）。
        let rects = self.window_rects.borrow();
        for (idx, r) in rects.iter().enumerate() {
            let Some(r) = r else { continue };
            let (rx, ry, rw, rh) = (r.x as f32, r.y as f32, r.w as f32, r.h as f32);
            if x >= rx && y >= ry && x < rx + rw && y < ry + rh {
                return Some(idx);
            }
        }
        None
    }

    fn finish_region(&self, ctx: &mut EventCtx) {
        let sel = self.selection();
        if sel.w < 3.0 || sel.h < 3.0 {
            if let Some(idx) = *self.hover.borrow() {
                let _ = self.tx.send(AppMsg::CaptureWindow(idx));
            } else {
                let _ = self.tx.send(AppMsg::CaptureFull);
            }
        } else {
            let _ = self.tx.send(AppMsg::CaptureRegion(sel));
        }
        ctx.request_close();
    }

    /// 把逻辑坐标下的选区转成用于失效的 Rect（相对窗口，含扩边）。
    fn selection_rect(&self) -> Rect {
        let sel = self.selection();
        Rect::new(sel.x as i32, sel.y as i32, sel.w as i32, sel.h as i32)
    }

    /// 某个窗口索引在逻辑坐标下的矩形（读缓存，用于 hover 高亮失效）。
    fn window_rect(&self, idx: usize) -> Option<Rect> {
        self.window_rects.borrow().get(idx).copied().flatten()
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

        let bx = bounds.x as f32;
        let by = bounds.y as f32;
        let bw = bounds.w as f32;
        let bh = bounds.h as f32;

        let dragging = *self.dragging.borrow();
        if !dragging {
            if let Some(idx) = *self.hover.borrow()
                && let Some(Some(r)) = self.window_rects.borrow().get(idx)
            {
                canvas.stroke_round_rect(
                    r.x as f32,
                    r.y as f32,
                    r.w as f32,
                    r.h as f32,
                    0.0,
                    2.0,
                    &Paint::fill(Color::rgba(64, 158, 255, 255)),
                );
            }
            return;
        }

        let sel = self.selection();
        let paint = Paint::fill(self.mask);
        let sel_x = sel.x.clamp(0.0, bw);
        let sel_y = sel.y.clamp(0.0, bh);
        let sel_r = (sel.x + sel.w).clamp(0.0, bw);
        let sel_b = (sel.y + sel.h).clamp(0.0, bh);

        canvas.fill_rect(bx, by, bw, sel_y - by, &paint);
        canvas.fill_rect(bx, sel_b, bw, by + bh - sel_b, &paint);
        canvas.fill_rect(bx, sel_y, sel_x - bx, sel_b - sel_y, &paint);
        canvas.fill_rect(sel_r, sel_y, bx + bw - sel_r, sel_b - sel_y, &paint);
        canvas.stroke_round_rect(
            sel.x,
            sel.y,
            sel.w,
            sel.h,
            0.0,
            1.5,
            &Paint::fill(Color::rgba(64, 158, 255, 255)),
        );

        if self.show_tip {
            let text = format!("{} × {}", sel.w.round() as i32, sel.h.round() as i32);
            let tip = Rect::new((sel.x + 6.0) as i32, (sel.y + 6.0) as i32, 120, 24);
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
    }

    fn on_event(&mut self, ctx: &mut EventCtx, ev: &Event) -> bool {
        match ev {
            Event::Pointer(p) => {
                let pos = (p.pos.x as f32, p.pos.y as f32);
                // bounds 用 Pointer 事件的窗口尺寸不可得，这里从底层 widget 矩形取；
                // 覆盖层是全屏窗口，graphic 根矩形即窗口客户区。
                let bounds = ctx.bounds();
                match p.kind {
                    PointerKind::Down if p.button == MouseButton::Left => {
                        if p.click_count >= 2 {
                            let _ = self.tx.send(AppMsg::CaptureFull);
                            ctx.request_close();
                            return true;
                        }
                        let dirty = self.last_dirty.borrow();
                        // 清除旧高亮区域（若有）。
                        if !dirty.is_empty() {
                            ctx.mark_dirty_rect(*dirty);
                        }
                        drop(dirty);
                        *self.anchor.borrow_mut() = pos;
                        *self.current.borrow_mut() = pos;
                        *self.dragging.borrow_mut() = true;
                        *self.hover.borrow_mut() = None;
                        *self.last_dirty.borrow_mut() = Rect::new(0, 0, 0, 0);
                        ctx.capture();
                        true
                    }
                    PointerKind::Down if p.button == MouseButton::Right => {
                        let _ = self.tx.send(AppMsg::Cancelled);
                        ctx.request_close();
                        true
                    }
                    PointerKind::Move => {
                        if *self.dragging.borrow() {
                            // 只失效旧选区 ∪ 新选区，避免整屏重绘。
                            let old = self.selection_rect();
                            *self.current.borrow_mut() = pos;
                            let new = self.selection_rect();
                            let dirty = union_dirty(old, new, bounds);
                            *self.last_dirty.borrow_mut() = dirty;
                            ctx.mark_dirty_rect(dirty);
                        } else {
                            let hit = self.window_under(pos.0, pos.1);
                            if *self.hover.borrow() != hit {
                                let old_hover = *self.hover.borrow();
                                let before = old_hover.and_then(|i| self.window_rect(i));
                                let after = hit.and_then(|i| self.window_rect(i));
                                *self.hover.borrow_mut() = hit;
                                // 失效两处高亮矩形。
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
                        if *self.dragging.borrow() {
                            let dirty = self.last_dirty.borrow();
                            if !dirty.is_empty() {
                                ctx.mark_dirty_rect(*dirty);
                            }
                            *self.dragging.borrow_mut() = false;
                            ctx.release_capture();
                            self.finish_region(ctx);
                        }
                        true
                    }
                    _ => false,
                }
            }
            Event::Key(k) if k.pressed && k.key == Key::Escape => {
                let _ = self.tx.send(AppMsg::Cancelled);
                ctx.request_close();
                true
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
) -> Result<WindowRequest> {
    let image = Image::from_rgba(shot.image.width(), shot.image.height(), shot.image.as_raw())?;

    // 一次性把窗口几何换成逻辑坐标并缓存。pid/坐标都是系统调用，
    // 放在构造期做，鼠标移动时只做数值比较。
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

    let anchor = Rc::new(RefCell::new((0.0_f32, 0.0_f32)));
    let current = Rc::new(RefCell::new((0.0_f32, 0.0_f32)));
    let dragging = Rc::new(RefCell::new(false));
    let hover = Rc::new(RefCell::new(None));
    let window_rects = Rc::new(RefCell::new(window_rects));
    let last_dirty = Rc::new(RefCell::new(Rect::new(0, 0, 0, 0)));

    let (w, h) = shot.screen.logical_size();
    // 显式落在虚拟桌面原点：选区坐标才能与 native_position() 的换算一致，
    // 副屏位于主屏左侧/上方（坐标为负）时也不会错位。
    let (origin_x, origin_y) = (shot.screen.min_x, shot.screen.min_y);
    Ok(Window::new("kapt — 框选截图", w, h)
        .single("overlay")
        .position(origin_x, origin_y)
        .frameless(true)
        .skip_taskbar(true)
        .resizable(false)
        .content(move || {
            Element::col()
                .fill()
                .child(Element::leaf().fill().weight(1.0).widget(OverlayWidget {
                    image: image.clone(),
                    mask,
                    show_tip,
                    anchor: anchor.clone(),
                    current: current.clone(),
                    dragging: dragging.clone(),
                    hover: hover.clone(),
                    window_rects: window_rects.clone(),
                    last_dirty: last_dirty.clone(),
                    tx: tx.clone(),
                }))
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
        // 覆盖 [100,600]×[100,450]，向外扩 8px。
        assert_eq!(d.x, 100 - DIRTY_PAD);
        assert_eq!(d.y, 100 - DIRTY_PAD);
        assert_eq!(d.x + d.w, 400 + 200 + DIRTY_PAD);
        assert_eq!(d.y + d.h, 300 + 150 + DIRTY_PAD);

        // 越界选区要裁剪到窗口内。
        let huge = Rect::new(-50, -50, 2000, 2000);
        let d = union_dirty(huge, Rect::new(0, 0, 0, 0), bounds);
        assert_eq!(d.x, bounds.x);
        assert_eq!(d.y, bounds.y);
        assert!(d.x + d.w <= bounds.x + bounds.w);
        assert!(d.y + d.h <= bounds.y + bounds.h);
    }
}
