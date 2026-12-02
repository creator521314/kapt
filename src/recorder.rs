use std::{
    fs::File,
    io::Write,
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

use gif::{Encoder, Frame, Repeat};
use image::{RgbaImage, imageops};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use xcap::VideoRecorderOptions;
use xcap::{CaptureRegion, Frame as XFrame, Monitor, VideoRecorder};

use crate::{
    config::Config,
    error::{KaptError, Result},
    exporter,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordFormat {
    Gif,
    Mp4,
}

#[derive(Debug, Clone)]
pub struct RecordRequest {
    pub fps: u32,
    /// 仅 macOS / Windows 的 xcap 录制器支持区域选项。
    #[allow(dead_code)]
    pub region: Option<CaptureRegion>,
    pub max_width: u32,
    pub format: RecordFormat,
}

/// 正在进行的录制会话；调用 stop 后线程会完成编码。
///
/// 注意：macOS 上 xcap 的 `VideoRecorder` 内部持有 `SCStream`（Objective-C
/// 对象），不是 `Send`，因此必须留在创建它的线程里停止；后台线程只负责
/// 接收帧，`stop()` 在本线程停掉录制器后再 join 线程取回帧并编码。
pub struct RecordingSession {
    stop: Arc<AtomicBool>,
    recorder: Option<VideoRecorder>,
    handle: Option<JoinHandle<Vec<XFrame>>>,
    request: RecordRequest,
    config: Config,
}

impl RecordingSession {
    pub fn stop(&mut self) -> Result<PathBuf> {
        self.stop.store(true, Ordering::SeqCst);
        // 必须在调用线程停止录制器：macOS 的 SCStream 非 Send，
        // 且 Apple 要求从创建线程停止流。
        if let Some(recorder) = self.recorder.take() {
            let _ = recorder.stop();
        }
        let handle = self
            .handle
            .take()
            .ok_or_else(|| KaptError::Recording("录制线程已经结束".into()))?;
        let collected = handle
            .join()
            .map_err(|_| KaptError::Recording("录制线程异常退出".into()))?;

        if collected.is_empty() {
            return Err(KaptError::Recording("没有采集到任何帧".into()));
        }

        let format = match self.request.format {
            RecordFormat::Gif => "gif",
            RecordFormat::Mp4 => "mp4",
        };
        let path = exporter::recording_path(&self.config, format)?;
        match self.request.format {
            RecordFormat::Gif => {
                write_gif(&collected, self.request.fps, self.request.max_width, &path)
            }
            RecordFormat::Mp4 => write_mp4(&collected, self.request.fps, &path),
        }?;
        log::info!("录制已保存: {}", path.display());
        Ok(path)
    }
}

/// 启动录制，立即返回会话句柄；实际帧采集在后台线程进行。
pub fn start(request: RecordRequest, config: Config) -> Result<RecordingSession> {
    let monitor = Monitor::all()?
        .into_iter()
        .find(|m| m.is_primary().unwrap_or(false))
        .ok_or(KaptError::NoPrimaryMonitor)?;

    // xcap 只在 macOS / Windows 实现带选项的录制器；Linux 走无参版本。
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let recorder_result = {
        let mut options = VideoRecorderOptions::default()
            .fps(request.fps.clamp(1, 60))
            .captures_cursor(true)
            .excludes_own_windows(true);
        if let Some(region) = request.region {
            options = options.region(region);
        }
        monitor.video_recorder_with_options(options)
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let recorder_result = monitor.video_recorder();

    let (recorder, frames) = recorder_result?;
    recorder.start()?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    // 采集线程只接收帧；recorder 留给会话持有，在调用线程中停止。
    let handle = std::thread::spawn(move || {
        let mut collected = Vec::new();
        while !stop_flag.load(Ordering::SeqCst) {
            match frames.recv_timeout(Duration::from_millis(120)) {
                Ok(frame) => collected.push(frame),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        collected
    });

    Ok(RecordingSession {
        stop,
        recorder: Some(recorder),
        handle: Some(handle),
        request,
        config,
    })
}

fn fitting_size(width: u32, height: u32, max_width: u32, even: bool) -> (u32, u32) {
    let mut w = width.max(1);
    let mut h = height.max(1);
    if max_width > 0 && w > max_width {
        h = (h as f64 * max_width as f64 / w as f64).round().max(1.0) as u32;
        w = max_width;
    }
    if even {
        w -= w % 2;
        h -= h % 2;
        w = w.max(2);
        h = h.max(2);
    }
    (w, h)
}

fn frame_image(frame: &xcap::Frame, w: u32, h: u32) -> RgbaImage {
    let original = RgbaImage::from_raw(frame.width, frame.height, frame.raw.clone())
        .unwrap_or_else(|| RgbaImage::new(frame.width, frame.height));
    if frame.width == w && frame.height == h {
        original
    } else {
        imageops::resize(&original, w, h, imageops::FilterType::Triangle)
    }
}

fn write_gif(frames: &[xcap::Frame], fps: u32, max_width: u32, path: &PathBuf) -> Result<()> {
    let first = &frames[0];
    let (w, h) = fitting_size(first.width, first.height, max_width, false);
    let file = File::create(path)?;
    let mut encoder = Encoder::new(file, w as u16, h as u16, &[])?;
    encoder.set_repeat(Repeat::Infinite)?;
    let delay = (100.0 / fps.max(1) as f32).round().max(1.0) as u16;

    for frame in frames {
        let mut img = frame_image(frame, w, h);
        let mut rgba = img.as_raw().to_vec();
        let mut gif_frame = Frame::from_rgba_speed(w as u16, h as u16, &mut rgba, 10);
        gif_frame.delay = delay;
        encoder.write_frame(&gif_frame)?;
        // 显式清掉临时缓冲，避免长录制时峰值内存翻倍。
        img = RgbaImage::new(1, 1);
        let _ = img;
    }
    Ok(())
}

struct FfmpegProcess {
    child: Child,
    stdin: ChildStdin,
}

impl FfmpegProcess {
    fn spawn(w: u32, h: u32, fps: u32, path: &PathBuf) -> Result<Self> {
        let mut child = Command::new("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-s",
                &format!("{w}x{h}"),
                "-r",
                &fps.to_string(),
                "-i",
                "-",
                "-an",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(path)
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| {
                KaptError::Recording(format!("无法启动 ffmpeg（MP4 需要本机安装 ffmpeg）: {e}"))
            })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| KaptError::Recording("ffmpeg 标准输入不可用".into()))?;
        Ok(Self { child, stdin })
    }

    fn finish(mut self) -> Result<()> {
        self.stdin.flush()?;
        drop(self.stdin);
        let status = self.child.wait()?;
        if status.success() {
            Ok(())
        } else {
            Err(KaptError::Recording(format!("ffmpeg 退出码: {status}")))
        }
    }
}

fn write_mp4(frames: &[xcap::Frame], fps: u32, path: &PathBuf) -> Result<()> {
    let first = &frames[0];
    let (w, h) = fitting_size(first.width, first.height, 0, true);
    let mut process = FfmpegProcess::spawn(w, h, fps, path)?;
    for frame in frames {
        let img = frame_image(frame, w, h);
        process.stdin.write_all(img.as_raw())?;
    }
    process.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fitting_size_keeps_even_dimensions() {
        assert_eq!(fitting_size(1920, 1080, 960, false), (960, 540));
        assert_eq!(fitting_size(1921, 1081, 0, true), (1920, 1080));
    }
}
