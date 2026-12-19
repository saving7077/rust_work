//! Scan history, persisted as JSON in the app's internal storage
//! (platform independent so it can be unit-tested on the host).

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

pub const MAX_ENTRIES: usize = 100;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub text: String,
    /// Unix time in seconds.
    pub at: u64,
}

/// Newest entry first.
pub struct History {
    path: PathBuf,
    entries: Vec<Entry>,
}

impl History {
    /// Loads the history; a missing or corrupt file simply gives an empty one.
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let entries = fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<Entry>>(&b).ok())
            .map(|mut v| {
                v.truncate(MAX_ENTRIES);
                v
            })
            .unwrap_or_default();
        History { path, entries }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Records a scan. An existing identical text moves to the top (with the new
    /// time) instead of being duplicated. Returns the save result.
    pub fn add(&mut self, text: &str, now: u64) -> io::Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        self.entries.retain(|e| e.text != text);
        self.entries.insert(0, Entry { text: text.to_owned(), at: now });
        self.entries.truncate(MAX_ENTRIES);
        self.save()
    }

    pub fn remove(&mut self, index: usize) -> io::Result<()> {
        if index < self.entries.len() {
            self.entries.remove(index);
            self.save()?;
        }
        Ok(())
    }

    pub fn clear(&mut self) -> io::Result<()> {
        self.entries.clear();
        self.save()
    }

    /// Writes to a temp file then renames, so a crash never leaves a torn file.
    fn save(&self) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp: &Path = &self.path.with_extension("json.tmp");
        fs::write(tmp, serde_json::to_vec(&self.entries).map_err(io::Error::other)?)?;
        fs::rename(tmp, &self.path)
    }
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Relative time in Korean ("방금 전", "5분 전", ...). Avoids needing a timezone.
pub fn ago(now: u64, at: u64) -> String {
    let s = now.saturating_sub(at);
    match s {
        0..=59 => "방금 전".into(),
        60..=3599 => format!("{}분 전", s / 60),
        3600..=86_399 => format!("{}시간 전", s / 3600),
        _ => format!("{}일 전", s / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("qr-scanner-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("history.json")
    }

    #[test]
    fn add_persists_and_reloads_newest_first() {
        let p = temp_path("persist");
        let mut h = History::load(&p);
        h.add("a", 1).unwrap();
        h.add("한글 줄1\n줄2", 2).unwrap();
        let h2 = History::load(&p);
        assert_eq!(h2.entries().len(), 2);
        assert_eq!(h2.entries()[0], Entry { text: "한글 줄1\n줄2".into(), at: 2 });
        assert_eq!(h2.entries()[1].text, "a");
    }

    #[test]
    fn duplicate_moves_to_top_without_growing() {
        let p = temp_path("dup");
        let mut h = History::load(&p);
        h.add("a", 1).unwrap();
        h.add("b", 2).unwrap();
        h.add("a", 3).unwrap();
        let texts: Vec<_> = h.entries().iter().map(|e| (e.text.as_str(), e.at)).collect();
        assert_eq!(texts, [("a", 3), ("b", 2)]);
    }

    #[test]
    fn capped_at_max_entries() {
        let p = temp_path("cap");
        let mut h = History::load(&p);
        for i in 0..(MAX_ENTRIES + 20) {
            h.add(&format!("item{i}"), i as u64).unwrap();
        }
        assert_eq!(h.entries().len(), MAX_ENTRIES);
        assert_eq!(h.entries()[0].text, format!("item{}", MAX_ENTRIES + 19));
        assert_eq!(History::load(&p).entries().len(), MAX_ENTRIES);
    }

    #[test]
    fn remove_and_clear() {
        let p = temp_path("rm");
        let mut h = History::load(&p);
        h.add("a", 1).unwrap();
        h.add("b", 2).unwrap();
        h.remove(0).unwrap();
        h.remove(99).unwrap(); // out of range is a no-op
        assert_eq!(History::load(&p).entries().len(), 1);
        h.clear().unwrap();
        assert!(History::load(&p).entries().is_empty());
    }

    #[test]
    fn corrupt_or_missing_file_gives_empty_history() {
        let p = temp_path("corrupt");
        assert!(History::load(&p).entries().is_empty());
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, b"{not json").unwrap();
        let mut h = History::load(&p);
        assert!(h.entries().is_empty());
        h.add("ok", 5).unwrap(); // and it recovers on the next save
        assert_eq!(History::load(&p).entries().len(), 1);
    }

    #[test]
    fn empty_text_is_ignored_and_ago_formats() {
        let p = temp_path("empty");
        let mut h = History::load(&p);
        h.add("", 1).unwrap();
        assert!(h.entries().is_empty());
        assert_eq!(ago(100, 100), "방금 전");
        assert_eq!(ago(400, 100), "5분 전");
        assert_eq!(ago(100 + 7200, 100), "2시간 전");
        assert_eq!(ago(100 + 3 * 86_400, 100), "3일 전");
        assert_eq!(ago(5, 100), "방금 전"); // clock went backwards
    }
}
