use std::borrow::Cow;

use arboard::{Clipboard, ImageData};
use image::RgbaImage;
use windui::{core::ClipboardProvider, platform::Clipboard as WindClip, render::DecodedImage};

use crate::error::{KaptError, Result};

/// 写图片到剪贴板：优先 arboard，失败时回退到 WindUI 的平台剪贴板。
pub fn put_image(img: &RgbaImage) -> Result<()> {
    let (w, h) = img.dimensions();
    let bytes = img.as_raw().to_vec();

    match Clipboard::new() {
        Ok(mut clip) => {
            let data = ImageData {
                width: w as usize,
                height: h as usize,
                bytes: Cow::Owned(bytes.clone()),
            };
            if clip.set_image(data).is_ok() {
                return Ok(());
            }
        }
        Err(err) => log::debug!("arboard 剪贴板不可用，尝试 WindUI 回退: {err}"),
    }

    let decoded = DecodedImage {
        width: w,
        height: h,
        rgba: bytes,
    };
    if WindClip.set_image(&decoded) {
        Ok(())
    } else {
        Err(KaptError::Clipboard("所有剪贴板后端均写入失败".into()))
    }
}
