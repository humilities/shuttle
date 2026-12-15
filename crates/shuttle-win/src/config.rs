use std::fs;
use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WinSettings {
    #[serde(default)]
    pub fedora_host: String,
    #[serde(default)]
    pub fedora_user: String,
    #[serde(default = "default_port")]
    pub fedora_port: u16,
    #[serde(default = "default_side")]
    pub fedora_side: String,
    #[serde(default)]
    pub move_mode: bool,
    #[serde(default = "default_true")]
    pub sync_clipboard: bool,
    #[serde(default = "default_true")]
    pub auto_mouse: bool,
}

fn default_port() -> u16 {
    22
}

fn default_side() -> String {
    "left".into()
}

fn default_true() -> bool {
    true
}

impl Default for WinSettings {
    fn default() -> Self {
        let (host, user) = guess_from_ssh_config();
        Self {
            fedora_host: host,
            fedora_user: user,
            fedora_port: 22,
            fedora_side: "left".into(),
            move_mode: false,
            sync_clipboard: true,
            auto_mouse: true,
        }
    }
}

impl WinSettings {
    pub fn load() -> Self {
        let Ok(text) = fs::read_to_string(settings_path()) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let dir = config_dir();
        fs::create_dir_all(&dir)?;
        let text = serde_json::to_string_pretty(self)? + "\n";
        let tmp = settings_path().with_extension("json.tmp");
        fs::write(&tmp, text)?;
        fs::rename(tmp, settings_path())?;
        Ok(())
    }
}

/// Reads the first host/user pair from `~/.ssh/config` if present to pre-fill initial fields.
fn guess_from_ssh_config() -> (String, String) {
    let cfg = home_dir().join(".ssh").join("config");
    let Ok(text) = fs::read_to_string(cfg) else {
        return (String::new(), String::new());
    };
    parse_ssh_config(&text)
}

fn parse_ssh_config(text: &str) -> (String, String) {
    let mut host = String::new();
    let mut user = String::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let key = parts.next().unwrap_or("").to_ascii_lowercase();
        let val = parts.next().unwrap_or("");
        if val.is_empty() || val == "*" {
            continue;
        }
        if key == "hostname" && host.is_empty() {
            host = val.to_string();
        } else if key == "user" && user.is_empty() {
            user = val.to_string();
        }
        if !host.is_empty() && !user.is_empty() {
            break;
        }
    }
    (host, user)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_first_ssh_config_host_and_user() {
        let cfg = "\nHost 192.168.43.7\n  HostName 192.168.43.7\n  User rugers\n";
        assert_eq!(
            parse_ssh_config(cfg),
            ("192.168.43.7".into(), "rugers".into())
        );
    }
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn appdata_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join("AppData").join("Roaming"))
}

pub fn local_appdata_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join("AppData").join("Local"))
}

pub fn config_dir() -> PathBuf {
    appdata_dir().join("Shuttle")
}

pub fn settings_path() -> PathBuf {
    config_dir().join("config.json")
}

pub fn key_path() -> PathBuf {
    config_dir().join("id_ed25519")
}

pub fn known_hosts_path() -> PathBuf {
    config_dir().join("known_hosts")
}

pub fn inbox_dir() -> PathBuf {
    home_dir().join("Shuttle").join("incoming")
}

pub fn lan_mouse_dir() -> PathBuf {
    local_appdata_dir().join("Shuttle").join("lan-mouse")
}

pub fn lan_mouse_config_path() -> PathBuf {
    local_appdata_dir().join("lan-mouse").join("config.toml")
}
