use thiserror::Error;

pub type Result<T> = std::result::Result<T, KaptError>;

impl From<windui::render::ImageError> for KaptError {
    fn from(value: windui::render::ImageError) -> Self {
        KaptError::WindImage(value.to_string())
    }
}

impl From<gif::EncodingError> for KaptError {
    fn from(value: gif::EncodingError) -> Self {
        KaptError::Export(value.to_string())
    }
}

#[derive(Debug, Error)]
pub enum KaptError {
    #[error("没有可用的显示器")]
    NoMonitor,

    #[error("找不到主显示器")]
    NoPrimaryMonitor,

    #[error("截图区域越界: ({x}, {y}) {w}x{h} 超出显示器范围")]
    InvalidRegion { x: i32, y: i32, w: u32, h: u32 },

    #[error("截图失败: {0}")]
    Capture(#[from] xcap::XCapError),

    #[error("屏幕捕获失败: {0}")]
    Screen(String),

    #[cfg(target_os = "linux")]
    #[error("PipeWire 帧流错误: {0}")]
    PipeWire(#[from] pipewire::Error),

    #[error("图片处理失败: {0}")]
    Image(#[from] image::ImageError),

    #[error("WindUI 图片资源错误: {0}")]
    WindImage(String),

    #[error("配置文件读写失败: {0}")]
    Config(String),

    #[error("剪贴板写入失败: {0}")]
    Clipboard(String),

    #[error("录制失败: {0}")]
    Recording(String),

    #[error("导出失败: {0}")]
    Export(String),

    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
}
