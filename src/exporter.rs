use std::path::PathBuf;

use image::{DynamicImage, RgbaImage};
use jiff::Timestamp;

use crate::{config::Config, error::Result};

/// 根据配置生成文件名（不含扩展名）。
pub fn base_name(config: &Config) -> String {
    let stamp = Timestamp::now().strftime("%Y%m%d-%H%M%S").to_string();
    let raw = config.output.filename.replace("{timestamp}", &stamp);
    sanitize(&raw)
}

fn sanitize(input: &str) -> String {
    input
        .chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .collect()
}

fn extension(format: &str) -> &'static str {
    match format.to_ascii_lowercase().as_str() {
        "jpeg" | "jpg" => "jpg",
        "webp" => "webp",
        _ => "png",
    }
}

/// 保存图片到配置目录，返回完整路径。
pub fn save_image(img: &RgbaImage, config: &Config, suffix: &str) -> Result<PathBuf> {
    let dir = config.output_dir();
    std::fs::create_dir_all(&dir)?;
    let ext = extension(&config.output.format);
    let name = if suffix.is_empty() {
        base_name(config)
    } else {
        format!("{}-{suffix}", base_name(config))
    };
    let path = dir.join(format!("{name}.{ext}"));
    let dynamic = DynamicImage::ImageRgba8(img.clone());
    match ext {
        "jpg" => {
            let rgb = dynamic.to_rgb8();
            rgb.save(&path)?;
        }
        _ => dynamic.save(&path)?,
    }
    Ok(path)
}

/// 录制输出路径。
pub fn recording_path(config: &Config, format: &str) -> Result<PathBuf> {
    let dir = config.output_dir();
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(format!("{}-record.{}", base_name(config), format)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_filename() {
        assert_eq!(sanitize("a/b:c*?"), "a_b_c__");
    }
}
