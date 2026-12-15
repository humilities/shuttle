use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, UNIX_EPOCH};

use gtk4::gio;
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use libadwaita as adw;
use libadwaita::prelude::*;

use shuttle::config::{self, Settings};
use shuttle::discover::{self, HostSeen};
use shuttle::paths::{self, Entry, human_size, parent_path};
use shuttle::session::Link;
use shuttle::worker::{self, Cmd, Ev};

struct App {
    window: adw::ApplicationWindow,
    host: gtk4::Entry,
    user: gtk4::Entry,
    password: gtk4::PasswordEntry,
    port: gtk4::SpinButton,
    log: gtk4::TextView,
    url: gtk4::Label,
    hosts: gtk4::ListBox,
    warning: gtk4::Label,
    status: gtk4::Label,
    local_list: gtk4::ListBox,
    remote_list: gtk4::ListBox,
    local_entry: gtk4::Entry,
    remote_entry: gtk4::Entry,
    progress: gtk4::ProgressBar,
    tools: gtk4::Box,
    side_left: gtk4::CheckButton,
    side_right: gtk4::CheckButton,
    side_top: gtk4::CheckButton,
    side_bottom: gtk4::CheckButton,
    capsule_check: gtk4::CheckButton,
    clip_check: gtk4::CheckButton,
    tx: tokio::sync::mpsc::UnboundedSender<Cmd>,
    cancel: Arc<AtomicBool>,
    local_path: PathBuf,
    remote_path: String,
    remote_home: String,
    remote_cache: Vec<Entry>,
    os_name: String,
    generation: u64,
    show_hidden: bool,
    last_progress: Instant,
    capsule: Option<gtk4::Window>,
    clip_started: bool,
    scan_tx: mpsc::Sender<Vec<HostSeen>>,
}

pub fn run() {
    let application = adw::Application::new(Some("page.shuttle.Shuttle"), gio::ApplicationFlags::default());
    application.connect_activate(build);
    application.run();
}

fn build(application: &adw::Application) {
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::PreferDark);
    let settings = Settings::load();
    let _ = config::ensure_local_dirs();
    let cancel = Arc::new(AtomicBool::new(false));
    let (ev_tx, ev_rx) = mpsc::channel();
    let cmd_tx = worker::spawn(ev_tx, cancel.clone());
    let (scan_tx, scan_rx) = mpsc::channel::<Vec<HostSeen>>();

    let window = adw::ApplicationWindow::new(application);
    window.set_title(Some("穿梭"));
    window.set_default_size(1100, 720);

    let host = gtk4::Entry::new();
    host.set_placeholder_text(Some("Windows 的 IP，例如 192.168.1.20"));
    host.set_text(&settings.peer_host);
    let user = gtk4::Entry::new();
    user.set_placeholder_text(Some("Windows 账户名，不是邮箱"));
    user.set_text(&settings.peer_user);
    let password = gtk4::PasswordEntry::new();
    password.set_show_peek_icon(true);
    let port = gtk4::SpinButton::with_range(1.0, 65535.0, 1.0);
    port.set_value(settings.peer_port as f64);

    let log = gtk4::TextView::new();
    log.set_editable(false);
    log.set_monospace(true);
    log.set_wrap_mode(gtk4::WrapMode::WordChar);
    let url = gtk4::Label::new(Some("安装脚本还没生成"));
    url.set_selectable(true);
    url.set_wrap(true);
    url.set_xalign(0.0);
    let hosts = gtk4::ListBox::new();
    hosts.set_selection_mode(gtk4::SelectionMode::Single);
    hosts.add_css_class("boxed-list");
    let warning = gtk4::Label::new(None);
    warning.set_wrap(true);
    warning.set_xalign(0.0);
    warning.add_css_class("warning");
    let me = discover::local_ipv4(None);
    if discover::looks_like_hotspot(&me) {
        warning.set_text("这台电脑现在像是在手机热点上。热点经常隔离设备，脚本跑完如果还是超时，就改用同一个路由器或网线直连。");
    } else {
        warning.set_visible(false);
    }

    let status = gtk4::Label::new(Some("还没连接"));
    status.set_xalign(0.0);
    let local_list = gtk4::ListBox::new();
    local_list.set_selection_mode(gtk4::SelectionMode::Multiple);
    local_list.set_activate_on_single_click(false);
    let remote_list = gtk4::ListBox::new();
    remote_list.set_selection_mode(gtk4::SelectionMode::Multiple);
    remote_list.set_activate_on_single_click(false);
    let local_entry = gtk4::Entry::new();
    let remote_entry = gtk4::Entry::new();
    let progress = gtk4::ProgressBar::new();
    progress.set_show_text(true);
    let tools = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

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
    let capsule_check = gtk4::CheckButton::with_label("连接后显示传送胶囊");
    capsule_check.set_active(settings.capsule);
    let clip_check = gtk4::CheckButton::with_label("同步文字剪贴板");
    clip_check.set_active(settings.clipboard);

    let app = Rc::new(RefCell::new(App {
        window: window.clone(),
        host: host.clone(),
        user: user.clone(),
        password: password.clone(),
        port: port.clone(),
        log: log.clone(),
        url: url.clone(),
        hosts: hosts.clone(),
        warning,
        status: status.clone(),
        local_list: local_list.clone(),
        remote_list: remote_list.clone(),
        local_entry: local_entry.clone(),
        remote_entry: remote_entry.clone(),
        progress: progress.clone(),
        tools: tools.clone(),
        side_left: side_left.clone(),
        side_right: side_right.clone(),
        side_top: side_top.clone(),
        side_bottom: side_bottom.clone(),
        capsule_check: capsule_check.clone(),
        clip_check: clip_check.clone(),
        tx: cmd_tx,
        cancel,
        local_path: home_dir(),
        remote_path: String::new(),
        remote_home: String::new(),
        remote_cache: Vec::new(),
        os_name: String::new(),
        generation: 0,
        show_hidden: false,
        last_progress: Instant::now(),
        capsule: None,
        clip_started: false,
        scan_tx: scan_tx.clone(),
    }));

    let stack = adw::ViewStack::new();
    stack.add_titled(&connect_page(&app, &host, &user, &password, &port, &log, &url, &hosts), Some("connect"), "连接");
    stack.add_titled(&input_page(&app, &side_left, &side_right, &side_top, &side_bottom), Some("input"), "键鼠");
    stack.add_titled(
        &files_page(&app, &status, &local_list, &remote_list, &local_entry, &remote_entry, &progress, &tools, &capsule_check, &clip_check),
        Some("files"),
        "文件",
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
    app.borrow_mut().reload_local();
    app.borrow().log_line(&format!("本机地址 {me}。SSH 服务已在这台 Fedora 上监听。先在 Windows 上跑安装脚本，再点连接。"));
    window.present();

    if std::env::var_os("SHUTTLE_NO_SCAN").is_none() {
        std::thread::spawn(move || {
            let _ = scan_tx.send(discover::scan_lan());
        });
    }
    let app_timer = app.clone();
    let shown = Cell::new(false);
    glib::timeout_add_local(Duration::from_millis(16), move || {
        while let Ok(event) = ev_rx.try_recv() {
            app_timer.borrow_mut().on_event(event);
        }
        while let Ok(found) = scan_rx.try_recv() {
            app_timer.borrow_mut().show_hosts(found);
        }
        if !shown.get() {
            shown.set(true);
        }
        glib::ControlFlow::Continue
    });
    if std::env::var_os("SHUTTLE_SMOKE").is_some() {
        glib::timeout_add_local(Duration::from_millis(800), || {
            std::process::exit(0);
        });
    }
    let app_close = app.clone();
    window.connect_close_request(move |_| {
        let _ = app_close.borrow().tx.send(Cmd::Shutdown);
        glib::Propagation::Proceed
    });
}

fn connect_page(
    app: &Rc<RefCell<App>>,
    host: &gtk4::Entry,
    user: &gtk4::Entry,
    password: &gtk4::PasswordEntry,
    port: &gtk4::SpinButton,
    log: &gtk4::TextView,
    url: &gtk4::Label,
    hosts: &gtk4::ListBox,
) -> gtk4::Box {
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    page.set_margin_top(16);
    page.set_margin_bottom(16);
    page.set_margin_start(16);
    page.set_margin_end(16);
    let title = gtk4::Label::new(Some("先让 Windows 开 SSH，再从这里连过去"));
    title.add_css_class("title-2");
    title.set_xalign(0.0);
    page.append(&title);
    page.append(&app.borrow().warning);
    let script = gtk4::Button::with_label("生成 Windows 安装脚本");
    script.add_css_class("suggested-action");
    let app_script = app.clone();
    script.connect_clicked(move |_| app_script.borrow().make_script());
    page.append(&script);
    page.append(url);
    let hint = gtk4::Label::new(Some("在 Windows 开始菜单打开「终端(管理员)」，把下载的脚本执行一次。脚本会打开 OpenSSH、放行防火墙、装上密钥，并放一个可以拖文件的胶囊。也可以把脚本用微信发到 Windows。"));
    hint.set_wrap(true);
    hint.set_xalign(0.0);
    hint.add_css_class("dim-label");
    page.append(&hint);

    let form = gtk4::Grid::new();
    form.set_column_spacing(8);
    form.set_row_spacing(8);
    form.attach(&gtk4::Label::new(Some("地址")), 0, 0, 1, 1);
    form.attach(host, 1, 0, 1, 1);
    form.attach(&gtk4::Label::new(Some("用户名")), 0, 1, 1, 1);
    form.attach(user, 1, 1, 1, 1);
    form.attach(&gtk4::Label::new(Some("密码")), 0, 2, 1, 1);
    form.attach(password, 1, 2, 1, 1);
    form.attach(&gtk4::Label::new(Some("端口")), 0, 3, 1, 1);
    form.attach(port, 1, 3, 1, 1);
    host.set_hexpand(true);
    page.append(&form);

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let connect = gtk4::Button::with_label("连接");
    connect.add_css_class("suggested-action");
    let app_connect = app.clone();
    connect.connect_clicked(move |_| app_connect.borrow().connect_peer());
    let scan = gtk4::Button::with_label("重新扫描局域网");
    let app_scan = app.clone();
    scan.connect_clicked(move |_| app_scan.borrow().rescan());
    row.append(&connect);
    row.append(&scan);
    page.append(&row);
    page.append(hosts);
    let scroll = gtk4::ScrolledWindow::new();
    scroll.set_vexpand(true);
    scroll.set_child(Some(log));
    page.append(&scroll);
    page
}

fn input_page(
    app: &Rc<RefCell<App>>,
    left: &gtk4::CheckButton,
    right: &gtk4::CheckButton,
    top: &gtk4::CheckButton,
    bottom: &gtk4::CheckButton,
) -> gtk4::Box {
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    page.set_margin_top(16);
    page.set_margin_bottom(16);
    page.set_margin_start(16);
    page.set_margin_end(16);
    let title = gtk4::Label::new(Some("键鼠穿梭"));
    title.add_css_class("title-2");
    title.set_xalign(0.0);
    page.append(&title);
    let note = gtk4::Label::new(Some("鼠标移到屏幕边缘就会进到另一台，键盘跟着走。这一层用 Lan Mouse，它是 Rust 写的，走局域网而不是 SSH，所以光标不会拖。两边都要点一次 Authorize。指针卡住时同时按 A S D F。"));
    note.set_wrap(true);
    note.set_xalign(0.0);
    page.append(&note);
    page.append(left);
    page.append(right);
    page.append(top);
    page.append(bottom);
    let button = gtk4::Button::with_label("启用键鼠穿梭");
    button.add_css_class("suggested-action");
    let app_button = app.clone();
    button.connect_clicked(move |_| app_button.borrow().enable_mouse());
    page.append(&button);
    page
}

fn files_page(
    app: &Rc<RefCell<App>>,
    status: &gtk4::Label,
    local_list: &gtk4::ListBox,
    remote_list: &gtk4::ListBox,
    local_entry: &gtk4::Entry,
    remote_entry: &gtk4::Entry,
    progress: &gtk4::ProgressBar,
    tools: &gtk4::Box,
    capsule_check: &gtk4::CheckButton,
    clip_check: &gtk4::CheckButton,
) -> gtk4::Box {
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    page.set_margin_top(8);
    page.set_margin_bottom(8);
    page.set_margin_start(8);
    page.set_margin_end(8);
    add_tool(app, tools, "上传到 Windows", |app| app.borrow().upload_selected());
    add_tool(app, tools, "下载到本机", |app| app.borrow().download_selected());
    add_tool(app, tools, "新建文件夹", |app| app.borrow().mkdir_focused());
    add_tool(app, tools, "删除", |app| app.borrow().delete_focused());
    add_tool(app, tools, "刷新", |app| {
        let mut app = app.borrow_mut();
        app.reload_local();
        app.request_remote();
    });
    add_tool(app, tools, "挂载到 Dolphin", |app| app.borrow().mount_remote());
    add_tool(app, tools, "卸载", |app| app.borrow().unmount_remote());
    add_tool(app, tools, "打开收件箱", |_| open_path(&config::local_inbox()));
    let cancel = gtk4::Button::with_label("取消");
    cancel.set_visible(false);
    let app_cancel = app.clone();
    cancel.connect_clicked(move |_| app_cancel.borrow().cancel.store(true, Ordering::Relaxed));
    tools.append(&cancel);
    tools.append(capsule_check);
    tools.append(clip_check);
    page.append(tools);
    let hint = gtk4::Label::new(Some("左右互拖会复制。把文件拖到屏幕边缘的胶囊，会进 Windows 的 Shuttle\\from-fedora。Windows 上的胶囊会把文件送回本机 Shuttle/incoming。"));
    hint.set_wrap(true);
    hint.set_xalign(0.0);
    hint.add_css_class("dim-label");
    page.append(&hint);
    page.append(status);
    let paned = gtk4::Paned::new(gtk4::Orientation::Horizontal);
    paned.set_vexpand(true);
    paned.set_start_child(Some(&pane(local_entry, local_list)));
    paned.set_end_child(Some(&pane(remote_entry, remote_list)));
    paned.set_resize_start_child(true);
    paned.set_resize_end_child(true);
    paned.set_position(520);
    page.append(&paned);
    page.append(progress);
    page
}

fn add_tool(app: &Rc<RefCell<App>>, tools: &gtk4::Box, label: &str, action: impl Fn(&Rc<RefCell<App>>) + 'static) {
    let button = gtk4::Button::with_label(label);
    let app = app.clone();
    button.connect_clicked(move |_| action(&app));
    tools.append(&button);
}

fn pane(entry: &gtk4::Entry, list: &gtk4::ListBox) -> gtk4::Box {
    let column = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    column.append(entry);
    let scroll = gtk4::ScrolledWindow::new();
    scroll.set_vexpand(true);
    scroll.set_child(Some(list));
    column.append(&scroll);
    column
}

fn wire(app: &Rc<RefCell<App>>) {
    let local = app.borrow().local_list.clone();
    let remote = app.borrow().remote_list.clone();
    enable_drag(local.clone(), "local");
    enable_drag(remote.clone(), "remote");
    enable_drop(local.clone(), app.clone(), "local");
    enable_drop(remote, app.clone(), "remote");

    let app_local = app.clone();
    local.connect_row_activated(move |_, row| app_local.borrow_mut().activate_row(row, true));
    let app_remote = app.clone();
    app.borrow().remote_list.connect_row_activated(move |_, row| app_remote.borrow_mut().activate_row(row, false));

    let app_path = app.clone();
    app.borrow().local_entry.connect_activate(move |entry| {
        let text = entry.text().to_string();
        app_path.borrow_mut().open_local(PathBuf::from(text));
    });
    let app_rpath = app.clone();
    app.borrow().remote_entry.connect_activate(move |entry| {
        let text = entry.text().to_string();
        app_rpath.borrow_mut().open_remote(text);
    });
    let app_hosts = app.clone();
    app.borrow().hosts.connect_row_activated(move |_, row| {
        if let Some(ip) = row_string(row, "ip") {
            app_hosts.borrow().host.set_text(&ip);
        }
    });
}

impl App {
    fn log_line(&self, line: &str) {
        let buffer = self.log.buffer();
        let mut end = buffer.end_iter();
        buffer.insert(&mut end, &format!("{line}\n"));
    }

    fn side(&self) -> String {
        if self.side_left.is_active() {
            return "left".into();
        }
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

    fn save_settings(&self) {
        let settings = Settings {
            peer_host: self.host.text().to_string(),
            peer_user: self.user.text().to_string(),
            peer_port: self.port.value() as u16,
            peer_side: self.side(),
            clipboard: self.clip_check.is_active(),
            capsule: self.capsule_check.is_active(),
        };
        let _ = settings.save();
    }

    fn make_script(&self) {
        let pubkey = match config::ensure_keypair() {
            Ok(key) => key,
            Err(err) => {
                self.log_line(&err.to_string());
                return;
            }
        };
        let peer = self.host.text().to_string();
        let ip = discover::local_ipv4(if peer.is_empty() { None } else { Some(peer.as_str()) });
        let bytes = match shuttle::windows::installer_bytes(&ip, &self.side(), &pubkey) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.log_line(&err);
                return;
            }
        };
        if let Err(err) = std::fs::write(config::script_path(), &bytes) {
            self.log_line(&err.to_string());
        }
        copy_text(&String::from_utf8_lossy(&bytes[3..]));
        match shuttle::serve::start(bytes) {
            Ok(share) => {
                let url = format!("http://{ip}:{}/{} /Install-Shuttle.ps1", share.port, share.token);
                let shown = format!("http://{ip}:{}/{}/Install-Shuttle.ps1", share.port, share.token);
                let _ = url;
                self.url.set_text(&format!("在 Windows 浏览器打开：{shown}"));
                self.log_line(&format!("安装脚本已复制，也写在 {}", config::script_path().display()));
            }
            Err(err) => self.log_line(&format!("没能打开下载服务: {err}")),
        }
        self.save_settings();
    }

    fn connect_peer(&self) {
        let host = self.host.text().trim().to_string();
        let user = self.user.text().trim().to_string();
        if host.is_empty() || user.is_empty() {
            self.log_line("先填 Windows 的地址和用户名。");
            return;
        }
        let password = self.password.text().to_string();
        let link = Link {
            host,
            user,
            port: self.port.value() as u16,
            key_path: config::key_path(),
            known_hosts: config::known_hosts_path(),
            password: if password.is_empty() { None } else { Some(password) },
        };
        self.log_line(&format!("正在连接 {}@{} …", link.user, link.host));
        self.save_settings();
        let _ = self.tx.send(Cmd::Connect(link));
    }

    fn rescan(&self) {
        self.log_line("正在扫描局域网…");
        let tx = self.scan_tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(discover::scan_lan());
        });
    }

    fn show_hosts(&mut self, found: Vec<HostSeen>) {
        while let Some(row) = self.hosts.row_at_index(0) {
            self.hosts.remove(&row);
        }
        if found.is_empty() {
            self.log_line("局域网里没有发现会响应的机器。");
            return;
        }
        for host in &found {
            let row = gtk4::ListBoxRow::new();
            let label = gtk4::Label::new(Some(&host.label()));
            label.set_xalign(0.0);
            label.set_margin_top(6);
            label.set_margin_bottom(6);
            label.set_margin_start(8);
            row.set_child(Some(&label));
            set_row_string(&row, "ip", host.ip.clone());
            self.hosts.append(&row);
        }
        if self.host.text().is_empty() && found.len() == 1 {
            self.host.set_text(&found[0].ip);
        }
        self.log_line(&format!("扫描到 {} 台设备。点一行可以填进地址。", found.len()));
    }

    fn enable_mouse(&self) {
        let host = self.host.text().trim().to_string();
        if host.is_empty() {
            self.log_line("先在连接页填上 Windows 的 IP。");
            return;
        }
        self.save_settings();
        match shuttle::lanmouse::write_local_config(&host, &self.side()) {
            Ok(path) => self.log_line(&format!("已写入 {}", path.display())),
            Err(err) => {
                self.log_line(&err.to_string());
                return;
            }
        }
        match shuttle::lanmouse::launch() {
            Ok(message) => self.log_line(&message),
            Err(err) => self.log_line(&err.to_string()),
        }
    }

    fn reload_local(&mut self) {
        if !self.local_path.is_dir() {
            self.local_path = home_dir();
        }
        let entries = list_local(&self.local_path, self.show_hidden);
        let parent = parent_local(&self.local_path);
        fill_list(&self.local_list, parent.as_deref(), &entries);
        self.local_entry.set_text(&self.local_path.to_string_lossy());
    }

    fn request_remote(&mut self) {
        if self.remote_path.is_empty() {
            return;
        }
        self.generation += 1;
        let _ = self.tx.send(Cmd::List {
            generation: self.generation,
            path: self.remote_path.clone(),
        });
    }

    fn open_local(&mut self, path: PathBuf) {
        if path.is_dir() {
            self.local_path = path;
            self.reload_local();
        }
    }

    fn open_remote(&mut self, path: String) {
        self.remote_path = path;
        self.request_remote();
    }

    fn activate_row(&mut self, row: &gtk4::ListBoxRow, local: bool) {
        let Some(path) = row_string(row, "path") else { return };
        let is_dir = row_bool(row, "dir");
        if local {
            if is_dir {
                self.open_local(PathBuf::from(path));
            } else {
                open_path(Path::new(&path));
            }
        } else if is_dir {
            self.open_remote(path);
        } else {
            let inbox = config::local_inbox();
            let _ = self.tx.send(Cmd::Download {
                remotes: vec![path],
                local_dir: inbox.clone(),
            });
            self.log_line("正在把这个文件下载到 Shuttle/incoming");
        }
    }

    fn upload_selected(&self) {
        let paths = selected(&self.local_list);
        if paths.is_empty() || self.remote_path.is_empty() {
            return;
        }
        self.confirm_transfer("上传", paths.len(), &self.remote_path, paths, true);
    }

    fn download_selected(&self) {
        let paths = selected(&self.remote_list);
        if paths.is_empty() {
            return;
        }
        let dest = self.local_path.to_string_lossy().to_string();
        self.confirm_transfer("下载", paths.len(), &dest, paths, false);
    }

    fn confirm_transfer(&self, verb: &str, count: usize, dest: &str, paths: Vec<String>, upload: bool) {
        let dialog = adw::AlertDialog::new(Some(&format!("{verb} {count} 项")), Some(&format!("目标：{dest}\n同名文件会覆盖。")));
        dialog.add_response("no", "取消");
        dialog.add_response("yes", "继续");
        let tx = self.tx.clone();
        let remote = dest.to_string();
        let local = self.local_path.clone();
        dialog.connect_response(None, move |_, response| {
            if response != "yes" {
                return;
            }
            if upload {
                let _ = tx.send(Cmd::Upload {
                    locals: paths.iter().map(PathBuf::from).collect(),
                    remote_dir: remote.clone(),
                });
            } else {
                let _ = tx.send(Cmd::Download {
                    remotes: paths.clone(),
                    local_dir: local.clone(),
                });
            }
        });
        dialog.present(Some(&self.window));
    }

    fn mkdir_focused(&self) {
        if self.remote_path.is_empty() {
            return;
        }
        let dialog = gtk4::Entry::new();
        dialog.set_placeholder_text(Some("文件夹名称"));
        let popup = gtk4::Window::new();
        popup.set_title(Some("新建文件夹"));
        popup.set_transient_for(Some(&self.window));
        popup.set_modal(true);
        let box_ = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        box_.set_margin_top(12);
        box_.set_margin_bottom(12);
        box_.set_margin_start(12);
        box_.set_margin_end(12);
        box_.append(&dialog);
        let button = gtk4::Button::with_label("创建");
        let tx = self.tx.clone();
        let parent = self.remote_path.clone();
        let popup2 = popup.clone();
        button.connect_clicked(move |_| {
            let name = dialog.text().to_string();
            if let Ok(path) = paths::sftp_join(&parent, &[name.trim()]) {
                let _ = tx.send(Cmd::Mkdir(path));
            }
            popup2.close();
        });
        box_.append(&button);
        popup.set_child(Some(&box_));
        popup.present();
    }

    fn delete_focused(&self) {
        let paths = selected(&self.remote_list);
        if paths.is_empty() {
            return;
        }
        let tx = self.tx.clone();
        let dialog = adw::AlertDialog::new(Some("删除"), Some(&format!("删除远程的 {} 项？", paths.len())));
        dialog.add_response("no", "取消");
        dialog.add_response("yes", "删除");
        dialog.connect_response(None, move |_, response| {
            if response == "yes" {
                let _ = tx.send(Cmd::Delete(paths.clone()));
            }
        });
        dialog.present(Some(&self.window));
    }

    fn mount_remote(&self) {
        if self.remote_home.is_empty() {
            self.log_line("先连接，再挂载。");
            return;
        }
        let result = shuttle::mount::mount_sshfs(
            &self.host.text(),
            &self.user.text(),
            self.port.value() as u16,
            &self.remote_home,
            &config::key_path(),
            &config::known_hosts_path(),
            &config::mount_point(),
            self.os_name == "windows",
        );
        match result {
            Ok(()) => {
                self.log_line(&format!("已挂载到 {}，可以用 Dolphin 拖文件。", config::mount_point().display()));
                open_path(&config::mount_point());
            }
            Err(err) => self.log_line(&err.to_string()),
        }
    }

    fn unmount_remote(&self) {
        match shuttle::mount::unmount(&config::mount_point()) {
            Ok(()) => self.log_line("已卸载"),
            Err(err) => self.log_line(&err.to_string()),
        }
    }

    fn transfer(&self, from: &str, paths: Vec<String>, dest: String) {
        if from == "local" {
            self.confirm_transfer("上传", paths.len(), &dest, paths, true);
        } else if from == "remote" {
            let local = if dest.is_empty() { self.local_path.clone() } else { PathBuf::from(&dest) };
            let tx = self.tx.clone();
            let dialog = adw::AlertDialog::new(Some(&format!("下载 {} 项", paths.len())), Some("同名文件会覆盖。"));
            dialog.add_response("no", "取消");
            dialog.add_response("yes", "继续");
            dialog.connect_response(None, move |_, response| {
                if response == "yes" {
                    let _ = tx.send(Cmd::Download { remotes: paths.clone(), local_dir: local.clone() });
                }
            });
            dialog.present(Some(&self.window));
        }
    }

    fn copy_local_files(&mut self, paths: &[String], dest: &str) {
        let dest = PathBuf::from(dest);
        for path in paths {
            let _ = copy_into(Path::new(path), &dest);
        }
        self.reload_local();
    }

    fn on_event(&mut self, event: Ev) {
        match event {
            Ev::Log(text) => self.log_line(&text),
            Ev::Connected { home, os_name, auth: _ } => {
                self.remote_home = home.clone();
                self.remote_path = home;
                self.os_name = os_name;
                self.status.set_text("已连接");
                self.request_remote();
                if self.capsule_check.is_active() {
                    self.show_capsule();
                }
                if self.clip_check.is_active() {
                    self.start_clip();
                }
            }
            Ev::ConnectFailed(text) => self.log_line(&text),
            Ev::Listed { generation, path, entries } => {
                if generation != self.generation {
                    return;
                }
                self.remote_path = path.clone();
                self.remote_cache = entries;
                self.render_remote();
                self.remote_entry.set_text(&path);
                self.status.set_text("已连接");
            }
            Ev::ListFailed(text) => self.log_line(&text),
            Ev::Progress { done, total, name } => {
                let now = Instant::now();
                if done != total && now.duration_since(self.last_progress) < Duration::from_millis(50) {
                    return;
                }
                self.last_progress = now;
                let fraction = if total == 0 { 0.0 } else { done as f64 / total as f64 };
                self.progress.set_fraction(fraction.clamp(0.0, 1.0));
                self.progress.set_text(Some(&name));
                self.tools.set_sensitive(false);
            }
            Ev::TaskDone(text) => {
                self.log_line(&text);
                self.progress.set_fraction(0.0);
                self.progress.set_text(Some(""));
                self.tools.set_sensitive(true);
                self.reload_local();
                self.request_remote();
            }
            Ev::TaskFailed(text) => {
                self.log_line(&text);
                self.tools.set_sensitive(true);
            }
            Ev::Arrived(name) => {
                self.log_line(&format!("{name} 已到本机 Shuttle/incoming"));
                self.reload_local();
            }
        }
    }

    fn render_remote(&self) {
        let shown: Vec<_> = self
            .remote_cache
            .iter()
            .filter(|entry| self.show_hidden || !entry.name.starts_with('.'))
            .cloned()
            .collect();
        let parent = parent_path(&self.remote_path);
        fill_list(&self.remote_list, parent.as_deref(), &shown);
    }

    fn show_capsule(&mut self) {
        if self.capsule.is_some() {
            return;
        }
        let window = gtk4::Window::new();
        window.set_title(Some("穿梭传送"));
        window.set_decorated(false);
        window.set_default_size(210, 96);
        let label = gtk4::Label::new(Some("拖到这里\n送到 Windows"));
        label.set_margin_top(16);
        label.set_margin_bottom(16);
        label.set_margin_start(16);
        label.set_margin_end(16);
        window.set_child(Some(&label));
        let target = gtk4::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let tx = self.tx.clone();
        let home = self.remote_home.clone();
        target.connect_drop(move |_, value, _, _| {
            let Ok(files) = value.get::<gdk::FileList>() else { return false };
            let paths: Vec<PathBuf> = files.files().iter().filter_map(|file| file.path()).collect();
            if paths.is_empty() {
                return false;
            }
            let remote_dir = paths::sftp_join(&home, &["Shuttle", "from-fedora"]).unwrap_or(home.clone());
            let _ = tx.send(Cmd::Upload { locals: paths, remote_dir });
            true
        });
        window.add_controller(target);
        let side = self.side();
        window.present();
        glib::timeout_add_local_once(Duration::from_millis(250), move || place_capsule(&side));
        self.capsule = Some(window);
    }

    fn start_clip(&mut self) {
        if self.clip_started {
            return;
        }
        self.clip_started = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || watch_clipboard(tx));
    }
}

fn watch_clipboard(tx: tokio::sync::mpsc::UnboundedSender<Cmd>) {
    let mut child = match std::process::Command::new("wl-paste")
        .args(["--type", "text", "--watch", "sh", "-c", "base64 -w0; echo"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return,
    };
    let Some(stdout) = child.stdout.take() else { return };
    let reader = std::io::BufReader::new(stdout);
    use std::io::BufRead;
    let mut first = true;
    for line in reader.lines() {
        let Ok(line) = line else { break };
        if first {
            first = false;
            continue;
        }
        let Ok(bytes) = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, line.trim()) else { continue };
        let Ok(text) = String::from_utf8(bytes) else { continue };
        if text.is_empty() || text.len() > 500_000 {
            continue;
        }
        if tx.send(Cmd::PushClip(text)).is_err() {
            break;
        }
    }
}

fn enable_drag(list: gtk4::ListBox, side: &'static str) {
    let source = gtk4::DragSource::new();
    source.set_actions(gdk::DragAction::COPY);
    let list_for_drag = list.clone();
    source.connect_prepare(move |_, _, _| {
        let paths = selected(&list_for_drag);
        if paths.is_empty() {
            return None;
        }
        let mut payload = side.to_string();
        for path in paths {
            payload.push('\0');
            payload.push_str(&path);
        }
        Some(gdk::ContentProvider::for_value(&payload.to_value()))
    });
    list.add_controller(source);
}

fn enable_drop(list: gtk4::ListBox, app: Rc<RefCell<App>>, side: &'static str) {
    let target = gtk4::DropTarget::new(glib::Type::STRING, gdk::DragAction::COPY);
    target.set_types(&[glib::Type::STRING, gdk::FileList::static_type()]);
    let list_for_drop = list.clone();
    target.connect_drop(move |_, value, _x, y| {
        let dest = drop_dest(&list_for_drop, y, &app.borrow());
        if let Ok(text) = value.get::<String>() {
            let mut parts = text.split('\0');
            let from = parts.next().unwrap_or("");
            let paths: Vec<String> = parts.filter(|item| !item.is_empty()).map(|item| item.to_string()).collect();
            if from == side || paths.is_empty() {
                return false;
            }
            app.borrow().transfer(from, paths, dest);
            return true;
        }
        if let Ok(files) = value.get::<gdk::FileList>() {
            let paths: Vec<String> = files.files().iter().filter_map(|file| file.path()).map(|path| path.to_string_lossy().to_string()).collect();
            if paths.is_empty() {
                return false;
            }
            if side == "remote" {
                app.borrow().transfer("local", paths, dest);
            } else {
                app.borrow_mut().copy_local_files(&paths, &dest);
            }
            return true;
        }
        false
    });
    list.add_controller(target);
}

fn drop_dest(list: &gtk4::ListBox, y: f64, app: &App) -> String {
    if let Some(row) = list.row_at_y(y as i32) {
        if row_bool(&row, "dir") {
            if let Some(path) = row_string(&row, "path") {
                return path;
            }
        }
    }
    if list == &app.remote_list {
        app.remote_path.clone()
    } else {
        app.local_path.to_string_lossy().to_string()
    }
}

fn selected(list: &gtk4::ListBox) -> Vec<String> {
    let mut out = Vec::new();
    let mut index = 0;
    while let Some(row) = list.row_at_index(index) {
        index += 1;
        if !row.is_selected() || row_bool(&row, "up") {
            continue;
        }
        if let Some(path) = row_string(&row, "path") {
            out.push(path);
        }
    }
    out
}

fn fill_list(list: &gtk4::ListBox, parent: Option<&str>, entries: &[Entry]) {
    while let Some(row) = list.row_at_index(0) {
        list.remove(&row);
    }
    if let Some(parent) = parent {
        list.append(&row_widget("..", "", "", parent, true, true));
    }
    for entry in entries {
        list.append(&row_widget(
            &entry.name,
            &human_size(entry.size),
            &fmt_time(entry.mtime),
            &entry.path,
            entry.is_dir,
            false,
        ));
    }
}

fn row_widget(name: &str, size: &str, time: &str, path: &str, is_dir: bool, up: bool) -> gtk4::ListBoxRow {
    let row = gtk4::ListBoxRow::new();
    let box_ = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    box_.set_margin_top(4);
    box_.set_margin_bottom(4);
    box_.set_margin_start(8);
    box_.set_margin_end(8);
    let icon_name = if is_dir { "folder-symbolic" } else { "text-x-generic-symbolic" };
    let icon = gtk4::Image::from_icon_name(icon_name);
    let label = gtk4::Label::new(Some(name));
    label.set_xalign(0.0);
    label.set_hexpand(true);
    let size_label = gtk4::Label::new(Some(size));
    size_label.add_css_class("dim-label");
    let time_label = gtk4::Label::new(Some(time));
    time_label.add_css_class("dim-label");
    box_.append(&icon);
    box_.append(&label);
    box_.append(&size_label);
    box_.append(&time_label);
    row.set_child(Some(&box_));
    set_row_string(&row, "path", path.to_string());
    set_row_bool(&row, "dir", is_dir);
    set_row_bool(&row, "up", up);
    row
}

fn set_row_string(row: &gtk4::ListBoxRow, key: &'static str, value: String) {
    unsafe { row.set_data(key, value) }
}

fn set_row_bool(row: &gtk4::ListBoxRow, key: &'static str, value: bool) {
    unsafe { row.set_data(key, value) }
}

fn row_string(row: &gtk4::ListBoxRow, key: &'static str) -> Option<String> {
    unsafe { row.data::<String>(key).map(|ptr| ptr.as_ref().clone()) }
}

fn row_bool(row: &gtk4::ListBoxRow, key: &'static str) -> bool {
    unsafe { row.data::<bool>(key).map(|ptr| *ptr.as_ref()).unwrap_or(false) }
}

fn list_local(path: &Path, hidden: bool) -> Vec<Entry> {
    let mut rows = Vec::new();
    let Ok(read) = std::fs::read_dir(path) else { return rows };
    for item in read.flatten() {
        let name = item.file_name().to_string_lossy().to_string();
        if !hidden && name.starts_with('.') {
            continue;
        }
        let Ok(meta) = item.metadata() else { continue };
        let is_dir = meta.is_dir();
        let mtime = meta.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs());
        rows.push(Entry {
            name,
            path: item.path().to_string_lossy().to_string(),
            is_dir,
            size: if is_dir { None } else { Some(meta.len()) },
            mtime,
        });
    }
    rows.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    rows
}

fn parent_local(path: &Path) -> Option<String> {
    path.parent().filter(|parent| *parent != path).map(|parent| parent.to_string_lossy().to_string())
}

fn fmt_time(mtime: Option<u64>) -> String {
    let Some(mtime) = mtime else { return String::new() };
    glib::DateTime::from_unix_local(mtime as i64)
        .ok()
        .and_then(|time| time.format("%Y-%m-%d %H:%M").ok())
        .map(|text| text.to_string())
        .unwrap_or_default()
}

fn home_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()))
}

fn open_path(path: &Path) {
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

fn copy_text(text: &str) {
    if let Ok(mut child) = std::process::Command::new("wl-copy")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            let _ = stdin.write_all(text.as_bytes());
        }
    }
}

fn copy_into(src: &Path, dest_dir: &Path) -> std::io::Result<()> {
    let Some(name) = src.file_name() else { return Ok(()) };
    let target = dest_dir.join(name);
    if target.starts_with(src) {
        return Ok(());
    }
    if src.is_dir() {
        std::fs::create_dir_all(&target)?;
        for item in std::fs::read_dir(src)? {
            let item = item?;
            copy_into(&item.path(), &target)?;
        }
        Ok(())
    } else {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(src, target)?;
        Ok(())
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
        "left" => (geo.x() + 36, geo.y() + (geo.height() - 96) / 2),
        "right" => (geo.x() + geo.width() - 246, geo.y() + (geo.height() - 96) / 2),
        "top" => (geo.x() + (geo.width() - 210) / 2, geo.y() + 36),
        _ => (geo.x() + (geo.width() - 210) / 2, geo.y() + geo.height() - 140),
    };
    for rule in ["float, title:^(穿梭传送)$", "nofocus, title:^(穿梭传送)$", "pin, title:^(穿梭传送)$"] {
        let _ = std::process::Command::new("hyprctl").args(["keyword", "windowrulev2", rule]).status();
    }
    let _ = std::process::Command::new("hyprctl")
        .args(["dispatch", &format!("movewindowpixel exact {x} {y},title:^(穿梭传送)$")])
        .status();
}
