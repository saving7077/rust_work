//! User settings (JSON in the app's private storage; platform independent).

use std::{fs, io, path::Path};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Vibrate once when a code is recognised.
    pub vibration: bool,
    /// Keep scanned codes in the history list.
    pub save_history: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { vibration: true, save_history: true }
    }
}

impl Settings {
    /// Missing, unreadable or corrupt files give the defaults.
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(self).map_err(io::Error::other)?)?;
        fs::rename(tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_defaults_and_corrupt_file() {
        let dir = std::env::temp_dir().join(format!("qr-settings-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        assert_eq!(Settings::load(&path), Settings::default());
        let s = Settings { vibration: false, save_history: true };
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        fs::write(&path, "{ not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        fs::write(&path, r#"{"vibration": false}"#).unwrap(); // missing field -> default
        assert_eq!(Settings::load(&path), Settings { vibration: false, save_history: true });
        let _ = fs::remove_dir_all(dir);
    }
}
