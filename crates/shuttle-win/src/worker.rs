use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use shuttle_core::clipboard::{ClipPayload, ClipboardSync};
use shuttle_core::lanmouse::opposite;
use shuttle_core::protocol::{Frame, Message, read_frame, write_frame};
use shuttle_core::transfer::{ReceiveState, delete_sources, plan_batch, send_batch};
use tokio::io::split;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::config::inbox_dir;
use crate::lanmouse_win::{ensure_lan_mouse_running, local_ipv4_for};
use crate::ssh::connect_and_open_agent;

#[derive(Debug, Clone)]
pub enum WinCmd {
    Connect {
        host: String,
        user: String,
        port: u16,
        password: Option<String>,
        fedora_side: String,
        auto_mouse: bool,
        sync_clipboard: bool,
    },
    Disconnect,
    SendFiles {
        paths: Vec<PathBuf>,
        move_mode: bool,
    },
    SyncMouse {
        fedora_side: String,
        enable: bool,
    },
    SetClipboard(bool),
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum WinEv {
    Log(String),
    Connected { auth_mode: String },
    Disconnected(String),
    Progress { done: u64, total: u64, name: String },
    TransferDone { ok: bool, summary: String },
    FilesReceived(Vec<String>),
    ClipboardSynced(String),
}

pub fn spawn(ev_tx: mpsc::Sender<WinEv>, cancel: Arc<AtomicBool>) -> UnboundedSender<WinCmd> {
    let (cmd_tx, cmd_rx) = unbounded_channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        rt.block_on(worker_loop(cmd_rx, ev_tx, cancel));
    });
    cmd_tx
}

enum ClipAction {
    Enable(bool),
    ApplyRemote(ClipPayload),
}

fn spawn_clipboard_thread(
    out_tx: UnboundedSender<ClipPayload>,
    ev_tx: mpsc::Sender<WinEv>,
) -> std::sync::mpsc::Sender<ClipAction> {
    let (action_tx, action_rx) = std::sync::mpsc::channel::<ClipAction>();
    std::thread::spawn(move || {
        let mut sync = match ClipboardSync::new() {
            Ok(s) => Some(s),
            Err(err) => {
                let _ = ev_tx.send(WinEv::Log(format!("剪贴板初始化失败: {err}")));
                None
            }
        };
        let mut enabled = true;
        loop {
            while let Ok(act) = action_rx.try_recv() {
                match act {
                    ClipAction::Enable(flag) => enabled = flag,
                    ClipAction::ApplyRemote(payload) => {
                        if !enabled {
                            continue;
                        }
                        if let Some(s) = sync.as_mut() {
                            let kind = match &payload {
                                ClipPayload::Text(t) => format!("收到文本 ({} 字)", t.chars().count()),
                                ClipPayload::ImagePng(b) => format!("收到截图 ({} KB)", b.len() / 1024),
                            };
                            match s.apply_remote(payload) {
                                Ok(()) => {
                                    let _ = ev_tx.send(WinEv::ClipboardSynced(kind));
                                }
                                Err(err) => {
                                    let _ = ev_tx.send(WinEv::Log(format!("写入剪贴板失败: {err}")));
                                }
                            }
                        }
                    }
                }
            }
            if enabled {
                if let Some(s) = sync.as_mut() {
                    if let Some(payload) = s.poll_local() {
                        let kind = match &payload {
                            ClipPayload::Text(t) => format!("发出文本 ({} 字)", t.chars().count()),
                            ClipPayload::ImagePng(b) => format!("发出截图 ({} KB)", b.len() / 1024),
                        };
                        if out_tx.send(payload).is_ok() {
                            let _ = ev_tx.send(WinEv::ClipboardSynced(kind));
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    });
    action_tx
}

async fn worker_loop(
    mut cmd_rx: UnboundedReceiver<WinCmd>,
    ev_tx: mpsc::Sender<WinEv>,
    cancel: Arc<AtomicBool>,
) {
    let (clip_out_tx, mut clip_out_rx) = unbounded_channel::<ClipPayload>();
    let clip_ctrl = spawn_clipboard_thread(clip_out_tx, ev_tx.clone());

    loop {
        let Some(cmd) = cmd_rx.recv().await else {
            break;
        };
        match cmd {
            WinCmd::Shutdown => break,
            WinCmd::SetClipboard(flag) => {
                let _ = clip_ctrl.send(ClipAction::Enable(flag));
            }
            WinCmd::SyncMouse { fedora_side, .. } => {
                let _ = ev_tx.send(WinEv::Log(format!(
                    "尚未连接 Fedora，已记住方向 ({fedora_side})"
                )));
            }
            WinCmd::Disconnect => {}
            WinCmd::SendFiles { .. } => {
                let _ = ev_tx.send(WinEv::TransferDone {
                    ok: false,
                    summary: "还没连接 Fedora".into(),
                });
            }
            WinCmd::Connect {
                host,
                user,
                port,
                password,
                fedora_side,
                auto_mouse,
                sync_clipboard,
            } => {
                let _ = clip_ctrl.send(ClipAction::Enable(sync_clipboard));
                let _ = ev_tx.send(WinEv::Log(format!("正在通过 SSH 连接 {user}@{host}:{port} …")));
                match connect_and_open_agent(&host, &user, port, password.as_deref()).await {
                    Ok(session) => {
                        if let Some(ref fk) = session.fresh_host_key {
                            let _ = ev_tx.send(WinEv::Log(format!("首次连接，已记住 Fedora 主机密钥 {fk}")));
                        }
                        let _ = ev_tx.send(WinEv::Connected {
                            auth_mode: session.auth_mode.to_string(),
                        });
                        let reason = run_connected_session(
                            session,
                            &host,
                            &fedora_side,
                            auto_mouse,
                            &mut cmd_rx,
                            &mut clip_out_rx,
                            &clip_ctrl,
                            &ev_tx,
                            &cancel,
                        )
                        .await;
                        if reason == "__SHUTDOWN__" {
                            break;
                        }
                        let _ = ev_tx.send(WinEv::Disconnected(reason));
                    }
                    Err(err) => {
                        let _ = ev_tx.send(WinEv::Disconnected(err.to_string()));
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_connected_session(
    session: crate::ssh::SshSession,
    fedora_host: &str,
    initial_fedora_side: &str,
    auto_mouse: bool,
    cmd_rx: &mut UnboundedReceiver<WinCmd>,
    clip_out_rx: &mut UnboundedReceiver<ClipPayload>,
    clip_ctrl: &std::sync::mpsc::Sender<ClipAction>,
    ev_tx: &mpsc::Sender<WinEv>,
    cancel: &Arc<AtomicBool>,
) -> String {
    let _ssh_handle = session.handle;
    let (mut reader, mut writer) = split(session.stream);
    let mut recv_state = ReceiveState::new(inbox_dir());
    let mut pending_moves: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    let mut next_batch_id = 1u64;
    let my_ip = local_ipv4_for(fedora_host).unwrap_or_default();
    let hostname = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "windows".into());

    let hello = Frame::Control(Message::Hello {
        os: "windows".into(),
        hostname,
        side: opposite(initial_fedora_side).into(),
        peer_ip_hint: if my_ip.is_empty() { None } else { Some(my_ip.clone()) },
        lan_mouse_fp: None,
    });
    if let Err(err) = write_frame(&mut writer, &hello).await {
        return format!("握手失败: {err}");
    }

    if auto_mouse {
        let host_clone = fedora_host.to_string();
        let side_clone = initial_fedora_side.to_string();
        let ev_clone = ev_tx.clone();
        tokio::task::spawn_blocking(move || {
            match ensure_lan_mouse_running(&host_clone, &side_clone, None) {
                Ok(msg) => {
                    let _ = ev_clone.send(WinEv::Log(msg));
                }
                Err(err) => {
                    let _ = ev_clone.send(WinEv::Log(format!("Lan Mouse 启动失败: {err}")));
                }
            }
        });
        if !my_ip.is_empty() {
            let sync_msg = Frame::Control(Message::MouseSync {
                side: opposite(initial_fedora_side).into(),
                peer_ip: my_ip.clone(),
                peer_fp: None,
                enable: true,
            });
            let _ = write_frame(&mut writer, &sync_msg).await;
        }
    }

    // Drain any stale local clipboard events queued before connect.
    while clip_out_rx.try_recv().is_ok() {}

    loop {
        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else {
                    return "__SHUTDOWN__".into();
                };
                match cmd {
                    WinCmd::Shutdown => return "__SHUTDOWN__".into(),
                    WinCmd::Disconnect => return "已手动断开".into(),
                    WinCmd::SetClipboard(flag) => {
                        let _ = clip_ctrl.send(ClipAction::Enable(flag));
                    }
                    WinCmd::SyncMouse { fedora_side, enable } => {
                        let host_clone = fedora_host.to_string();
                        let side_clone = fedora_side.clone();
                        let ev_clone = ev_tx.clone();
                        if enable {
                            tokio::task::spawn_blocking(move || {
                                match ensure_lan_mouse_running(&host_clone, &side_clone, None) {
                                    Ok(msg) => { let _ = ev_clone.send(WinEv::Log(msg)); }
                                    Err(err) => { let _ = ev_clone.send(WinEv::Log(format!("Lan Mouse 失败: {err}"))); }
                                }
                            });
                        }
                        if !my_ip.is_empty() {
                            let msg = Frame::Control(Message::MouseSync {
                                side: opposite(&fedora_side).into(),
                                peer_ip: my_ip.clone(),
                                peer_fp: None,
                                enable,
                            });
                            if let Err(err) = write_frame(&mut writer, &msg).await {
                                return format!("连接已断开: {err}");
                            }
                        }
                    }
                    WinCmd::SendFiles { paths, move_mode } => {
                        cancel.store(false, Ordering::Relaxed);
                        match plan_batch(&paths) {
                            Ok(plan) => {
                                let batch_id = next_batch_id;
                                next_batch_id += 1;
                                let top_sources = plan.top_sources.clone();
                                if move_mode {
                                    pending_moves.insert(batch_id, top_sources);
                                }
                                let mode_word = if move_mode { "移动" } else { "复制" };
                                let _ = ev_tx.send(WinEv::Log(format!(
                                    "开始{mode_word} {} 个文件到 Fedora…",
                                    plan.total_files
                                )));
                                let ev_p = ev_tx.clone();
                                if let Err(err) = send_batch(
                                    &mut writer,
                                    batch_id,
                                    &plan,
                                    move_mode,
                                    cancel,
                                    |done, total, name| {
                                        let _ = ev_p.send(WinEv::Progress {
                                            done,
                                            total,
                                            name: name.to_string(),
                                        });
                                    },
                                ).await {
                                    pending_moves.remove(&batch_id);
                                    let _ = ev_tx.send(WinEv::TransferDone {
                                        ok: false,
                                        summary: format!("发送失败: {err}"),
                                    });
                                    return format!("连接中断: {err}");
                                }
                            }
                            Err(err) => {
                                let _ = ev_tx.send(WinEv::TransferDone {
                                    ok: false,
                                    summary: format!("无法发送: {err}"),
                                });
                            }
                        }
                    }
                    WinCmd::Connect { .. } => {}
                }
            }
            clip = clip_out_rx.recv() => {
                if let Some(payload) = clip {
                    let frame = match payload {
                        ClipPayload::Text(text) => Frame::Control(Message::ClipText { text }),
                        ClipPayload::ImagePng(png) => Frame::ClipImage(png),
                    };
                    if let Err(err) = write_frame(&mut writer, &frame).await {
                        return format!("连接已断开: {err}");
                    }
                }
            }
            frame_res = read_frame(&mut reader) => {
                match frame_res {
                    Ok(None) => return "Fedora 端关闭了连接".into(),
                    Err(err) => return format!("连接读取失败: {err}"),
                    Ok(Some(frame)) => {
                        match frame {
                            Frame::Control(Message::ClipText { text }) => {
                                let _ = clip_ctrl.send(ClipAction::ApplyRemote(ClipPayload::Text(text)));
                            }
                            Frame::ClipImage(png) => {
                                let _ = clip_ctrl.send(ClipAction::ApplyRemote(ClipPayload::ImagePng(png)));
                            }
                            Frame::Control(Message::MouseSync { side, peer_ip, peer_fp, enable }) => {
                                if enable {
                                    let ev_clone = ev_tx.clone();
                                    let target_ip = if peer_ip.is_empty() { fedora_host.to_string() } else { peer_ip };
                                    tokio::task::spawn_blocking(move || {
                                        match ensure_lan_mouse_running(&target_ip, &side, peer_fp.as_deref()) {
                                            Ok(msg) => { let _ = ev_clone.send(WinEv::Log(msg)); }
                                            Err(err) => { let _ = ev_clone.send(WinEv::Log(format!("Lan Mouse 失败: {err}"))); }
                                        }
                                    });
                                }
                            }
                            Frame::Control(Message::BatchBegin { batch_id, .. }) => {
                                if let Err(err) = recv_state.begin_batch(batch_id).await {
                                    let _ = ev_tx.send(WinEv::Log(format!("接收初始化失败: {err}")));
                                }
                            }
                            Frame::Control(Message::EntryStart { batch_id, transfer_id, rel_path, is_dir, .. }) => {
                                if let Err(err) = recv_state.entry_start(batch_id, transfer_id, &rel_path, is_dir).await {
                                    let _ = ev_tx.send(WinEv::Log(format!("接收文件失败: {err}")));
                                }
                            }
                            Frame::FileChunk { transfer_id, data } => {
                                if let Err(err) = recv_state.write_chunk(transfer_id, &data).await {
                                    let _ = ev_tx.send(WinEv::Log(format!("写入文件块失败: {err}")));
                                }
                            }
                            Frame::Control(Message::EntryDone { batch_id, transfer_id, size, sha256 }) => {
                                if let Err(err) = recv_state.entry_done(batch_id, transfer_id, size, sha256).await {
                                    let _ = ev_tx.send(WinEv::Log(format!("文件校验失败: {err}")));
                                }
                            }
                            Frame::Control(Message::BatchEnd { batch_id }) => {
                                let ack = match recv_state.finish_batch(batch_id).await {
                                    Ok(saved_names) => {
                                        let _ = ev_tx.send(WinEv::FilesReceived(saved_names.clone()));
                                        Message::BatchAck { batch_id, ok: true, saved_names, error: None }
                                    }
                                    Err(err) => {
                                        recv_state.cleanup_active().await;
                                        Message::BatchAck { batch_id, ok: false, saved_names: Vec::new(), error: Some(err.to_string()) }
                                    }
                                };
                                if let Err(err) = write_frame(&mut writer, &Frame::Control(ack)).await {
                                    return format!("回执发送失败: {err}");
                                }
                            }
                            Frame::Control(Message::BatchAck { batch_id, ok, saved_names, error }) => {
                                let moved_sources = pending_moves.remove(&batch_id);
                                if ok {
                                    let count = saved_names.len();
                                    let mut summary = format!("已送到 Fedora（{count} 项）");
                                    if let Some(sources) = moved_sources {
                                        match delete_sources(&sources) {
                                            Ok(()) => summary = format!("已移动到 Fedora（{count} 项，本地源文件已移除）"),
                                            Err(err) => summary = format!("已送到 Fedora，但删除源文件失败: {err}"),
                                        }
                                    }
                                    let _ = ev_tx.send(WinEv::TransferDone { ok: true, summary });
                                } else {
                                    let err_msg = error.unwrap_or_else(|| "对方接收失败".into());
                                    let _ = ev_tx.send(WinEv::TransferDone {
                                        ok: false,
                                        summary: format!("传输未完成（源文件已保留）: {err_msg}"),
                                    });
                                }
                            }
                            Frame::Control(Message::Ping) => {
                                let _ = write_frame(&mut writer, &Frame::Control(Message::Pong)).await;
                            }
                            Frame::Control(Message::Hello { .. }) | Frame::Control(Message::Pong) => {}
                        }
                    }
                }
            }
        }
    }
}
