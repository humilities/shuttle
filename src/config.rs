use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub peer_host: String,
    #[serde(default)]
    pub peer_user: String,
    #[serde(default = "default_port")]
    pub peer_port: u16,
    #[serde(default = "default_side")]
    pub peer_side: String,
    #[serde(default = "default_true")]
    pub clipboard: bool,
    #[serde(default = "default_true")]
    pub capsule: bool,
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

impl Default for Settings {
    fn default() -> Self {
        Self {
            peer_host: String::new(),
            peer_user: String::new(),
            peer_port: 22,
            peer_side: "left".into(),
            clipboard: true,
            capsule: true,
        }
    }
}

impl Settings {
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
        let mut perms = fs::metadata(&tmp)?.permissions();
        perms.set_mode(0o600);
        fs::set_permissions(&tmp, perms)?;
        fs::rename(tmp, settings_path())?;
        Ok(())
    }
}

pub fn config_dir() -> PathBuf {
    home().join(".config/shuttle")
}

pub fn data_dir() -> PathBuf {
    home().join(".local/share/shuttle")
}

pub fn key_path() -> PathBuf {
    config_dir().join("id_ed25519")
}

pub fn known_hosts_path() -> PathBuf {
    config_dir().join("known_hosts")
}

pub fn settings_path() -> PathBuf {
    config_dir().join("config.json")
}

pub fn script_path() -> PathBuf {
    config_dir().join("Install-Shuttle.ps1")
}

pub fn lan_mouse_bin() -> PathBuf {
    data_dir().join("bin/lan-mouse")
}

pub fn local_inbox() -> PathBuf {
    home().join("Shuttle/incoming")
}

pub fn mount_point() -> PathBuf {
    home().join("Shuttle/Windows")
}

pub fn ensure_local_dirs() -> Result<()> {
    fs::create_dir_all(local_inbox())?;
    fs::create_dir_all(mount_point())?;
    fs::create_dir_all(config_dir())?;
    Ok(())
}

pub fn ensure_keypair() -> Result<String> {
    fs::create_dir_all(config_dir())?;
    let key = key_path();
    let pub_path = PathBuf::from(format!("{}.pub", key.display()));
    if key.exists() && pub_path.exists() {
        let mut perms = fs::metadata(&key)?.permissions();
        perms.set_mode(0o600);
        fs::set_permissions(&key, perms)?;
        return fs::read_to_string(&pub_path)
            .context("读取公钥失败")
            .map(|text| text.trim().to_string());
    }
    let status = Command::new("ssh-keygen")
        .args([
            "-q",
            "-t",
            "ed25519",
            "-f",
            &key.display().to_string(),
            "-N",
            "",
            "-C",
            "shuttle@fedora",
        ])
        .status()
        .context("无法运行 ssh-keygen")?;
    if !status.success() {
        anyhow::bail!("ssh-keygen 失败");
    }
    fs::read_to_string(&pub_path)
        .context("读取公钥失败")
        .map(|text| text.trim().to_string())
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()))
}

pub const LAN_MOUSE_URL: &str = "https://github.com/feschber/lan-mouse/releases/download/v0.11.0/lan-mouse-windows-x86_64.zip";
pub const LAN_MOUSE_SHA256: &str = "c43d211ec1af3eaea0cd585ac5c415776000355c3fcb9742fa2513f32dab55ba";
