use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use crate::config::LAN_MOUSE_URL;
use crate::lanmouse::{BEGIN, END, opposite};

const KEY_INSTALL: &str = include_str!("../assets/key_install.ps1");
const DROP: &str = include_str!("../assets/drop.ps1");
const INSTALLER: &str = include_str!("../assets/installer.ps1");

pub fn validate_pubkey(value: &str) -> Result<&str, String> {
    let value = value.trim();
    if value.contains('\n') || value.contains('\'') {
        return Err("公钥格式不对".into());
    }
    let mut parts = value.split_whitespace();
    let kind = parts.next().unwrap_or("");
    let blob = parts.next().unwrap_or("");
    if kind != "ssh-ed25519"
        || blob.is_empty()
        || !blob.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
    {
        return Err("公钥格式不对".into());
    }
    Ok(value)
}

pub fn validate_host(value: &str) -> Result<&str, String> {
    let value = value.trim();
    if value.is_empty()
        || value.len() > 253
        || !value.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-'))
    {
        return Err("地址里有不能写进脚本的字符".into());
    }
    Ok(value)
}

pub fn validate_side(side: &str) -> Result<&str, String> {
    if matches!(side, "left" | "right" | "top" | "bottom") {
        Ok(side)
    } else {
        Err("屏幕位置不对".into())
    }
}

pub fn ps_encode(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(|unit| unit.to_le_bytes()).collect();
    STANDARD.encode(bytes)
}

pub fn key_install_command(pubkey: &str) -> Result<String, String> {
    let script = KEY_INSTALL.replace("__PUBKEY__", validate_pubkey(pubkey)?);
    Ok(format!(
        "powershell -NoProfile -NonInteractive -EncodedCommand {}",
        ps_encode(&script)
    ))
}

pub fn installer_script(fedora_ip: &str, peer_side_on_fedora: &str, pubkey: &str) -> Result<String, String> {
    let ip = validate_host(fedora_ip)?;
    let side = opposite(validate_side(peer_side_on_fedora)?);
    let key = validate_pubkey(pubkey)?;
    let drop = DROP.replace("__SIDE__", side);
    let drop_b64 = STANDARD.encode(utf8_bom(&drop));
    let mut text = INSTALLER.to_string();
    for (token, value) in [
        ("__PUBKEY__", key),
        ("__FEDORA_IP__", ip),
        ("__FEDORA_SIDE__", side),
        ("__BEGIN__", BEGIN),
        ("__END__", END),
        ("__LAN_URL__", LAN_MOUSE_URL),
        ("__DROP_B64__", drop_b64.as_str()),
    ] {
        if !text.contains(token) {
            return Err(format!("安装脚本缺少 {token}"));
        }
        text = text.replace(token, value);
    }
    Ok(text)
}

pub fn installer_bytes(fedora_ip: &str, peer_side_on_fedora: &str, pubkey: &str) -> Result<Vec<u8>, String> {
    let text = installer_script(fedora_ip, peer_side_on_fedora, pubkey)?;
    Ok(utf8_bom(&text))
}

fn utf8_bom(text: &str) -> Vec<u8> {
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend(text.as_bytes());
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_contains_firewall_and_rejects_injection() {
        let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFakeKeyForUnitTestOnly0123456789 shuttle@fedora";
        let script = installer_script("192.168.1.20", "left", key).unwrap();
        assert!(script.contains("Shuttle-SSH"));
        assert!(script.contains("UDP 4242"));
        assert!(script.contains(key));
        assert!(script.contains("position = \"right\""));
        assert!(script.starts_with("#Requires") || script.contains("#Requires"));
        assert!(installer_script("1.2.3.4;calc", "left", key).is_err());
        assert!(validate_pubkey("ssh-rsa AAAA").is_err());
    }
}
