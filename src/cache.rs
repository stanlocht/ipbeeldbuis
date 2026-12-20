use crate::config::PlaylistEntry;
use std::path::PathBuf;

pub(crate) fn cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ipbeeldbuis")
}

pub(crate) fn url_hash(url: &str) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    url.hash(&mut h);
    h.finish()
}

fn cache_path(url: &str) -> PathBuf {
    cache_dir().join(format!("{:016x}.m3u", url_hash(url)))
}

pub fn load_cached_m3u(url: &str) -> Option<String> {
    std::fs::read_to_string(cache_path(url)).ok()
}

pub fn save_cached_m3u(url: &str, content: &str) {
    let path = cache_path(url);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, content);
}

pub fn remove_cached_m3u(url: &str) {
    let _ = std::fs::remove_file(cache_path(url));
}

/// Local files are always read fresh; URLs are re-downloaded every three days.
pub fn is_remote(source: &str) -> bool {
    source.starts_with("http://") || source.starts_with("https://")
}

pub fn cast_log_path() -> PathBuf {
    cache_dir().join("cast.log")
}

/// Append a cast attempt to the cast log (kept under ~1 MB).
pub fn append_cast_log(lines: &[String]) {
    use std::io::Write;
    let path = cast_log_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1_000_000) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        for line in lines {
            let _ = writeln!(f, "{line}");
        }
        let _ = writeln!(f);
    }
}

pub fn needs_refresh(entry: &PlaylistEntry) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let three_days: u64 = 3 * 24 * 3600;
    now.saturating_sub(entry.last_fetched) > three_days
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── url_hash ─────────────────────────────────────────────────────────────

    #[test]
    fn url_hash_is_deterministic() {
        let url = "http://example.com/playlist.m3u";
        assert_eq!(url_hash(url), url_hash(url));
    }

    #[test]
    fn url_hash_differs_for_different_urls() {
        let a = url_hash("http://example.com/a.m3u");
        let b = url_hash("http://example.com/b.m3u");
        assert_ne!(a, b);
    }

    #[test]
    fn url_hash_differs_for_http_vs_https() {
        let a = url_hash("http://example.com/playlist.m3u");
        let b = url_hash("https://example.com/playlist.m3u");
        assert_ne!(a, b);
    }

    // ── needs_refresh ────────────────────────────────────────────────────────

    fn entry_with_last_fetched(last_fetched: u64) -> PlaylistEntry {
        let mut e = PlaylistEntry::new(
            "test".to_string(),
            "http://example.com/test.m3u".to_string(),
            None,
        );
        e.last_fetched = last_fetched;
        e
    }

    #[test]
    fn needs_refresh_returns_true_for_never_fetched() {
        let entry = entry_with_last_fetched(0);
        assert!(needs_refresh(&entry));
    }

    #[test]
    fn needs_refresh_returns_true_for_old_timestamp() {
        // 10 days ago
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let ten_days_ago = now.saturating_sub(10 * 24 * 3600);
        let entry = entry_with_last_fetched(ten_days_ago);
        assert!(needs_refresh(&entry));
    }

    #[test]
    fn needs_refresh_returns_false_for_recent_timestamp() {
        // 1 hour ago
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let one_hour_ago = now.saturating_sub(3600);
        let entry = entry_with_last_fetched(one_hour_ago);
        assert!(!needs_refresh(&entry));
    }

    #[test]
    fn needs_refresh_returns_false_for_two_days_ago() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let two_days_ago = now.saturating_sub(2 * 24 * 3600);
        let entry = entry_with_last_fetched(two_days_ago);
        assert!(!needs_refresh(&entry));
    }

    #[test]
    fn needs_refresh_returns_true_for_just_over_three_days() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        // 3 days + 1 second
        let just_over = now.saturating_sub(3 * 24 * 3600 + 1);
        let entry = entry_with_last_fetched(just_over);
        assert!(needs_refresh(&entry));
    }
}
