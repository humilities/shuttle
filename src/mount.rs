use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};

pub fn is_mounted(path: &Path) -> bool {
    let Ok(target) = path.canonicalize() else {
        return false;
    };
    let Ok(text) = fs::read_to_string("/proc/mounts") else {
        return false;
    };
    let target = target.to_string_lossy();
    text.lines().any(|line| {
        line.split_whitespace()
            .nth(1)
            .map(|mount| mount.replace("\\040", " ") == target)
            .unwrap_or(false)
    })
}

pub fn mount_sshfs(
    host: &str,
    user: &str,
    port: u16,
    remote_home: &str,
    key_path: &Path,
    known_hosts: &Path,
    mountpoint: &Path,
    windows: bool,
) -> Result<()> {
    fs::create_dir_all(mountpoint)?;
    if is_mounted(mountpoint) {
        return Ok(());
    }
    if mountpoint.read_dir().map(|mut dir| dir.next().is_some()).unwrap_or(false) {
        anyhow::bail!("{} 不是空目录，先清空或卸载后再挂。", mountpoint.display());
    }
    let remote = if remote_home.starts_with('/') {
        remote_home.to_string()
    } else {
        format!("/{remote_home}")
    };
    let mut command = Command::new("sshfs");
    command.arg(format!("{user}@{host}:{remote}")).arg(mountpoint);
    let mut options = vec![
        "reconnect".to_string(),
        "ServerAliveInterval=15".into(),
        "ServerAliveCountMax=3".into(),
        format!("IdentityFile={}", key_path.display()),
        "IdentitiesOnly=yes".into(),
        format!("port={port}"),
        "StrictHostKeyChecking=accept-new".into(),
        format!("UserKnownHostsFile={}", known_hosts.display()),
        "idmap=user".into(),
    ];
    if windows {
        options.push("workaround=rename".into());
    }
    for option in options {
        command.arg("-o").arg(option);
    }
    let output = command.output().context("没找到 sshfs")?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("{}", detail.trim());
    }
    Ok(())
}

pub fn unmount(mountpoint: &Path) -> Result<()> {
    if !is_mounted(mountpoint) {
        return Ok(());
    }
    let tool = if Command::new("fusermount3").arg("-V").output().is_ok() {
        "fusermount3"
    } else {
        "fusermount"
    };
    let output = Command::new(tool).arg("-u").arg(mountpoint).output()?;
    if !output.status.success() {
        anyhow::bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(())
}
