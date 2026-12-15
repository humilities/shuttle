use std::fs;
use std::path::Path;

use anyhow::Result;

pub const BEGIN: &str = "# shuttle-managed-begin";
pub const END: &str = "# shuttle-managed-end";
pub const LAN_MOUSE_PORT: u16 = 4242;

pub const LAN_MOUSE_WIN_URL: &str =
    "https://github.com/feschber/lan-mouse/releases/download/v0.11.0/lan-mouse-windows-x86_64.zip";
pub const LAN_MOUSE_WIN_SHA256: &str =
    "f94f4e9bc6e64c5f97f497e6491f3cf478c80f2b2a3e13d88ea18cea581c06a0";

pub fn opposite(side: &str) -> &'static str {
    match side {
        "left" => "right",
        "right" => "left",
        "top" => "bottom",
        "bottom" => "top",
        _ => "right",
    }
}

pub fn client_block(position: &str, ip: &str, hostname: &str, with_linux_hooks: bool) -> String {
    let mut lines = vec![
        "[[clients]]".to_string(),
        format!("position = \"{position}\""),
        format!("hostname = \"{hostname}\""),
        "activate_on_startup = true".into(),
        format!("ips = [\"{ip}\"]"),
        format!("port = {LAN_MOUSE_PORT}"),
    ];
    if with_linux_hooks {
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

pub fn upsert_fingerprint(text: &str, fp: &str, hostname: &str) -> String {
    let fp = fp.trim();
    if fp.is_empty() || text.contains(fp) {
        return text.to_string();
    }
    let entry = format!("\"{fp}\" = \"{hostname}\"");
    if let Some(pos) = text.find("[authorized_fingerprints]") {
        let after = &text[pos..];
        let insert_at = after
            .find('\n')
            .map(|offset| pos + offset + 1)
            .unwrap_or(text.len());
        let mut out = String::with_capacity(text.len() + entry.len() + 2);
        out.push_str(&text[..insert_at]);
        out.push_str(&entry);
        out.push('\n');
        out.push_str(&text[insert_at..]);
        out
    } else {
        format!("[authorized_fingerprints]\n{entry}\n\n{text}")
    }
}

pub fn write_config_file(
    path: &Path,
    peer_ip: &str,
    position: &str,
    peer_hostname: &str,
    peer_fp: Option<&str>,
    with_linux_hooks: bool,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let block = client_block(position, peer_ip, peer_hostname, with_linux_hooks);
    let mut updated = if path.exists() {
        upsert_client(&fs::read_to_string(path)?, &block)
    } else {
        format!(
            "release_bind = [\"KeyA\", \"KeyS\", \"KeyD\", \"KeyF\"]\nport = {LAN_MOUSE_PORT}\n\n[authorized_fingerprints]\n\n{}",
            upsert_client("", &block)
        )
    };
    if let Some(fp) = peer_fp {
        updated = upsert_fingerprint(&updated, fp, peer_hostname);
    }
    fs::write(path, updated)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upserts_client_and_fingerprint() {
        let cfg = "release_bind = [\"KeyA\"]\nport = 4242\n\n[authorized_fingerprints]\n\n";
        let with_client = upsert_client(cfg, &client_block("left", "192.168.43.6", "windows", false));
        let with_fp = upsert_fingerprint(&with_client, "aa:bb:cc", "windows");
        assert!(with_fp.contains("\"aa:bb:cc\" = \"windows\""));
        assert!(with_fp.contains("192.168.43.6"));
        assert_eq!(opposite("left"), "right");
    }
}
