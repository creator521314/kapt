use std::{fs, path::PathBuf};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use windui::prelude::{Hotkey, Key};

use crate::error::{KaptError, Result};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotkeyConfig {
    /// 唤起截图覆盖层
    pub capture: String,
    /// 开始 / 停止录制
    pub record: String,
    /// 直接全屏截图
    pub fullscreen: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputConfig {
    pub dir: String,
    /// png | jpeg | webp
    pub format: String,
    pub copy_to_clipboard: bool,
    /// 支持 {timestamp} 占位符
    pub filename: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayConfig {
    /// #RRGGBBAA
    pub mask: String,
    pub show_size_tip: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingConfig {
    pub fps: u32,
    pub gif_max_width: u32,
    /// gif | mp4
    pub format: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub hotkeys: HotkeyConfig,
    pub output: OutputConfig,
    pub overlay: OverlayConfig,
    pub recording: RecordingConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkeys: HotkeyConfig {
                // 使用功能键作默认：Windows 上 Ctrl+Alt+字母 会被 AltGr/输入法占用，
                // RegisterHotKey 失败又是静默的，表现为「快捷键完全没反应」。
                // 功能键不与 AltGr/输入法冲突，全局注册成功率最高。
                capture: "F9".into(),
                record: "F8".into(),
                fullscreen: "F10".into(),
            },
            output: OutputConfig {
                dir: "~/Pictures/kapt".into(),
                format: "png".into(),
                copy_to_clipboard: true,
                filename: "kapt-{timestamp}".into(),
            },
            overlay: OverlayConfig {
                mask: "#00000099".into(),
                show_size_tip: true,
            },
            recording: RecordingConfig {
                fps: 15,
                gif_max_width: 960,
                format: "gif".into(),
            },
        }
    }
}

impl Config {
    pub fn path() -> PathBuf {
        ProjectDirs::from("com", "creator521314", "kapt")
            .map(|d| d.config_dir().join("config.toml"))
            .unwrap_or_else(|| PathBuf::from("kapt-config.toml"))
    }

    pub fn load() -> Self {
        let path = Self::path();
        let Ok(text) = fs::read_to_string(&path) else {
            let cfg = Self::default();
            let _ = cfg.save();
            return cfg;
        };
        match toml::from_str(&text) {
            Ok(cfg) => cfg,
            Err(err) => {
                log::warn!("配置文件解析失败，使用默认值: {err}");
                Self::default()
            }
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::path();
        let parent = path
            .parent()
            .ok_or_else(|| KaptError::Config("无法确定配置目录".into()))?;
        fs::create_dir_all(parent)?;
        let text = toml::to_string_pretty(self).map_err(|e| KaptError::Config(e.to_string()))?;
        fs::write(&path, text)?;
        Ok(())
    }

    /// 展开路径中的 `~`，返回可直接使用的目录。
    pub fn output_dir(&self) -> PathBuf {
        let raw = &self.output.dir;
        if let (Some(rest), Ok(home)) = (raw.strip_prefix("~/"), std::env::var("HOME")) {
            return PathBuf::from(home).join(rest);
        }
        PathBuf::from(raw)
    }
}

/// 解析形如 `Ctrl+Alt+S` / `F12` / `Win+Shift+A` 的热键描述。
pub fn parse_hotkey(input: &str) -> Result<Hotkey> {
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut meta = false;
    let mut key: Option<Key> = None;

    for part in input.split('+') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        match p.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ctrl = true,
            "alt" | "option" => alt = true,
            "shift" => shift = true,
            "meta" | "win" | "cmd" | "command" => meta = true,
            _ => {
                // 仅当 F/f 后紧跟数字时才当功能键（F1..F12），否则按普通字母键处理。
                // 旧实现把单独的 "F" 当功能键前缀，解析空串失败，导致 Ctrl+Alt+F
                // 回退成 Ctrl+Alt+S，与截图热键冲突而静默注册失败。
                let upper = p.to_ascii_uppercase();
                if let Some(num) = upper.strip_prefix('F')
                    && !num.is_empty()
                    && num.chars().all(|c| c.is_ascii_digit())
                {
                    let n: u8 = num
                        .parse()
                        .map_err(|_| KaptError::Config(format!("无效的功能键: {p}")))?;
                    key = Some(Key::F(n));
                } else if let Some(c) = p.chars().next() {
                    key = Some(Key::Char(c.to_ascii_uppercase()));
                }
            }
        }
    }

    let key = key.ok_or_else(|| KaptError::Config(format!("热键缺少主键: {input}")))?;
    let mut hk = Hotkey::new(key);
    if ctrl {
        hk = hk.ctrl();
    }
    if alt {
        hk = hk.alt();
    }
    if shift {
        hk = hk.shift();
    }
    if meta {
        hk = hk.meta();
    }
    Ok(hk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_common_hotkeys() {
        assert!(parse_hotkey("Ctrl+Alt+S").is_ok());
        assert!(parse_hotkey("F12").is_ok());
        assert!(parse_hotkey("Win+Shift+A").is_ok());
        assert!(parse_hotkey("+").is_err());
    }

    #[test]
    fn single_f_is_a_letter_not_a_function_key_prefix() {
        // 回归：Ctrl+Alt+F 的 "F" 必须解析为字母键 F，而非触发空功能键解析失败。
        // 否则会回退成 Ctrl+Alt+S，与截图热键冲突而被系统静默拒绝注册。
        let hk = parse_hotkey("Ctrl+Alt+F").expect("Ctrl+Alt+F 应可解析");
        assert_eq!(hk.key, Key::Char('F'));
        assert!(hk.mods.ctrl && hk.mods.alt);
        let f12 = parse_hotkey("F12").expect("F12 应可解析");
        assert_eq!(f12.key, Key::F(12));
    }
}
