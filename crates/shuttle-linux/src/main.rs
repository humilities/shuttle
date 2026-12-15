mod bridge;
mod config;
mod lanmouse_linux;
mod ui;

use std::fs;
use std::path::PathBuf;

fn main() {
    if std::env::args().any(|arg| arg == "--agent") {
        bridge::run_headless_agent();
        return;
    }
    install_desktop();
    ui::run();
}

fn install_desktop() {
    let Ok(exe) = std::env::current_exe() else { return };
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()));

    // Ensure ~/.local/share/shuttle/bin/shuttle always points to the active binary for SSH --agent.
    let bin_dir = home.join(".local/share/shuttle/bin");
    let _ = fs::create_dir_all(&bin_dir);
    let agent_link = bin_dir.join("shuttle");
    if agent_link != exe {
        let _ = fs::remove_file(&agent_link);
        #[cfg(unix)]
        let _ = std::os::unix::fs::symlink(&exe, &agent_link);
    }

    let app_dir = home.join(".local/share/applications");
    let _ = fs::create_dir_all(&app_dir);
    let file = app_dir.join("shuttle.desktop");
    let body = format!(
        "[Desktop Entry]\nType=Application\nName=穿梭\nComment=在 Fedora 与 Windows 之间共享键鼠、文件和剪贴板\nExec={}\nIcon=folder-remote\nTerminal=false\nCategories=Network;FileTransfer;Utility;\nStartupWMClass=page.shuttle.Shuttle\n",
        exe.display()
    );
    let _ = fs::write(file, body);
}
