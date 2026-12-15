use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use shuttle_core::clipboard::{ClipPayload, ClipboardSync};
use shuttle_core::lanmouse::opposite;
use shuttle_core::protocol::{Frame, Message, read_frame, write_frame};
use shuttle_core::transfer::{ReceiveState, delete_sources, plan_batch, send_batch};
use tokio::io::{AsyncRead, AsyncWrite, split};
use tokio::net::UnixListener;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::config::{agent_socket_path, ensure_local_dirs, local_inbox};
use crate::lanmouse_linux;

#[derive(Debug, Clone)]
pub enum LinuxCmd {
    SendFiles { paths: Vec<PathBuf>, move_mode: bool },
    SyncMouse { peer_side: String, enable: bool },
    SetClipboard(bool),
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum LinuxEv {
    Log(String),
    PeerConnected { hostname: String, peer_ip: String, side: String },
    PeerDisconnected(String),
    Progress { done: u64, total: u64, name: String },
    TransferDone { ok: bool, summary: String },
    FilesReceived(Vec<String>),
    ClipboardSynced(String),
}

pub fn spawn_bridge(
    ev_tx: mpsc::Sender<LinuxEv>,
    cancel: Arc<AtomicBool>,
    initial_side: String,
    initial_clip: bool,
    initial_auto_mouse: bool,
) -> UnboundedSender<LinuxCmd> {
    let (cmd_tx, cmd_rx) = unbounded_channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio");
        rt.block_on(bridge_loop(
            cmd_rx,
            ev_tx,
            cancel,
            initial_side,
            initial_clip,
            initial_auto_mouse,
        ));
    });
    cmd_tx
}

enum ClipAction {
    Enable(bool),
    ApplyRemote(ClipPayload),
}

fn spawn_clipboard_thread(
    out_tx: UnboundedSender<ClipPayload>,
    log_tx: Option<mpsc::Sender<LinuxEv>>,
) -> std::sync::mpsc::Sender<ClipAction> {
    let (action_tx, action_rx) = std::sync::mpsc::channel::<ClipAction>();
    std::thread::spawn(move || {
        let mut sync = match ClipboardSync::new() {
            Ok(s) => Some(s),
            Err(err) => {
                if let Some(tx) = &log_tx {
                    let _ = tx.send(LinuxEv::Log(format!("剪贴板初始化失败: {err}")));
                }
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
                            let info = match &payload {
                                ClipPayload::Text(t) => format!("收到文本 ({} 字)", t.chars().count()),
                                ClipPayload::ImagePng(b) => format!("收到截图 ({} KB)", b.len() / 1024),
                            };
                            match s.apply_remote(payload) {
                                Ok(()) => {
                                    if let Some(tx) = &log_tx {
                                        let _ = tx.send(LinuxEv::ClipboardSynced(info));
                                    }
                                }
                                Err(err) => {
                                    if let Some(tx) = &log_tx {
                                        let _ = tx.send(LinuxEv::Log(format!("写入剪贴板失败: {err}")));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if enabled {
                if let Some(s) = sync.as_mut() {
                    if let Some(payload) = s.poll_local() {
                        let info = match &payload {
                            ClipPayload::Text(t) => format!("发出文本 ({} 字)", t.chars().count()),
                            ClipPayload::ImagePng(b) => format!("发出截图 ({} KB)", b.len() / 1024),
                        };
                        if out_tx.send(payload).is_ok() {
                            if let Some(tx) = &log_tx {
                                let _ = tx.send(LinuxEv::ClipboardSynced(info));
                            }
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    });
    action_tx
}

async fn bridge_loop(
    mut cmd_rx: UnboundedReceiver<LinuxCmd>,
    ev_tx: mpsc::Sender<LinuxEv>,
    cancel: Arc<AtomicBool>,
    mut current_side: String,
    initial_clip: bool,
    initial_auto_mouse: bool,
) {
    let _ = ensure_local_dirs();
    let sock_path = agent_socket_path();
    let _ = std::fs::remove_file(&sock_path);
    let listener = match UnixListener::bind(&sock_path) {
        Ok(l) => l,
        Err(err) => {
            let _ = ev_tx.send(LinuxEv::Log(format!("监听本地代理通道失败: {err}")));
            return;
        }
    };

    let (clip_out_tx, mut clip_out_rx) = unbounded_channel::<ClipPayload>();
    let clip_ctrl = spawn_clipboard_thread(clip_out_tx, Some(ev_tx.clone()));
    let _ = clip_ctrl.send(ClipAction::Enable(initial_clip));

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else { break };
                match cmd {
                    LinuxCmd::Shutdown => break,
                    LinuxCmd::SetClipboard(flag) => {
                        let _ = clip_ctrl.send(ClipAction::Enable(flag));
                    }
                    LinuxCmd::SyncMouse { peer_side, .. } => {
                        current_side = peer_side;
                        let _ = ev_tx.send(LinuxEv::Log("尚未有 Windows 连入，已保存屏幕方向".into()));
                    }
                    LinuxCmd::SendFiles { .. } => {
                        let _ = ev_tx.send(LinuxEv::TransferDone {
                            ok: false,
                            summary: "尚未有 Windows 连入".into(),
                        });
                    }
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _)) => {
                        let res = serve_stream(
                            stream,
                            &mut cmd_rx,
                            &mut clip_out_rx,
                            &clip_ctrl,
                            Some(&ev_tx),
                            &cancel,
                            &mut current_side,
                            initial_auto_mouse,
                            false,
                        ).await;
                        if res == "__SHUTDOWN__" {
                            break;
                        }
                        let _ = ev_tx.send(LinuxEv::PeerDisconnected(res));
                    }
                    Err(err) => {
                        let _ = ev_tx.send(LinuxEv::Log(format!("接受连接出错: {err}")));
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_file(&sock_path);
}

#[allow(clippy::too_many_arguments)]
pub async fn serve_stream<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    cmd_rx: &mut UnboundedReceiver<LinuxCmd>,
    clip_out_rx: &mut UnboundedReceiver<ClipPayload>,
    clip_ctrl: &std::sync::mpsc::Sender<ClipAction>,
    ev_tx: Option<&mpsc::Sender<LinuxEv>>,
    cancel: &AtomicBool,
    current_side: &mut String,
    auto_mouse: bool,
    headless: bool,
) -> String {
    let (mut reader, mut writer) = split(stream);
    let mut recv_state = ReceiveState::new(local_inbox());
    let mut pending_moves: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    let mut next_batch_id = 1u64;
    let mut peer_ip = String::new();

    while clip_out_rx.try_recv().is_ok() {}

    loop {
        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else { return "__SHUTDOWN__".into() };
                match cmd {
                    LinuxCmd::Shutdown => return "__SHUTDOWN__".into(),
                    LinuxCmd::SetClipboard(flag) => {
                        let _ = clip_ctrl.send(ClipAction::Enable(flag));
                    }
                    LinuxCmd::SyncMouse { peer_side, enable } => {
                        *current_side = peer_side.clone();
                        if enable && !peer_ip.is_empty() {
                            match lanmouse_linux::apply_and_launch(&peer_ip, &peer_side, None, headless) {
                                Ok(msg) => emit_log(ev_tx, msg),
                                Err(err) => emit_log(ev_tx, format!("Lan Mouse 失败: {err}")),
                            }
                        }
                        let msg = Frame::Control(Message::MouseSync {
                            side: opposite(&peer_side).into(),
                            peer_ip: String::new(),
                            peer_fp: None,
                            enable,
                        });
                        if let Err(err) = write_frame(&mut writer, &msg).await {
                            return format!("通道断开: {err}");
                        }
                    }
                    LinuxCmd::SendFiles { paths, move_mode } => {
                        cancel.store(false, Ordering::Relaxed);
                        match plan_batch(&paths) {
                            Ok(plan) => {
                                let batch_id = next_batch_id;
                                next_batch_id += 1;
                                if move_mode {
                                    pending_moves.insert(batch_id, plan.top_sources.clone());
                                }
                                let ev_p = ev_tx.cloned();
                                if let Err(err) = send_batch(
                                    &mut writer,
                                    batch_id,
                                    &plan,
                                    move_mode,
                                    cancel,
                                    |done, total, name| {
                                        if let Some(tx) = &ev_p {
                                            let _ = tx.send(LinuxEv::Progress {
                                                done,
                                                total,
                                                name: name.to_string(),
                                            });
                                        }
                                    },
                                ).await {
                                    pending_moves.remove(&batch_id);
                                    if let Some(tx) = ev_tx {
                                        let _ = tx.send(LinuxEv::TransferDone {
                                            ok: false,
                                            summary: format!("发送失败: {err}"),
                                        });
                                    }
                                    return format!("连接中断: {err}");
                                }
                            }
                            Err(err) => {
                                if let Some(tx) = ev_tx {
                                    let _ = tx.send(LinuxEv::TransferDone {
                                        ok: false,
                                        summary: format!("无法发送: {err}"),
                                    });
                                }
                            }
                        }
                    }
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
                    Ok(None) => return "Windows 端已断开".into(),
                    Err(err) => return format!("读取失败: {err}"),
                    Ok(Some(frame)) => match frame {
                        Frame::Control(Message::Hello { hostname, side, peer_ip_hint, .. }) => {
                            if let Some(ip) = peer_ip_hint {
                                peer_ip = ip;
                            }
                            if !side.is_empty() {
                                *current_side = side.clone();
                            }
                            if let Some(tx) = ev_tx {
                                let _ = tx.send(LinuxEv::PeerConnected {
                                    hostname,
                                    peer_ip: peer_ip.clone(),
                                    side: current_side.clone(),
                                });
                            }
                            if auto_mouse && !peer_ip.is_empty() {
                                match lanmouse_linux::apply_and_launch(&peer_ip, current_side, None, headless) {
                                    Ok(msg) => emit_log(ev_tx, msg),
                                    Err(err) => emit_log(ev_tx, format!("Lan Mouse 失败: {err}")),
                                }
                            }
                        }
                        Frame::Control(Message::MouseSync { side, peer_ip: p_ip, peer_fp, enable }) => {
                            if !p_ip.is_empty() {
                                peer_ip = p_ip;
                            }
                            if !side.is_empty() {
                                *current_side = side;
                            }
                            if enable && !peer_ip.is_empty() {
                                match lanmouse_linux::apply_and_launch(&peer_ip, current_side, peer_fp.as_deref(), headless) {
                                    Ok(msg) => emit_log(ev_tx, msg),
                                    Err(err) => emit_log(ev_tx, format!("Lan Mouse 失败: {err}")),
                                }
                            }
                        }
                        Frame::Control(Message::ClipText { text }) => {
                            let _ = clip_ctrl.send(ClipAction::ApplyRemote(ClipPayload::Text(text)));
                        }
                        Frame::ClipImage(png) => {
                            let _ = clip_ctrl.send(ClipAction::ApplyRemote(ClipPayload::ImagePng(png)));
                        }
                        Frame::Control(Message::BatchBegin { batch_id, .. }) => {
                            let _ = recv_state.begin_batch(batch_id).await;
                        }
                        Frame::Control(Message::EntryStart { batch_id, transfer_id, rel_path, is_dir, .. }) => {
                            let _ = recv_state.entry_start(batch_id, transfer_id, &rel_path, is_dir).await;
                        }
                        Frame::FileChunk { transfer_id, data } => {
                            let _ = recv_state.write_chunk(transfer_id, &data).await;
                        }
                        Frame::Control(Message::EntryDone { batch_id, transfer_id, size, sha256 }) => {
                            let _ = recv_state.entry_done(batch_id, transfer_id, size, sha256).await;
                        }
                        Frame::Control(Message::BatchEnd { batch_id }) => {
                            let ack = match recv_state.finish_batch(batch_id).await {
                                Ok(saved_names) => {
                                    notify("文件到了", &format!("已保存 {} 项到 ~/Shuttle/incoming", saved_names.len()));
                                    if let Some(tx) = ev_tx {
                                        let _ = tx.send(LinuxEv::FilesReceived(saved_names.clone()));
                                    }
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
                                let mut summary = format!("已送到 Windows（{count} 项）");
                                if let Some(sources) = moved_sources {
                                    match delete_sources(&sources) {
                                        Ok(()) => summary = format!("已移动到 Windows（{count} 项，本地源文件已移除）"),
                                        Err(err) => summary = format!("已送到 Windows，但删除源文件失败: {err}"),
                                    }
                                }
                                if let Some(tx) = ev_tx {
                                    let _ = tx.send(LinuxEv::TransferDone { ok: true, summary });
                                }
                            } else {
                                let msg = error.unwrap_or_else(|| "Windows 接收失败".into());
                                if let Some(tx) = ev_tx {
                                    let _ = tx.send(LinuxEv::TransferDone {
                                        ok: false,
                                        summary: format!("传输未完成（源文件已保留）: {msg}"),
                                    });
                                }
                            }
                        }
                        Frame::Control(Message::Ping) => {
                            let _ = write_frame(&mut writer, &Frame::Control(Message::Pong)).await;
                        }
                        Frame::Control(Message::Pong) => {}
                    }
                }
            }
        }
    }
}

pub fn run_headless_agent() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio");
    rt.block_on(async {
        let sock = agent_socket_path();
        if let Ok(mut unix) = tokio::net::UnixStream::connect(&sock).await {
            let mut stdio = tokio::io::join(tokio::io::stdin(), tokio::io::stdout());
            let _ = tokio::io::copy_bidirectional(&mut stdio, &mut unix).await;
            return;
        }

        // No Fedora GUI running: discover Wayland session env and serve headless.
        crate::config::ensure_wayland_env();
        let _ = ensure_local_dirs();
        let settings = crate::config::LinuxSettings::load();
        let (clip_out_tx, mut clip_out_rx) = unbounded_channel::<ClipPayload>();
        let clip_ctrl = spawn_clipboard_thread(clip_out_tx, None);
        let _ = clip_ctrl.send(ClipAction::Enable(settings.sync_clipboard));
        let (_cmd_tx, mut cmd_rx) = unbounded_channel::<LinuxCmd>();
        let cancel = AtomicBool::new(false);
        let mut side = settings.peer_side;
        let stdio = tokio::io::join(tokio::io::stdin(), tokio::io::stdout());
        let _ = serve_stream(
            stdio,
            &mut cmd_rx,
            &mut clip_out_rx,
            &clip_ctrl,
            None,
            &cancel,
            &mut side,
            settings.auto_mouse,
            true,
        )
        .await;
    });
}

fn emit_log(ev_tx: Option<&mpsc::Sender<LinuxEv>>, text: String) {
    if let Some(tx) = ev_tx {
        let _ = tx.send(LinuxEv::Log(text));
    }
}

fn notify(title: &str, body: &str) {
    let _ = Command::new("notify-send")
        .args(["--app-name=穿梭", title, body])
        .spawn();
}
