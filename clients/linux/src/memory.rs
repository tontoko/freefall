//! Local memory (`~/.freefall/memory.json`) and per-app notes (`~/.freefall/app_notes.json`).
//!
//! Mirrors the macOS `MemoryStore` and `AppNotes` storage format with owner-only
//! permissions (`0600`). Sent to the brain only via `memory.set` when enabled.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

const MAX_TASKS: usize = 20;
const MAX_PREFERENCES: usize = 20;
const MAX_NOTE_LEN: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryEntry {
    pub text: String,
    #[serde(default)]
    pub created_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryContents {
    #[serde(default)]
    pub preferences: Vec<MemoryEntry>,
    #[serde(default)]
    pub tasks: Vec<MemoryEntry>,
}

impl MemoryContents {
    pub fn is_empty(&self) -> bool {
        self.preferences.is_empty() && self.tasks.is_empty()
    }

    /// Format a concise planner context summary (<= 2000 chars) for `memory.set`.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.preferences.is_empty() {
            let prefs: Vec<&str> = self.preferences.iter().map(|e| e.text.as_str()).collect();
            parts.push(format!("Stated preferences: {}", prefs.join("; ")));
        }
        if !self.tasks.is_empty() {
            let tasks: Vec<&str> = self.tasks.iter().rev().take(8).map(|e| e.text.as_str()).collect();
            parts.push(format!("Recent tasks: {}", tasks.join("; ")));
        }
        let joined = parts.join("\n");
        joined.chars().take(2000).collect()
    }
}

pub struct MemoryStore {
    path: PathBuf,
}

impl MemoryStore {
    pub fn default_path() -> PathBuf {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        home.join(".freefall").join("memory.json")
    }

    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn default_store() -> Self {
        Self::new(Self::default_path())
    }

    pub fn load(&self) -> MemoryContents {
        let Ok(text) = fs::read_to_string(&self.path) else {
            return MemoryContents::default();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self, contents: &MemoryContents) -> Result<(), String> {
        write_private_json(&self.path, contents)
    }

    pub fn record_task(&self, text: &str) -> Result<MemoryContents, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(self.load());
        }
        let mut c = self.load();
        c.tasks.retain(|e| e.text != trimmed);
        c.tasks.push(MemoryEntry {
            text: trimmed.chars().take(200).collect(),
            created_at: unix_now(),
        });
        if c.tasks.len() > MAX_TASKS {
            let drop_n = c.tasks.len() - MAX_TASKS;
            c.tasks.drain(0..drop_n);
        }
        self.save(&c)?;
        Ok(c)
    }

    pub fn add_preference(&self, text: &str) -> Result<MemoryContents, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(self.load());
        }
        let mut c = self.load();
        c.preferences.retain(|e| e.text != trimmed);
        c.preferences.push(MemoryEntry {
            text: trimmed.chars().take(200).collect(),
            created_at: unix_now(),
        });
        if c.preferences.len() > MAX_PREFERENCES {
            let drop_n = c.preferences.len() - MAX_PREFERENCES;
            c.preferences.drain(0..drop_n);
        }
        self.save(&c)?;
        Ok(c)
    }

    pub fn clear(&self) -> Result<(), String> {
        self.save(&MemoryContents::default())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppNotes {
    #[serde(default)]
    pub apps: BTreeMap<String, Vec<String>>,
}

impl AppNotes {
    pub fn default_path() -> PathBuf {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        home.join(".freefall").join("app-notes.json")
    }

    pub fn load() -> Self {
        let primary = Self::default_path();
        if primary.exists() {
            return Self::load_from(&primary);
        }
        let legacy = primary.with_file_name("app_notes.json");
        if legacy.exists() {
            return Self::load_from(&legacy);
        }
        Self::default()
    }

    pub fn load_from(path: &PathBuf) -> Self {
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        write_private_json(&Self::default_path(), self)
    }

    pub fn add(&mut self, app: &str, note: &str) -> Result<(), String> {
        let app = app.trim();
        let note = note.trim();
        if app.is_empty() || note.is_empty() {
            return Err("App name and note cannot be empty".into());
        }
        if note.chars().count() > MAX_NOTE_LEN {
            return Err(format!("Note must be at most {MAX_NOTE_LEN} characters"));
        }
        let clean_note: String = note.chars().filter(|c| !c.is_control()).collect();
        let clean_note = clean_note.trim();
        if clean_note.is_empty() {
            return Err("Note cannot be empty".into());
        }
        if !self.apps.contains_key(app) && self.apps.len() >= 10 {
            return Err("At most 10 apps can have notes".into());
        }
        let entry = self.apps.entry(app.to_string()).or_default();
        if !entry.iter().any(|existing| existing == clean_note) {
            if entry.len() >= 5 {
                return Err("At most 5 notes per app".into());
            }
            entry.push(clean_note.to_string());
        }
        Ok(())
    }

    pub fn remove_app(&mut self, app: &str) {
        self.apps.remove(app);
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub(crate) fn write_private_json<T: Serialize>(path: &PathBuf, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create dir: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let text = serde_json::to_string_pretty(value).map_err(|e| format!("serialize json: {e}"))?;
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    {
        use std::io::Write;
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp).map_err(|e| format!("open temp json: {e}"))?;
        f.write_all(text.as_bytes()).map_err(|e| format!("write temp json: {e}"))?;
        let _ = f.sync_all();
    }
    fs::rename(&tmp, path).map_err(|e| format!("rename json: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_records_summarizes_and_clears() {
        let dir = std::env::temp_dir().join(format!("freefall-mem-test-{}", std::process::id()));
        let store = MemoryStore::new(dir.join("memory.json"));
        store.add_preference("Use Firefox").unwrap();
        store.record_task("Open calendar").unwrap();
        let c = store.load();
        assert!(!c.is_empty());
        let sum = c.summary();
        assert!(sum.contains("Use Firefox"));
        assert!(sum.contains("Open calendar"));
        store.clear().unwrap();
        assert!(store.load().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn app_notes_validates_length_and_removes() {
        let mut notes = AppNotes::default();
        notes.add("Thunderbird", "Sign with Best regards").unwrap();
        assert!(notes.add("Thunderbird", &"x".repeat(201)).is_err());
        assert_eq!(notes.apps["Thunderbird"].len(), 1);
        notes.remove_app("Thunderbird");
        assert!(notes.apps.is_empty());
    }
}
