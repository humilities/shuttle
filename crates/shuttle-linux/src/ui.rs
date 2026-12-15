use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use gtk4::gio;
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::bridge::{self, LinuxCmd, LinuxEv};
use crate::config::{self, LinuxSettings};
use crate::lanmouse_linux;

struct App {
    window: adw::ApplicationWindow,
    conn_status: gtk4::Label,
    clip_status: gtk4::Label,
    log: gtk4::TextView,
    progress: gtk4::ProgressBar,
    cancel_btn: gtk4::Button,
    received_label: gtk4::Label,
    side_left: gtk4::CheckButton,
    side_right: gtk4::CheckButton,
    side_top: gtk4::CheckButton,
    side_bottom: gtk4::CheckButton,
    auto_mouse_check: gtk4::CheckButton,
    clip_check: gtk4::CheckButton,
    capsule_check: gtk4::CheckButton,
    mode_copy: gtk4::CheckButton,
    mode_move: gtk4::CheckButton,
    tx: tokio::sync::mpsc::UnboundedSender<LinuxCmd>,
    cancel: Arc<AtomicBool>,
    connected: bool,
    peer_ip: String,
    capsule: Option<gtk4::Window>,
    capsule_label: Option<gtk4::Label>,
    capsule_mode_btn: Option<gtk4::Button>,
    received: VecDeque<String>,
}

pub fn run() {
    let application = adw::Application::new(Some("page.shuttle.Shuttle"), gio::ApplicationFlags::default());
    application.connect_activate(build);
    application.run();
}

fn build(application: &adw::Application) {
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::PreferDark);
    let settings = LinuxSettings::load();
    let _ = config::ensure_local_dirs();
    let cancel = Arc::new(AtomicBool::new(false));
    let (ev_tx, ev_rx) = mpsc::channel();
    let cmd_tx = bridge::spawn_bridge(
        ev_tx,
        cancel.clone(),
        settings.peer_side.clone(),
        settings.sync_clipboard,
        settings.auto_mouse,
    );

    let window = adw::ApplicationWindow::new(application);
    window.set_title(Some("穿梭"));
    window.set_default_size(680, 620);

    let conn_status = gtk4::Label::new(Some("● 等待 Windows 连入…"));
    conn_status.set_xalign(0.0);

    let clip_status = gtk4::Label::new(Some("剪贴板尚未同步"));
    clip_status.set_xalign(0.0);
    clip_status.add_css_class("dim-label");

    let log = gtk4::TextView::new();
    log.set_editable(false);
    log.set_monospace(true);
    log.set_wrap_mode(gtk4::WrapMode::WordChar);

    let progress = gtk4::ProgressBar::new();
    progress.set_show_text(true);
    progress.set_visible(false);

    let cancel_btn = gtk4::Button::with_label("取消传输");
    cancel_btn.set_visible(false);

    let received_label = gtk4::Label::new(Some("最近收到：暂无"));
    received_label.set_xalign(0.0);
    received_label.set_wrap(true);

    let side_left = gtk4::CheckButton::with_label("Windows 在左侧");
    let side_right = gtk4::CheckButton::with_label("Windows 在右侧");
    let side_top = gtk4::CheckButton::with_label("Windows 在上方");
    let side_bottom = gtk4::CheckButton::with_label("Windows 在下方");
    side_right.set_group(Some(&side_left));
    side_top.set_group(Some(&side_left));
    side_bottom.set_group(Some(&side_left));
    match settings.peer_side.as_str() {
        "right" => side_right.set_active(true),
        "top" => side_top.set_active(true),
        "bottom" => side_bottom.set_active(true),
        _ => side_left.set_active(true),
    }

    let auto_mouse_check = gtk4::CheckButton::with_label("Windows 连入时自动启用 Lan Mouse");
    auto_mouse_check.set_active(settings.auto_mouse);

    let clip_check = gtk4::CheckButton::with_label("同步文字 + 截图剪贴板");
    clip_check.set_active(settings.sync_clipboard);

    let capsule_check = gtk4::CheckButton::with_label("连接后自动显示边缘悬浮胶囊");
    capsule_check.set_active(settings.capsule);

    let mode_copy = gtk4::CheckButton::with_label("复制模式（保留源文件）");
    let mode_move = gtk4::CheckButton::with_label("移动模式（传完校验后删除源文件）");
    mode_move.set_group(Some(&mode_copy));
    if settings.move_mode {
        mode_move.set_active(true);
    } else {
        mode_copy.set_active(true);
    }

    let app = Rc::new(RefCell::new(App {
        window: window.clone(),
        conn_status: conn_status.clone(),
        clip_status: clip_status.clone(),
        log: log.clone(),
        progress: progress.clone(),
        cancel_btn: cancel_btn.clone(),
        received_label: received_label.clone(),
        side_left: side_left.clone(),
        side_right: side_right.clone(),
        side_top: side_top.clone(),
        side_bottom: side_bottom.clone(),
        auto_mouse_check: auto_mouse_check.clone(),
        clip_check: clip_check.clone(),
        capsule_check: capsule_check.clone(),
        mode_copy: mode_copy.clone(),
        mode_move: mode_move.clone(),
        tx: cmd_tx,
        cancel,
        connected: false,
        peer_ip: String::new(),
        capsule: None,
        capsule_label: None,
        capsule_mode_btn: None,
        received: VecDeque::new(),
    }));

    let stack = adw::ViewStack::new();
    stack.add_titled(&connect_page(&conn_status, &log), Some("connect"), "连接");
    stack.add_titled(
        &input_page(
            &app,
            &side_left,
            &side_right,
            &side_top,
            &side_bottom,
            &auto_mouse_check,
            &clip_check,
            &clip_status,
        ),
        Some("input"),
        "键鼠与剪贴板",
    );
    stack.add_titled(
        &files_page(
            &app,
            &mode_copy,
            &mode_move,
            &progress,
            &cancel_btn,
            &received_label,
            &capsule_check,
        ),
        Some("files"),
        "文件穿梭",
    );

    let header = adw::HeaderBar::new();
    let switcher = adw::ViewSwitcher::new();
    switcher.set_policy(adw::ViewSwitcherPolicy::Wide);
    switcher.set_stack(Some(&stack));
    header.set_title_widget(Some(&switcher));

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    root.append(&header);
    stack.set_vexpand(true);
    root.append(&stack);
    window.set_content(Some(&root));

    wire(&app);
    let ips = config::local_ipv4s();
    let ip_info = if ips.is_empty() {
        "未检测到局域网 IP".to_string()
    } else {
        ips.join(" / ")
    };
    app.borrow().log_line(&format!(
        "就绪。本机地址：{ip_info}，用户名：{}。在 Windows 打开穿梭即可自动连入。",
        config::current_username()
    ));

    window.present();

    let app_timer = app.clone();
    glib::timeout_add_local(Duration::from_millis(24), move || {
        while let Ok(ev) = ev_rx.try_recv() {
            app_timer.borrow_mut().on_event(ev);
        }
        glib::ControlFlow::Continue
    });

    if std::env::var_os("SHUTTLE_SMOKE").is_some() {
        glib::timeout_add_local(Duration::from_millis(600), || {
            std::process::exit(0);
        });
    }

    let app_close = app.clone();
    window.connect_close_request(move |_| {
        let _ = app_close.borrow().tx.send(LinuxCmd::Shutdown);
        glib::Propagation::Proceed
    });
}

fn connect_page(conn_status: &gtk4::Label, log: &gtk4::TextView) -> gtk4::Box {
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    page.set_margin_top(16);
    page.set_margin_bottom(16);
    page.set_margin_start(16);
    page.set_margin_end(16);

    let ips = config::local_ipv4s();
    let ip_text = if ips.is_empty() { "未检测到 IP".into() } else { ips.join("  /  ") };
    let user_text = config::current_username();

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("card");
    let info = gtk4::Label::new(Some(&format!(
        "本机 Fedora SSH 地址：{ip_text}（端口 22）\n本机用户名：{user_text}\n\n在 Windows 上直接运行 shuttle.exe，填入以上地址和用户名即可连接。\n无需在 Windows 安装脚本或开启管理员服务。"
    )));
    info.set_xalign(0.0);
    info.set_selectable(true);
    info.set_wrap(true);
    info.set_margin_top(12);
    info.set_margin_bottom(12);
    info.set_margin_start(12);
    info.set_margin_end(12);
    card.append(&info);

    page.append(conn_status);
    page.append(&card);

    let scroll = gtk4::ScrolledWindow::new();
    scroll.set_vexpand(true);
    scroll.set_child(Some(log));
    page.append(&scroll);
    page
}

#[allow(clippy::too_many_arguments)]
fn input_page(
    app: &Rc<RefCell<App>>,
    side_left: &gtk4::CheckButton,
    side_right: &gtk4::CheckButton,
    side_top: &gtk4::CheckButton,
    side_bottom: &gtk4::CheckButton,
    auto_mouse_check: &gtk4::CheckButton,
    clip_check: &gtk4::CheckButton,
    clip_status: &gtk4::Label,
) -> gtk4::Box {
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    page.set_margin_top(16);
    page.set_margin_bottom(16);
    page.set_margin_start(16);
    page.set_margin_end(16);

    let title = gtk4::Label::new(Some("键鼠方向（相对于这台 Fedora）"));
    title.set_xalign(0.0);
    page.append(&title);

    for btn in [side_left, side_right, side_top, side_bottom] {
        page.append(btn);
    }

    page.append(auto_mouse_check);

    let apply_btn = gtk4::Button::with_label("立即启用 / 同步键鼠穿梭");
    apply_btn.add_css_class("suggested-action");
    let app_for_btn = app.clone();
    apply_btn.connect_clicked(move |_| {
        app_for_btn.borrow().apply_mouse(true);
    });
    page.append(&apply_btn);

    let tip = gtk4::Label::new(Some("指针移到边缘即切到 Windows；初次使用两边各点一次 Authorize。卡住时同时按 A S D F。"));
    tip.set_xalign(0.0);
    tip.set_wrap(true);
    tip.add_css_class("dim-label");
    page.append(&tip);

    page.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    page.append(clip_check);
    page.append(clip_status);
    page
}

fn files_page(
    app: &Rc<RefCell<App>>,
    mode_copy: &gtk4::CheckButton,
    mode_move: &gtk4::CheckButton,
    progress: &gtk4::ProgressBar,
    cancel_btn: &gtk4::Button,
    received_label: &gtk4::Label,
    capsule_check: &gtk4::CheckButton,
) -> gtk4::Box {
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    page.set_margin_top(16);
    page.set_margin_bottom(16);
    page.set_margin_start(16);
    page.set_margin_end(16);

    let mode_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    mode_row.append(mode_copy);
    mode_row.append(mode_move);
    page.append(&mode_row);

    let drop_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    drop_box.add_css_class("card");
    drop_box.set_vexpand(true);
    let drop_label = gtk4::Label::new(Some("把文件或文件夹拖到这里\n直接发送到 Windows (Shuttle\\incoming)"));
    drop_label.set_justify(gtk4::Justification::Center);
    drop_label.set_vexpand(true);
    drop_box.append(&drop_label);

    let target = gtk4::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    let app_for_drop = app.clone();
    target.connect_drop(move |_, value, _, _| {
        let Ok(files) = value.get::<gdk::FileList>() else {
            return false;
        };
        let paths: Vec<PathBuf> = files.files().iter().filter_map(|f| f.path()).collect();
        if paths.is_empty() {
            return false;
        }
        app_for_drop.borrow().send_files(paths);
        true
    });
    drop_box.add_controller(target);
    page.append(&drop_box);

    let prog_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    progress.set_hexpand(true);
    prog_row.append(progress);
    prog_row.append(cancel_btn);
    page.append(&prog_row);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let open_inbox = gtk4::Button::with_label("打开接收目录");
    open_inbox.connect_clicked(|_| {
        let dir = config::local_inbox();
        let _ = std::fs::create_dir_all(&dir);
        let _ = Command::new("xdg-open").arg(dir).spawn();
    });
    let toggle_capsule = gtk4::Button::with_label("显示 / 隐藏边缘胶囊");
    let app_for_cap = app.clone();
    toggle_capsule.connect_clicked(move |_| {
        app_for_cap.borrow_mut().toggle_capsule();
    });
    actions.append(&open_inbox);
    actions.append(&toggle_capsule);
    page.append(&actions);

    page.append(capsule_check);
    page.append(received_label);
    page
}

fn wire(app: &Rc<RefCell<App>>) {
    let borrowed = app.borrow();
    for btn in [
        &borrowed.side_left,
        &borrowed.side_right,
        &borrowed.side_top,
        &borrowed.side_bottom,
    ] {
        let app_c = app.clone();
        btn.connect_toggled(move |b| {
            if b.is_active() {
                app_c.borrow().save_settings();
            }
        });
    }
    {
        let app_c = app.clone();
        borrowed.auto_mouse_check.connect_toggled(move |_| {
            app_c.borrow().save_settings();
        });
    }
    {
        let app_c = app.clone();
        borrowed.clip_check.connect_toggled(move |btn| {
            let state = app_c.borrow();
            state.save_settings();
            let _ = state.tx.send(LinuxCmd::SetClipboard(btn.is_active()));
        });
    }
    {
        let app_c = app.clone();
        borrowed.capsule_check.connect_toggled(move |_| {
            app_c.borrow().save_settings();
        });
    }
    for btn in [&borrowed.mode_copy, &borrowed.mode_move] {
        let app_c = app.clone();
        btn.connect_toggled(move |b| {
            if b.is_active() {
                let mut state = app_c.borrow_mut();
                state.save_settings();
                state.refresh_capsule_ui();
            }
        });
    }
    {
        let app_c = app.clone();
        borrowed.cancel_btn.connect_clicked(move |_| {
            app_c.borrow().cancel.store(true, Ordering::Relaxed);
        });
    }
}

impl App {
    fn side(&self) -> String {
        if self.side_right.is_active() {
            "right".into()
        } else if self.side_top.is_active() {
            "top".into()
        } else if self.side_bottom.is_active() {
            "bottom".into()
        } else {
            "left".into()
        }
    }

    fn move_mode(&self) -> bool {
        self.mode_move.is_active()
    }

    fn save_settings(&self) {
        let settings = LinuxSettings {
            peer_side: self.side(),
            move_mode: self.move_mode(),
            sync_clipboard: self.clip_check.is_active(),
            capsule: self.capsule_check.is_active(),
            auto_mouse: self.auto_mouse_check.is_active(),
        };
        let _ = settings.save();
    }

    fn log_line(&self, line: &str) {
        let buf = self.log.buffer();
        let mut end = buf.end_iter();
        if buf.char_count() > 0 {
            buf.insert(&mut end, "\n");
        }
        buf.insert(&mut end, line);
    }

    fn send_files(&self, paths: Vec<PathBuf>) {
        if !self.connected {
            self.log_line("还没收到 Windows 连接，无法发送文件。");
            return;
        }
        let _ = self.tx.send(LinuxCmd::SendFiles {
            paths,
            move_mode: self.move_mode(),
        });
    }

    fn apply_mouse(&self, force_enable: bool) {
        self.save_settings();
        let side = self.side();
        if self.connected {
            let _ = self.tx.send(LinuxCmd::SyncMouse {
                peer_side: side,
                enable: force_enable || self.auto_mouse_check.is_active(),
            });
        } else if !self.peer_ip.is_empty() {
            match lanmouse_linux::apply_and_launch(&self.peer_ip, &side, None, false) {
                Ok(msg) => self.log_line(&msg),
                Err(err) => self.log_line(&format!("Lan Mouse 失败: {err}")),
            }
        } else {
            self.log_line("已保存方向，等 Windows 连入后会自动配置键鼠。");
        }
    }

    fn on_event(&mut self, ev: LinuxEv) {
        match ev {
            LinuxEv::Log(msg) => self.log_line(&msg),
            LinuxEv::PeerConnected { hostname, peer_ip, side } => {
                self.connected = true;
                if !peer_ip.is_empty() {
                    self.peer_ip = peer_ip.clone();
                }
                self.conn_status.set_text(&format!("● 已连接 Windows ({hostname} @ {peer_ip})"));
                self.log_line(&format!("Windows 已连入: {hostname} ({peer_ip})"));
                if self.capsule_check.is_active() {
                    self.show_capsule();
                }
            }
            LinuxEv::PeerDisconnected(reason) => {
                self.connected = false;
                self.progress.set_visible(false);
                self.cancel_btn.set_visible(false);
                self.conn_status.set_text("● 等待 Windows 连入…");
                self.log_line(&format!("连接已断开: {reason}"));
            }
            LinuxEv::Progress { done, total, name } => {
                self.progress.set_visible(true);
                self.cancel_btn.set_visible(true);
                let frac = if total == 0 { 0.0 } else { (done as f64 / total as f64).clamp(0.0, 1.0) };
                self.progress.set_fraction(frac);
                self.progress.set_text(Some(&format!("{name} ({:.0}%)", frac * 100.0)));
            }
            LinuxEv::TransferDone { ok, summary } => {
                self.progress.set_visible(false);
                self.cancel_btn.set_visible(false);
                let prefix = if ok { "" } else { "⚠ " };
                self.log_line(&format!("{prefix}{summary}"));
            }
            LinuxEv::FilesReceived(names) => {
                let count = names.len();
                for name in names {
                    self.received.push_front(name);
                }
                while self.received.len() > 8 {
                    self.received.pop_back();
                }
                let shown: Vec<String> = self.received.iter().take(4).cloned().collect();
                self.received_label.set_text(&format!("最近收到：{}", shown.join("、")));
                self.log_line(&format!("收到 Windows 发来的 {count} 项文件，已存入 ~/Shuttle/incoming"));
            }
            LinuxEv::ClipboardSynced(info) => {
                self.clip_status.set_text(&format!("剪贴板：{info}"));
            }
        }
    }

    fn toggle_capsule(&mut self) {
        if let Some(win) = self.capsule.take() {
            win.close();
            self.capsule_label = None;
            self.capsule_mode_btn = None;
        } else {
            self.show_capsule();
        }
    }

    fn refresh_capsule_ui(&self) {
        let is_move = self.move_mode();
        if let Some(btn) = &self.capsule_mode_btn {
            btn.set_label(if is_move { "模式: 移动" } else { "模式: 复制" });
        }
        if let Some(lbl) = &self.capsule_label {
            lbl.set_text(if is_move {
                "拖到这里\n移动到 Windows"
            } else {
                "拖到这里\n复制到 Windows"
            });
        }
    }

    fn show_capsule(&mut self) {
        if self.capsule.is_some() {
            return;
        }
        let win = gtk4::Window::new();
        win.set_title(Some("穿梭传送"));
        win.set_decorated(false);
        win.set_default_size(210, 108);

        let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        vbox.set_margin_top(8);
        vbox.set_margin_bottom(10);
        vbox.set_margin_start(10);
        vbox.set_margin_end(10);

        let mode_btn = gtk4::Button::with_label(if self.move_mode() {
            "模式: 移动"
        } else {
            "模式: 复制"
        });
        let mode_copy = self.mode_copy.clone();
        let mode_move = self.mode_move.clone();
        mode_btn.connect_clicked(move |_| {
            if mode_move.is_active() {
                mode_copy.set_active(true);
            } else {
                mode_move.set_active(true);
            }
        });
        vbox.append(&mode_btn);

        let label = gtk4::Label::new(Some(if self.move_mode() {
            "拖到这里\n移动到 Windows"
        } else {
            "拖到这里\n复制到 Windows"
        }));
        label.set_justify(gtk4::Justification::Center);
        label.set_vexpand(true);
        vbox.append(&label);
        win.set_child(Some(&vbox));

        let target = gtk4::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let tx = self.tx.clone();
        let mode_move_drop = self.mode_move.clone();
        target.connect_drop(move |_, value, _, _| {
            let Ok(files) = value.get::<gdk::FileList>() else {
                return false;
            };
            let paths: Vec<PathBuf> = files.files().iter().filter_map(|f| f.path()).collect();
            if paths.is_empty() {
                return false;
            }
            let _ = tx.send(LinuxCmd::SendFiles {
                paths,
                move_mode: mode_move_drop.is_active(),
            });
            true
        });
        win.add_controller(target);

        let side = self.side();
        win.present();
        glib::timeout_add_local_once(Duration::from_millis(250), move || place_capsule(&side));
        self.capsule = Some(win);
        self.capsule_label = Some(label);
        self.capsule_mode_btn = Some(mode_btn);
    }
}

fn place_capsule(side: &str) {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() {
        return;
    }
    let Some(display) = gdk::Display::default() else { return };
    let Some(monitor) = display.monitors().item(0).and_downcast::<gdk::Monitor>() else { return };
    let geo = monitor.geometry();
    let (x, y) = match side {
        "left" => (geo.x() + 36, geo.y() + (geo.height() - 108) / 2),
        "right" => (geo.x() + geo.width() - 246, geo.y() + (geo.height() - 108) / 2),
        "top" => (geo.x() + (geo.width() - 210) / 2, geo.y() + 36),
        _ => (geo.x() + (geo.width() - 210) / 2, geo.y() + geo.height() - 150),
    };
    for rule in [
        "float, title:^(穿梭传送)$",
        "nofocus, title:^(穿梭传送)$",
        "pin, title:^(穿梭传送)$",
    ] {
        let _ = Command::new("hyprctl").args(["keyword", "windowrulev2", rule]).status();
    }
    let _ = Command::new("hyprctl")
        .args(["dispatch", &format!("movewindowpixel exact {x} {y},title:^(穿梭传送)$")])
        .status();
}
