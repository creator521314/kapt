# kapt

<div align="center">

**K**apture **A**nywhere **P**ainlessly, **T**iny & native — 基于 Rust 2024 + WindUI + XCap 的轻量跨平台截图工具。

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)

</div>

---

## 特性 / Features

- **全局热键唤起全屏覆盖层**：拖拽框选、双击全屏、点选窗口，交互对齐主流截图工具。
- **PixPin 式一体化标注**：开始截图后整屏变暗，框选区域恢复原亮度，工具栏直接出现在选区下方，**全程不新开窗口**。画笔、矩形、椭圆、直线、箭头、文字、马赛克，预设色板与线宽切换，撤销 / 重做（Ctrl+Z / Ctrl+Y）。
- **选区可调整**：未批注时在选区内拖动可移动选区，在选区外拖动会作废原框选重新框；一旦产生任意批注，选区即锁定不再移动。
- **桌面贴图**：工具栏一键「贴图」，生成无边框、不占任务栏、可拖动的浮动截图。
- **跨平台**：Windows / macOS / Linux（X11 与 Wayland）一套代码。
- **剪贴板与保存**：PNG / JPEG / WebP 自动落盘 + 一键复制，文件名带时间戳。
- **录屏 / GIF**：基于 XCap `VideoRecorder`，GIF 纯 Rust 编码，MP4 走可选 ffmpeg 管道。
- **零窗口常驻**：WindUI 托盘 + 全局热键，空闲不占 CPU；Release 二进制保持轻量。

## 快速开始 / Quick start

```bash
# 克隆并构建
git clone https://github.com/creator521314/kapt.git
cd kapt
cargo build --release

# 启动后常驻托盘，按 F9 开始截图
./target/release/kapt
```

命令行模式：

```bash
kapt --fullscreen              # 截取虚拟桌面全屏并保存
kapt --fullscreen --clip       # 全屏截图并复制到剪贴板
kapt --record 5                # 录制 5 秒 GIF
kapt --record 5 --format mp4   # 录制 5 秒 MP4（需本机安装 ffmpeg）
```

### Linux 编译依赖

```bash
sudo apt-get install pkg-config libclang-dev libxcb1-dev libxrandr-dev \
  libdbus-1-dev libpipewire-0.3-dev libwayland-dev libegl-dev libgbm-dev
```

Wayland 下窗口截图受桌面门户能力限制，优先使用屏幕 / 区域截图；X11 下功能完整。

### macOS 权限

首次截图会触发系统「屏幕录制」授权，请在 *系统设置 → 隐私与安全性 → 屏幕录制* 中允许 kapt。

## 默认热键 / Defaults

| 操作 | 热键 |
| --- | --- |
| 唤起框选截图 | `F9` |
| 全屏截图 | `F10` |
| 开始 / 停止录制 | `F8` |
| 覆盖层内：撤销 / 重做 / 保存 | `Ctrl+Z` / `Ctrl+Y` / `Ctrl+S` |
| 取消截图 | `Esc` / 右键 |

> **为什么默认用功能键？** Windows 上 `Ctrl+Alt+字母` 组合经常被 AltGr / 输入法 / 显卡驱动占用，
> 而系统的 `RegisterHotKey` 对冲突组合是**静默失败**的——表现就是「按了完全没反应」。
> 功能键（F8/F9/F10）几乎不与系统冲突，注册成功率最高。若你的热键仍无效，
> 用 `RUST_LOG=info kapt` 启动可看到实际注册的组合与配置文件路径。

**热键可以在设置窗口里改**：托盘菜单 →「设置…」，点击热键框后按下新组合即即时改绑
并写回配置，无需重启；与其它项冲突的组合会被拒绝。

**单实例守卫**：kapt 同时只允许一个实例驻留（占住回环端口 45117）。全局热键是系统级
独占资源，旧实例还挂着时新实例的热键会全部静默注册失败——若热键突然全部失灵，先检查
托盘里是否有残留的旧实例。

**Windows 截图通路**：静态截图走 Windows Graphics Capture（WGC），4K 多屏下取帧
通常 <100ms；录屏走 DXGI。

> **Linux Wayland 用户注意**：Wayland 合成器不把全局按键交给 XWayland，X11 抓键热键
> 在 GNOME 等桌面下可能收不到。kapt 在 Wayland 会话下改走系统门户
> （GlobalShortcuts）：首次启动会弹系统对话框确认快捷键，此后全局生效。
> 应用身份（app-id）所需的 `.desktop` 文件由 kapt 启动时自动安装到
> `~/.local/share/applications/`，无需手动操作。

配置位于 `~/.config/kapt/config.toml`（Windows 为 `%APPDATA%\creator521314\kapt\config\config.toml`），
可直接编辑热键，例如 `capture = "Ctrl+Shift+S"`；完整字段见 [`docs/DESIGN.md`](./docs/DESIGN.md)。

## GNOME Wayland 截图说明

GNOME 41+ 封禁了直连 Shell 的截图 D-Bus，portal 非交互截图也被拒绝——常规截图库
（含 xcap）在 GNOME Wayland 上无法工作。kapt 对此改走 portal **ScreenCast**
（PipeWire 视频流）：

- 首次截图会弹一次系统授权对话框，选择显示器并点「共享」即可；
- 授权令牌持久化到配置文件，**下次启动不再弹窗**；
- 之后每次截图直接取帧，耗时 <50ms；
- 一帧对应一块显示器，多显示器下其余屏幕暂不可截（设置窗口里可「重新授权屏幕共享」
  换选显示器）。

## 架构 / Architecture

```text
WindUI 宿主（托盘 / 热键 / 单实例）
   ├─ OverlayWindow   屏摄底图 + 遮罩 + 选区 + 工具栏 + 原位置图批注（同一 Widget）
   ├─ PinWindow       桌面贴图（无边框 / 不占任务栏 / 可拖动）
   └─ SettingsWindow  热键录制改绑（HotkeyHandle::set）+ 输出选项
kapt-core
   ├─ capture / geometry   XCap 截图与多显示器 DPI 映射；GNOME Wayland 下走 portal ScreenCast 帧源
   ├─ wayland_frame        portal ScreenCast + PipeWire 最新帧缓存 + restore token（Linux）
   ├─ portal_shortcuts     GlobalShortcuts 门户热键（Linux Wayland）
   ├─ document / exporter  标注模型、图片编码、文件名
   ├─ recorder             XCap 帧采集 → GIF / ffmpeg
   └─ clipboard / config   arboard + WindUI 回退
```

详细设计决策见 [`docs/DESIGN.md`](./docs/DESIGN.md)。

## 路线图 / Roadmap

- [x] 覆盖层区域 / 全屏 / 窗口截图
- [x] 标注：PixPin 风格工具栏、画笔、矩形、椭圆、直线、箭头、文字、马赛克、取色器
- [x] PixPin 式覆盖层内标注：选区内恢复亮度、工具栏跟随选区下方、选区可移动 / 重选 / 批注后锁定
- [x] 截图 / 标注结果钉在桌面
- [x] 全局热键 + 系统托盘
- [x] 设置窗口：热键点击录制即改即存、保存目录选择（系统目录选择框）、格式 / 剪贴板 / 尺寸提示开关、Wayland 帧源重新授权
- [x] GNOME Wayland：portal ScreenCast 截图帧源 + GlobalShortcuts 热键门户
- [x] GIF 录制；MP4 通过 ffmpeg 管道
- [ ] 延时截图、固定区域记忆
- [ ] macOS / Windows 真机交互回归

## 许可证 / License

[MIT](./LICENSE) © 2026 creator521314

> 本项目为个人工具项目，不使用任何云后端，截图数据完全留在本地。
