use std::borrow::Cow;
use std::collections::VecDeque;

use anyhow::{Context, Result, bail};
use arboard::{Clipboard, ImageData};
use sha2::{Digest, Sha256};

pub const MAX_TEXT_BYTES: usize = 512 * 1024;
pub const MAX_IMAGE_PNG_BYTES: usize = 24 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipPayload {
    Text(String),
    ImagePng(Vec<u8>),
}

#[derive(Default)]
pub struct EchoGuard {
    recent: VecDeque<[u8; 32]>,
}

impl EchoGuard {
    pub fn mark_text(&mut self, text: &str) {
        self.push(hash_text(text));
    }

    pub fn is_text_echo(&mut self, text: &str) -> bool {
        self.take_if_present(hash_text(text))
    }

    pub fn mark_rgba(&mut self, width: usize, height: usize, rgba: &[u8]) {
        self.push(hash_rgba(width, height, rgba));
    }

    pub fn is_rgba_echo(&mut self, width: usize, height: usize, rgba: &[u8]) -> bool {
        self.take_if_present(hash_rgba(width, height, rgba))
    }

    fn push(&mut self, digest: [u8; 32]) {
        if !self.recent.contains(&digest) {
            self.recent.push_back(digest);
            while self.recent.len() > 16 {
                self.recent.pop_front();
            }
        }
    }

    fn take_if_present(&mut self, digest: [u8; 32]) -> bool {
        if let Some(pos) = self.recent.iter().position(|d| d == &digest) {
            self.recent.remove(pos);
            true
        } else {
            false
        }
    }
}

pub fn hash_text(text: &str) -> [u8; 32] {
    let normalized = text.replace("\r\n", "\n");
    let mut h = Sha256::new();
    h.update(b"text:");
    h.update(normalized.as_bytes());
    h.finalize().into()
}

pub fn hash_rgba(width: usize, height: usize, rgba: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"rgba:");
    h.update((width as u64).to_be_bytes());
    h.update((height as u64).to_be_bytes());
    h.update(rgba);
    h.finalize().into()
}

pub fn rgba_to_png(width: usize, height: usize, rgba: &[u8]) -> Result<Vec<u8>> {
    if width == 0 || height == 0 {
        bail!("empty image");
    }
    let expected = width.saturating_mul(height).saturating_mul(4);
    if rgba.len() != expected {
        bail!("invalid rgba length: {} != {expected}", rgba.len());
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width as u32, height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().context("png header")?;
        writer.write_image_data(rgba).context("png body")?;
    }
    if out.len() > MAX_IMAGE_PNG_BYTES {
        bail!("clipboard image exceeds {} MB", MAX_IMAGE_PNG_BYTES / (1024 * 1024));
    }
    Ok(out)
}

pub fn png_to_rgba(png_bytes: &[u8]) -> Result<(usize, usize, Vec<u8>)> {
    let mut decoder = png::Decoder::new(png_bytes);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().context("decode png info")?;
    let buf_len = reader.output_buffer_size();
    let mut buf = vec![0u8; buf_len];
    let info = reader.next_frame(&mut buf).context("decode png frame")?;
    buf.truncate(info.buffer_size());

    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for chunk in buf.chunks_exact(3) {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for chunk in buf.chunks_exact(2) {
                out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for &g in &buf {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        other => bail!("unsupported png color type: {other:?}"),
    };
    Ok((info.width as usize, info.height as usize, rgba))
}

pub struct ClipboardSync {
    clipboard: Clipboard,
    guard: EchoGuard,
    last_text: Option<[u8; 32]>,
    last_image: Option<[u8; 32]>,
    #[cfg(target_os = "windows")]
    last_seq: u32,
}

impl ClipboardSync {
    pub fn new() -> Result<Self> {
        let clipboard = Clipboard::new().context("无法访问系统剪贴板")?;
        let mut sync = Self {
            clipboard,
            guard: EchoGuard::default(),
            last_text: None,
            last_image: None,
            #[cfg(target_os = "windows")]
            last_seq: 0,
        };
        // Seed initial contents so connecting doesn't immediately overwrite the peer's clipboard.
        let _ = sync.seed_current();
        Ok(sync)
    }

    fn seed_current(&mut self) -> Result<()> {
        if let Ok(text) = self.clipboard.get_text() {
            if !text.is_empty() && text.len() <= MAX_TEXT_BYTES {
                self.last_text = Some(hash_text(&text));
            }
        }
        if let Ok(img) = self.clipboard.get_image() {
            self.last_image = Some(hash_rgba(img.width, img.height, &img.bytes));
        }
        #[cfg(target_os = "windows")]
        {
            self.last_seq = win_clipboard_seq();
        }
        Ok(())
    }

    /// Polls local clipboard and returns a payload only if new user-copied content is detected.
    pub fn poll_local(&mut self) -> Option<ClipPayload> {
        #[cfg(target_os = "windows")]
        {
            let seq = win_clipboard_seq();
            if seq != 0 && seq == self.last_seq {
                return None;
            }
            self.last_seq = seq;
        }

        if let Ok(text) = self.clipboard.get_text() {
            if !text.is_empty() && text.len() <= MAX_TEXT_BYTES {
                let h = hash_text(&text);
                if self.last_text != Some(h) {
                    self.last_text = Some(h);
                    self.last_image = None;
                    if !self.guard.is_text_echo(&text) {
                        return Some(ClipPayload::Text(text));
                    }
                    return None;
                }
            }
        }

        if let Ok(img) = self.clipboard.get_image() {
            let h = hash_rgba(img.width, img.height, &img.bytes);
            if self.last_image != Some(h) {
                self.last_image = Some(h);
                self.last_text = None;
                if !self.guard.is_rgba_echo(img.width, img.height, &img.bytes) {
                    if let Ok(png) = rgba_to_png(img.width, img.height, &img.bytes) {
                        return Some(ClipPayload::ImagePng(png));
                    }
                }
                return None;
            }
        }

        None
    }

    pub fn apply_remote(&mut self, payload: ClipPayload) -> Result<()> {
        match payload {
            ClipPayload::Text(text) => {
                if text.is_empty() || text.len() > MAX_TEXT_BYTES {
                    return Ok(());
                }
                self.guard.mark_text(&text);
                self.last_text = Some(hash_text(&text));
                self.last_image = None;
                self.clipboard.set_text(text).context("写入剪贴板文本失败")?;
            }
            ClipPayload::ImagePng(png_bytes) => {
                let (width, height, rgba) = png_to_rgba(&png_bytes)?;
                self.guard.mark_rgba(width, height, &rgba);
                self.last_image = Some(hash_rgba(width, height, &rgba));
                self.last_text = None;
                let data = ImageData {
                    width,
                    height,
                    bytes: Cow::Owned(rgba),
                };
                self.clipboard.set_image(data).context("写入剪贴板图片失败")?;
            }
        }
        #[cfg(target_os = "windows")]
        {
            self.last_seq = win_clipboard_seq();
        }
        Ok(())
    }
}

#[cfg(target_os = "windows")]
fn win_clipboard_seq() -> u32 {
    #[link(name = "user32")]
    extern "system" {
        fn GetClipboardSequenceNumber() -> u32;
    }
    unsafe { GetClipboardSequenceNumber() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echo_guard_suppresses_once_for_text_and_image() {
        let mut guard = EchoGuard::default();
        guard.mark_text("hello\r\n");
        assert!(guard.is_text_echo("hello\n"));
        assert!(!guard.is_text_echo("hello\n"));

        let rgba = vec![255u8, 0, 128, 255, 10, 20, 30, 255];
        guard.mark_rgba(2, 1, &rgba);
        assert!(guard.is_rgba_echo(2, 1, &rgba));
        assert!(!guard.is_rgba_echo(2, 1, &rgba));
    }

    #[test]
    fn png_roundtrip() {
        let rgba = vec![
            255, 0, 0, 255,
            0, 255, 0, 255,
            0, 0, 255, 255,
            255, 255, 0, 128,
        ];
        let encoded = rgba_to_png(2, 2, &rgba).unwrap();
        let (w, h, decoded) = png_to_rgba(&encoded).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(decoded, rgba);
    }
}
