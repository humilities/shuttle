use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use russh::ChannelMsg;
use russh::client::{self, Handler};
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate, load_secret_key};
use russh_sftp::client::SftpSession;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::paths::{Entry, is_within, parent_path, sftp_join, sftp_name};
use crate::windows::key_install_command;

pub struct Link {
    pub host: String,
    pub user: String,
    pub port: u16,
    pub key_path: PathBuf,
    pub known_hosts: PathBuf,
    pub password: Option<String>,
}

pub struct Remote {
    handle: client::Handle<HostHandler>,
    sftp: SftpSession,
    pub home: String,
    pub os_name: String,
    pub auth: String,
    pub fresh_host_key: Option<String>,
}

struct KeyState {
    fresh: Option<String>,
    rejected: Option<String>,
}

struct HostHandler {
    host: String,
    known_hosts: PathBuf,
    state: Arc<Mutex<KeyState>>,
}

impl Handler for HostHandler {
    type Error = anyhow::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let fingerprint = server_public_key.public_key().fingerprint(HashAlg::Sha256).to_string();
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        match remembered(&self.known_hosts, &self.host)? {
            Some(saved) if saved == fingerprint => Ok(true),
            Some(saved) => {
                state.rejected = Some(format!(
                    "对方的主机密钥和上次记住的不一样（现在是 {fingerprint}，上次是 {saved}）。如果这台 Windows 重装过，删掉 {} 后再连。",
                    self.known_hosts.display()
                ));
                Ok(false)
            }
            None => {
                remember(&self.known_hosts, &self.host, &fingerprint)?;
                state.fresh = Some(format!("{} {fingerprint}", self.host));
                Ok(true)
            }
        }
    }
}

pub async fn connect(link: &Link) -> Result<Remote> {
    let state = Arc::new(Mutex::new(KeyState { fresh: None, rejected: None }));
    let handler = HostHandler {
        host: link.host.clone(),
        known_hosts: link.known_hosts.clone(),
        state: state.clone(),
    };
    let config = Arc::new(client::Config {
        nodelay: true,
        keepalive_interval: Some(Duration::from_secs(15)),
        window_size: 8 * 1024 * 1024,
        maximum_packet_size: 65536,
        ..<_>::default()
    });
    let mut handle = client::connect(config, (link.host.as_str(), link.port), handler)
        .await
        .map_err(|err| rejected_or(err, &state))?;

    let mut auth = "none";
    if link.key_path.exists() {
        let key = load_secret_key(&link.key_path, None).context("读取密钥失败")?;
        let hash = handle.best_supported_rsa_hash().await?.flatten();
        let result = handle
            .authenticate_publickey(
                &link.user,
                PrivateKeyWithHashAlg::new(Arc::new(key), hash),
            )
            .await?;
        if result.success() {
            auth = "key";
        }
    }
    if auth == "none" {
        let Some(password) = link.password.as_deref() else {
            bail!("密钥登录失败。请先在 Windows 上运行安装脚本，或在这里填一次 Windows 密码。");
        };
        let result = handle.authenticate_password(&link.user, password).await?;
        if !result.success() {
            bail!("用户名或密码不对。Windows 的 SSH 用户名是账户名，不是微软邮箱。");
        }
        auth = "password";
    }

    let os_name = detect_os(&handle).await.unwrap_or_else(|_| "unknown".into());
    let channel = handle.channel_open_session().await?;
    channel.request_subsystem(true, "sftp").await?;
    let sftp = SftpSession::new(channel.into_stream()).await.context("SFTP 子系统没有起来")?;
    let home = sftp.canonicalize(".").await.context("读不到对方的主目录")?;
    let fresh_host_key = state.lock().ok().and_then(|state| state.fresh.clone());
    let remote = Remote {
        handle,
        sftp,
        home,
        os_name,
        auth: auth.into(),
        fresh_host_key,
    };
    for parts in [["Shuttle"].as_slice(), ["Shuttle", "from-fedora"].as_slice(), ["Shuttle", "outbox"].as_slice()] {
        let path = sftp_join(&remote.home, parts).map_err(|err| anyhow!(err))?;
        remote.mkdir_p(&path).await?;
    }
    Ok(remote)
}

impl Remote {
    pub async fn list(&self, path: &str) -> Result<Vec<Entry>> {
        let mut rows = Vec::new();
        for item in self.sftp.read_dir(path).await? {
            let meta = item.metadata();
            let is_dir = meta.file_type().is_dir();
            let mtime = meta.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs());
            rows.push(Entry {
                name: item.file_name(),
                path: item.path(),
                is_dir,
                size: if is_dir { None } else { Some(meta.len()) },
                mtime,
            });
        }
        rows.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        Ok(rows)
    }

    pub async fn mkdir_p(&self, path: &str) -> Result<()> {
        if self.sftp.try_exists(path).await? {
            let meta = self.sftp.metadata(path).await?;
            if !meta.file_type().is_dir() {
                bail!("{path} 不是文件夹");
            }
            return Ok(());
        }
        if let Some(parent) = parent_path(path) {
            if parent != path {
                Box::pin(self.mkdir_p(&parent)).await?;
            }
        }
        match self.sftp.create_dir(path).await {
            Ok(()) => Ok(()),
            Err(_) if self.sftp.try_exists(path).await.unwrap_or(false) => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    pub async fn upload<F>(
        &self,
        locals: &[PathBuf],
        remote_dir: &str,
        cancel: &std::sync::atomic::AtomicBool,
        mut progress: F,
    ) -> Result<u64>
    where
        F: FnMut(u64, u64, String),
    {
        let mut plan = Vec::new();
        for local in locals {
            plan_upload(local, remote_dir, &mut plan)?;
        }
        let total: u64 = plan.iter().filter_map(|item| item.size()).sum();
        let mut done = 0u64;
        let mut count = 0u64;
        for item in plan {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                bail!("已取消");
            }
            match item {
                Plan::Mkdir(path) => {
                    let text = path.to_string_lossy().to_string();
                    self.mkdir_p(&text).await?;
                }
                Plan::File { local, remote, .. } => {
                    if let Some(parent) = parent_path(&remote) {
                        self.mkdir_p(&parent).await?;
                    }
                    let name = local.file_name().and_then(|n| n.to_str()).unwrap_or("file").to_string();
                    done = copy_up(&self.sftp, &local, &remote, done, total, &name, cancel, &mut progress).await?;
                    count += 1;
                }
            }
        }
        progress(total, total, String::new());
        Ok(count)
    }

    pub async fn download<F>(
        &self,
        remotes: &[String],
        local_dir: &Path,
        cancel: &std::sync::atomic::AtomicBool,
        mut progress: F,
    ) -> Result<u64>
    where
        F: FnMut(u64, u64, String),
    {
        let mut plan = Vec::new();
        for remote in remotes {
            self.plan_download(remote, local_dir, &mut plan).await?;
        }
        let total: u64 = plan.iter().filter_map(|item| item.size()).sum();
        let mut done = 0u64;
        let mut count = 0u64;
        for item in plan {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                bail!("已取消");
            }
            match item {
                Plan::Mkdir(path) => std::fs::create_dir_all(path)?,
                Plan::File { local, remote, .. } => {
                    if let Some(parent) = local.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    let name = sftp_name(&remote).to_string();
                    done = copy_down(&self.sftp, &remote, &local, done, total, &name, cancel, &mut progress).await?;
                    count += 1;
                }
            }
        }
        progress(total, total, String::new());
        Ok(count)
    }

    pub async fn remove_any(&self, path: &str) -> Result<()> {
        let norm = path.trim_end_matches('/');
        if norm.is_empty() || norm == "/" || norm == self.home.trim_end_matches('/') {
            bail!("拒绝删除 {path}");
        }
        if !is_within(&self.home, norm) && !norm.starts_with("/tmp/") {
            bail!("拒绝删除 {path}");
        }
        self.remove_tree(norm).await
    }

    pub async fn rename(&self, src: &str, dst: &str) -> Result<()> {
        self.sftp.rename(src, dst).await?;
        Ok(())
    }

    pub async fn read_bytes(&self, path: &str) -> Result<Option<Vec<u8>>> {
        if !self.sftp.try_exists(path).await? {
            return Ok(None);
        }
        Ok(Some(self.sftp.read(path).await?))
    }

    pub async fn write_bytes(&self, path: &str, data: &[u8]) -> Result<()> {
        let mut file = self.sftp.create(path).await?;
        file.write_all(data).await?;
        file.shutdown().await?;
        Ok(())
    }

    pub async fn remove_file(&self, path: &str) -> Result<()> {
        if self.sftp.try_exists(path).await? {
            self.sftp.remove_file(path).await?;
        }
        Ok(())
    }

    pub async fn install_pubkey(&self, pubkey: &str) -> Result<()> {
        if self.os_name == "windows" {
            let command = key_install_command(pubkey).map_err(|err| anyhow!(err))?;
            let (code, _out, err) = exec(&self.handle, &command).await?;
            if code != 0 {
                bail!(if err.is_empty() { "没能把公钥写进 Windows".into() } else { err });
            }
            return Ok(());
        }
        let quoted = format!("'{}'", pubkey.replace('\'', "'\"'\"'"));
        let command = format!(
            "umask 077; mkdir -p ~/.ssh; touch ~/.ssh/authorized_keys; grep -qxF {quoted} ~/.ssh/authorized_keys || echo {quoted} >> ~/.ssh/authorized_keys"
        );
        let (code, _out, err) = exec(&self.handle, &command).await?;
        if code != 0 {
            bail!(if err.is_empty() { "没能写入 authorized_keys".into() } else { err });
        }
        Ok(())
    }

    async fn remove_tree(&self, path: &str) -> Result<()> {
        let meta = self.sftp.metadata(path).await?;
        if meta.file_type().is_dir() {
            let names: Vec<String> = self.sftp.read_dir(path).await?.map(|item| item.file_name()).collect();
            for name in names {
                let child = sftp_join(path, &[&name]).map_err(|err| anyhow!(err))?;
                Box::pin(self.remove_tree(&child)).await?;
            }
            self.sftp.remove_dir(path).await?;
        } else {
            self.sftp.remove_file(path).await?;
        }
        Ok(())
    }

    async fn plan_download(&self, remote: &str, local_dir: &Path, plan: &mut Vec<Plan>) -> Result<()> {
        let meta = self.sftp.metadata(remote).await?;
        let name = sftp_name(remote);
        if meta.file_type().is_dir() {
            let target = local_dir.join(name);
            plan.push(Plan::Mkdir(target.clone()));
            let children: Vec<String> = self.sftp.read_dir(remote).await?.map(|item| item.path()).collect();
            for child in children {
                Box::pin(self.plan_download(&child, &target, plan)).await?;
            }
        } else {
            plan.push(Plan::File {
                local: local_dir.join(name),
                remote: remote.to_string(),
                bytes: meta.len(),
            });
        }
        Ok(())
    }
}

enum Plan {
    Mkdir(PathBuf),
    File { local: PathBuf, remote: String, bytes: u64 },
}

impl Plan {
    fn size(&self) -> Option<u64> {
        match self {
            Plan::File { bytes, .. } => Some(*bytes),
            Plan::Mkdir(_) => None,
        }
    }
}

fn plan_upload(path: &Path, remote_dir: &str, plan: &mut Vec<Plan>) -> Result<()> {
    let name = path.file_name().and_then(|n| n.to_str()).context("文件名不是 UTF-8")?;
    if path.is_symlink() {
        if path.is_file() {
            let bytes = path.metadata()?.len();
            plan.push(Plan::File {
                local: path.to_path_buf(),
                remote: sftp_join(remote_dir, &[name]).map_err(|err| anyhow!(err))?,
                bytes,
            });
        }
        return Ok(());
    }
    if path.is_dir() {
        let target = sftp_join(remote_dir, &[name]).map_err(|err| anyhow!(err))?;
        plan.push(Plan::Mkdir(PathBuf::from(&target)));
        let mut children: Vec<_> = std::fs::read_dir(path)?.filter_map(|item| item.ok()).map(|item| item.path()).collect();
        children.sort();
        for child in children {
            plan_upload(&child, &target, plan)?;
        }
        return Ok(());
    }
    if path.is_file() {
        let bytes = path.metadata()?.len();
        plan.push(Plan::File {
            local: path.to_path_buf(),
            remote: sftp_join(remote_dir, &[name]).map_err(|err| anyhow!(err))?,
            bytes,
        });
    }
    Ok(())
}

async fn copy_up<F>(
    sftp: &SftpSession,
    local: &Path,
    remote: &str,
    mut done: u64,
    total: u64,
    name: &str,
    cancel: &std::sync::atomic::AtomicBool,
    progress: &mut F,
) -> Result<u64>
where
    F: FnMut(u64, u64, String),
{
    let mut input = tokio::fs::File::open(local).await?;
    let mut output = sftp.create(remote).await?;
    let mut buf = vec![0u8; 128 * 1024];
    loop {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            bail!("已取消");
        }
        let n = input.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        output.write_all(&buf[..n]).await?;
        done += n as u64;
        progress(done, total, name.to_string());
    }
    output.shutdown().await?;
    Ok(done)
}

async fn copy_down<F>(
    sftp: &SftpSession,
    remote: &str,
    local: &Path,
    mut done: u64,
    total: u64,
    name: &str,
    cancel: &std::sync::atomic::AtomicBool,
    progress: &mut F,
) -> Result<u64>
where
    F: FnMut(u64, u64, String),
{
    let mut input = sftp.open(remote).await?;
    let mut output = tokio::fs::File::create(local).await?;
    let mut buf = vec![0u8; 128 * 1024];
    loop {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            bail!("已取消");
        }
        let n = input.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        output.write_all(&buf[..n]).await?;
        done += n as u64;
        progress(done, total, name.to_string());
    }
    output.shutdown().await?;
    Ok(done)
}

async fn detect_os(handle: &client::Handle<HostHandler>) -> Result<String> {
    let (_code, out, _err) = exec(handle, "cmd /c echo %OS%").await?;
    if out.contains("Windows_NT") {
        return Ok("windows".into());
    }
    let (_code, out, _err) = exec(handle, "uname -s").await?;
    if out.contains("Linux") {
        Ok("linux".into())
    } else {
        Ok("unknown".into())
    }
}

async fn exec(handle: &client::Handle<HostHandler>, command: &str) -> Result<(u32, String, String)> {
    let mut channel = handle.channel_open_session().await?;
    channel.exec(true, command).await?;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut code = 0u32;
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Data { data }) => stdout.extend_from_slice(&data),
            Some(ChannelMsg::ExtendedData { data, ext: 1 }) => stderr.extend_from_slice(&data),
            Some(ChannelMsg::ExitStatus { exit_status }) => code = exit_status,
            Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => break,
            _ => {}
        }
    }
    Ok((
        code,
        String::from_utf8_lossy(&stdout).to_string(),
        String::from_utf8_lossy(&stderr).to_string(),
    ))
}

fn remembered(path: &Path, host: &str) -> Result<Option<String>> {
    if !path.exists() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(path)?;
    for line in text.lines() {
        let Some((saved_host, fingerprint)) = line.split_once(' ') else { continue };
        if saved_host == host {
            return Ok(Some(fingerprint.to_string()));
        }
    }
    Ok(None)
}

fn remember(path: &Path, host: &str, fingerprint: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut text = if path.exists() { std::fs::read_to_string(path)? } else { String::new() };
    text = text
        .lines()
        .filter(|line| line.split_once(' ').map(|(saved, _)| saved != host).unwrap_or(true))
        .collect::<Vec<_>>()
        .join("\n");
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(host);
    text.push(' ');
    text.push_str(fingerprint);
    text.push('\n');
    std::fs::write(path, text)?;
    Ok(())
}

fn rejected_or(err: impl std::fmt::Display, state: &Mutex<KeyState>) -> anyhow::Error {
    if let Ok(state) = state.lock() {
        if let Some(reason) = &state.rejected {
            return anyhow!(reason.clone());
        }
    }
    anyhow!("{err}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[tokio::test]
    async fn localhost_roundtrip() {
        let key = PathBuf::from(std::env::var("HOME").unwrap()).join(".ssh/id_ed25519");
        if !key.exists() {
            return;
        }
        let user = std::env::var("USER").unwrap_or_else(|_| "rugers".into());
        let scratch = std::env::temp_dir().join(format!("shuttle-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).unwrap();
        let link = Link {
            host: "127.0.0.1".into(),
            user,
            port: 22,
            key_path: key,
            known_hosts: scratch.join("known_hosts"),
            password: None,
        };
        let remote = connect(&link).await.expect("ssh");
        let remote_dir = format!("/tmp/shuttle-sftp-{}", std::process::id());
        remote.mkdir_p(&remote_dir).await.unwrap();
        let local = scratch.join("hello.txt");
        std::fs::write(&local, "hello").unwrap();
        let cancel = AtomicBool::new(false);
        let count = remote.upload(std::slice::from_ref(&local), &remote_dir, &cancel, |_, _, _| {}).await.unwrap();
        assert_eq!(count, 1);
        let rows = remote.list(&remote_dir).await.unwrap();
        assert!(rows.iter().any(|row| row.name == "hello.txt" && !row.is_dir));
        let down = scratch.join("down");
        std::fs::create_dir_all(&down).unwrap();
        remote
            .download(&[format!("{remote_dir}/hello.txt")], &down, &cancel, |_, _, _| {})
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(down.join("hello.txt")).unwrap(), "hello");
        remote.remove_any(&remote_dir).await.unwrap();
        let _ = std::fs::remove_dir_all(scratch);
    }
}
