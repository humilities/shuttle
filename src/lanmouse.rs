use std::fs;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result};

use crate::config::lan_mouse_bin;

pub const BEGIN: &str = "# shuttle-managed-begin";
pub const END: &str = "# shuttle-managed-end";

pub fn opposite(side: &str) -> &'static str {
    match side {
        "left" => "right",
        "right" => "left",
        "top" => "bottom",
        "bottom" => "top",
        _ => "right",
    }
}

pub fn client_block(position: &str, ip: &str, hostname: &str, hooks: bool) -> String {
    let mut lines = vec![
        "[[clients]]".to_string(),
        format!("position = \"{position}\""),
        format!("hostname = \"{hostname}\""),
        "activate_on_startup = true".into(),
        format!("ips = [\"{ip}\"]"),
        "port = 4242".into(),
    ];
    if hooks && Command::new("notify-send").arg("--version").output().is_ok() {
        lines.push("enter_hook = \"notify-send --app-name=shuttle '键鼠已切到另一台电脑'\"".into());
        lines.push("leave_hook = \"notify-send --app-name=shuttle '键鼠已回到这台电脑'\"".into());
    }
    lines.push(String::new());
    lines.join("\n")
}

pub fn upsert_client(text: &str, block: &str) -> String {
    let wrapped = format!("{BEGIN}\n{}\n{END}", block.trim_end());
    if let (Some(start), Some(finish)) = (text.find(BEGIN), text.find(END)) {
        if finish > start {
            return format!("{}{}{}", &text[..start], wrapped, &text[finish + END.len()..]);
        }
    }
    let mut base = text.to_string();
    if !base.is_empty() && !base.ends_with('\n') {
        base.push('\n');
    }
    if !base.is_empty() && !base.ends_with("\n\n") {
        base.push('\n');
    }
    base.push_str(&wrapped);
    base.push('\n');
    base
}

pub fn write_local_config(peer_ip: &str, peer_side: &str) -> Result<PathBuf> {
    let path = dirs_config();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let block = client_block(peer_side, peer_ip, "windows", true);
    let updated = if path.exists() {
        upsert_client(&fs::read_to_string(&path)?, &block)
    } else {
        format!(
            "release_bind = [\"KeyA\", \"KeyS\", \"KeyD\", \"KeyF\"]\nport = 4242\n\n[authorized_fingerprints]\n\n{}",
            upsert_client("", &block)
        )
    };
    fs::write(&path, updated)?;
    Ok(path)
}

fn dirs_config() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("lan-mouse/config.toml");
        }
    }
    crate::config::config_dir()
        .parent()
        .map(|dir| dir.join("lan-mouse/config.toml"))
        .unwrap_or_else(|| PathBuf::from("/tmp/lan-mouse/config.toml"))
}

pub fn launch() -> Result<String> {
    let bin = lan_mouse_bin();
    if !bin.exists() {
        anyhow::bail!("还没有 Lan Mouse。它应该在 {}", bin.display());
    }
    if !running() {
        Command::new(&bin)
            .spawn()
            .with_context(|| format!("无法启动 {}", bin.display()))?;
        Ok("已打开 Lan Mouse。在它的窗口里对 Windows 点一次 Authorize，两边都要点。指针移到屏幕边缘就会过去，键盘跟着走。卡住时同时按 A S D F。".into())
    } else {
        Ok("Lan Mouse 已在运行，屏幕位置已更新。".into())
    }
}

fn running() -> bool {
    Command::new("pgrep")
        .args(["-x", "lan-mouse"])
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_keeps_other_clients_and_replaces_ours() {
        let original = "\
release_bind = [\"KeyA\"]
port = 4242

[authorized_fingerprints]
\"aa:bb\" = \"fedora\"

[[clients]]
position = \"left\"
hostname = \"other\"
ips = [\"10.0.0.2\"]
";
        let once = upsert_client(original, "[[clients]]\nposition = \"right\"\nhostname = \"windows\"\nips = [\"10.0.0.9\"]\n");
        assert!(once.contains("aa:bb"));
        assert!(once.contains("10.0.0.2"));
        assert!(once.contains("10.0.0.9"));
        assert_eq!(once.matches(BEGIN).count(), 1);
        let twice = upsert_client(&once, "[[clients]]\nposition = \"left\"\nhostname = \"windows\"\nips = [\"10.0.0.8\"]\n");
        assert!(!twice.contains("10.0.0.9"));
        assert!(twice.contains("10.0.0.8"));
        assert!(twice.contains("10.0.0.2"));
        assert_eq!(opposite("left"), "right");
    }
}
