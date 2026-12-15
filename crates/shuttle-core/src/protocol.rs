use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;
pub const CHUNK_SIZE: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    Hello {
        os: String,
        hostname: String,
        side: String,
        peer_ip_hint: Option<String>,
        lan_mouse_fp: Option<String>,
    },
    MouseSync {
        side: String,
        peer_ip: String,
        peer_fp: Option<String>,
        enable: bool,
    },
    ClipText {
        text: String,
    },
    BatchBegin {
        batch_id: u64,
        move_mode: bool,
        total_files: u64,
        total_bytes: u64,
    },
    EntryStart {
        batch_id: u64,
        transfer_id: u64,
        rel_path: String,
        is_dir: bool,
        size: u64,
    },
    EntryDone {
        batch_id: u64,
        transfer_id: u64,
        size: u64,
        sha256: [u8; 32],
    },
    BatchEnd {
        batch_id: u64,
    },
    BatchAck {
        batch_id: u64,
        ok: bool,
        saved_names: Vec<String>,
        error: Option<String>,
    },
    Ping,
    Pong,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Control(Message),
    ClipImage(Vec<u8>),
    FileChunk { transfer_id: u64, data: Vec<u8> },
}

const KIND_CONTROL: u8 = 0x01;
const KIND_CLIP_IMAGE: u8 = 0x02;
const KIND_FILE_CHUNK: u8 = 0x03;

pub async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, frame: &Frame) -> Result<()> {
    let (kind, header_ext, body): (u8, Option<[u8; 8]>, Vec<u8>) = match frame {
        Frame::Control(msg) => (KIND_CONTROL, None, serde_json::to_vec(msg)?),
        Frame::ClipImage(png) => (KIND_CLIP_IMAGE, None, png.clone()),
        Frame::FileChunk { transfer_id, data } => {
            (KIND_FILE_CHUNK, Some(transfer_id.to_be_bytes()), data.clone())
        }
    };
    let ext_len = if header_ext.is_some() { 8 } else { 0 };
    let total_len = 1 + ext_len + body.len();
    if total_len > MAX_FRAME_BYTES {
        bail!("frame too large: {total_len} bytes");
    }
    writer.write_all(&(total_len as u32).to_be_bytes()).await?;
    writer.write_all(&[kind]).await?;
    if let Some(id_bytes) = header_ext {
        writer.write_all(&id_bytes).await?;
    }
    writer.write_all(&body).await?;
    Ok(())
}

pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Option<Frame>> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err.into()),
    }
    let total_len = u32::from_be_bytes(len_buf) as usize;
    if total_len == 0 || total_len > MAX_FRAME_BYTES {
        bail!("invalid frame length: {total_len}");
    }
    let mut payload = vec![0u8; total_len];
    reader.read_exact(&mut payload).await.context("truncated frame")?;
    let kind = payload[0];
    let rest = &payload[1..];
    match kind {
        KIND_CONTROL => {
            let msg: Message = serde_json::from_slice(rest).context("invalid control JSON")?;
            Ok(Some(Frame::Control(msg)))
        }
        KIND_CLIP_IMAGE => Ok(Some(Frame::ClipImage(rest.to_vec()))),
        KIND_FILE_CHUNK => {
            if rest.len() < 8 {
                bail!("truncated file chunk header");
            }
            let mut id_bytes = [0u8; 8];
            id_bytes.copy_from_slice(&rest[..8]);
            Ok(Some(Frame::FileChunk {
                transfer_id: u64::from_be_bytes(id_bytes),
                data: rest[8..].to_vec(),
            }))
        }
        other => bail!("unknown frame kind: {other}"),
    }
}

/// Validates and normalizes a relative path using `/` separators, rejecting traversal or drive prefixes.
pub fn sanitize_rel_path(raw: &str) -> Result<String> {
    let mut clean = Vec::new();
    for part in raw.split(['/', '\\']) {
        if part.is_empty() || part == "." || part == ".." || part.contains(':') || part.contains('\0') {
            bail!("illegal relative path component in '{raw}'");
        }
        clean.push(part);
    }
    if clean.is_empty() {
        bail!("empty relative path");
    }
    Ok(clean.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[tokio::test]
    async fn roundtrip_frames() {
        let (mut tx, mut rx) = duplex(1024 * 64);
        let frames = vec![
            Frame::Control(Message::Hello {
                os: "windows".into(),
                hostname: "winbox".into(),
                side: "left".into(),
                peer_ip_hint: Some("192.168.43.6".into()),
                lan_mouse_fp: None,
            }),
            Frame::ClipImage(vec![1, 2, 3, 4]),
            Frame::FileChunk {
                transfer_id: 42,
                data: b"hello shuttle".to_vec(),
            },
        ];
        for f in &frames {
            write_frame(&mut tx, f).await.unwrap();
        }
        drop(tx);
        for expected in frames {
            let got = read_frame(&mut rx).await.unwrap().unwrap();
            assert_eq!(got, expected);
        }
        assert!(read_frame(&mut rx).await.unwrap().is_none());
    }

    #[test]
    fn rejects_traversal_paths() {
        assert_eq!(sanitize_rel_path("a/b/c.txt").unwrap(), "a/b/c.txt");
        assert_eq!(sanitize_rel_path(r"dir\sub\f.png").unwrap(), "dir/sub/f.png");
        assert!(sanitize_rel_path("../secret").is_err());
        assert!(sanitize_rel_path("/etc/passwd").is_err());
        assert!(sanitize_rel_path("C:/Windows").is_err());
        assert!(sanitize_rel_path("").is_err());
    }
}
