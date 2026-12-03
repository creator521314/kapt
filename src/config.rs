use std::{fs, path::PathBuf};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use windui::event::{Hotkey, Key};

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

/// Wayland 专属状态：portal ScreenCast 的持久授权令牌。
/// 令牌由 GNOME/KDE 签发，持久化后重启应用不再弹授权窗。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WaylandConfig {
    #[serde(default)]
    pub restore_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub hotkeys: HotkeyConfig,
    pub output: OutputConfig,
    pub overlay: OverlayConfig,
    pub recording: RecordingConfig,
    #[serde(default)]
    pub wayland: WaylandConfig,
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
            wayland: WaylandConfig::default(),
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

    /// 只读加载：配置文件不存在或解析失败时返回 None，不落盘默认值。
    /// 适合读取「上次保存的状态」（如 Wayland restore token）。
    pub fn load_saved() -> Option<Self> {
        let text = fs::read_to_string(Self::path()).ok()?;
        match toml::from_str(&text) {
            Ok(cfg) => Some(cfg),
            Err(err) => {
                log::warn!("配置文件解析失败: {err}");
                None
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

/// 把 WindUI 主键渲染为可解析的字符串（"A" / "F9" / "Space"）。
pub fn key_to_string(key: Key) -> Option<String> {
    let s = match key {
        Key::Char(c) => c.to_ascii_uppercase().to_string(),
        Key::F(n) => format!("F{n}"),
        Key::Enter => "Enter".into(),
        Key::Space => "Space".into(),
        Key::Tab => "Tab".into(),
        Key::Backspace => "Backspace".into(),
        Key::Delete => "Delete".into(),
        Key::Insert => "Insert".into(),
        Key::Home => "Home".into(),
        Key::End => "End".into(),
        Key::PageUp => "PageUp".into(),
        Key::PageDown => "PageDown".into(),
        Key::Up => "Up".into(),
        Key::Down => "Down".into(),
        Key::Left => "Left".into(),
        Key::Right => "Right".into(),
        _ => return None,
    };
    Some(s)
}

/// 从 Windows 虚拟键码还原字母 / 数字键名。
///
/// WindUI 在 Windows 上分发按键有两条路径：无修饰时字母经 `WM_CHAR` 变成
/// `Key::Char`；一旦按住 Ctrl/Alt，字母改走 `WM_SYSKEYDOWN` → `map_vk`，
/// 落进 `Key::Other(VK_CODE)`（A=0x41..Z=0x5A，0=0x30..9=0x39）。若不还原，
/// `Ctrl+Alt+S` 这类组合的主键就解析不出来，录制框看起来像"检测不到修饰键"。
fn vk_to_key_name(vk: u32) -> Option<String> {
    let c = match vk {
        0x30..=0x39 => vk as u8 as char,
        0x41..=0x5A => vk as u8 as char,
        _ => return None,
    };
    Some(c.to_ascii_uppercase().to_string())
}

/// 把按键事件渲染为热键描述（"Ctrl+Alt+S"）。修饰键之外的普通键也允许，
/// 由调用方决定是否要求组合。返回 None 表示无法表达的按键。
pub fn key_event_to_config(key: &windui::event::KeyEvent) -> Option<String> {
    // 先走具名键（F1..F12 / 方向键 / Enter 等），再尝试把 Key::Other(VK) 还原成
    // 字母 / 数字。只用 key_to_string 会漏掉按住修饰键时的字母键。
    let name = key_to_string(key.key).or_else(|| match key.key {
        windui::event::Key::Other(vk) => vk_to_key_name(vk),
        _ => None,
    })?;
    let mut parts: Vec<&str> = Vec::with_capacity(4);
    if key.ctrl {
        parts.push("Ctrl");
    }
    if key.alt {
        parts.push("Alt");
    }
    if key.shift {
        parts.push("Shift");
    }
    if key.meta {
        parts.push("Win");
    }
    parts.push(match name.as_str() {
        "Ctrl" | "Alt" | "Shift" | "Win" => return None, // 纯修饰键按下
        _ => name.as_str(),
    });
    Some(parts.join("+"))
}

/// 把 Hotkey 渲染为托盘菜单 / 设置界面里可读的中文友好的组合描述。
pub fn format_hotkey(hk: &Hotkey) -> String {
    let mut parts: Vec<String> = Vec::new();
    if hk.mods.ctrl {
        parts.push("Ctrl".into());
    }
    if hk.mods.alt {
        parts.push("Alt".into());
    }
    if hk.mods.shift {
        parts.push("Shift".into());
    }
    if hk.mods.meta {
        parts.push("Win".into());
    }
    parts.push(key_to_string(hk.key).unwrap_or_else(|| format!("{:?}", hk.key)));
    parts.join("+")
}

/// 热键描述 → xdg-desktop-portal GlobalShortcuts 的 GTK 加速键串
/// （"<Control><Alt>s"、"F9"）。GNOME 的快捷键对话框按此格式解析首选触发键。
pub fn gtk_trigger(config: &str) -> String {
    let Ok(hk) = parse_hotkey(config) else {
        return String::new();
    };
    let mut s = String::new();
    if hk.mods.ctrl {
        s.push_str("<Control>");
    }
    if hk.mods.alt {
        s.push_str("<Alt>");
    }
    if hk.mods.shift {
        s.push_str("<Shift>");
    }
    if hk.mods.meta {
        s.push_str("<Super>");
    }
    match hk.key {
        Key::Char(c) => s.push(c.to_ascii_lowercase()),
        other => {
            if let Some(name) = key_to_string(other) {
                s.push_str(&name);
            }
        }
    }
    s
}

/// 把 FileChooser 门户返回的 `file:///...` URI 转回本地路径，
/// 并做百分号解码（空格等字符会被编码为 %20）。非 file 协议原样返回。
pub fn uri_to_path(uri: &str) -> String {
    let Some(path) = uri.strip_prefix("file://") else {
        return uri.to_string();
    };
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(&path[i + 1..i + 3], 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_to_path_decodes_percent_escapes() {
        assert_eq!(uri_to_path("file:///home/u/Pictures"), "/home/u/Pictures");
        assert_eq!(uri_to_path("file:///home/u/My%20Shots"), "/home/u/My Shots");
        // 中文目录名：UTF-8 字节逐段编码。
        assert_eq!(uri_to_path("file:///home/u/%E5%9B%BE"), "/home/u/图");
        // 非法转义 / 非 file 协议原样保留。
        assert_eq!(uri_to_path("file:///a%zz"), "/a%zz");
        assert_eq!(uri_to_path("/home/u"), "/home/u");
    }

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

    #[test]
    fn key_to_string_roundtrips() {
        assert_eq!(key_to_string(Key::Char('s')).as_deref(), Some("S"));
        assert_eq!(key_to_string(Key::F(9)).as_deref(), Some("F9"));
        assert_eq!(key_to_string(Key::Space).as_deref(), Some("Space"));
        assert_eq!(key_to_string(Key::Other(0x74)), None);
    }

    #[test]
    fn key_event_rejects_modifiers_and_plain_keys() {
        let ev = windui::event::KeyEvent {
            key: Key::Escape,
            pressed: true,
            shift: false,
            ctrl: false,
            alt: false,
            meta: false,
        };
        // Esc 不映射为热键主键（它会重解析成字母 E，且是取消手势），返回 None。
        assert_eq!(key_event_to_config(&ev), None);

        let ev = windui::event::KeyEvent {
            key: Key::Char('S'),
            pressed: true,
            shift: false,
            ctrl: true,
            alt: true,
            meta: false,
        };
        assert_eq!(key_event_to_config(&ev).as_deref(), Some("Ctrl+Alt+S"));
    }

    #[test]
    fn key_event_with_virtual_key_and_modifiers() {
        // 回归：Windows 上按住 Ctrl/Alt 时字母键走 WM_SYSKEYDOWN → Key::Other(VK)，
        // 修复前只认 Key::Char，导致 Ctrl+Alt+X 这类组合录制时被当成"检测不到"。
        let ev = windui::event::KeyEvent {
            key: Key::Other(0x58), // VK_X
            pressed: true,
            shift: false,
            ctrl: true,
            alt: true,
            meta: false,
        };
        assert_eq!(key_event_to_config(&ev).as_deref(), Some("Ctrl+Alt+X"));
        let digit = windui::event::KeyEvent {
            key: Key::Other(0x31), // VK_1
            pressed: true,
            shift: false,
            ctrl: true,
            alt: false,
            meta: false,
        };
        assert_eq!(key_event_to_config(&digit).as_deref(), Some("Ctrl+1"));
    }

    #[test]
    fn gtk_trigger_format() {
        assert_eq!(gtk_trigger("F9"), "F9");
        assert_eq!(gtk_trigger("Ctrl+Alt+S"), "<Control><Alt>s");
        assert_eq!(gtk_trigger("Win+Shift+A"), "<Shift><Super>a");
        assert_eq!(gtk_trigger("+"), "");
    }

    #[test]
    fn config_roundtrip_keeps_wayland_token() {
        let mut cfg = Config::default();
        cfg.wayland.restore_token = "token-1".into();
        let text = toml::to_string_pretty(&cfg).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.wayland.restore_token, "token-1");
        // 旧配置文件没有 [wayland] 段也能加载。
        let old = toml::to_string_pretty(&{
            let mut c = Config::default();
            c.wayland.restore_token = String::new();
            c
        })
        .unwrap();
        let text_no_wayland = old.split("[wayland]").next().unwrap();
        let back: Config = toml::from_str(text_no_wayland).unwrap();
        assert_eq!(back.wayland.restore_token, "");
    }
}
