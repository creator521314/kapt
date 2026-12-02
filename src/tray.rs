use windui::prelude::{Sender, *};

use crate::AppMsg;

fn icon_rgba() -> Vec<u8> {
    // 32×32 的极简「方框 + 快门」图标，蓝底白框。
    let mut rgba = vec![0u8; 32 * 32 * 4];
    for y in 0..32 {
        for x in 0..32 {
            let i = (y * 32 + x) * 4;
            let border = (4..28).contains(&x)
                && (4..28).contains(&y)
                && (!(6..=25).contains(&x) || !(6..=25).contains(&y));
            let shutter = (12..=20).contains(&y) && (12..=20).contains(&x);
            let (r, g, b, a) = if border || shutter {
                (255, 255, 255, 255)
            } else {
                (47, 111, 237, 255)
            };
            rgba[i..i + 4].copy_from_slice(&[r, g, b, a]);
        }
    }
    rgba
}

pub fn build_tray(
    tx: Sender<AppMsg>,
    capture_hk: String,
    full_hk: String,
    record_hk: String,
) -> Tray {
    let left = tx.clone();
    let capture = tx.clone();
    let full = tx.clone();
    let record = tx.clone();
    let open_settings = tx.clone();
    let quit = tx.clone();

    Tray::new()
        .tooltip("kapt — 截图 / 标注 / 录屏")
        .icon_rgba(32, 32, &icon_rgba())
        .on_left_click(move |_ctx| {
            let _ = left.send(AppMsg::StartCapture);
        })
        .menu(vec![
            TrayMenuItem::item(format!("框选截图  {capture_hk}"), move |_ctx| {
                let _ = capture.send(AppMsg::StartCapture);
            }),
            TrayMenuItem::item(format!("全屏截图  {full_hk}"), move |_ctx| {
                let _ = full.send(AppMsg::StartCaptureFull);
            }),
            TrayMenuItem::item(format!("开始 / 停止录制  {record_hk}"), move |_ctx| {
                let _ = record.send(AppMsg::ToggleRecording);
            }),
            TrayMenuItem::separator(),
            TrayMenuItem::item("设置…", move |_ctx| {
                let _ = open_settings.send(AppMsg::OpenSettings);
            }),
            TrayMenuItem::separator(),
            TrayMenuItem::item("退出 kapt", move |ctx| {
                let _ = quit.send(AppMsg::Quit);
                ctx.quit();
            }),
        ])
}
