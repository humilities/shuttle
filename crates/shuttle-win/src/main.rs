#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod lanmouse_win;
mod ssh;
mod worker;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use eframe::egui;
use tokio::sync::mpsc::UnboundedSender;

use crate::config::{WinSettings, inbox_dir};
use crate::worker::{WinCmd, WinEv};

fn main() -> eframe::Result<()> {
    let _ = std::fs::create_dir_all(inbox_dir());
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("穿梭 · Windows")
            .with_inner_size([470.0, 590.0])
            .with_min_inner_size([190.0, 82.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native(
        "穿梭",
        options,
        Box::new(|cc| {
            install_chinese_font(&cc.egui_ctx);
            Ok(Box::new(ShuttleWinApp::new()))
        }),
    )
}

fn install_chinese_font(ctx: &egui::Context) {
    let candidates = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyhbd.ttc",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "cjk".to_owned(),
                Arc::new(egui::FontData::from_owned(bytes)),
            );
            if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                list.insert(0, "cjk".to_owned());
            }
            if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
                list.push("cjk".to_owned());
            }
            ctx.set_fonts(fonts);
            break;
        }
    }
}

struct ShuttleWinApp {
    settings: WinSettings,
    password: String,
    port_text: String,
    connected: bool,
    connecting: bool,
    compact: bool,
    cmd_tx: UnboundedSender<WinCmd>,
    ev_rx: mpsc::Receiver<WinEv>,
    cancel: Arc<AtomicBool>,
    progress: Option<(u64, u64, String)>,
    last_clip: String,
    received: VecDeque<String>,
    logs: VecDeque<String>,
}

impl ShuttleWinApp {
    fn new() -> Self {
        let settings = WinSettings::load();
        let port_text = settings.fedora_port.to_string();
        let cancel = Arc::new(AtomicBool::new(false));
        let (ev_tx, ev_rx) = mpsc::channel();
        let cmd_tx = worker::spawn(ev_tx, cancel.clone());
        let mut app = Self {
            settings,
            password: String::new(),
            port_text,
            connected: false,
            connecting: false,
            compact: false,
            cmd_tx,
            ev_rx,
            cancel,
            progress: None,
            last_clip: "尚未同步".into(),
            received: VecDeque::new(),
            logs: VecDeque::new(),
        };
        app.push_log("Windows 端就绪。无需管理员权限，直接通过 SSH 连接 Fedora。");
        app
    }

    fn push_log(&mut self, msg: impl Into<String>) {
        self.logs.push_back(msg.into());
        while self.logs.len() > 40 {
            self.logs.pop_front();
        }
    }

    fn drain_events(&mut self) {
        while let Ok(ev) = self.ev_rx.try_recv() {
            match ev {
                WinEv::Log(text) => self.push_log(text),
                WinEv::Connected { auth_mode } => {
                    self.connected = true;
                    self.connecting = false;
                    self.password.clear();
                    self.push_log(format!("已连接 Fedora（认证方式: {auth_mode}）"));
                }
                WinEv::Disconnected(reason) => {
                    self.connected = false;
                    self.connecting = false;
                    self.progress = None;
                    self.push_log(format!("已断开: {reason}"));
                }
                WinEv::Progress { done, total, name } => {
                    self.progress = Some((done, total, name));
                }
                WinEv::TransferDone { ok, summary } => {
                    self.progress = None;
                    if !ok {
                        self.push_log(format!("⚠ {summary}"));
                    } else {
                        self.push_log(summary);
                    }
                }
                WinEv::FilesReceived(names) => {
                    let count = names.len();
                    for name in names {
                        self.received.push_front(name);
                    }
                    while self.received.len() > 8 {
                        self.received.pop_back();
                    }
                    self.push_log(format!("收到来自 Fedora 的 {count} 项文件（已放入 Shuttle\\incoming）"));
                }
                WinEv::ClipboardSynced(info) => {
                    self.last_clip = info;
                }
            }
        }
    }

    fn trigger_connect(&mut self) {
        let host = self.settings.fedora_host.trim().to_string();
        let user = self.settings.fedora_user.trim().to_string();
        if host.is_empty() || user.is_empty() {
            self.push_log("请先填写 Fedora IP 和用户名。");
            return;
        }
        let port = self.port_text.trim().parse::<u16>().unwrap_or(22);
        self.settings.fedora_host = host.clone();
        self.settings.fedora_user = user.clone();
        self.settings.fedora_port = port;
        let _ = self.settings.save();
        self.connecting = true;
        let _ = self.cmd_tx.send(WinCmd::Connect {
            host,
            user,
            port,
            password: if self.password.is_empty() {
                None
            } else {
                Some(self.password.clone())
            },
            fedora_side: self.settings.fedora_side.clone(),
            auto_mouse: self.settings.auto_mouse,
            sync_clipboard: self.settings.sync_clipboard,
        });
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if dropped.is_empty() {
            return;
        }
        if !self.connected {
            self.push_log("还没连接 Fedora，无法发送文件。");
            return;
        }
        let _ = self.cmd_tx.send(WinCmd::SendFiles {
            paths: dropped,
            move_mode: self.settings.move_mode,
        });
    }

    fn set_compact(&mut self, ctx: &egui::Context, compact: bool) {
        self.compact = compact;
        if compact {
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::AlwaysOnTop,
            ));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(220.0, 92.0)));
            if let Some(monitor) = ctx.input(|i| i.viewport().monitor_size) {
                let x = match self.settings.fedora_side.as_str() {
                    "left" => 24.0,
                    "right" => (monitor.x - 244.0).max(24.0),
                    _ => (monitor.x - 220.0) * 0.5,
                };
                let y = match self.settings.fedora_side.as_str() {
                    "top" => 24.0,
                    "bottom" => (monitor.y - 140.0).max(24.0),
                    _ => (monitor.y - 92.0) * 0.5,
                };
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(x, y)));
            }
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::Normal,
            ));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(470.0, 590.0)));
        }
    }

    fn draw_compact(&mut self, ctx: &egui::Context) {
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let border_color = if hovering {
            if self.settings.move_mode {
                egui::Color32::from_rgb(245, 158, 11)
            } else {
                egui::Color32::from_rgb(59, 130, 246)
            }
        } else {
            egui::Color32::from_gray(75)
        };

        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(egui::Color32::from_rgb(28, 30, 36))
                    .stroke(egui::Stroke::new(2.0, border_color))
                    .inner_margin(10.0)
                    .corner_radius(10.0),
            )
            .show(ctx, |ui| {
                let drag_resp = ui.interact(
                    ui.max_rect(),
                    ui.id().with("capsule_drag"),
                    egui::Sense::drag(),
                );
                if drag_resp.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }

                ui.horizontal(|ui| {
                    let dot_color = if self.connected {
                        egui::Color32::from_rgb(34, 197, 94)
                    } else {
                        egui::Color32::from_rgb(156, 163, 175)
                    };
                    ui.colored_label(dot_color, "●");
                    ui.strong("穿梭");
                    let mode_label = if self.settings.move_mode { "移动" } else { "复制" };
                    let mode_btn = ui.small_button(mode_label);
                    if mode_btn.clicked() {
                        self.settings.move_mode = !self.settings.move_mode;
                        let _ = self.settings.save();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("展开").clicked() {
                            self.set_compact(ctx, false);
                        }
                    });
                });

                ui.add_space(4.0);
                if let Some((done, total, _)) = &self.progress {
                    let frac = if *total == 0 {
                        0.0
                    } else {
                        (*done as f32 / *total as f32).clamp(0.0, 1.0)
                    };
                    ui.add(egui::ProgressBar::new(frac).text(format!("{:.0}%", frac * 100.0)));
                } else {
                    let hint = if !self.connected {
                        "未连接 Fedora"
                    } else if self.settings.move_mode {
                        "拖入文件 → 移动到 Fedora"
                    } else {
                        "拖入文件 → 复制到 Fedora"
                    };
                    ui.centered_and_justified(|ui| {
                        ui.label(hint);
                    });
                }
            });
    }

    fn draw_full(&mut self, ctx: &egui::Context) {
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("穿梭");
                let (color, text) = if self.connected {
                    (egui::Color32::from_rgb(34, 197, 94), "● 已连接 Fedora")
                } else if self.connecting {
                    (egui::Color32::from_rgb(234, 179, 8), "● 正在连接…")
                } else {
                    (egui::Color32::from_rgb(156, 163, 175), "● 未连接")
                };
                ui.colored_label(color, text);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("悬浮胶囊").clicked() {
                        self.set_compact(ctx, true);
                    }
                    if ui.button("打开接收目录").clicked() {
                        let _ = std::fs::create_dir_all(inbox_dir());
                        let _ = Command::new("explorer").arg(inbox_dir()).spawn();
                    }
                });
            });

            ui.separator();

            egui::CollapsingHeader::new("1. 连接 Fedora (SSH)")
                .default_open(!self.connected)
                .show(ui, |ui| {
                    egui::Grid::new("conn_grid")
                        .num_columns(2)
                        .spacing([10.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Fedora IP:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.fedora_host)
                                    .hint_text("例如 192.168.43.7"),
                            );
                            ui.end_row();

                            ui.label("Fedora 用户名:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.fedora_user)
                                    .hint_text("例如 rugers"),
                            );
                            ui.end_row();

                            ui.label("SSH 端口:");
                            ui.add(egui::TextEdit::singleline(&mut self.port_text).desired_width(80.0));
                            ui.end_row();

                            ui.label("登录密码(仅首次):");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.password)
                                    .password(true)
                                    .hint_text("配好密钥后留空即可"),
                            );
                            ui.end_row();
                        });

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if self.connected {
                            if ui.button("断开连接").clicked() {
                                let _ = self.cmd_tx.send(WinCmd::Disconnect);
                            }
                        } else if ui
                            .add_enabled(!self.connecting, egui::Button::new("连接并启动穿梭"))
                            .clicked()
                        {
                            self.trigger_connect();
                        }
                    });
                });

            ui.add_space(6.0);

            ui.group(|ui| {
                ui.strong("2. 键鼠共享 (Lan Mouse)");
                ui.horizontal(|ui| {
                    ui.label("Fedora 在我的:");
                    for (code, label) in [
                        ("left", "左侧"),
                        ("right", "右侧"),
                        ("top", "上方"),
                        ("bottom", "下方"),
                    ] {
                        if ui
                            .selectable_label(self.settings.fedora_side == code, label)
                            .clicked()
                        {
                            self.settings.fedora_side = code.to_string();
                            let _ = self.settings.save();
                            if self.connected {
                                let _ = self.cmd_tx.send(WinCmd::SyncMouse {
                                    fedora_side: code.to_string(),
                                    enable: self.settings.auto_mouse,
                                });
                            }
                        }
                    }
                });
                ui.horizontal(|ui| {
                    if ui
                        .checkbox(&mut self.settings.auto_mouse, "连接时自动启用键鼠")
                        .changed()
                    {
                        let _ = self.settings.save();
                    }
                    if ui.button("立即启动 / 同步键鼠").clicked() {
                        let _ = self.settings.save();
                        if self.connected {
                            let _ = self.cmd_tx.send(WinCmd::SyncMouse {
                                fedora_side: self.settings.fedora_side.clone(),
                                enable: true,
                            });
                        } else if !self.settings.fedora_host.trim().is_empty() {
                            match lanmouse_win::ensure_lan_mouse_running(
                                self.settings.fedora_host.trim(),
                                &self.settings.fedora_side,
                                None,
                            ) {
                                Ok(msg) => self.push_log(msg),
                                Err(err) => self.push_log(format!("Lan Mouse 失败: {err}")),
                            }
                        }
                    }
                });
            });

            ui.add_space(6.0);

            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.strong("3. 文件拖动穿梭");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let move_btn = ui.selectable_label(self.settings.move_mode, "移动（传完删源文件）");
                        let copy_btn = ui.selectable_label(!self.settings.move_mode, "复制（保留源文件）");
                        if move_btn.clicked() {
                            self.settings.move_mode = true;
                            let _ = self.settings.save();
                        }
                        if copy_btn.clicked() {
                            self.settings.move_mode = false;
                            let _ = self.settings.save();
                        }
                    });
                });

                let drop_fill = if hovering {
                    if self.settings.move_mode {
                        egui::Color32::from_rgba_unmultiplied(245, 158, 11, 35)
                    } else {
                        egui::Color32::from_rgba_unmultiplied(59, 130, 246, 35)
                    }
                } else {
                    egui::Color32::from_rgb(34, 37, 45)
                };
                let drop_stroke = if hovering {
                    egui::Stroke::new(2.0, egui::Color32::from_rgb(96, 165, 250))
                } else {
                    egui::Stroke::new(1.0, egui::Color32::from_gray(75))
                };

                egui::Frame::NONE
                    .fill(drop_fill)
                    .stroke(drop_stroke)
                    .corner_radius(8.0)
                    .inner_margin(16.0)
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            if self.settings.move_mode {
                                ui.colored_label(
                                    egui::Color32::from_rgb(251, 191, 36),
                                    "把文件或文件夹拖到这里 → 移动到 Fedora ~/Shuttle/incoming",
                                );
                            } else {
                                ui.label("把文件或文件夹拖到这里 → 复制到 Fedora ~/Shuttle/incoming");
                            }
                        });
                    });

                if let Some((done, total, name)) = &self.progress {
                    ui.add_space(4.0);
                    let frac = if *total == 0 {
                        0.0
                    } else {
                        (*done as f32 / *total as f32).clamp(0.0, 1.0)
                    };
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::ProgressBar::new(frac)
                                .desired_width(ui.available_width() - 60.0)
                                .text(format!("{name} ({:.0}%)", frac * 100.0)),
                        );
                        if ui.button("取消").clicked() {
                            self.cancel.store(true, Ordering::Relaxed);
                        }
                    });
                }

                if !self.received.is_empty() {
                    ui.add_space(4.0);
                    ui.label(format!(
                        "最近收到: {}",
                        self.received.iter().take(3).cloned().collect::<Vec<_>>().join("、")
                    ));
                }
            });

            ui.add_space(6.0);

            ui.group(|ui| {
                ui.horizontal(|ui| {
                    if ui
                        .checkbox(&mut self.settings.sync_clipboard, "4. 同步文字 + 截图剪贴板")
                        .changed()
                    {
                        let _ = self.settings.save();
                        let _ = self
                            .cmd_tx
                            .send(WinCmd::SetClipboard(self.settings.sync_clipboard));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.weak(&self.last_clip);
                    });
                });
            });

            ui.add_space(6.0);
            ui.label("运行日志");
            egui::ScrollArea::vertical()
                .max_height(130.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &self.logs {
                        ui.monospace(line);
                    }
                });
        });
    }
}

impl eframe::App for ShuttleWinApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events();
        self.handle_dropped_files(ctx);

        if self.compact {
            self.draw_compact(ctx);
        } else {
            self.draw_full(ctx);
        }

        if self.connected || self.connecting || self.progress.is_some() {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let _ = self.cmd_tx.send(WinCmd::Shutdown);
    }
}
