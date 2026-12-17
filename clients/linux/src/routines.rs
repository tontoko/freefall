//! Saved routines (`~/.freefall/routines.json`) and Python-brain per-app notes
//! (`~/.freefall/app-notes.json`).
//!
//! Routines are stored with owner-only (`0600`) permissions on Unix and
//! serialized to the exact `routines.set` wire schema defined in
//! `protocol/freefall-protocol.v1.json` and validated by
//! `src/freefall/server/routines.py`.
//!
//! Per-app notes match `src/freefall/app_notes.py` (`~/.freefall/app-notes.json`,
//! `{"version": 1, "apps": {...}}`, owner-only `0600`, atomic rename).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Protocol limit from `protocol/freefall-protocol.v1.json` (`RoutinesSet`).
pub const MAX_ROUTINES: usize = 32;
/// Protocol limit for a routine name (`RoutinesSet.properties.routines.items.name`).
pub const MAX_ROUTINE_NAME_CHARS: usize = 80;
/// Protocol limit for `RoutinePlan.request`.
pub const MAX_ROUTINE_REQUEST_CHARS: usize = 512;
/// Protocol limit for `RoutinePlan.target`.
pub const MAX_ROUTINE_TARGET_CHARS: usize = 256;
/// Protocol limit for `RoutinePlan.steps`.
pub const MAX_ROUTINE_STEPS: usize = 40;
/// Protocol limit for `RoutineStep.role`.
pub const MAX_STEP_ROLE_CHARS: usize = 64;
/// Protocol limit for `RoutineStep.label`.
pub const MAX_STEP_LABEL_CHARS: usize = 200;
/// Protocol limit for `RoutineStep.word`.
pub const MAX_STEP_WORD: u16 = 512;

/// Python brain limits from `src/freefall/app_notes.py`.
pub const APP_NOTES_VERSION: u32 = 1;
pub const APP_NOTES_FILE_NAME: &str = "app-notes.json";
pub const MAX_APP_NOTES_APPS: usize = 10;
pub const MAX_APP_NOTES_LINES: usize = 5;
pub const MAX_APP_NOTES_CHARS: usize = 200;
pub const MAX_APP_NAME_CHARS: usize = 256;

const DEFAULT_WIRE_TARGET: &str = "Desktop";

static ATOMIC_NONCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Routine {
    pub name: String,
    pub trigger: String,
    pub steps: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct WireRoutineStep {
    action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    word: Option<u16>,
}

impl WireRoutineStep {
    fn plan() -> Self {
        Self {
            action: "plan".to_string(),
            role: None,
            label: None,
            word: None,
        }
    }

    fn to_json(&self) -> Option<Value> {
        match self.action.as_str() {
            "plan" if self.role.is_none() && self.label.is_none() && self.word.is_none() => {
                Some(json!({ "action": "plan" }))
            }
            "press" | "focus" | "plan" => {
                let role = sanitize_printable(self.role.as_deref()?, MAX_STEP_ROLE_CHARS)?;
                let label = sanitize_printable(self.label.as_deref()?, MAX_STEP_LABEL_CHARS)?;
                Some(json!({
                    "action": self.action,
                    "role": role,
                    "label": label,
                }))
            }
            "type" => {
                let role = sanitize_printable(self.role.as_deref()?, MAX_STEP_ROLE_CHARS)?;
                let label = sanitize_printable(self.label.as_deref()?, MAX_STEP_LABEL_CHARS)?;
                let word = self.word?;
                if word == 0 || word > MAX_STEP_WORD {
                    return None;
                }
                Some(json!({
                    "action": "type",
                    "role": role,
                    "label": label,
                    "word": word,
                }))
            }
            _ => None,
        }
    }
}

impl Routine {
    /// Normalize a routine name the same way `src/freefall/server/routines.py` (`_key`) does.
    pub fn normalized_key(name: &str) -> String {
        name.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    }

    /// Convert this routine into one entry of `RoutinesSet.routines`:
    /// `{"name": "...", "plan": {"request": "...", "target": "...", "steps": [...]}}`.
    pub fn to_wire_entry(&self) -> Option<Value> {
        let name = sanitize_printable(&self.name, MAX_ROUTINE_NAME_CHARS)?;
        if Self::normalized_key(&name).is_empty() {
            return None;
        }

        let (parsed_steps, structured) = parse_steps(&self.steps);
        let steps_json: Vec<Value> = parsed_steps
            .into_iter()
            .filter_map(|s| s.to_json())
            .take(MAX_ROUTINE_STEPS)
            .collect();
        let steps_json = if steps_json.is_empty() {
            vec![json!({ "action": "plan" })]
        } else {
            steps_json
        };

        let request_source = if !self.trigger.trim().is_empty() {
            if !structured && !self.steps.trim().is_empty() {
                format!("{}: {}", self.trigger.trim(), self.steps.trim())
            } else {
                self.trigger.trim().to_string()
            }
        } else if !self.steps.trim().is_empty() {
            self.steps.trim().to_string()
        } else {
            name.clone()
        };
        let request = sanitize_printable(&request_source, MAX_ROUTINE_REQUEST_CHARS)?;
        let target = sanitize_printable(DEFAULT_WIRE_TARGET, MAX_ROUTINE_TARGET_CHARS)?;

        Some(json!({
            "name": name,
            "plan": {
                "request": request,
                "target": target,
                "steps": steps_json,
            }
        }))
    }
}

/// Convert a slice of routines into the exact `RoutinesSet` wire payload
/// (`{"routines": [...]}`) accepted by `routines.set`.
pub fn routines_to_wire_payload(routines: &[Routine]) -> Value {
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for routine in routines {
        if rows.len() >= MAX_ROUTINES {
            break;
        }
        let key = Routine::normalized_key(&routine.name);
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        if let Some(entry) = routine.to_wire_entry() {
            rows.push(entry);
        }
    }
    json!({ "routines": rows })
}

pub struct RoutineStore {
    path: PathBuf,
}

impl RoutineStore {
    pub fn default_path() -> PathBuf {
        freefall_data_dir().join("routines.json")
    }

    pub fn default_store() -> Self {
        Self::new(Self::default_path())
    }

    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Vec<Routine> {
        let Ok(text) = fs::read_to_string(&self.path) else {
            return Vec::new();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self, routines: &[Routine]) -> Result<(), String> {
        write_private_json_atomic(&self.path, &routines)
    }

    pub fn get(&self, name: &str) -> Option<Routine> {
        let key = Routine::normalized_key(name);
        if key.is_empty() {
            return None;
        }
        self.load()
            .into_iter()
            .find(|r| Routine::normalized_key(&r.name) == key)
    }

    /// Create or update a routine matched by normalized name (case- and whitespace-insensitive).
    pub fn upsert(&self, routine: Routine) -> Result<Vec<Routine>, String> {
        let name = routine.name.trim();
        let trigger = routine.trigger.trim();
        if name.is_empty() {
            return Err("Routine name cannot be empty".into());
        }
        if name.chars().count() > MAX_ROUTINE_NAME_CHARS {
            return Err(format!(
                "Routine name must be at most {MAX_ROUTINE_NAME_CHARS} characters"
            ));
        }
        if trigger.is_empty() {
            return Err("Routine trigger cannot be empty".into());
        }
        let cleaned = Routine {
            name: name.to_string(),
            trigger: trigger.to_string(),
            steps: routine.steps.trim().to_string(),
        };
        let key = Routine::normalized_key(&cleaned.name);
        let mut items = self.load();
        if let Some(slot) = items
            .iter_mut()
            .find(|existing| Routine::normalized_key(&existing.name) == key)
        {
            *slot = cleaned;
        } else {
            if items.len() >= MAX_ROUTINES {
                return Err(format!("At most {MAX_ROUTINES} routines can be saved"));
            }
            items.push(cleaned);
        }
        self.save(&items)?;
        Ok(items)
    }

    /// Remove a routine by normalized name. Returns `true` if one was removed.
    pub fn remove(&self, name: &str) -> Result<bool, String> {
        let key = Routine::normalized_key(name);
        if key.is_empty() {
            return Ok(false);
        }
        let mut items = self.load();
        let before = items.len();
        items.retain(|r| Routine::normalized_key(&r.name) != key);
        if items.len() == before {
            return Ok(false);
        }
        self.save(&items)?;
        Ok(true)
    }

    pub fn clear(&self) -> Result<(), String> {
        self.save(&[])
    }

    /// Build the exact `routines.set` data payload matching `protocol/freefall-protocol.v1.json`.
    pub fn to_wire_payload(&self) -> Value {
        routines_to_wire_payload(&self.load())
    }

    /// Build the full `routines.set` wire envelope (`{"type": "routines.set", "data": ...}`).
    pub fn to_wire_event(&self) -> Value {
        json!({
            "type": "routines.set",
            "data": self.to_wire_payload(),
        })
    }
}

/// On-disk schema of `~/.freefall/app-notes.json` read by `src/freefall/app_notes.py`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrainAppNotesFile {
    pub version: u32,
    pub apps: BTreeMap<String, Vec<String>>,
}

/// Normalize an app name the same way `src/freefall/app_notes.py` (`app_key`) does:
/// trimmed, lowercased, with trailing `.app` or `.exe` stripped.
pub fn app_note_key(name: &str) -> String {
    let mut key = name.trim().to_lowercase();
    if let Some(stripped) = key.strip_suffix(".app") {
        key = stripped.to_string();
    } else if let Some(stripped) = key.strip_suffix(".exe") {
        key = stripped.to_string();
    }
    key.trim().to_string()
}

/// Default path used by `src/freefall/app_notes.py` (`~/.freefall/app-notes.json`).
pub fn brain_app_notes_path() -> PathBuf {
    freefall_data_dir().join(APP_NOTES_FILE_NAME)
}

/// Read per-app notes from the Python brain's default `~/.freefall/app-notes.json`.
pub fn read_brain_app_notes() -> Result<BTreeMap<String, Vec<String>>, String> {
    read_brain_app_notes_from(&brain_app_notes_path())
}

/// Read per-app notes from a specific `app-notes.json` file, enforcing the
/// same version check and caps as `src/freefall/app_notes.py`.
pub fn read_brain_app_notes_from(path: &Path) -> Result<BTreeMap<String, Vec<String>>, String> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };
    let raw: Value =
        serde_json::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))?;
    let Some(obj) = raw.as_object() else {
        return Err(format!("invalid {}: expected JSON object", path.display()));
    };
    let version = obj.get("version").and_then(Value::as_u64).unwrap_or(1);
    if version != u64::from(APP_NOTES_VERSION) {
        return Err(format!(
            "unsupported app-notes version {version} in {}",
            path.display()
        ));
    }
    let Some(apps_obj) = obj.get("apps").and_then(Value::as_object) else {
        return Err(format!("invalid {}: missing apps object", path.display()));
    };
    let mut out = BTreeMap::new();
    for (app, lines_val) in apps_obj {
        if out.len() >= MAX_APP_NOTES_APPS {
            break;
        }
        let Some(lines_arr) = lines_val.as_array() else {
            continue;
        };
        let Some(clean_app) = sanitize_app_name(app) else {
            continue;
        };
        let mut kept = Vec::new();
        for item in lines_arr {
            let Some(line) = item.as_str() else {
                continue;
            };
            if let Some(clean_line) = sanitize_note_line(line) {
                if !kept.iter().any(|existing| existing == &clean_line) {
                    kept.push(clean_line);
                }
                if kept.len() >= MAX_APP_NOTES_LINES {
                    break;
                }
            }
        }
        if !kept.is_empty() {
            out.insert(clean_app, kept);
        }
    }
    Ok(out)
}

/// Write per-app notes to `~/.freefall/app-notes.json` in the exact format
/// `src/freefall/app_notes.py` expects (`{"version": 1, "apps": {...}}`, `0600`).
/// Removes the file when empty, matching `AppNotes._write`.
pub fn sync_app_notes_to_brain_config(apps: &BTreeMap<String, Vec<String>>) -> Result<(), String> {
    sync_app_notes_to_path(&brain_app_notes_path(), apps)
}

/// Write per-app notes to a specific `app-notes.json` path in the exact brain format.
pub fn sync_app_notes_to_path(
    path: &Path,
    apps: &BTreeMap<String, Vec<String>>,
) -> Result<(), String> {
    let mut sanitized: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut seen_keys: HashSet<String> = HashSet::new();

    for (app, lines) in apps {
        if sanitized.len() >= MAX_APP_NOTES_APPS {
            break;
        }
        let Some(clean_app) = sanitize_app_name(app) else {
            continue;
        };
        let key = app_note_key(&clean_app);
        if key.is_empty() || !seen_keys.insert(key) {
            continue;
        }
        let mut kept = Vec::new();
        for line in lines {
            if let Some(clean_line) = sanitize_note_line(line) {
                if !kept.iter().any(|existing| existing == &clean_line) {
                    kept.push(clean_line);
                }
                if kept.len() >= MAX_APP_NOTES_LINES {
                    break;
                }
            }
        }
        if !kept.is_empty() {
            sanitized.insert(clean_app, kept);
        }
    }

    if sanitized.is_empty() {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("remove {}: {e}", path.display())),
        }
    }

    let payload = BrainAppNotesFile {
        version: APP_NOTES_VERSION,
        apps: sanitized,
    };
    write_private_json_atomic(path, &payload)
}

fn freefall_data_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".freefall")
}

fn sanitize_app_name(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if app_note_key(trimmed).is_empty() {
        return None;
    }
    if trimmed.chars().count() > MAX_APP_NAME_CHARS || trimmed.chars().any(char::is_control) {
        return None;
    }
    Some(trimmed.to_string())
}

fn sanitize_note_line(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_APP_NOTES_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn sanitize_printable(input: &str, max_chars: usize) -> Option<String> {
    let collapsed: String = input
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let normalized = collapsed.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return None;
    }
    let truncated: String = normalized.chars().take(max_chars).collect();
    let trimmed = truncated.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Parse `Routine.steps` into structured `RoutineStep`s when formatted as JSON
/// or `action role label [word]` lines; otherwise returns a single `{"action": "plan"}`
/// handoff step with `structured = false`.
fn parse_steps(raw: &str) -> (Vec<WireRoutineStep>, bool) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (vec![WireRoutineStep::plan()], false);
    }
    if trimmed.starts_with('[') {
        if let Ok(steps) = serde_json::from_str::<Vec<WireRoutineStep>>(trimmed) {
            let valid: Vec<WireRoutineStep> = steps
                .into_iter()
                .filter(|s| s.to_json().is_some())
                .take(MAX_ROUTINE_STEPS)
                .collect();
            if !valid.is_empty() {
                return (valid, true);
            }
        }
    }

    let mut structured_steps = Vec::new();
    let mut all_structured = true;
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(step) = parse_step_line(line) {
            structured_steps.push(step);
        } else {
            all_structured = false;
            break;
        }
    }
    if all_structured && !structured_steps.is_empty() {
        structured_steps.truncate(MAX_ROUTINE_STEPS);
        (structured_steps, true)
    } else {
        (vec![WireRoutineStep::plan()], false)
    }
}

fn parse_step_line(line: &str) -> Option<WireRoutineStep> {
    if line == "plan" {
        return Some(WireRoutineStep::plan());
    }
    let mut parts = line.splitn(3, char::is_whitespace);
    let action = parts.next()?;
    let role = parts.next()?.trim();
    let rest = parts.next()?.trim();
    if role.is_empty() || rest.is_empty() {
        return None;
    }
    match action {
        "press" | "focus" | "plan" => Some(WireRoutineStep {
            action: action.to_string(),
            role: Some(role.to_string()),
            label: Some(rest.to_string()),
            word: None,
        }),
        "type" => {
            let (label_part, word_part) = rest.rsplit_once(char::is_whitespace)?;
            let word: u16 = word_part.trim().parse().ok()?;
            let label = label_part.trim();
            if label.is_empty() || word == 0 || word > MAX_STEP_WORD {
                return None;
            }
            Some(WireRoutineStep {
                action: "type".to_string(),
                role: Some(role.to_string()),
                label: Some(label.to_string()),
                word: Some(word),
            })
        }
        _ => None,
    }
}

fn write_private_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("invalid path without parent: {}", path.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }

    let text = serde_json::to_string_pretty(value).map_err(|e| format!("serialize json: {e}"))?;
    let nonce = ATOMIC_NONCE.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("data.json");
    let tmp_path = parent.join(format!(".{file_name}.{}.{nonce}.tmp", std::process::id()));

    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)
            .map_err(|e| format!("create temp file {}: {e}", tmp_path.display()))?;
        if let Err(e) = f.write_all(text.as_bytes()) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("write temp file {}: {e}", tmp_path.display()));
        }
        let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        if let Err(e) = fs::write(&tmp_path, text.as_bytes()) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("write temp file {}: {e}", tmp_path.display()));
        }
    }

    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("replace {}: {e}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(tag: &str) -> PathBuf {
        let nonce = ATOMIC_NONCE.fetch_add(1, Ordering::Relaxed);
        let base = std::env::var_os("CARGO_TARGET_TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".test-tmp"));
        let dir = base.join(format!("routines-{tag}-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn crud_and_0600_persistence() {
        let dir = test_dir("crud");
        let path = dir.join("routines.json");
        let store = RoutineStore::new(path.clone());

        assert!(store.load().is_empty());

        let created = store
            .upsert(Routine {
                name: "Weekly Report".into(),
                trigger: "Export this week".into(),
                steps: "press AXButton Export".into(),
            })
            .unwrap();
        assert_eq!(created.len(), 1);
        assert!(store.get("  weekly   report ").is_some());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Updating by normalized name replaces rather than duplicates.
        let updated = store
            .upsert(Routine {
                name: "weekly report".into(),
                trigger: "Export this week's summary".into(),
                steps: "press AXButton Export".into(),
            })
            .unwrap();
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].trigger, "Export this week's summary");

        assert!(store.remove("WEEKLY REPORT").unwrap());
        assert!(!store.remove("WEEKLY REPORT").unwrap());
        assert!(store.load().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wire_payload_matches_protocol_v1_schema() {
        let dir = test_dir("wire");
        let store = RoutineStore::new(dir.join("routines.json"));

        store
            .upsert(Routine {
                name: "weekly report".into(),
                trigger: "Export this week".into(),
                steps: "press AXButton Export\ntype AXSearchField Search 2".into(),
            })
            .unwrap();
        store
            .upsert(Routine {
                name: "morning check".into(),
                trigger: "Check inbox and calendar".into(),
                steps: "Open mail then check today's meetings".into(),
            })
            .unwrap();

        let payload = store.to_wire_payload();
        let rows = payload["routines"].as_array().unwrap();
        assert_eq!(rows.len(), 2);

        // First routine: structured steps.
        assert_eq!(rows[0]["name"], "weekly report");
        assert_eq!(rows[0]["plan"]["request"], "Export this week");
        assert_eq!(rows[0]["plan"]["target"], "Desktop");
        let steps0 = rows[0]["plan"]["steps"].as_array().unwrap();
        assert_eq!(steps0.len(), 2);
        assert_eq!(
            steps0[0],
            json!({"action": "press", "role": "AXButton", "label": "Export"})
        );
        assert_eq!(
            steps0[1],
            json!({"action": "type", "role": "AXSearchField", "label": "Search", "word": 2})
        );

        // Second routine: free-text steps fall back to valid {"action": "plan"} step.
        assert_eq!(rows[1]["name"], "morning check");
        let steps1 = rows[1]["plan"]["steps"].as_array().unwrap();
        assert_eq!(steps1, &vec![json!({"action": "plan"})]);

        // Full envelope check.
        let event = store.to_wire_event();
        assert_eq!(event["type"], "routines.set");
        assert_eq!(event["data"], payload);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn app_notes_sync_and_read_match_brain_format() {
        let dir = test_dir("appnotes");
        let path = dir.join(APP_NOTES_FILE_NAME);

        let mut notes = BTreeMap::new();
        notes.insert(
            "Thunderbird".to_string(),
            vec![
                "Sign emails with Best, Sam".to_string(),
                "Sign emails with Best, Sam".to_string(),
            ],
        );
        sync_app_notes_to_path(&path, &notes).unwrap();

        let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["version"], 1);
        assert_eq!(
            raw["apps"]["Thunderbird"],
            json!(["Sign emails with Best, Sam"])
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let loaded = read_brain_app_notes_from(&path).unwrap();
        assert_eq!(loaded["Thunderbird"], vec!["Sign emails with Best, Sam"]);

        // Empty sync removes the file just like src/freefall/app_notes.py.
        sync_app_notes_to_path(&path, &BTreeMap::new()).unwrap();
        assert!(!path.exists());
        assert!(read_brain_app_notes_from(&path).unwrap().is_empty());

        assert_eq!(app_note_key("  Mail.app "), "mail");
        assert_eq!(app_note_key("Outlook.EXE"), "outlook");

        let _ = fs::remove_dir_all(&dir);
    }
}
