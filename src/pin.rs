//! 桌面贴图：把截图做成无边框、不占任务栏、可拖动的浮动窗口。

use image::RgbaImage;
use windui::{platform::WindowOutline, prelude::*};

use crate::error::Result;

/// 构造一个贴图窗口。
///
/// `placement` 是 `Window::position` 口径的原生屏幕坐标；框选截图传选区左上角，
/// 让贴图停留在它原来在屏幕上的位置。没有位置时交给平台默认摆放。
pub fn pin_window(img: RgbaImage, placement: Option<(i32, i32)>) -> Result<WindowRequest> {
    let (w, h) = (img.width(), img.height());
    let win_w = w.clamp(240, 1600) as i32;
    let win_h = h.clamp(160, 1000) as i32 + 32;

    let mut window = Window::new("kapt — 贴图", win_w, win_h)
        .frameless(true)
        .skip_taskbar(true)
        .resizable(true)
        .min_size(180, 120)
        .window_outline(WindowOutline::Off);
    if let Some((x, y)) = placement {
        window = window.position(x, y);
    }

    Ok(window.content(move || {
        let raw = img.as_raw().to_vec();
        Element::col()
            .fill()
            .child(
                Element::row()
                    .height(32)
                    .padding_xy(10, 0)
                    .spacing(6)
                    .window_drag()
                    .bg_role(Role::SurfaceAlt)
                    .child(Element::label("贴图 · 拖动可移动").fg_role(Role::TextMuted))
                    .child(Element::flex_spacer())
                    .child(
                        Element::icon_button("✕")
                            .tooltip("关闭贴图")
                            .on_click(|ctx| {
                                ctx.request_close();
                            }),
                    ),
            )
            .child(
                Element::image_rgba(w, h, &raw)
                    .fit(Fit::Contain)
                    .fill()
                    .weight(1.0),
            )
    }))
}
