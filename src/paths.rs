use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub mtime: Option<u64>,
}

pub fn sftp_join(parent: &str, parts: &[&str]) -> Result<String, String> {
    let mut path = parent.trim_end_matches('/').to_string();
    for part in parts {
        let piece = part.trim_matches('/');
        if piece.is_empty() || piece == "." || piece == ".." || piece.contains('/') || piece.contains('\\') {
            return Err(format!("非法路径: {part}"));
        }
        if path.is_empty() {
            path = piece.to_string();
        } else {
            path.push('/');
            path.push_str(piece);
        }
    }
    if path.is_empty() {
        Ok("/".to_string())
    } else {
        Ok(path)
    }
}

pub fn sftp_name(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path)
}

pub fn parent_path(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "/" {
        return None;
    }
    match trimmed.rfind('/') {
        Some(0) => Some("/".to_string()),
        Some(index) => Some(trimmed[..index].to_string()),
        None => None,
    }
}

pub fn is_within(root: &str, path: &str) -> bool {
    let root = root.trim_end_matches('/');
    let path = path.trim_end_matches('/');
    path == root || path.starts_with(&(root.to_string() + "/"))
}

pub fn human_size(size: Option<u64>) -> String {
    let Some(size) = size else {
        return String::new();
    };
    let mut value = size as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if value < 1024.0 || unit == "TB" {
            if unit == "B" {
                return format!("{size} B");
            }
            return format!("{value:.1} {unit}");
        }
        value /= 1024.0;
    }
    format!("{size} B")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_and_rejects_dotdot() {
        assert_eq!(sftp_join("/C:/Users/a", &["Shuttle", "outbox"]).unwrap(), "/C:/Users/a/Shuttle/outbox");
        assert!(sftp_join("/tmp", &[".."]).is_err());
    }

    #[test]
    fn within_does_not_match_prefix_names() {
        assert!(is_within("/home/a", "/home/a/Shuttle"));
        assert!(!is_within("/home/a", "/home/ab"));
        assert_eq!(parent_path("/home/a"), Some("/home".into()));
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(Some(512)), "512 B");
        assert_eq!(human_size(Some(2048)), "2.0 KB");
        assert_eq!(human_size(None), "");
    }
}
