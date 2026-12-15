use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::protocol::{CHUNK_SIZE, Frame, Message, sanitize_rel_path, write_frame};

#[derive(Debug, Clone)]
pub struct PlannedEntry {
    pub transfer_id: u64,
    pub local_path: PathBuf,
    pub rel_path: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub struct BatchPlan {
    pub entries: Vec<PlannedEntry>,
    pub top_sources: Vec<PathBuf>,
    pub total_files: u64,
    pub total_bytes: u64,
}

pub fn plan_batch(paths: &[PathBuf]) -> Result<BatchPlan> {
    let mut entries = Vec::new();
    let mut top_sources = Vec::new();
    let mut used_roots = HashSet::new();
    let mut next_id = 1u64;
    let mut total_files = 0u64;
    let mut total_bytes = 0u64;

    for raw_path in paths {
        if !raw_path.exists() {
            bail!("找不到路径: {}", raw_path.display());
        }
        let base_name = raw_path
            .file_name()
            .and_then(|n| n.to_str())
            .context("文件名不是有效 UTF-8")?;
        let root_name = unique_root_name(base_name, &mut used_roots);
        top_sources.push(raw_path.clone());
        walk_entry(
            raw_path,
            &root_name,
            &mut next_id,
            &mut total_files,
            &mut total_bytes,
            &mut entries,
        )?;
    }
    if entries.is_empty() {
        bail!("没有可传输的文件");
    }
    Ok(BatchPlan {
        entries,
        top_sources,
        total_files,
        total_bytes,
    })
}

fn unique_root_name(base: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_string()) {
        return base.to_string();
    }
    let path = Path::new(base);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(base);
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    for i in 1..10_000 {
        let candidate = if ext.is_empty() {
            format!("{stem}-{i}")
        } else {
            format!("{stem}-{i}.{ext}")
        };
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    base.to_string()
}

fn walk_entry(
    path: &Path,
    rel: &str,
    next_id: &mut u64,
    total_files: &mut u64,
    total_bytes: &mut u64,
    out: &mut Vec<PlannedEntry>,
) -> Result<()> {
    let rel = sanitize_rel_path(rel)?;
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        let target_meta = std::fs::metadata(path)?;
        if target_meta.is_file() {
            let id = *next_id;
            *next_id += 1;
            *total_files += 1;
            *total_bytes += target_meta.len();
            out.push(PlannedEntry {
                transfer_id: id,
                local_path: path.to_path_buf(),
                rel_path: rel,
                is_dir: false,
                size: target_meta.len(),
            });
        }
        return Ok(());
    }
    if meta.is_dir() {
        let id = *next_id;
        *next_id += 1;
        out.push(PlannedEntry {
            transfer_id: id,
            local_path: path.to_path_buf(),
            rel_path: rel.clone(),
            is_dir: true,
            size: 0,
        });
        let mut children: Vec<PathBuf> = std::fs::read_dir(path)?
            .filter_map(|e| e.ok().map(|item| item.path()))
            .collect();
        children.sort();
        for child in children {
            let name = child
                .file_name()
                .and_then(|n| n.to_str())
                .context("子文件名不是有效 UTF-8")?;
            let child_rel = format!("{rel}/{name}");
            walk_entry(&child, &child_rel, next_id, total_files, total_bytes, out)?;
        }
    } else if meta.is_file() {
        let id = *next_id;
        *next_id += 1;
        *total_files += 1;
        *total_bytes += meta.len();
        out.push(PlannedEntry {
            transfer_id: id,
            local_path: path.to_path_buf(),
            rel_path: rel,
            is_dir: false,
            size: meta.len(),
        });
    }
    Ok(())
}

pub async fn send_batch<W, F>(
    writer: &mut W,
    batch_id: u64,
    plan: &BatchPlan,
    move_mode: bool,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<()>
where
    W: AsyncWrite + Unpin,
    F: FnMut(u64, u64, &str),
{
    write_frame(
        writer,
        &Frame::Control(Message::BatchBegin {
            batch_id,
            move_mode,
            total_files: plan.total_files,
            total_bytes: plan.total_bytes,
        }),
    )
    .await?;

    let mut sent_bytes = 0u64;
    let mut buf = vec![0u8; CHUNK_SIZE];

    for entry in &plan.entries {
        if cancel.load(Ordering::Relaxed) {
            bail!("已取消传输");
        }
        write_frame(
            writer,
            &Frame::Control(Message::EntryStart {
                batch_id,
                transfer_id: entry.transfer_id,
                rel_path: entry.rel_path.clone(),
                is_dir: entry.is_dir,
                size: entry.size,
            }),
        )
        .await?;

        if entry.is_dir {
            continue;
        }

        let mut file = tokio::fs::File::open(&entry.local_path).await?;
        let mut hasher = Sha256::new();
        let mut actual_size = 0u64;

        loop {
            if cancel.load(Ordering::Relaxed) {
                bail!("已取消传输");
            }
            let n = file.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            actual_size += n as u64;
            sent_bytes += n as u64;
            write_frame(
                writer,
                &Frame::FileChunk {
                    transfer_id: entry.transfer_id,
                    data: buf[..n].to_vec(),
                },
            )
            .await?;
            on_progress(sent_bytes, plan.total_bytes, &entry.rel_path);
        }

        let digest: [u8; 32] = hasher.finalize().into();
        write_frame(
            writer,
            &Frame::Control(Message::EntryDone {
                batch_id,
                transfer_id: entry.transfer_id,
                size: actual_size,
                sha256: digest,
            }),
        )
        .await?;
    }

    write_frame(writer, &Frame::Control(Message::BatchEnd { batch_id })).await?;
    writer.flush().await?;
    Ok(())
}

/// Deletes top-level source files/directories ONLY after receiver confirmed integrity via `BatchAck`.
pub fn delete_sources(paths: &[PathBuf]) -> Result<()> {
    for path in paths {
        if !path.exists() {
            continue;
        }
        let meta = std::fs::symlink_metadata(path)?;
        if meta.is_dir() {
            std::fs::remove_dir_all(path)?;
        } else {
            std::fs::remove_file(path)?;
        }
    }
    Ok(())
}

struct ActiveFile {
    transfer_id: u64,
    file: tokio::fs::File,
    hasher: Sha256,
    written: u64,
}

struct ActiveBatch {
    batch_id: u64,
    staging_dir: PathBuf,
    top_names: Vec<String>,
    open_file: Option<ActiveFile>,
}

pub struct ReceiveState {
    inbox: PathBuf,
    active: Option<ActiveBatch>,
}

impl ReceiveState {
    pub fn new(inbox: PathBuf) -> Self {
        Self {
            inbox,
            active: None,
        }
    }

    pub async fn begin_batch(&mut self, batch_id: u64) -> Result<()> {
        self.cleanup_active().await;
        let staging_dir = self.inbox.join(".staging").join(batch_id.to_string());
        if staging_dir.exists() {
            let _ = tokio::fs::remove_dir_all(&staging_dir).await;
        }
        tokio::fs::create_dir_all(&staging_dir).await?;
        self.active = Some(ActiveBatch {
            batch_id,
            staging_dir,
            top_names: Vec::new(),
            open_file: None,
        });
        Ok(())
    }

    pub async fn entry_start(
        &mut self,
        batch_id: u64,
        transfer_id: u64,
        rel_path: &str,
        is_dir: bool,
    ) -> Result<()> {
        let batch = self.active.as_mut().context("没有活动批次")?;
        if batch.batch_id != batch_id {
            bail!("批次号不匹配");
        }
        if batch.open_file.is_some() {
            bail!("上一个文件尚未结束");
        }
        let clean = sanitize_rel_path(rel_path)?;
        let top = clean.split('/').next().unwrap_or(&clean).to_string();
        if !batch.top_names.contains(&top) {
            batch.top_names.push(top);
        }

        let target = join_clean(&batch.staging_dir, &clean);
        if is_dir {
            tokio::fs::create_dir_all(&target).await?;
        } else {
            if let Some(parent) = target.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            let file = tokio::fs::File::create(&target).await?;
            batch.open_file = Some(ActiveFile {
                transfer_id,
                file,
                hasher: Sha256::new(),
                written: 0,
            });
        }
        Ok(())
    }

    pub async fn write_chunk(&mut self, transfer_id: u64, data: &[u8]) -> Result<()> {
        let batch = self.active.as_mut().context("没有活动批次")?;
        let active = batch.open_file.as_mut().context("没有打开的接收文件")?;
        if active.transfer_id != transfer_id {
            bail!("文件块 transfer_id 不匹配");
        }
        active.file.write_all(data).await?;
        active.hasher.update(data);
        active.written += data.len() as u64;
        Ok(())
    }

    pub async fn entry_done(
        &mut self,
        batch_id: u64,
        transfer_id: u64,
        expected_size: u64,
        expected_sha256: [u8; 32],
    ) -> Result<()> {
        let batch = self.active.as_mut().context("没有活动批次")?;
        if batch.batch_id != batch_id {
            bail!("批次号不匹配");
        }
        let mut active = batch.open_file.take().context("没有待结束的文件")?;
        if active.transfer_id != transfer_id {
            bail!("结束文件 transfer_id 不匹配");
        }
        active.file.flush().await?;
        drop(active.file);
        if active.written != expected_size {
            bail!("文件大小校验失败: 收到 {}，期望 {}", active.written, expected_size);
        }
        let digest: [u8; 32] = active.hasher.finalize().into();
        if digest != expected_sha256 {
            bail!("文件 SHA-256 校验失败");
        }
        Ok(())
    }

    pub async fn finish_batch(&mut self, batch_id: u64) -> Result<Vec<String>> {
        let mut batch = self.active.take().context("没有活动批次")?;
        if batch.batch_id != batch_id {
            self.active = Some(batch);
            bail!("批次号不匹配");
        }
        if batch.open_file.is_some() {
            let _ = batch.open_file.take();
            let _ = tokio::fs::remove_dir_all(&batch.staging_dir).await;
            bail!("仍有未完成的文件");
        }
        tokio::fs::create_dir_all(&self.inbox).await?;
        let mut saved_names = Vec::new();
        for top in &batch.top_names {
            let staged = batch.staging_dir.join(top);
            if !staged.exists() {
                continue;
            }
            let dest = unique_dest(self.inbox.join(top));
            tokio::fs::rename(&staged, &dest).await?;
            if let Some(name) = dest.file_name().and_then(|n| n.to_str()) {
                saved_names.push(name.to_string());
            }
        }
        let _ = tokio::fs::remove_dir_all(&batch.staging_dir).await;
        Ok(saved_names)
    }

    pub async fn cleanup_active(&mut self) {
        if let Some(mut batch) = self.active.take() {
            batch.open_file = None;
            let _ = tokio::fs::remove_dir_all(&batch.staging_dir).await;
        }
    }
}

fn join_clean(root: &Path, clean_rel: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for part in clean_rel.split('/') {
        out.push(part);
    }
    out
}

pub fn unique_dest(path: PathBuf) -> PathBuf {
    if !path.exists() {
        return path;
    }
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    for index in 1..10_000 {
        let name = if ext.is_empty() {
            format!("{stem}-{index}")
        } else {
            format!("{stem}-{index}.{ext}")
        };
        let candidate = path.with_file_name(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::read_frame;
    use tokio::io::duplex;

    #[tokio::test]
    async fn send_receive_and_move_mode() {
        let tmp = std::env::temp_dir().join(format!("shuttle-xfer-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let src_dir = tmp.join("src");
        let inbox = tmp.join("inbox");
        std::fs::create_dir_all(src_dir.join("folder")).unwrap();
        let f1 = src_dir.join("hello.txt");
        let f2 = src_dir.join("folder").join("nested.bin");
        std::fs::write(&f1, b"hello shuttle").unwrap();
        std::fs::write(&f2, vec![7u8; 100_000]).unwrap();

        let plan = plan_batch(&[f1.clone(), src_dir.join("folder")]).unwrap();
        assert_eq!(plan.total_files, 2);

        let (mut tx, mut rx) = duplex(1024 * 128);
        let cancel = AtomicBool::new(false);
        let send_fut = async {
            send_batch(&mut tx, 7, &plan, true, &cancel, |_, _, _| {}).await.unwrap();
            drop(tx);
        };
        let recv_fut = async {
            let mut state = ReceiveState::new(inbox.clone());
            while let Some(frame) = read_frame(&mut rx).await.unwrap() {
                match frame {
                    Frame::Control(Message::BatchBegin { batch_id, .. }) => {
                        state.begin_batch(batch_id).await.unwrap();
                    }
                    Frame::Control(Message::EntryStart { batch_id, transfer_id, rel_path, is_dir, .. }) => {
                        state.entry_start(batch_id, transfer_id, &rel_path, is_dir).await.unwrap();
                    }
                    Frame::FileChunk { transfer_id, data } => {
                        state.write_chunk(transfer_id, &data).await.unwrap();
                    }
                    Frame::Control(Message::EntryDone { batch_id, transfer_id, size, sha256 }) => {
                        state.entry_done(batch_id, transfer_id, size, sha256).await.unwrap();
                    }
                    Frame::Control(Message::BatchEnd { batch_id }) => {
                        let saved = state.finish_batch(batch_id).await.unwrap();
                        assert_eq!(saved.len(), 2);
                    }
                    _ => {}
                }
            }
        };

        tokio::join!(send_fut, recv_fut);
        assert_eq!(std::fs::read(inbox.join("hello.txt")).unwrap(), b"hello shuttle");
        assert_eq!(std::fs::read(inbox.join("folder").join("nested.bin")).unwrap().len(), 100_000);

        delete_sources(&plan.top_sources).unwrap();
        assert!(!f1.exists());
        assert!(!src_dir.join("folder").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
