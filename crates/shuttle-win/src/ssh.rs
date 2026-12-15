use std::fs;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use russh::ChannelMsg;
use russh::client::{self, Handler};
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate, load_secret_key};

use crate::config::{config_dir, key_path, known_hosts_path};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const AGENT_CMD: &str = r#"sh -lc 'for p in "$HOME/.local/share/shuttle/bin/shuttle" "$HOME/.cargo/bin/shuttle" "$HOME/Documents/cursor-produce/target/release/shuttle" "$(command -v shuttle 2>/dev/null)"; do [ -x "$p" ] && exec "$p" --agent; done; echo "Fedora 上找不到 shuttle (--agent)。请先在 Fedora 上编译一次 shuttle-linux。" >&2; exit 127'"#;

pub struct SshSession {
    pub handle: client::Handle<HostHandler>,
    pub stream: russh::ChannelStream<client::Msg>,
    pub auth_mode: &'static str,
    pub fresh_host_key: Option<String>,
}

struct KeyState {
    fresh: Option<String>,
    rejected: Option<String>,
}

pub struct HostHandler {
    host: String,
    known_hosts: std::path::PathBuf,
    state: Arc<Mutex<KeyState>>,
}

impl Handler for HostHandler {
    type Error = anyhow::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let fingerprint = server_public_key
            .public_key()
            .fingerprint(HashAlg::Sha256)
            .to_string();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match remembered(&self.known_hosts, &self.host)? {
            Some(saved) if saved == fingerprint => Ok(true),
            Some(saved) => {
                state.rejected = Some(format!(
                    "Fedora 主机密钥变化（当前 {fingerprint}，记录 {saved}）。如重装过系统，删掉 {} 后重试。",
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

pub fn ensure_keypair() -> Result<(std::path::PathBuf, String)> {
    fs::create_dir_all(config_dir())?;
    let key = key_path();
    let pub_key = std::path::PathBuf::from(format!("{}.pub", key.display()));
    if key.exists() && pub_key.exists() {
        let text = fs::read_to_string(&pub_key)
            .context("读取本地公钥失败")?
            .trim()
            .to_string();
        return Ok((key, text));
    }
    if key.exists() {
        let _ = fs::remove_file(&key);
    }
    if pub_key.exists() {
        let _ = fs::remove_file(&pub_key);
    }
    let status = Command::new("ssh-keygen")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-q", "-t", "ed25519", "-f"])
        .arg(&key)
        .args(["-N", "", "-C", "shuttle@windows"])
        .status()
        .context("无法运行系统自带 ssh-keygen")?;
    if !status.success() {
        bail!("ssh-keygen 生成密钥失败");
    }
    let text = fs::read_to_string(&pub_key)
        .context("读取生成的公钥失败")?
        .trim()
        .to_string();
    Ok((key, text))
}

pub async fn connect_and_open_agent(
    host: &str,
    user: &str,
    port: u16,
    password: Option<&str>,
) -> Result<SshSession> {
    let (key_file, pubkey) = ensure_keypair()?;
    let known = known_hosts_path();
    let state = Arc::new(Mutex::new(KeyState {
        fresh: None,
        rejected: None,
    }));
    let handler = HostHandler {
        host: host.to_string(),
        known_hosts: known,
        state: state.clone(),
    };
    let config = Arc::new(client::Config {
        nodelay: true,
        keepalive_interval: Some(Duration::from_secs(15)),
        window_size: 8 * 1024 * 1024,
        maximum_packet_size: 65536,
        ..<_>::default()
    });

    let mut handle = tokio::time::timeout(
        Duration::from_secs(8),
        client::connect(config, (host, port), handler),
    )
    .await
    .map_err(|_| anyhow::anyhow!("连接 {host}:{port} 超时，请确认 Fedora 地址正确且同处一个局域网"))?
    .map_err(|err| rejected_or(err, &state))?;

    let mut auth_mode = "";
    if key_file.exists() {
        let secret = load_secret_key(&key_file, None).context("读取本地私钥失败")?;
        let hash = handle.best_supported_rsa_hash().await?.flatten();
        let res = handle
            .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(secret), hash))
            .await?;
        if res.success() {
            auth_mode = "密钥";
        }
    }

    if auth_mode.is_empty() {
        let Some(pw) = password.filter(|p| !p.is_empty()) else {
            bail!("密钥登录尚未配置，请填写一次 Fedora 登录密码（连接后会自动装好免密密钥）");
        };
        let res = handle.authenticate_password(user, pw).await?;
        if !res.success() {
            bail!("Fedora 用户名或密码不正确");
        }
        auth_mode = "密码(已自动安装免密密钥)";
        let _ = install_pubkey_on_fedora(&handle, &pubkey).await;
    }

    let channel = handle.channel_open_session().await?;
    channel.exec(true, AGENT_CMD).await?;

    // Briefly check if exec immediately exited with an error before returning stream.
    let stream = channel.into_stream();
    let fresh_host_key = state.lock().ok().and_then(|s| s.fresh.clone());

    Ok(SshSession {
        handle,
        stream,
        auth_mode,
        fresh_host_key,
    })
}

async fn install_pubkey_on_fedora(handle: &client::Handle<HostHandler>, pubkey: &str) -> Result<()> {
    let quoted = format!("'{}'", pubkey.replace('\'', "'\"'\"'"));
    let cmd = format!(
        "umask 077; mkdir -p ~/.ssh; touch ~/.ssh/authorized_keys; grep -qxF {quoted} ~/.ssh/authorized_keys || echo {quoted} >> ~/.ssh/authorized_keys"
    );
    let mut channel = handle.channel_open_session().await?;
    channel.exec(true, cmd.as_str()).await?;
    let mut code = 1u32;
    while let Some(msg) = channel.wait().await {
        if let ChannelMsg::ExitStatus { exit_status } = msg {
            code = exit_status;
        }
    }
    if code != 0 {
        bail!("写入 Fedora authorized_keys 失败 (exit {code})");
    }
    Ok(())
}

fn remembered(path: &Path, host: &str) -> Result<Option<String>> {
    let Ok(text) = fs::read_to_string(path) else {
        return Ok(None);
    };
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(h), Some(fp)) = (parts.next(), parts.next()) {
            if h == host {
                return Ok(Some(fp.to_string()));
            }
        }
    }
    Ok(None)
}

fn remember(path: &Path, host: &str, fp: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut existing = fs::read_to_string(path).unwrap_or_default();
    if !existing.is_empty() && !existing.ends_with('\n') {
        existing.push('\n');
    }
    existing.push_str(&format!("{host} {fp}\n"));
    fs::write(path, existing)?;
    Ok(())
}

fn rejected_or(err: anyhow::Error, state: &Arc<Mutex<KeyState>>) -> anyhow::Error {
    if let Ok(guard) = state.lock() {
        if let Some(reason) = &guard.rejected {
            return anyhow::anyhow!(reason.clone());
        }
    }
    err
}
