//! 设置窗口：热键可视化配置 + 常用输出选项。
//!
//! 热键录制交互对齐主流截图工具：点击热键框进入捕获态，直接按下新组合（Esc 取消，
//! 点击别处退出捕获态），立即通过 `HotkeyHandle::set` 向系统改绑（无需重启）并写入
//! config.toml。组合被其它程序占用时系统会拒绝改绑——windui 的语义是回滚保留旧绑定，
//! 界面上保持原值显示。
//!
//! 与其它窗口一样全部手绘（自绘 Widget + 命中测试），不依赖框架按钮，行为与
//! 覆盖层工具栏同一套模式。

use std::{cell::RefCell, rc::Rc};

use windui::{
    core::{EventCtx, Widget},
    event::{Event, Key, Mods, MouseButton, PointerKind},
    geometry::{Color, Rect, Size},
    prelude::{Sender, *},
    render::{Canvas, Paint},
    spec::Align,
    text::TextStyle,
};

use crate::{
    AppMsg,
    config::{Config, format_hotkey, key_event_to_config, parse_hotkey},
};
/// 可点击的行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    /// 热键录制框（3 个）。
    Hotkey(usize),
    /// 图片格式（循环切换 png → jpeg → webp）。
    Format,
    /// 保存目录（点击弹系统目录选择框）。
    SaveDir,
    /// 自动复制到剪贴板。
    Clipboard,
    /// 选区尺寸提示。
    SizeTip,
    /// 丢弃 Wayland 帧源会话，下次截图重新走授权（Linux）。
    Reauth,
}

/// 三个热键的运行期改绑句柄。由 `run_gui` 创建、克隆进设置窗口。
#[derive(Clone)]
pub struct HotkeySet {
    pub capture: HotkeyHandle,
    pub fullscreen: HotkeyHandle,
    pub record: HotkeyHandle,
}

const HOTKEY_FIELDS: [&str; 3] = ["框选截图", "全屏截图", "开始 / 停止录制"];

struct SettingsWidget {
    config: Rc<RefCell<Config>>,
    hotkeys: Rc<RefCell<Option<HotkeySet>>>,
    /// 发送 AppMsg（目录选择等异步结果回 UI 线程）。
    tx: Sender<AppMsg>,

    /// 正在等待新组合的热键行。
    capturing: Option<usize>,
    /// 捕获态下当前已按下的修饰键，用于实时回显（"Ctrl+Alt+…"）。
    mods: Mods,
    /// 目录选择对话框正在打开。
    picking_dir: bool,
    hover: Option<Row>,
    /// 每帧 paint 时命中的行矩形（行数固定，容量 7）。
    rows: RefCell<Vec<(Row, Rect)>>,
}

impl SettingsWidget {
    fn hotkey_string(&self, idx: usize) -> String {
        let cfg = self.config.borrow();
        match idx {
            0 => cfg.hotkeys.capture.clone(),
            1 => cfg.hotkeys.fullscreen.clone(),
            _ => cfg.hotkeys.record.clone(),
        }
    }

    fn set_hotkey_string(&self, idx: usize, value: String) {
        let mut cfg = self.config.borrow_mut();
        match idx {
            0 => cfg.hotkeys.capture = value,
            1 => cfg.hotkeys.fullscreen = value,
            _ => cfg.hotkeys.record = value,
        }
    }

    fn hotkey_display(&self, idx: usize) -> String {
        let raw = self.hotkey_string(idx);
        parse_hotkey(&raw)
            .map(|hk| format_hotkey(&hk))
            .unwrap_or(raw)
    }

    fn row_rect(&self, rows: &[(Row, Rect)], row: Row) -> Option<Rect> {
        rows.iter().find(|(r, _)| *r == row).map(|(_, rect)| *rect)
    }

    fn hit(&self, rows: &[(Row, Rect)], p: (f32, f32)) -> Option<Row> {
        rows.iter()
            .find(|(_, r)| {
                p.0 >= r.x as f32
                    && p.0 < (r.x + r.w) as f32
                    && p.1 >= r.y as f32
                    && p.1 < (r.y + r.h) as f32
            })
            .map(|(r, _)| *r)
    }

    fn mark_all(&self, ctx: &mut EventCtx) {
        ctx.mark_dirty_all();
    }

    fn persist(&self, ctx: &mut EventCtx) {
        if let Err(err) = self.config.borrow().save() {
            ctx.toast_err(format!("保存配置失败: {err}"));
        }
    }

    /// 点击「保存目录」行：弹系统目录选择框。结果经 AppMsg 回 UI 线程。
    fn pick_save_dir(&mut self, ctx: &mut EventCtx) {
        #[cfg(not(target_os = "linux"))]
        {
            let _ = &self.tx;
            ctx.toast_err("当前平台暂不支持窗口内选择，请编辑 config.toml 中的 output.dir");
        }

        #[cfg(target_os = "linux")]
        if self.picking_dir {
            return; // 对话框已开，防重复
        }

        #[cfg(target_os = "linux")]
        {
            self.picking_dir = true;
            self.mark_all(ctx);
            let tx = self.tx.clone();
            let current = self.config.borrow().output_dir();
            std::thread::Builder::new()
                .name("kapt-pick-dir".into())
                .spawn(move || {
                    let outcome = pollster::block_on(async {
                        use ashpd::desktop::file_chooser::SelectedFiles;
                        let request = SelectedFiles::open_file()
                            .title("选择保存目录")
                            .directory(true)
                            .modal(true);
                        // 起始目录：配置目录存在时用它，否则从系统默认位置打开。
                        let request = if current.is_dir() {
                            request
                                .current_folder(current.as_path())
                                .map_err(|e| format!("起始目录无效: {e}"))?
                        } else {
                            request
                        };
                        let files = request
                            .send()
                            .await
                            .map_err(|e| format!("打开选择框失败: {e}"))?
                            .response()
                            .map_err(|e| format!("已取消: {e}"))?;
                        let uri = files
                            .uris()
                            .first()
                            .ok_or_else(|| "未选择任何目录".to_string())?
                            .to_string();
                        Ok(uri)
                    });
                    let _ = match outcome {
                        Ok(uri) => tx.send(AppMsg::SaveDirPicked(uri)),
                        Err(err) => tx.send(AppMsg::SaveDirPickFailed(err)),
                    };
                })
                .ok();
        }
    }

    fn apply_hotkey(&self, ctx: &mut EventCtx, idx: usize, combo: String) {
        let parsed = match parse_hotkey(&combo) {
            Ok(hk) => hk,
            Err(err) => {
                ctx.toast_err(format!("无法解析组合 {combo}: {err}"));
                return;
            }
        };

        // 冲突检查：不允许两颗热键共用一个组合（否则系统注册会静默冲突）。
        let others: Vec<String> = (0..3)
            .filter(|i| *i != idx)
            .map(|i| self.hotkey_string(i))
            .collect();
        if others.iter().any(|s| s.eq_ignore_ascii_case(&combo)) {
            ctx.toast_err(format!("组合 {combo} 已被另一项热键占用"));
            return;
        }

        self.set_hotkey_string(idx, combo.clone());
        self.persist(ctx);

        let handles = self.hotkeys.borrow().clone();
        if let Some(set) = handles {
            let hk = match idx {
                0 => &set.capture,
                1 => &set.fullscreen,
                _ => &set.record,
            };
            hk.set(parsed);
        }
        ctx.toast_ok(format!("{} 已改为 {combo}", HOTKEY_FIELDS[idx]));
    }
}

impl Widget for SettingsWidget {
    fn measure(
        &self,
        _avail: Size,
        _style: &windui::style::Style,
        _text: &mut dyn windui::text::TextEngine,
    ) -> Size {
        Size::ZERO
    }

    // Widget::focusable 默认 false，焦点树上没有我们 → 热键录制收不到任何按键。
    fn focusable(&self) -> bool {
        true
    }

    fn paint(
        &self,
        bounds: Rect,
        _content: Rect,
        _focused: bool,
        _enabled: bool,
        canvas: &mut dyn Canvas,
        _style: &windui::style::Style,
    ) {
        let rows = self.rows.borrow_mut();
        let mut rows = rows;
        rows.clear();

        let (x, y, w) = (bounds.x, bounds.y, bounds.w);
        let mut cy = y + 16;

        let section = |canvas: &mut dyn Canvas, cy: &mut i32, text: &str| {
            canvas.draw_text(
                text,
                Rect::new(x + 20, *cy, w - 40, 22),
                Color::rgba(120, 124, 136, 255),
                Align::Start,
                &TextStyle::new(12.0),
            );
            *cy += 28;
        };

        section(canvas, &mut cy, "全局热键");

        #[cfg(target_os = "linux")]
        let portal_note = crate::portal_shortcuts::state_label();
        #[cfg(not(target_os = "linux"))]
        let portal_note = "";

        // 三行热键录制框。
        for (idx, label) in HOTKEY_FIELDS.iter().enumerate() {
            let row = Rect::new(x + 20, cy, w - 40, 44);
            canvas.fill_round_rect(
                row.x as f32,
                row.y as f32,
                row.w as f32,
                row.h as f32,
                8.0,
                &Paint::fill(if self.capturing == Some(idx) {
                    Color::rgba(64, 158, 255, 40)
                } else if self.hover == Some(Row::Hotkey(idx)) {
                    Color::rgba(90, 140, 220, 26)
                } else {
                    Color::rgba(120, 124, 136, 18)
                }),
            );
            canvas.draw_text(
                label,
                Rect::new(row.x + 14, row.y, 160, row.h),
                Color::rgba(40, 42, 50, 255),
                Align::Start,
                &TextStyle::new(14.0),
            );

            let value = if self.capturing == Some(idx) {
                // 实时回显已按下的修饰键：按住 Ctrl/Alt 时立刻能看到反馈，
                // 否则用户会以为"检测不到修饰键"。
                let mut prefix = String::new();
                if self.mods.ctrl {
                    prefix.push_str("Ctrl+");
                }
                if self.mods.alt {
                    prefix.push_str("Alt+");
                }
                if self.mods.shift {
                    prefix.push_str("Shift+");
                }
                if self.mods.meta {
                    prefix.push_str("Win+");
                }
                if prefix.is_empty() {
                    "按下新组合键…（Esc 取消）".to_string()
                } else {
                    format!("{prefix}… 再按主键")
                }
            } else {
                self.hotkey_display(idx)
            };
            canvas.draw_text(
                &value,
                Rect::new(row.x + row.w - 230, row.y, 216, row.h),
                if self.capturing == Some(idx) {
                    Color::rgba(64, 158, 255, 255)
                } else {
                    Color::rgba(40, 42, 50, 255)
                },
                Align::Center,
                &TextStyle::new(13.0),
            );
            rows.push((Row::Hotkey(idx), row));
            cy += row.h + 8;
        }

        if !portal_note.is_empty() {
            canvas.draw_text(
                portal_note,
                Rect::new(x + 20, cy, w - 40, 20),
                Color::rgba(120, 124, 136, 255),
                Align::Start,
                &TextStyle::new(11.0),
            );
        }
        cy += 26;

        section(canvas, &mut cy, "输出");

        let cfg = self.config.borrow();

        // 图片格式行。
        let fmt_row = Rect::new(x + 20, cy, w - 40, 44);
        canvas.fill_round_rect(
            fmt_row.x as f32,
            fmt_row.y as f32,
            fmt_row.w as f32,
            fmt_row.h as f32,
            8.0,
            &Paint::fill(if self.hover == Some(Row::Format) {
                Color::rgba(90, 140, 220, 26)
            } else {
                Color::rgba(120, 124, 136, 18)
            }),
        );
        canvas.draw_text(
            "图片格式",
            Rect::new(fmt_row.x + 14, fmt_row.y, 160, fmt_row.h),
            Color::rgba(40, 42, 50, 255),
            Align::Start,
            &TextStyle::new(14.0),
        );
        canvas.draw_text(
            &cfg.output.format.to_uppercase(),
            Rect::new(fmt_row.x + fmt_row.w - 230, fmt_row.y, 216, fmt_row.h),
            Color::rgba(40, 42, 50, 255),
            Align::Center,
            &TextStyle::new(13.0),
        );
        rows.push((Row::Format, fmt_row));
        cy += fmt_row.h + 8;

        // 保存目录行：点击弹系统目录选择框。
        let dir_row = Rect::new(x + 20, cy, w - 40, 44);
        canvas.fill_round_rect(
            dir_row.x as f32,
            dir_row.y as f32,
            dir_row.w as f32,
            dir_row.h as f32,
            8.0,
            &Paint::fill(if self.picking_dir {
                Color::rgba(64, 158, 255, 40)
            } else if self.hover == Some(Row::SaveDir) {
                Color::rgba(90, 140, 220, 26)
            } else {
                Color::rgba(120, 124, 136, 18)
            }),
        );
        canvas.draw_text(
            "保存目录",
            Rect::new(dir_row.x + 14, dir_row.y, 160, dir_row.h),
            Color::rgba(40, 42, 50, 255),
            Align::Start,
            &TextStyle::new(14.0),
        );
        let dir_display = if self.picking_dir {
            "请选择目录…".to_string()
        } else {
            elide_path(&cfg.output.dir, 22)
        };
        canvas.draw_text(
            &dir_display,
            Rect::new(dir_row.x + dir_row.w - 230, dir_row.y, 216, dir_row.h),
            Color::rgba(40, 42, 50, 255),
            Align::Center,
            &TextStyle::new(13.0),
        );
        rows.push((Row::SaveDir, dir_row));
        cy += dir_row.h + 8;

        for (label, row_val, checked) in [
            (
                "自动复制到剪贴板",
                Row::Clipboard,
                cfg.output.copy_to_clipboard,
            ),
            (
                "框选时显示尺寸提示",
                Row::SizeTip,
                cfg.overlay.show_size_tip,
            ),
        ] {
            let row = Rect::new(x + 20, cy, w - 40, 40);
            if self.hover == Some(row_val) {
                canvas.fill_round_rect(
                    row.x as f32,
                    row.y as f32,
                    row.w as f32,
                    row.h as f32,
                    8.0,
                    &Paint::fill(Color::rgba(90, 140, 220, 26)),
                );
            }
            canvas.draw_text(
                label,
                Rect::new(row.x + 14, row.y, 300, row.h),
                Color::rgba(40, 42, 50, 255),
                Align::Start,
                &TextStyle::new(14.0),
            );
            let cb = Rect::new(row.x + row.w - 56, row.y + row.h / 2 - 10, 20, 20);
            canvas.fill_round_rect(
                cb.x as f32,
                cb.y as f32,
                cb.w as f32,
                cb.h as f32,
                4.0,
                &Paint::fill(if checked {
                    Color::rgba(64, 158, 255, 255)
                } else {
                    Color::rgba(120, 124, 136, 60)
                }),
            );
            if checked {
                canvas.draw_text("✓", cb, Color::WHITE, Align::Center, &TextStyle::new(13.0));
            }
            rows.push((row_val, row));
            cy += row.h + 8;
        }

        #[cfg(target_os = "linux")]
        {
            let reauth = Rect::new(x + 20, cy, w - 40, 40);
            if self.hover == Some(Row::Reauth) {
                canvas.fill_round_rect(
                    reauth.x as f32,
                    reauth.y as f32,
                    reauth.w as f32,
                    reauth.h as f32,
                    8.0,
                    &Paint::fill(Color::rgba(90, 140, 220, 26)),
                );
            }
            canvas.draw_text(
                "重新授权屏幕共享（选错显示器 / 会话失效时用）",
                Rect::new(reauth.x + 14, reauth.y, 380, reauth.h),
                Color::rgba(40, 42, 50, 255),
                Align::Start,
                &TextStyle::new(13.0),
            );
            rows.push((Row::Reauth, reauth));
            cy += reauth.h + 8;
        }

        cy += 8;
        canvas.draw_text(
            "点击热键框后按下新组合；Esc 取消。所有修改即时生效并写入 config.toml。",
            Rect::new(x + 20, cy, w - 40, 20),
            Color::rgba(120, 124, 136, 255),
            Align::Start,
            &TextStyle::new(11.0),
        );
    }

    fn on_event(&mut self, ctx: &mut EventCtx, ev: &Event) -> bool {
        match ev {
            Event::Pointer(p) => {
                let pos = (p.pos.x as f32, p.pos.y as f32);
                let rows = self.rows.borrow();
                match p.kind {
                    PointerKind::Down if p.button == MouseButton::Left => {
                        let hit = self.hit(&rows, pos);
                        // 点击捕获框之外的任何位置都退出捕获态；
                        // 目录选择对话框关闭后，任一下击事件解除防重复锁。
                        let was_capturing = self.capturing.take();
                        let was_picking = self.picking_dir;
                        self.mods = Mods::default();
                        self.picking_dir = false;
                        drop(rows); // pick_save_dir 需要 &mut self
                        match hit {
                            Some(Row::Hotkey(idx)) => {
                                self.capturing = Some(idx);
                            }
                            Some(Row::Format) => {
                                let mut cfg = self.config.borrow_mut();
                                cfg.output.format = match cfg.output.format.as_str() {
                                    "png" => "jpeg".into(),
                                    "jpeg" => "webp".into(),
                                    _ => "png".into(),
                                };
                                drop(cfg);
                                self.persist(ctx);
                            }
                            Some(Row::SaveDir) => {
                                if !was_picking {
                                    self.pick_save_dir(ctx);
                                }
                            }
                            Some(Row::Clipboard) => {
                                self.config.borrow_mut().output.copy_to_clipboard ^= true;
                                self.persist(ctx);
                            }
                            Some(Row::SizeTip) => {
                                self.config.borrow_mut().overlay.show_size_tip ^= true;
                                self.persist(ctx);
                            }
                            #[cfg(target_os = "linux")]
                            Some(Row::Reauth) => {
                                crate::wayland_frame::reset();
                                ctx.toast_ok("已重置屏幕帧源，下次截图将重新请求授权");
                            }
                            // 该行只在 Linux 绘制，其他平台不会命中；仅为让 match 穷尽。
                            #[cfg(not(target_os = "linux"))]
                            Some(Row::Reauth) => {}
                            None => {}
                        }
                        if was_capturing.is_some() || hit.is_some() {
                            self.mark_all(ctx);
                        }
                        true
                    }
                    PointerKind::Move => {
                        let hit = self.hit(&rows, pos);
                        if self.hover != hit {
                            self.hover = hit;
                            if let Some(row) = hit
                                && let Some(r) = self.row_rect(&rows, row)
                            {
                                ctx.mark_dirty_rect(r);
                            }
                        }
                        true
                    }
                    _ => false,
                }
            }
            Event::Key(k) if k.pressed => {
                let Some(idx) = self.capturing else {
                    return false;
                };
                if k.key == Key::Escape {
                    self.capturing = None;
                    self.mods = Mods::default();
                    self.mark_all(ctx);
                    return true;
                }
                // KeyEvent 自带完整修饰键状态，先更新回显；这样即使这一帧只是
                // 单独按下 Ctrl / Alt（还不能组成热键），用户也能立刻看到反馈。
                let new_mods = k.mods();
                if new_mods != self.mods {
                    self.mods = new_mods;
                    self.mark_all(ctx);
                }
                match key_event_to_config(k) {
                    Some(combo) => {
                        self.capturing = None;
                        self.mods = Mods::default();
                        self.apply_hotkey(ctx, idx, combo);
                        self.mark_all(ctx);
                        true
                    }
                    None => true, // 无法表达的按键：停留在捕获态，吞掉事件
                }
            }
            _ => false,
        }
    }
}

/// 路径过长时只保留尾部，前缀省略号（右侧值区仅 ~16 字宽）。
fn elide_path(p: &str, max: usize) -> String {
    let count = p.chars().count();
    if count <= max {
        return p.to_string();
    }
    let tail: String = p.chars().skip(count - max).collect();
    format!("…{tail}")
}

/// 构造设置窗口请求。单例：重复触发只会把已开的窗口拉到前台。
pub fn settings_window(
    config: Rc<RefCell<Config>>,
    hotkeys: Rc<RefCell<Option<HotkeySet>>>,
    tx: Sender<AppMsg>,
) -> WindowRequest {
    Window::new("kapt — 设置", 480, 460)
        .single("settings")
        .resizable(false)
        .content(move || {
            Element::leaf()
                .fill()
                .weight(1.0)
                .autofocus_take()
                .widget(SettingsWidget {
                    config: config.clone(),
                    hotkeys: hotkeys.clone(),
                    tx: tx.clone(),
                    capturing: None,
                    mods: Mods::default(),
                    picking_dir: false,
                    hover: None,
                    rows: RefCell::new(Vec::with_capacity(7)),
                })
        })
}
