use std::process::Command;

use anyhow::{Context, Result};
use shuttle_core::lanmouse::write_config_file;

use crate::config::{lan_mouse_bin, lan_mouse_config_path};

pub fn apply_and_launch(
    peer_ip: &str,
    peer_side: &str,
    peer_fp: Option<&str>,
    headless: bool,
) -> Result<String> {
    let cfg = lan_mouse_config_path();
    write_config_file(&cfg, peer_ip, peer_side, "windows", peer_fp, true)?;

    let bin = lan_mouse_bin();
    if !bin.exists() {
        anyhow::bail!("找不到 Lan Mouse，请放到 {}", bin.display());
    }
    if !is_running() {
        let mut cmd = Command::new(&bin);
        if headless {
            cmd.arg("daemon");
        }
        cmd.spawn()
            .with_context(|| format!("无法启动 {}", bin.display()))?;
        Ok("已启动 Lan Mouse（初次使用在两边点一次 Authorize，卡住时按 A+S+D+F）".into())
    } else {
        Ok("Lan Mouse 已在运行，方向与 IP 已更新。".into())
    }
}

fn is_running() -> bool {
    Command::new("pgrep")
        .args(["-x", "lan-mouse"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}
