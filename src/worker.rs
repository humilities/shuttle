use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::discover::{self, TIMEOUT_HELP};
use crate::echo::EchoGuard;
use crate::paths::{Entry, sftp_join};
use crate::session::{self, Link, Remote};

pub enum Cmd {
    Connect(Link),
    List { generation: u64, path: String },
    Upload { locals: Vec<PathBuf>, remote_dir: String },
    Download { remotes: Vec<String>, local_dir: PathBuf },
    Mkdir(String),
    Delete(Vec<String>),
    Rename { src: String, dst: String },
    PushClip(String),
    Shutdown,
}

pub enum Ev {
    Log(String),
    Connected { home: String, os_name: String, auth: String },
    ConnectFailed(String),
    Listed { generation: u64, path: String, entries: Vec<Entry> },
    ListFailed(String),
    Progress { done: u64, total: u64, name: String },
    TaskDone(String),
    TaskFailed(String),
    Arrived(String),
}

pub fn spawn(events: Sender<Ev>, cancel: Arc<AtomicBool>) -> UnboundedSender<Cmd> {
    let (tx, rx) = unbounded_channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio");
        runtime.block_on(run(rx, events, cancel));
    });
    tx
}

async fn run(mut rx: UnboundedReceiver<Cmd>, events: Sender<Ev>, cancel: Arc<AtomicBool>) {
    let mut remote: Option<Remote> = None;
    let mut seen: HashMap<String, (Option<u64>, Option<u64>)> = HashMap::new();
    let mut guard = EchoGuard::default();
    let pubkey = crate::config::ensure_keypair().ok();
    loop {
        tokio::select! {
            biased;
            cmd = rx.recv() => {
                let Some(cmd) = cmd else { break };
                if matches!(cmd, Cmd::Shutdown) {
                    break;
                }
                cancel.store(false, Ordering::Relaxed);
                handle(&mut remote, cmd, &events, &cancel, pubkey.as_deref(), &mut guard).await;
            }
            _ = tokio::time::sleep(Duration::from_secs(2)), if remote.is_some() => {
                if let Some(current) = remote.as_mut() {
                    if let Err(err) = poll(current, &events, &mut seen, &mut guard).await {
                        log(&events, format!("接收文件时出错，会继续重试: {err}"));
                    }
                }
            }
        }
    }
}

async fn handle(
    remote: &mut Option<Remote>,
    cmd: Cmd,
    events: &Sender<Ev>,
    cancel: &AtomicBool,
    pubkey: Option<&str>,
    guard: &mut EchoGuard,
) {
    match cmd {
        Cmd::Connect(link) => match do_connect(link, pubkey, events).await {
            Ok(next) => {
                let home = next.home.clone();
                let os_name = next.os_name.clone();
                let auth = next.auth.clone();
                if let Some(fresh) = &next.fresh_host_key {
                    log(events, format!("第一次连接，已记住主机密钥 {fresh}"));
                }
                let who = if os_name == "windows" { "Windows" } else { os_name.as_str() };
                log(events, format!("已连接 {who}，登录方式: {auth}，主目录 {home}"));
                *remote = Some(next);
                let _ = events.send(Ev::Connected { home, os_name, auth });
            }
            Err(err) => {
                let _ = events.send(Ev::ConnectFailed(err));
            }
        },
        Cmd::List { generation, path } => {
            let Some(current) = remote.as_ref() else {
                let _ = events.send(Ev::ListFailed("还没有连接".into()));
                return;
            };
            match current.list(&path).await {
                Ok(entries) => {
                    let _ = events.send(Ev::Listed { generation, path, entries });
                }
                Err(err) => {
                    let _ = events.send(Ev::ListFailed(err.to_string()));
                }
            }
        }
        Cmd::Upload { locals, remote_dir } => {
            let Some(current) = remote.as_ref() else {
                let _ = events.send(Ev::TaskFailed("还没有连接".into()));
                return;
            };
            let tx = events.clone();
            match current
                .upload(&locals, &remote_dir, cancel, |done, total, name| {
                    let _ = tx.send(Ev::Progress { done, total, name });
                })
                .await
            {
                Ok(count) => {
                    let _ = events.send(Ev::TaskDone(format!("已上传 {count} 个文件")));
                }
                Err(err) => fail(events, err.to_string()),
            }
        }
        Cmd::Download { remotes, local_dir } => {
            let Some(current) = remote.as_ref() else {
                let _ = events.send(Ev::TaskFailed("还没有连接".into()));
                return;
            };
            let tx = events.clone();
            match current
                .download(&remotes, &local_dir, cancel, |done, total, name| {
                    let _ = tx.send(Ev::Progress { done, total, name });
                })
                .await
            {
                Ok(count) => {
                    let _ = events.send(Ev::TaskDone(format!("已下载 {count} 个文件")));
                }
                Err(err) => fail(events, err.to_string()),
            }
        }
        Cmd::Mkdir(path) => {
            let Some(current) = remote.as_ref() else { return };
            match current.mkdir_p(&path).await {
                Ok(()) => {
                    let _ = events.send(Ev::TaskDone("已新建文件夹".into()));
                }
                Err(err) => fail(events, err.to_string()),
            }
        }
        Cmd::Delete(paths) => {
            let Some(current) = remote.as_ref() else { return };
            let mut failed = None;
            for path in &paths {
                if let Err(err) = current.remove_any(path).await {
                    failed = Some(err.to_string());
                    break;
                }
            }
            if let Some(err) = failed {
                fail(events, err);
            } else {
                let _ = events.send(Ev::TaskDone(format!("已删除 {} 项", paths.len())));
            }
        }
        Cmd::Rename { src, dst } => {
            let Some(current) = remote.as_ref() else { return };
            match current.rename(&src, &dst).await {
                Ok(()) => {
                    let _ = events.send(Ev::TaskDone("已重命名".into()));
                }
                Err(err) => fail(events, err.to_string()),
            }
        }
        Cmd::PushClip(text) => {
            if guard.is_echo(&text) {
                return;
            }
            let Some(current) = remote.as_ref() else { return };
            if text.len() > 500_000 {
                return;
            }
            let path = match sftp_join(&current.home, &["Shuttle", "clip-to-windows.txt"]) {
                Ok(path) => path,
                Err(_) => return,
            };
            if current.write_bytes(&path, text.as_bytes()).await.is_ok() {
                guard.mark(&text);
            }
        }
        Cmd::Shutdown => {}
    }
}

async fn do_connect(link: Link, pubkey: Option<&str>, events: &Sender<Ev>) -> Result<Remote, String> {
    let state = discover::probe_port(&link.host, link.port, Duration::from_secs(3));
    if state == "timeout" {
        return Err(TIMEOUT_HELP.into());
    }
    if state == "refused" {
        return Err("对方拒绝了 SSH。请先在 Windows 上运行安装脚本，它会打开 OpenSSH。".into());
    }
    let mut remote = session::connect(&link).await.map_err(|err| err.to_string())?;
    if remote.auth == "password" {
        if let Some(pubkey) = pubkey {
            match remote.install_pubkey(pubkey).await {
                Ok(()) => {
                    log(events, "已装上密钥，正在改用密钥重新连接".into());
                    drop(remote);
                    let mut again = link;
                    again.password = None;
                    remote = session::connect(&again).await.map_err(|err| err.to_string())?;
                    log(events, "下次不用再填密码".into());
                }
                Err(err) => log(events, format!("密码已经连上，但公钥没写进去: {err}")),
            }
        }
    }
    Ok(remote)
}

async fn poll(remote: &Remote, events: &Sender<Ev>, seen: &mut HashMap<String, (Option<u64>, Option<u64>)>, guard: &mut EchoGuard) -> anyhow::Result<()> {
    pull_clip(remote, guard).await?;
    let outbox = sftp_join(&remote.home, &["Shuttle", "outbox"]).map_err(|err| anyhow::anyhow!(err))?;
    let rows = match remote.list(&outbox).await {
        Ok(rows) => rows,
        Err(_) => return Ok(()),
    };
    let current: HashMap<_, _> = rows.iter().map(|row| (row.path.clone(), (row.size, row.mtime))).collect();
    let ready: Vec<_> = rows.into_iter().filter(|row| seen.get(&row.path) == Some(&(row.size, row.mtime))).collect();
    *seen = current;
    for row in ready {
        let staging = crate::config::local_inbox().join(".staging");
        std::fs::create_dir_all(&staging)?;
        remote.download(std::slice::from_ref(&row.path), &staging, &AtomicBool::new(false), |_, _, _| {}).await?;
        let downloaded = staging.join(&row.name);
        let mut final_path = crate::config::local_inbox().join(&row.name);
        if final_path.exists() {
            final_path = unique_path(final_path);
        }
        std::fs::rename(&downloaded, &final_path)?;
        remote.remove_any(&row.path).await?;
        seen.remove(&row.path);
        let _ = events.send(Ev::Arrived(final_path.file_name().and_then(|n| n.to_str()).unwrap_or(&row.name).to_string()));
        notify("文件到了", &format!("{} 已放进 Shuttle/incoming", final_path.file_name().and_then(|n| n.to_str()).unwrap_or("文件")));
    }
    Ok(())
}

async fn pull_clip(remote: &Remote, guard: &mut EchoGuard) -> anyhow::Result<()> {
    let path = sftp_join(&remote.home, &["Shuttle", "clip-to-fedora.txt"]).map_err(|err| anyhow::anyhow!(err))?;
    let Some(data) = remote.read_bytes(&path).await? else {
        return Ok(());
    };
    remote.remove_file(&path).await?;
    let text = String::from_utf8_lossy(&data).to_string();
    if text.is_empty() || guard.is_echo(&text) {
        return Ok(());
    }
    guard.mark(&text);
    if let Ok(mut child) = Command::new("wl-copy")
        .args(["--type", "text/plain"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            let _ = stdin.write_all(text.as_bytes());
        }
        let _ = child.wait();
    }
    Ok(())
}

fn unique_path(path: PathBuf) -> PathBuf {
    let stem = path.file_stem().and_then(|n| n.to_str()).unwrap_or("file");
    let ext = path.extension().and_then(|n| n.to_str()).unwrap_or("");
    for index in 1..1000 {
        let name = if ext.is_empty() { format!("{stem}-{index}") } else { format!("{stem}-{index}.{ext}") };
        let candidate = path.with_file_name(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    path
}

fn log(events: &Sender<Ev>, text: String) {
    let _ = events.send(Ev::Log(text));
}

fn fail(events: &Sender<Ev>, text: String) {
    if text.contains("已取消") {
        log(events, "已取消".into());
        let _ = events.send(Ev::TaskDone("已取消".into()));
    } else {
        let _ = events.send(Ev::TaskFailed(text));
    }
}

pub fn notify(title: &str, body: &str) {
    let _ = Command::new("notify-send").args(["--app-name=穿梭", title, body]).spawn();
}
