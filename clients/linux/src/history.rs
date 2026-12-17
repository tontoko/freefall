//! Session run history stored in `$XDG_STATE_HOME/freefall/history.json`.

use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::settings::AppSettings;

const MAX_HISTORY: usize = 100;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HistoryItem {
    pub timestamp: u64,
    pub request: String,
    pub mode: String,
    pub status: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub steps: Vec<String>,
}

pub struct HistoryStore {
    path: PathBuf,
}

impl HistoryStore {
    pub fn default_store() -> Self {
        Self {
            path: AppSettings::state_dir().join("history.json"),
        }
    }

    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn load(&self) -> Vec<HistoryItem> {
        let Ok(text) = fs::read_to_string(&self.path) else {
            return Vec::new();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn append(&self, item: HistoryItem) -> Result<Vec<HistoryItem>, String> {
        let mut items = self.load();
        items.insert(0, item);
        items.truncate(MAX_HISTORY);
        self.save(&items)?;
        Ok(items)
    }

    pub fn clear(&self) -> Result<(), String> {
        self.save(&[])
    }

    fn save(&self, items: &[HistoryItem]) -> Result<(), String> {
        crate::memory::write_private_json(&self.path, &items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_appends_and_clears() {
        let dir = std::env::temp_dir().join(format!("freefall-hist-test-{}", std::process::id()));
        let store = HistoryStore::new(dir.join("history.json"));
        let items = store
            .append(HistoryItem {
                timestamp: 100,
                request: "scroll down".into(),
                mode: "dry-run".into(),
                status: "done".into(),
                summary: "Scrolled down".into(),
                steps: vec!["scroll 500 500 0 -120".into()],
            })
            .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(store.load()[0].request, "scroll down");
        store.clear().unwrap();
        assert!(store.load().is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.join("history.json")).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "history.json must be written with mode 0600");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
