mod ui;

use std::fs;
use std::path::PathBuf;

fn main() {
    install_desktop();
    ui::run();
}

fn install_desktop() {
    let Ok(exe) = std::env::current_exe() else { return };
    let dir = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into())).join(".local/share/applications");
    let _ = fs::create_dir_all(&dir);
    let file = dir.join("shuttle.desktop");
    let body = format!(
        "[Desktop Entry]\nType=Application\nName=穿梭\nComment=在 Fedora 与 Windows 之间共享键鼠和文件\nExec={}\nIcon=folder-remote\nTerminal=false\nCategories=Network;FileTransfer;Utility;\nStartupWMClass=page.shuttle.Shuttle\n",
        exe.display()
    );
    let _ = fs::write(file, body);
}
