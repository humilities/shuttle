use std::fs;
use std::path::PathBuf;
use std::process::Command;

use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinuxSettings {
    #[serde(default = "default_side")]
    pub peer_side: String,
    #[serde(default)]
    pub move_mode: bool,
    #[serde(default = "default_true")]
    pub sync_clipboard: bool,
    #[serde(default = "default_true")]
    pub capsule: bool,
    #[serde(default = "default_true")]
    pub auto_mouse: bool,
}

fn default_side() -> String {
    "left".into()
}

fn default_true() -> bool {
    true
}

impl Default for LinuxSettings {
    fn default() -> Self {
        Self {
            peer_side: "left".into(),
            move_mode: false,
            sync_clipboard: true,
            capsule: true,
            auto_mouse: true,
        }
    }
}

impl LinuxSettings {
    pub fn load() -> Self {
        let Ok(text) = fs::read_to_string(settings_path()) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        fs::create_dir_all(config_dir())?;
        let text = serde_json::to_string_pretty(self)? + "\n";
        let tmp = settings_path().with_extension("json.tmp");
        fs::write(&tmp, text)?;
        fs::rename(tmp, settings_path())?;
        Ok(())
    }
}

pub fn home_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()))
}

pub fn config_dir() -> PathBuf {
    home_dir().join(".config/shuttle")
}

pub fn data_dir() -> PathBuf {
    home_dir().join(".local/share/shuttle")
}

pub fn settings_path() -> PathBuf {
    config_dir().join("config.json")
}

pub fn local_inbox() -> PathBuf {
    home_dir().join("Shuttle/incoming")
}

pub fn lan_mouse_bin() -> PathBuf {
    let preferred = data_dir().join("bin/lan-mouse");
    if preferred.exists() {
        return preferred;
    }
    if let Ok(out) = Command::new("which").arg("lan-mouse").output() {
        if out.status.success() {
            let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !p.is_empty() {
                return PathBuf::from(p);
            }
        }
    }
    preferred
}

pub fn lan_mouse_config_path() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("lan-mouse/config.toml");
        }
    }
    home_dir().join(".config/lan-mouse/config.toml")
}

pub fn agent_socket_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("shuttle-agent.sock");
        }
    }
    if let Ok(out) = Command::new("id").arg("-u").output() {
        if out.status.success() {
            let uid = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let runtime = PathBuf::from(format!("/run/user/{uid}"));
            if runtime.is_dir() {
                return runtime.join("shuttle-agent.sock");
            }
        }
    }
    PathBuf::from("/tmp/shuttle-agent.sock")
}

pub fn ensure_local_dirs() -> Result<()> {
    fs::create_dir_all(local_inbox())?;
    fs::create_dir_all(config_dir())?;
    fs::create_dir_all(data_dir().join("bin"))?;
    Ok(())
}

pub fn current_username() -> String {
    std::env::var("USER")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "rugers".into())
}

pub fn local_ipv4s() -> Vec<String> {
    let Ok(out) = Command::new("ip")
        .args(["-4", "-o", "addr", "show", "scope", "global"])
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut ips = Vec::new();
    for line in text.lines() {
        for token in line.split_whitespace() {
            if let Some((ip, _)) = token.split_once('/') {
                if !ip.starts_with("127.") && !ips.contains(&ip.to_string()) {
                    ips.push(ip.to_string());
                }
            }
        }
    }
    ips
}

pub fn ensure_wayland_env() {
    if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
        if let Ok(out) = Command::new("id").arg("-u").output() {
            if out.status.success() {
                let uid = String::from_utf8_lossy(&out.stdout).trim().to_string();
                let runtime = format!("/run/user/{uid}");
                if PathBuf::from(&runtime).is_dir() {
                    // Safety: called once at startup in single-threaded agent bootstrap before spawning workers.
                    unsafe { std::env::set_var("XDG_RUNTIME_DIR", &runtime) };
                }
            }
        }
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR") {
            if let Ok(entries) = fs::read_dir(&runtime) {
                let mut candidates: Vec<String> = entries
                    .flatten()
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|n| n.starts_with("wayland-") && !n.ends_with(".lock"))
                    .collect();
                candidates.sort();
                if let Some(first) = candidates.into_iter().next() {
                    unsafe { std::env::set_var("WAYLAND_DISPLAY", first) };
                }
            }
        }
    }
}
