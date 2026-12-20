//! Saved playlists and the default (last-used) playlist.
//!
//! Stored as JSON in `<config dir>/ipbeeldbuis/playlists.json`, or in
//! `$IPBEELDBUIS_CONFIG_DIR/playlists.json` when that variable is set.
//! Older versions stored a bare array of playlists; that format is still read.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaylistEntry {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub last_fetched: u64, // UNIX timestamp
    #[serde(default)]
    pub epg_url: Option<String>,
    /// Added with `--source … --no-save`: used for this session, never written.
    #[serde(skip)]
    pub temporary: bool,
}

impl PlaylistEntry {
    pub fn new(name: String, url: String, epg_url: Option<String>) -> Self {
        Self {
            name,
            url,
            last_fetched: 0,
            epg_url,
            temporary: false,
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Name of the playlist opened on start-up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default)]
    pub playlists: Vec<PlaylistEntry>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OnDisk {
    Current(Config),
    Legacy(Vec<PlaylistEntry>),
}

pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("IPBEELDBUIS_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ipbeeldbuis")
}

pub fn config_path() -> PathBuf {
    config_dir().join("playlists.json")
}

impl Config {
    pub fn load() -> Result<Self> {
        Self::load_from(&config_path())
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("Could not read {}", path.display()))?;
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        let on_disk: OnDisk = serde_json::from_str(&text).with_context(|| {
            format!(
                "{} is not valid. Fix or delete it to start over.",
                path.display()
            )
        })?;
        let mut cfg = match on_disk {
            OnDisk::Current(c) => c,
            OnDisk::Legacy(playlists) => Config {
                default: None,
                playlists,
            },
        };
        cfg.fix_secret_names();
        cfg.fix_default();
        Ok(cfg)
    }

    /// Older versions named Xtream playlists after the last URL segment,
    /// e.g. `get.php?username=…&password=…`, putting the password on screen.
    /// Rename those after the host instead.
    fn fix_secret_names(&mut self) {
        for i in 0..self.playlists.len() {
            let p = &self.playlists[i];
            if crate::redact::redact_in_text(&p.name, &p.url) != p.name {
                let new_name = derive_name(&p.url);
                self.rename(i, &new_name);
            }
        }
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&config_path())
    }

    /// Write atomically (temp file + rename), readable only by the user,
    /// since playlist URLs usually contain account passwords.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        let persisted = Config {
            default: self
                .default
                .clone()
                .filter(|d| self.playlists.iter().any(|p| &p.name == d && !p.temporary)),
            playlists: self
                .playlists
                .iter()
                .filter(|p| !p.temporary)
                .cloned()
                .collect(),
        };
        let json = serde_json::to_string_pretty(&persisted)?;
        let dir = path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)
            .with_context(|| format!("Could not create {}", dir.display()))?;
        let tmp = path.with_extension("json.tmp");
        write_private(&tmp, json.as_bytes())
            .with_context(|| format!("Could not write {}", tmp.display()))?;
        std::fs::rename(&tmp, path)
            .with_context(|| format!("Could not write {}", path.display()))?;
        Ok(())
    }

    /// Keep `default` pointing at an existing playlist.
    fn fix_default(&mut self) {
        let valid = self
            .default
            .as_ref()
            .is_some_and(|d| self.playlists.iter().any(|p| &p.name == d));
        if !valid {
            self.default = self.playlists.first().map(|p| p.name.clone());
        }
    }

    pub fn default_index(&self) -> Option<usize> {
        let name = self.default.as_ref()?;
        self.playlists.iter().position(|p| &p.name == name)
    }

    pub fn set_default(&mut self, idx: usize) {
        if let Some(p) = self.playlists.get(idx) {
            self.default = Some(p.name.clone());
        }
    }

    pub fn find_by_url(&self, url: &str) -> Option<usize> {
        self.playlists.iter().position(|p| p.url == url)
    }

    /// Make `base` unique among the playlist names (ignoring index `except`).
    pub fn unique_name(&self, base: &str, except: Option<usize>) -> String {
        let base = if base.trim().is_empty() {
            "playlist"
        } else {
            base.trim()
        };
        let taken = |n: &str| {
            self.playlists
                .iter()
                .enumerate()
                .any(|(i, p)| Some(i) != except && p.name.eq_ignore_ascii_case(n))
        };
        if !taken(base) {
            return base.to_string();
        }
        (2..)
            .map(|n| format!("{base} ({n})"))
            .find(|n| !taken(n))
            .expect("infinite iterator")
    }

    /// Add a playlist (name made unique) and return its index.
    pub fn add(&mut self, mut entry: PlaylistEntry) -> usize {
        entry.name = self.unique_name(&entry.name, None);
        self.playlists.push(entry);
        self.fix_default();
        self.playlists.len() - 1
    }

    pub fn remove(&mut self, idx: usize) -> Option<PlaylistEntry> {
        if idx >= self.playlists.len() {
            return None;
        }
        let removed = self.playlists.remove(idx);
        self.fix_default();
        Some(removed)
    }

    /// Rename a playlist, keeping the default pointing at it.
    pub fn rename(&mut self, idx: usize, new_name: &str) -> String {
        let new_name = self.unique_name(new_name, Some(idx));
        let old = std::mem::replace(&mut self.playlists[idx].name, new_name.clone());
        if self.default.as_deref() == Some(old.as_str()) {
            self.default = Some(new_name.clone());
        }
        new_name
    }

    /// Set a playlist's URL. A changed URL forces a fresh download.
    pub fn set_url(&mut self, idx: usize, url: &str) {
        let p = &mut self.playlists[idx];
        if p.url != url {
            p.url = url.to_string();
            p.last_fetched = 0;
        }
    }

    /// Find a playlist by 1-based number, exact name, or unique name prefix
    /// (all case-insensitive).
    pub fn resolve(&self, id: &str) -> Result<usize> {
        let id = id.trim();
        if let Ok(n) = id.parse::<usize>()
            && n >= 1
            && n <= self.playlists.len()
        {
            return Ok(n - 1);
        }
        if let Some(i) = self
            .playlists
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(id))
        {
            return Ok(i);
        }
        let lower = id.to_lowercase();
        let matches: Vec<usize> = self
            .playlists
            .iter()
            .enumerate()
            .filter(|(_, p)| p.name.to_lowercase().starts_with(&lower))
            .map(|(i, _)| i)
            .collect();
        match matches.as_slice() {
            [i] => Ok(*i),
            [] if self.playlists.is_empty() => bail!("No saved playlists."),
            [] => bail!("No playlist matches '{id}'. Run `ipbeeldbuis playlist list` to see them."),
            _ => bail!("'{id}' matches more than one playlist; use its number instead."),
        }
    }
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    // `mode` only applies on creation; tighten a leftover temp file too.
    f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    f.write_all(bytes)?;
    f.sync_all()
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}

/// Pick a readable default name for a playlist URL or file path.
///
/// Xtream-style URLs (`…/get.php?username=…&password=…`) are named after the
/// host so the password never ends up in the name.
pub fn derive_name(source: &str) -> String {
    if !source.contains("://") {
        return Path::new(source)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "playlist".to_string());
    }
    let after_scheme = &source[source.find("://").unwrap() + 3..];
    let without_query = after_scheme
        .split(['?', '#'])
        .next()
        .unwrap_or(after_scheme);
    let (authority, path) = match without_query.find('/') {
        Some(i) => (&without_query[..i], &without_query[i..]),
        None => (without_query, ""),
    };
    let host = authority
        .rsplit('@')
        .next()
        .unwrap_or(authority)
        .split(':')
        .next()
        .unwrap_or(authority)
        .trim_start_matches("www.");

    let last = path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("");
    let stem = last
        .strip_suffix(".m3u8")
        .or_else(|| last.strip_suffix(".m3u"))
        .unwrap_or(last);
    let generic = [
        "get.php", "get", "playlist", "index", "m3u_plus", "m3u", "list",
    ];
    if stem.is_empty() || generic.contains(&stem.to_lowercase().as_str()) || last.ends_with(".php")
    {
        if host.is_empty() {
            "playlist".to_string()
        } else {
            host.to_string()
        }
    } else {
        stem.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, url: &str) -> PlaylistEntry {
        PlaylistEntry::new(name.into(), url.into(), None)
    }

    #[test]
    fn reads_legacy_array_format() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("playlists.json");
        std::fs::write(
            &path,
            r#"[{"name":"a","url":"http://a/x.m3u","last_fetched":5,"epg_url":null},
                {"name":"b","url":"http://b/y.m3u","last_fetched":0}]"#,
        )
        .unwrap();
        let cfg = Config::load_from(&path).unwrap();
        assert_eq!(cfg.playlists.len(), 2);
        assert_eq!(cfg.default.as_deref(), Some("a"));
        assert_eq!(cfg.playlists[0].last_fetched, 5);
    }

    #[test]
    fn names_containing_the_password_are_renamed_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("playlists.json");
        std::fs::write(
            &path,
            r#"[{"name":"get.php?username=u&password=hunter2&type=m3u_plus",
                 "url":"http://tv.example.com/get.php?username=u&password=hunter2&type=m3u_plus",
                 "last_fetched":0}]"#,
        )
        .unwrap();
        let cfg = Config::load_from(&path).unwrap();
        assert_eq!(cfg.playlists[0].name, "tv.example.com");
        assert_eq!(cfg.default.as_deref(), Some("tv.example.com"));
    }

    #[test]
    fn save_and_load_roundtrip_keeps_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("playlists.json");
        let mut cfg = Config::default();
        cfg.add(entry("one", "http://one/x.m3u"));
        let two = cfg.add(entry("two", "http://two/x.m3u"));
        cfg.set_default(two);
        cfg.save_to(&path).unwrap();

        let loaded = Config::load_from(&path).unwrap();
        assert_eq!(loaded.playlists.len(), 2);
        assert_eq!(loaded.default_index(), Some(1));
    }

    #[cfg(unix)]
    #[test]
    fn saved_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("playlists.json");
        Config::default().save_to(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn temporary_entries_are_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("playlists.json");
        let mut cfg = Config::default();
        cfg.add(entry("keep", "http://k/x.m3u"));
        let mut tmp = entry("tmp", "http://t/x.m3u");
        tmp.temporary = true;
        let t = cfg.add(tmp);
        cfg.set_default(t);
        cfg.save_to(&path).unwrap();

        let loaded = Config::load_from(&path).unwrap();
        assert_eq!(loaded.playlists.len(), 1);
        assert_eq!(loaded.default.as_deref(), Some("keep"));
    }

    #[test]
    fn invalid_file_is_an_error_not_silently_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("playlists.json");
        std::fs::write(&path, "{ not json").unwrap();
        assert!(Config::load_from(&path).is_err());
    }

    #[test]
    fn missing_file_is_empty_config() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::load_from(&dir.path().join("nope.json")).unwrap();
        assert!(cfg.playlists.is_empty());
    }

    #[test]
    fn add_makes_names_unique() {
        let mut cfg = Config::default();
        cfg.add(entry("tv", "http://a"));
        let i = cfg.add(entry("TV", "http://b"));
        assert_eq!(cfg.playlists[i].name, "TV (2)");
    }

    #[test]
    fn first_added_becomes_default() {
        let mut cfg = Config::default();
        cfg.add(entry("tv", "http://a"));
        cfg.add(entry("other", "http://b"));
        assert_eq!(cfg.default_index(), Some(0));
    }

    #[test]
    fn rename_updates_default() {
        let mut cfg = Config::default();
        cfg.add(entry("tv", "http://a"));
        cfg.rename(0, "telly");
        assert_eq!(cfg.default.as_deref(), Some("telly"));
    }

    #[test]
    fn removing_default_falls_back_to_first() {
        let mut cfg = Config::default();
        cfg.add(entry("a", "http://a"));
        let b = cfg.add(entry("b", "http://b"));
        cfg.set_default(b);
        cfg.remove(b);
        assert_eq!(cfg.default.as_deref(), Some("a"));
        cfg.remove(0);
        assert_eq!(cfg.default, None);
    }

    #[test]
    fn set_url_resets_fetch_time_only_when_changed() {
        let mut cfg = Config::default();
        cfg.add(entry("a", "http://a"));
        cfg.playlists[0].last_fetched = 99;
        cfg.set_url(0, "http://a");
        assert_eq!(cfg.playlists[0].last_fetched, 99);
        cfg.set_url(0, "http://b");
        assert_eq!(cfg.playlists[0].last_fetched, 0);
    }

    #[test]
    fn resolve_by_number_name_and_prefix() {
        let mut cfg = Config::default();
        cfg.add(entry("Provider One", "http://a"));
        cfg.add(entry("Provider Two", "http://b"));
        cfg.add(entry("Free", "http://c"));
        assert_eq!(cfg.resolve("2").unwrap(), 1);
        assert_eq!(cfg.resolve("free").unwrap(), 2);
        assert_eq!(cfg.resolve("provider t").unwrap(), 1);
        assert!(cfg.resolve("provider").is_err()); // ambiguous
        assert!(cfg.resolve("9").is_err());
        assert!(cfg.resolve("zzz").is_err());
    }

    #[test]
    fn derive_name_for_xtream_url_uses_host_not_password() {
        let n = derive_name("http://tv.example.com:8080/get.php?username=u&password=secret");
        assert_eq!(n, "tv.example.com");
    }

    #[test]
    fn derive_name_uses_file_stem() {
        assert_eq!(
            derive_name("https://iptv-org.github.io/iptv/countries/nl.m3u"),
            "nl"
        );
        assert_eq!(derive_name("/home/me/My List.m3u8"), "My List");
    }

    #[test]
    fn derive_name_strips_userinfo() {
        assert_eq!(
            derive_name("https://bob:pw@www.example.org/playlist.m3u"),
            "example.org"
        );
    }
}
