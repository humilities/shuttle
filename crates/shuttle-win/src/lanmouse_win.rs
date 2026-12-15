use std::fs;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use shuttle_core::lanmouse::{LAN_MOUSE_WIN_SHA256, LAN_MOUSE_WIN_URL, write_config_file};

use crate::config::{lan_mouse_config_path, lan_mouse_dir};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn local_ipv4_for(peer_ip: &str) -> Option<String> {
    let addr: IpAddr = peer_ip.trim().parse().ok()?;
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect(SocketAddr::new(addr, 22)).ok()?;
    Some(sock.local_addr().ok()?.ip().to_string())
}

pub fn find_lan_mouse_exe() -> Option<PathBuf> {
    find_exe_in(&lan_mouse_dir())
}

fn find_exe_in(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_exe_in(&path) {
                return Some(found);
            }
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("lan-mouse.exe"))
        {
            return Some(path);
        }
    }
    None
}

pub fn ensure_lan_mouse() -> Result<PathBuf> {
    if let Some(exe) = find_lan_mouse_exe() {
        return Ok(exe);
    }
    let dir = lan_mouse_dir();
    fs::create_dir_all(&dir)?;
    let zip_path = dir.join("lan-mouse.zip");

    let status = Command::new("curl.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-fsSL", "-o"])
        .arg(&zip_path)
        .arg(LAN_MOUSE_WIN_URL)
        .status()
        .context("无法调用 curl.exe 下载 Lan Mouse")?;
    if !status.success() {
        bail!("下载 Lan Mouse 失败 (curl 退出码: {:?})", status.code());
    }

    let bytes = fs::read(&zip_path).context("读取下载的 lan-mouse.zip 失败")?;
    let actual_hex: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual_hex != LAN_MOUSE_WIN_SHA256 {
        let _ = fs::remove_file(&zip_path);
        bail!("Lan Mouse 校验失败 (实际 {actual_hex} != 预期 {LAN_MOUSE_WIN_SHA256})");
    }

    let extract = Command::new("tar.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .arg("-xf")
        .arg(&zip_path)
        .arg("-C")
        .arg(&dir)
        .status()
        .context("无法调用 tar.exe 解压 Lan Mouse")?;
    if !extract.success() {
        bail!("解压 Lan Mouse 失败");
    }
    let _ = fs::remove_file(&zip_path);

    find_lan_mouse_exe().context("压缩包里没找到 lan-mouse.exe")
}

pub fn apply_mouse_config(
    fedora_ip: &str,
    fedora_side: &str,
    fedora_fp: Option<&str>,
) -> Result<PathBuf> {
    let cfg = lan_mouse_config_path();
    write_config_file(&cfg, fedora_ip, fedora_side, "fedora", fedora_fp, false)?;
    Ok(cfg)
}

pub fn is_lan_mouse_running() -> bool {
    let Ok(out) = Command::new("tasklist")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["/FI", "IMAGENAME eq lan-mouse.exe", "/NH"])
        .output()
    else {
        return false;
    };
    String::from_utf8_lossy(&out.stdout)
        .to_ascii_lowercase()
        .contains("lan-mouse.exe")
}

pub fn ensure_lan_mouse_running(
    fedora_ip: &str,
    fedora_side: &str,
    fedora_fp: Option<&str>,
) -> Result<String> {
    let exe = ensure_lan_mouse()?;
    let cfg = apply_mouse_config(fedora_ip, fedora_side, fedora_fp)?;
    if !is_lan_mouse_running() {
        let mut cmd = Command::new(&exe);
        if let Some(parent) = exe.parent() {
            cmd.current_dir(parent);
        }
        cmd.spawn()
            .with_context(|| format!("无法启动 {}", exe.display()))?;
        Ok(format!(
            "已启动 Lan Mouse（配置: {}）。首次使用若弹出授权，在两边各自点一次 Authorize 即可；指针卡住时按 A+S+D+F。",
            cfg.display()
        ))
    } else {
        Ok("Lan Mouse 已在运行，已更新配置。".into())
    }
}
