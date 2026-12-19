//! Persistent MRU (most-recently-used) list of opened/saved projects.
//!
//! Stored at `dirs::config_dir()/pyxross/recent_projects.json` with graceful
//! fallback when the file is missing, empty, or in a legacy plain-text format.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Maximum number of recent project paths retained in the File menu.
pub const MAX_RECENT_PROJECTS: usize = 8;

/// Persisted list of recently opened or saved project paths (newest first).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentProjects {
    entries: Vec<PathBuf>,
}

pub fn user_recent_projects_path() -> Option<PathBuf> {
    dirs::config_dir().map(|base| base.join("pyxross").join("recent_projects.json"))
}

impl RecentProjects {
    pub fn entries(&self) -> &[PathBuf] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Self::default();
        }
        // Current JSON format: { "entries": [...] }
        if let Ok(parsed) = serde_json::from_str::<Self>(trimmed) {
            let mut clean = Self::default();
            for entry in parsed.entries.into_iter().take(MAX_RECENT_PROJECTS) {
                if !clean.entries.contains(&entry) {
                    clean.entries.push(entry);
                }
            }
            return clean;
        }
        // Alternate JSON array format: [...]
        if let Ok(arr) = serde_json::from_str::<Vec<PathBuf>>(trimmed) {
            let mut clean = Self::default();
            for entry in arr.into_iter().take(MAX_RECENT_PROJECTS) {
                if !clean.entries.contains(&entry) {
                    clean.entries.push(entry);
                }
            }
            return clean;
        }
        // Legacy plain-text format (one path per line)
        let mut clean = Self::default();
        for line in raw.lines() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('{') || l.starts_with('[') {
                continue;
            }
            let p = PathBuf::from(l);
            if !clean.entries.contains(&p) {
                clean.entries.push(p);
                if clean.entries.len() >= MAX_RECENT_PROJECTS {
                    break;
                }
            }
        }
        clean
    }

    pub fn load_user_or_default() -> Self {
        user_recent_projects_path()
            .as_deref()
            .map(Self::load_from)
            .unwrap_or_default()
    }

    pub fn save_to(&self, path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }

    pub fn save_user(&self) {
        if let Some(path) = user_recent_projects_path() {
            self.save_to(&path);
        }
    }

    /// Insert or move `path` to the front of the list, capped at `MAX_RECENT_PROJECTS`.
    pub fn record(&mut self, path: &Path) {
        let p = path.to_path_buf();
        if p.as_os_str().is_empty() {
            return;
        }
        self.entries.retain(|existing| existing != &p);
        self.entries.insert(0, p);
        self.entries.truncate(MAX_RECENT_PROJECTS);
    }

    /// Remove a specific path (e.g. if it no longer exists on disk).
    pub fn remove(&mut self, path: &Path) {
        self.entries.retain(|existing| existing != path);
    }

    /// Clear all recent project entries.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempFile(PathBuf);

    impl TempFile {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "pyx_recent_{tag}_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            let _ = std::fs::remove_file(&p);
            Self(p)
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn missing_file_loads_empty() {
        let tmp = TempFile::new("missing");
        assert!(RecentProjects::load_from(&tmp.0).is_empty());
    }

    #[test]
    fn record_dedups_orders_mru_and_caps_at_eight() {
        let mut r = RecentProjects::default();
        for i in 0..10 {
            r.record(Path::new(&format!("/proj/{i}.pyxross")));
        }
        assert_eq!(r.entries().len(), MAX_RECENT_PROJECTS);
        assert_eq!(r.entries()[0], PathBuf::from("/proj/9.pyxross"));
        assert_eq!(r.entries()[7], PathBuf::from("/proj/2.pyxross"));

        r.record(Path::new("/proj/4.pyxross"));
        assert_eq!(r.entries().len(), MAX_RECENT_PROJECTS);
        assert_eq!(r.entries()[0], PathBuf::from("/proj/4.pyxross"));
        assert_eq!(
            r.entries()
                .iter()
                .filter(|p| **p == PathBuf::from("/proj/4.pyxross"))
                .count(),
            1
        );
    }

    #[test]
    fn json_roundtrip_and_legacy_plain_lines_load() {
        let tmp = TempFile::new("roundtrip");
        let mut r = RecentProjects::default();
        r.record(Path::new("/a/first.pyxross"));
        r.record(Path::new("/b/second.pyxross"));
        r.save_to(&tmp.0);

        let loaded = RecentProjects::load_from(&tmp.0);
        assert_eq!(loaded, r);

        // Legacy plain-text format
        std::fs::write(&tmp.0, "/x/one.pyxross\n\n/y/two.pyxross\n").unwrap();
        let legacy = RecentProjects::load_from(&tmp.0);
        assert_eq!(
            legacy.entries(),
            &[
                PathBuf::from("/x/one.pyxross"),
                PathBuf::from("/y/two.pyxross")
            ]
        );
    }

    #[test]
    fn corrupt_json_returns_empty_safely() {
        let tmp = TempFile::new("corrupt");
        std::fs::write(&tmp.0, "{not valid json").unwrap();
        assert!(RecentProjects::load_from(&tmp.0).is_empty());
    }
}
