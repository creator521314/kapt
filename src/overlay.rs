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
    shot: Rc<RefCell<Option<DesktopShot>>>,
    windows: Rc<RefCell<Vec<XWindow>>>,
    image: Image,
    mask: Color,
    show_tip: bool,
    anchor: Rc<RefCell<(f32, f32)>>,
    current: Rc<RefCell<(f32, f32)>>,
    dragging: Rc<RefCell<bool>>,
    hover: Rc<RefCell<Option<usize>>>,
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
        let shot = self.shot.borrow();
        let shot = shot.as_ref()?;
        let list = self.windows.borrow();
        let pid = std::process::id();
        for (idx, win) in list.iter().enumerate() {
            if win.pid().ok() == Some(pid) {
                continue;
            }
            let (Ok(wx), Ok(wy), Ok(ww), Ok(wh)) = (win.x(), win.y(), win.width(), win.height())
            else {
                continue;
            };
            let lx = shot.screen.to_logical_x(wx);
            let ly = shot.screen.to_logical_y(wy);
            let lw = ww as f32 / shot.screen.scale;
            let lh = wh as f32 / shot.screen.scale;
            if x >= lx && y >= ly && x < lx + lw && y < ly + lh {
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
                && let Some(win) = self.windows.borrow().get(idx)
                && let (Ok(x), Ok(y), Ok(w), Ok(h)) = (win.x(), win.y(), win.width(), win.height())
                && let Some(shot) = self.shot.borrow().as_ref()
            {
                let r = Rect::new(
                    shot.screen.to_logical_x(x).round() as i32,
                    shot.screen.to_logical_y(y).round() as i32,
                    (w as f32 / shot.screen.scale).round() as i32,
                    (h as f32 / shot.screen.scale).round() as i32,
                );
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
                match p.kind {
                    PointerKind::Down if p.button == MouseButton::Left => {
                        if p.click_count >= 2 {
                            let _ = self.tx.send(AppMsg::CaptureFull);
                            ctx.request_close();
                            return true;
                        }
                        *self.anchor.borrow_mut() = pos;
                        *self.current.borrow_mut() = pos;
                        *self.dragging.borrow_mut() = true;
                        *self.hover.borrow_mut() = None;
                        ctx.capture();
                        ctx.mark_dirty_all();
                        true
                    }
                    PointerKind::Down if p.button == MouseButton::Right => {
                        let _ = self.tx.send(AppMsg::Cancelled);
                        ctx.request_close();
                        true
                    }
                    PointerKind::Move => {
                        if *self.dragging.borrow() {
                            *self.current.borrow_mut() = pos;
                            ctx.mark_dirty_all();
                        } else {
                            let hit = self.window_under(pos.0, pos.1);
                            if *self.hover.borrow() != hit {
                                *self.hover.borrow_mut() = hit;
                                ctx.mark_dirty_all();
                            }
                        }
                        true
                    }
                    PointerKind::Up if p.button == MouseButton::Left => {
                        if *self.dragging.borrow() {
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
    state: Rc<RefCell<Option<DesktopShot>>>,
    windows: Rc<RefCell<Vec<XWindow>>>,
    mask: Color,
    show_tip: bool,
    tx: Sender<AppMsg>,
) -> Result<WindowRequest> {
    let image = Image::from_rgba(shot.image.width(), shot.image.height(), shot.image.as_raw())?;
    let anchor = Rc::new(RefCell::new((0.0_f32, 0.0_f32)));
    let current = Rc::new(RefCell::new((0.0_f32, 0.0_f32)));
    let dragging = Rc::new(RefCell::new(false));
    let hover = Rc::new(RefCell::new(None));

    let (w, h) = shot.screen.logical_size();
    Ok(Window::new("kapt — 框选截图", w, h)
        .single("overlay")
        .frameless(true)
        .skip_taskbar(true)
        .resizable(false)
        .content(move || {
            Element::col()
                .fill()
                .child(Element::leaf().fill().weight(1.0).widget(OverlayWidget {
                    shot: state.clone(),
                    windows: windows.clone(),
                    image: image.clone(),
                    mask,
                    show_tip,
                    anchor: anchor.clone(),
                    current: current.clone(),
                    dragging: dragging.clone(),
                    hover: hover.clone(),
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
}
