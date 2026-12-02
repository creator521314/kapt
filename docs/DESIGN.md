# kapt 架构设计

> kapt = **K**apture **A**nywhere **P**ainlessly, **T**iny & native。
> 基于 Rust 2024 + WindUI + XCap 的轻量跨平台截图 / 标注 / 录屏工具。

## 1. 目标与边界

### 1.1 已确认需求

| 维度 | 结论 |
| --- | --- |
| 交互形态 | 全局热键唤起**全屏覆盖层**，拖拽框选区域 / 点选窗口；选区确定后在覆盖层**原位置图**批注，全程不新开窗口 |
| 功能范围 | 全屏 / 区域 / 窗口截图、截图后标注、全局热键与托盘常驻、录屏与 GIF |
| 平台策略 | Windows / macOS / Linux 三端均衡，同一套代码跨平台编译 |
| 仓库 | `github.com/creator521314/kapt`，公共仓库，MIT 许可证 |

### 1.2 非目标

- 不做云同步、账号体系、OCR（首版保持零后端、零登录）。
- 不做专业视频剪辑；录制只输出 MP4（xcap 帧 → 编码器）与 GIF。
- 不强依赖 GTK / Qt / Electron；保持 WindUI 的小体积与原生手感。

## 2. 技术选型

| 领域 | 选型 | 理由 |
| --- | --- | --- |
| 语言版本 | Rust 2024 edition（工具链 ≥ 1.85） | 用户指定；xcap 0.9.11 亦已采用 2024 |
| GUI | `windui` 0.39.x | 纯 Rust、tiny-skia 渲染、平台原生窗口与文字、内置全局热键 / 托盘 / 单实例；无运行时与 GC |
| 截图 / 录屏 | `xcap` 0.9.11 | 跨 Windows / macOS / Linux(X11+Wayland)；屏幕、区域、窗口截图及 `VideoRecorder` |
| 低层绘图 | `tiny-skia` 0.12 | 与 WindUI 共用同一渲染内核；覆盖层自绘选区无需额外依赖 |
| 图像处理 | `image` 0.25 | 与 xcap 内部版本对齐，避免类型不兼容；PNG / JPEG / WebP 编码 |
| 剪贴板 | `arboard` 3 | 跨平台图片剪贴板；Wayland / macOS 下回退到 WindUI 剪贴板 |
| 配置 | `serde` + `toml` 1.1 + `directories` | 纯文本、可手工编辑、无数据库 |
| 时间 / 命名 | `jiff` 0.2 | 现代时间库，用于截图文件名时间戳 |
| GIF | `gif` 0.14 | 纯 Rust 编码，帧量化可控 |
| 日志 | `log` + `env_logger` | WindUI 使用 `log` 门面，直接接管其诊断日志 |
| CLI | `clap` 4（derive） | 预留 `--clip` / `--fullscreen` / `--record` 等无 UI 入口 |

> WindUI 自身已封装 `rfd` 文件对话框、`zbus` 托盘与通知，不重复引入同类库。

## 3. 总体架构

```mermaid
flowchart TB
    subgraph UI["WindUI 应用层"]
        Host["App::resident<br/>托盘 + 全局热键 + 单实例"]
        Overlay["OverlayWindow<br/>选区 + 原位标注 + 工具栏"]
        Settings["SettingsWindow<br/>热键 / 格式 / 目录"]
    end

    subgraph Core["kapt-core（纯 Rust，无 UI 依赖）"]
        Capture["capture<br/>Monitor / Window / Region"]
        Geometry["geometry<br/>虚拟屏幕 + DPI 映射"]
        Doc["document<br/>Annotation Document / Shape"]
        Encode["exporter<br/>PNG/JPEG/WebP/GIF/MP4"]
        Clip["clipboard<br/>arboard + WindUI fallback"]
        Config["config<br/>TOML 读写 + 默认值"]
        Record["recorder<br/>xcap VideoRecorder 封装"]
    end

    Host --> Overlay
    Host --> Settings
    Overlay --> Capture
    Overlay --> Geometry
    Overlay --> Doc
    Overlay --> Encode
    Overlay --> Clip
    Host --> Config
    Host --> Record
    Record --> Encode
```

### 模块职责

| 模块 | 文件 | 职责 |
| --- | --- | --- |
| 入口 / 宿主 | `src/main.rs` | 初始化日志与配置、注册热键与托盘、以常驻模式运行事件循环 |
| 配置 | `src/config.rs` | `Config` 结构、默认热键、路径解析、原子写入 |
| 标注工具 | `src/annotation.rs` | 工具枚举、色板、线宽、坐标钳制；供覆盖层批注复用 |
| 几何 | `src/geometry.rs` | 合并多显示器虚拟边界；物理像素 ↔ WindUI 逻辑像素互转 |
| 截图 | `src/capture.rs` | 封装 xcap：枚举显示器 / 窗口、全屏、区域、窗口截图，返回 `RgbaImage` |
| 覆盖层 | `src/overlay.rs` | 自定义 `Widget`：绘制静态屏摄底图、遮罩、选区、尺寸提示；处理指针事件 |
| 贴图 | `src/pin.rs` | 无边框 / 不占任务栏的桌面贴图窗口，可拖动、可关闭 |
| 导出 | `src/exporter.rs` | 图片格式编码、文件名生成、保存到目录 |
| 剪贴板 | `src/clipboard.rs` | 图片写入剪贴板，双后端回退 |
| 录制 | `src/recorder.rs` | 启动 / 停止录制，消费 `Frame`，写 GIF 或交给视频编码 |
| 托盘 | `src/tray.rs` | 托盘菜单构造与动作分发 |

## 4. 关键设计决策

### 4.1 覆盖层为什么用「静态屏摄底图」而不是透明窗口

WindUI 0.39 的窗口层目前只在 Linux frameless 路径上利用 ARGB visual，Windows / macOS 没有公开的 `WS_EX_LAYERED` 或 `NSWindow.alpha` 接口。若依赖透明窗口，三端行为会不一致。

因此采用如下方案：

1. 热键触发后，先用 xcap **把当前屏幕截图**；
2. 创建一个 frameless、无任务栏、置顶的 WindUI 窗口，尺寸等于虚拟屏幕；
3. 在自定义 `Widget::paint` 中把这张截图作为底图绘制，再叠加半透明遮罩与选区；
4. 用户拖拽产生的坐标换算回物理像素，从原始截图裁剪出结果；
5. **不关闭覆盖层**，把裁剪结果作为 `Document` 的原图，在同一个 Widget 内进入标注态。

好处：**完全不依赖窗口透明能力**，三端一致；截图所见即所得；代价是覆盖层显示的画面是触发瞬间的静态帧（与主流截图工具一致）。

**框选性能优化**（针对 4K 屏拖拽卡顿）：

- 拖拽时不再 `mark_dirty_all()` 整屏重绘，而是用 `mark_dirty_rect()` 只失效「上一帧选区 ∪ 当前选区」的外接矩形（含边框/尺寸提示的扩边）。WindUI 的图像绘制按脏区裁剪底图，避免每帧重画整张 RGBA 全屏图。
- 窗口 hover 检测的 `pid()/x()/y()/width()/height()` 均为跨平台系统调用；在覆盖层构造时一次性把窗口几何缓存为逻辑坐标矩形，鼠标移动时只做数值比较。
- 标注画布同理仍是整窗重绘（形状数量有限，开销可控）；后续可在形状很多时改为离屏缓存已提交图层。

### 4.2 多显示器与 DPI

- `Monitor::all()` 返回每块屏幕的 `x/y/width/height/scale_factor`；取并集得到虚拟桌面矩形。
- 覆盖层窗口按**逻辑像素**创建：`logical_w = physical_w / scale`；选区坐标同理。
- 覆盖层显式 `position(min_x, min_y)` 落在虚拟桌面原点，否则副屏位于主屏左侧 / 上方时，窗口内逻辑坐标与屏幕原点错位，后续窗口定位会偏。
- `VirtualScreen::native_position()` 把覆盖层逻辑坐标换回 `Window::position()` 的平台口径：Windows / X11 用物理像素（乘缩放），macOS 用点（xcap 与 WindUI 均为点，不再乘）。
- 裁剪时统一回到**物理像素**：`phys = logical * scale`，并 clamp 到对应显示器边界。
- Wayland 下无法保证窗口跨屏绝对定位，退化为「主屏全屏覆盖层 + 按屏切换」；设计中保留 `Placement::Fullscreen` 与 `Placement::Absolute` 两种策略。

### 4.3 截图状态机

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Capturing: 热键 / 托盘 / CLI
    Capturing --> Overlay: 屏摄成功
    Capturing --> Idle: 无显示器 / 权限失败(提示)
    Overlay --> Overlay: 拖拽框选 / 移动选区 / 原位批注
    Overlay --> Overlay: 选区外按下：作废并重选
    Overlay --> Idle: Esc / 右键 / 取消
    Overlay --> Exporting: 完成（保存 / 复制）
    Overlay --> Pinning: 贴图
    Pinning --> Idle: 贴图窗口关闭
    Exporting --> Idle: 完成并 Toast
    Idle --> Recording: 录制热键
    Recording --> Idle: 停止并编码
```

### 4.4 标注数据模型

```rust
pub enum Shape {
    Pen { points: Vec<(f32, f32)>, color: Rgba8, width: f32 },
    Rect { x: f32, y: f32, w: f32, h: f32, color: Rgba8, width: f32 },
    Ellipse { x: f32, y: f32, w: f32, h: f32, color: Rgba8, width: f32 },
    Line { from: (f32, f32), to: (f32, f32), color: Rgba8, width: f32 },
    Arrow { from: (f32, f32), to: (f32, f32), color: Rgba8, width: f32 },
    Text { x: f32, y: f32, text: String, color: Rgba8, size: f32 },
    Blur { x: f32, y: f32, w: f32, h: f32, block: u32 },
}

pub struct Document {
    pub image: RgbaImage,     // 原始截图，永不改坏
    pub shapes: Vec<Shape>,   // 叠加层，可撤销/重做
    /// 已被撤销、等待重做的图元；新标注会清空它
    pub undo: Vec<Shape>,
}
```

绘制顺序为「原图 → 形状列表 → 当前草稿形状」；导出时才把叠加层烘焙进新图像，保证无损撤销。

### 4.5 录屏 / GIF

- macOS / Windows 走 `Monitor::video_recorder_with_options(VideoRecorderOptions { fps, region, .. })`；Linux 上 xcap 仅实现无参 `video_recorder()`，区域与帧率选项由调用侧降采样处理，返回类型同为 `(VideoRecorder, Receiver<Frame>)`。
- 在独立线程消费帧：
  - **MP4**：把 RGBA 帧交给可替换的编码器后端（首版提供 `ffmpeg` 子进程管道实现，避免把重型编码库链进主程序；通过 `PipeSink` trait 抽象，便于后续切纯 Rust 编码器）。
  - **GIF**：直接使用 `gif` crate，按配置 `fps` 抽帧、限制最大边长为 960 px，`Frame::from_rgba_speed` 量化。
- 录制期间托盘图标切换为「录制中」，并再次按热键停止。
- 平台限制：macOS / Linux 窗口录屏仍为 WIP，首版录制仅支持**屏幕 / 区域**；Windows 支持窗口录制。

### 4.6 PixPin 式覆盖层内标注

整个流程只有覆盖层一个窗口（`overlay.rs`），不再有独立的标注窗口（`editor.rs` 已删除）：

| 行为 | 实现 |
| --- | --- |
| 开始截图整屏变暗 | `Phase::Selecting` 且未拖拽时 `paint_mask(..., None)`；开始拖拽后改为「选区外暗、选区内亮」 |
| 框选后选区恢复原亮度 | `Phase::Editing` 调用 `paint_mask(..., Some(selection))`，四个遮罩矩形绕开选区，底下就是原始屏摄图 |
| 工具栏在选区下方 | `ToolbarLayout::new()` 按选区水平居中算位置；下方空间不足时翻到选区上方，并钳制在屏幕内 |
| 无批注时选区内拖动 = 移动选区 | `DragMode::MoveSelection`，记住按下时的选区原点，移动后重新 `crop_logical()` 换底图，形状坐标相对选区不变 |
| 选区外拖动 = 作废重选 | `discard_selection()` 清空 `Document` 与批注状态，切回 `Phase::Selecting` 并开始新框选 |
| 有批注后选区锁定 | 一旦 `doc.shapes` 非空（或用户点了工具 / 颜色 / 线宽），选区内拖动改为 `DragMode::Draw`，不再移动选区 |
| 批注不超出原图 | `to_image()` 用 `clamp_to_image()` 钳制坐标；`document::render()` 也丢弃越界像素 |
| 保存 / 复制 / 贴图 | 工具栏「完成 / 贴图」直接发 `AppMsg::SaveCapture` / `AppMsg::PinCapture`，覆盖层随即关闭 |

工具栏是自绘的（WindUI 没有绝对定位 / 浮层元素），`ToolbarLayout` 同时供绘制与 hit-test 使用，避免两处坐标漂移。文字标注没有输入框，采用「选中文字工具 → 直接键入 → 在选区内点击放置」的方式，键入内容在工具栏上方的小气泡里回显。

贴图窗口不提供始终置顶：WindUI 0.39 没有公开的窗口层级 API，`skip_taskbar` 只能保证不占任务栏。

### 4.7 配置格式

路径：`~/.config/kapt/config.toml`（Windows 为 `%APPDATA%\creator521314\kapt\config\config.toml`，macOS 为 `~/Library/Application Support/kapt/config.toml`）。

```toml
[hotkeys]
capture    = "F9"       # 框选截图
fullscreen = "F10"      # 全屏截图
record     = "F8"       # 开始 / 停止录制

[output]
dir = "~/Pictures/kapt"
format = "png"          # png | jpeg | webp
copy_to_clipboard = true
filename = "kapt-{timestamp}"

[overlay]
mask = "#00000099"
show_size_tip = true

[recording]
fps = 15
gif_max_width = 960
format = "gif"          # gif | mp4

[wayland]
restore_token = ""      # portal ScreenCast 持久授权令牌（GNOME/KDE 签发，勿手改）
```

默认热键选用功能键（F8/F9/F10）而非 `Ctrl+Alt+字母`：Windows 上后者常被 AltGr / 输入法占用，
且 `RegisterHotKey` 对冲突组合静默失败，用户只会看到「按了没反应」。热键解析见
`parse_hotkey()`，其中单独的 `F` 必须识别为字母键而非功能键前缀（否则 `Ctrl+Alt+F`
会回退成 `Ctrl+Alt+S` 造成冲突）。启动时以 info 日志打印实际注册的组合，便于排查。

热键也可以在**设置窗口**（托盘菜单 →「设置…」）里改：点击热键框后按下新组合即
即时改绑（`HotkeyHandle::set`）并写回配置，无需重启；同一组合被另一项占用时会拒绝。

保存目录同样在设置窗口配置：点击「保存目录」行走系统目录选择框（Linux 走 portal
FileChooser，选中即写回 `output.dir` 并持久化；`~` 前缀路径在保存时自动展开）。

修改配置文件后需重启生效（设置窗口内的修改除外，它们即时生效）。

## 5. 跨平台适配与权限

| 平台 | 截图权限 | 录屏权限 | 编译依赖 | 备注 |
| --- | --- | --- | --- | --- |
| Windows 10+ | 无 | 无 | MSVC Build Tools / Windows SDK | 使用 WGC 需启用 xcap `wgc` feature |
| macOS 10.15+ | 屏幕录制授权 | 屏幕录制授权 | Xcode CLT | 首次运行引导至「系统设置 → 隐私与安全性」 |
| Linux X11 | 无 | 无 | `libxcb1-dev libxrandr-dev libdbus-1-dev libgbm-dev` | 无合成器时遮罩仍可用 |
| Linux Wayland | 需桌面门户授权（首帧前弹一次） | 需 pipewire 门户 | `libpipewire-0.3-dev libwayland-dev libegl-dev libclang-dev libgbm-dev` | 窗口截图受限，优先用屏幕 / 区域 |

### 5.1 GNOME / Wayland 截图与热键的特殊通路

GNOME 41+ 禁止普通应用直连 `org.gnome.Shell.Screenshot`，portal 的非交互截图也被拒绝，
`libwayshot` 只支持 wlroots 系合成器 —— xcap 的静态截图在 GNOME Wayland 上不可用。
kapt 对此的对策（见 `src/wayland_frame.rs`）：

- **截图**：走 portal **ScreenCast**（PipeWire 视频流）。首次截图弹一次授权对话框，
  之后帧流常驻更新「最新帧」缓存，每次截图取帧 <50ms。GNOME 签发的 `restore_token`
  持久化到配置，**下次启动不再弹窗**。一帧对应一块显示器，多显示器下其余屏幕暂不支持。
- **热键**：windui 的全局热键走 X11 `GrabKey`，而常驻模式只能以 X11（XWayland）运行，
  Wayland 合成器不把全局按键投递给 XWayland —— 表现为「热键绑了但按了没反应」。
  Wayland 会话下 kapt 改走 portal **GlobalShortcuts**（`src/portal_shortcuts.rs`）：
  启动时声明三个快捷键，用户在系统弹窗中确认（可改触发键），合成器全局分发。
  门户不可用时自动回退 X11 抓键。
- 门户按 app-id 识别应用：非 flatpak 应用必须能匹配到 `.desktop` 文件，否则报
  `An app id is required`。kapt 启动时自动把 desktop 文件安装到
  `~/.local/share/applications/`（`Exec` 跟随当前二进制路径，幂等，见
  `portal_shortcuts::ensure_app_identity()`）；`packaging/kapt.desktop` 是系统
  安装时手动部署的模板。

WindUI 默认启用 `wayland` feature；常驻模式目前只支持 X11 后端（经 XWayland 运行），
`WINDUI_BACKEND=wayland` 在 resident 模式下会被忽略。

## 6. 错误模型与可观测性

- 统一 `anyhow::Result` 作为应用边界错误；库内部用 `thiserror` 定义 `KaptError` 枚举（无显示器、区域越界、剪贴板失败、编码失败等）。
- 所有错误转成 WindUI Toast 展示，同时写入 `RUST_LOG=kapt=debug` 控制的日志。
- 关键路径（热键触发、屏摄耗时、裁剪尺寸、导出路径）打 debug 日志，便于排查「按了没反应」。

## 7. 迭代路线

| 版本 | 内容 |
| --- | --- |
| v0.1（本仓库） | 完整骨架 + 三端可编译：覆盖层选区、截图保存/复制、标注基础形状、托盘热键、GIF 录制 |
| v0.1.1（本次） | GNOME Wayland 截图通路（portal ScreenCast + restore token）、截图异步化（UI 不再被阻塞）、设置窗口（热键即改即存）、Wayland 热键走 GlobalShortcuts 门户 |
| v0.2 | 窗口点选高亮、延时截图、固定区域记忆、配置 GUI（已完成一部分） |
| v0.3 | MP4 编码完善、OCR 插件点、多语言（i18n） |

## 8. 风险清单

1. WindUI 0.39 仍在快速迭代，公开 API 可能在小版本变动 → 依赖锁定到 `0.39.x`。
2. xcap 的 Wayland 窗口截图与窗口录制尚未完成 → 静态截图改走自有 portal ScreenCast 帧源（见 5.1），窗口截图仍受限。
3. 全局热键是系统独占资源，冲突时静默失败 → 设置窗口提供改绑入口并做组合冲突检查；Wayland 下由门户接管。
4. 沙箱环境只有 Linux，Windows / macOS 仅做交叉编译检查，实际交互需在这些平台实测。
