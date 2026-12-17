//! "Use my ChatGPT plan" detection for Linux.
//!
//! Mirrors `app/Sources/FreefallCore/ChatGPTPlan.swift` and
//! `src/freefall/providers/chatgpt.py`: finds a trusted `codex` CLI binary
//! (checking `FREEFALL_CODEX_BIN`, standard install directories, and absolute
//! non-cwd `PATH` entries), builds a trimmed environment without API keys, and
//! classifies `codex login status` output without ever reading Codex credential
//! files or retaining raw output.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

pub const PROVIDER_NAME: &str = "ChatGPT plan";
pub const EXPLAINER: &str = "Plans with your ChatGPT plan through the Codex CLI you signed in with. No API key; Freefall only runs the CLI and never reads your Codex sign-in.";
pub const EXPLICIT_BIN_ENV: &str = "FREEFALL_CODEX_BIN";

const ENV_KEEP: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TMPDIR",
    "LANG",
    "TERM",
    "CODEX_HOME",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "https_proxy",
    "http_proxy",
    "no_proxy",
    "all_proxy",
    "__CF_USER_TEXT_ENCODING",
];

const SYSTEM_PATH_DIRS: &[&str] = &["/usr/bin", "/bin", "/usr/sbin", "/sbin"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignIn {
    Unchecked,
    Missing,
    ChatGpt,
    ApiKey,
    SignedOut,
    Unknown,
}

impl SignIn {
    /// One plain sentence for Settings > Models and onboarding (mirrors `ChatGPTPlan.swift`).
    pub fn summary(self) -> &'static str {
        match self {
            SignIn::Unchecked => "Checking for the Codex CLI",
            SignIn::Missing => "Codex CLI not found. Install it, then run codex login in Terminal.",
            SignIn::ChatGpt => "Codex CLI found, signed in with ChatGPT.",
            SignIn::ApiKey => {
                "Codex is signed in with an API key, not a ChatGPT plan. Run codex login and pick ChatGPT."
            }
            SignIn::SignedOut => {
                "Codex CLI found but not signed in. Run codex login in Terminal."
            }
            SignIn::Unknown => "Codex CLI found; could not tell if it is signed in.",
        }
    }

    /// The option can be turned on only with a ChatGPT sign-in.
    pub fn usable(self) -> bool {
        self == SignIn::ChatGpt
    }
}

/// Usual install folders searched before `PATH`, kept in step with
/// `ChatGPTPlan.swift` and `_candidate_dirs` in `src/freefall/providers/chatgpt.py`.
pub fn candidate_directories(home: &Path, nvm_bins: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = vec![
        home.join(".local/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        home.join(".npm-global/bin"),
        home.join(".bun/bin"),
        home.join(".volta/bin"),
        home.join(".cargo/bin"),
    ];
    let mut sorted_nvm = nvm_bins.to_vec();
    sorted_nvm.sort_by(|a, b| b.cmp(a));
    dirs.extend(sorted_nvm);
    dirs
}

/// Discover `~/.nvm/versions/node/*/bin` directories sorted newest-first.
pub fn discover_nvm_bins(home: &Path) -> Vec<PathBuf> {
    let versions_dir = home.join(".nvm/versions/node");
    let Ok(entries) = fs::read_dir(versions_dir) else {
        return Vec::new();
    };
    let mut bins = Vec::new();
    for entry in entries.flatten() {
        let bin = entry.path().join("bin");
        if bin.is_dir() {
            bins.push(bin);
        }
    }
    bins.sort_by(|a, b| b.cmp(a));
    bins
}

/// `PATH` folders that may be searched: absolute only; empty, relative, and
/// current-directory entries are skipped so `PATH=.` never runs `./codex`.
pub fn path_directories(path_env: Option<&str>, cwd: Option<&Path>) -> Vec<PathBuf> {
    let here = cwd.map(normalize_path);
    let mut out = Vec::new();
    let Some(raw) = path_env else {
        return out;
    };
    for entry in std::env::split_paths(raw) {
        if !entry.is_absolute() {
            continue;
        }
        let norm = normalize_path(&entry);
        if here.as_ref().is_some_and(|h| h == &norm) {
            continue;
        }
        out.push(entry);
    }
    out
}

/// Owned by root or this user, not world-writable, and group-writable only for
/// wheel/root (`0`) or admin (`80`). Mirrors `ChatGPTPlan.safeOwner`.
pub fn safe_owner(uid: u32, gid: u32, mode: u32, me: u32) -> bool {
    if (uid != 0 && uid != me) || (mode & 0o002) != 0 {
        return false;
    }
    (mode & 0o020) == 0 || gid == 0 || gid == 80
}

/// Check `safe_owner` for an on-disk path; returns `false` if unreadable or on non-Unix.
pub fn safe_item(path: &Path, me: u32) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Ok(meta) = fs::metadata(path) else {
            return false;
        };
        safe_owner(meta.uid(), meta.gid(), meta.mode(), me)
    }
    #[cfg(not(unix))]
    {
        let _ = (path, me);
        false
    }
}

/// Absolute executable file that only root, admins, or `me` can replace:
/// checks the file, its folder, and the resolved symlink target and its folder.
pub fn trusted_executable(path: &Path, me: u32) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let Ok(real) = fs::canonicalize(path) else {
        return false;
    };
    let Ok(meta) = fs::metadata(&real) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if (meta.permissions().mode() & 0o111) == 0 {
            return false;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = me;
        return false;
    }

    let mut checks = HashSet::new();
    if let Some(p) = path.parent() {
        checks.insert(p.to_path_buf());
    } else {
        return false;
    }
    checks.insert(real.clone());
    if let Some(p) = real.parent() {
        checks.insert(p.to_path_buf());
    } else {
        return false;
    }
    checks.into_iter().all(|p| safe_item(&p, me))
}

/// Find the first trusted `codex` executable using a caller-supplied trust predicate.
/// If `explicit` (`FREEFALL_CODEX_BIN`) is non-empty, only that path is checked.
pub fn find_codex_with<F>(
    path_env: Option<&str>,
    home: &Path,
    explicit: Option<&str>,
    nvm_bins: &[PathBuf],
    cwd: Option<&Path>,
    is_trusted: F,
) -> Option<PathBuf>
where
    F: Fn(&Path) -> bool,
{
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let p = expand_tilde(raw, home);
        return (p.is_absolute() && is_trusted(&p)).then_some(p);
    }

    let mut seen = HashSet::new();
    for dir in candidate_directories(home, nvm_bins)
        .into_iter()
        .chain(path_directories(path_env, cwd))
    {
        if !dir.is_absolute() || !seen.insert(dir.clone()) {
            continue;
        }
        let candidate = dir.join("codex");
        if is_trusted(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Locate a trusted `codex` binary in the current user's environment.
pub fn find_codex() -> Option<PathBuf> {
    let me = current_uid()?;
    let home = home_dir();
    let nvm_bins = discover_nvm_bins(&home);
    let path_env = std::env::var("PATH").ok();
    let explicit = std::env::var(EXPLICIT_BIN_ENV).ok();
    let cwd = std::env::current_dir().ok();
    find_codex_with(
        path_env.as_deref(),
        &home,
        explicit.as_deref(),
        &nvm_bins,
        cwd.as_deref(),
        |p| trusted_executable(p, me),
    )
}

/// Build the trimmed environment passed to `codex login status`: no API keys,
/// and `PATH` restricted to trusted folders only.
pub fn child_environment<F>(
    env: &BTreeMap<String, String>,
    codex: &Path,
    home: &Path,
    nvm_bins: &[PathBuf],
    is_safe_folder: F,
) -> BTreeMap<String, String>
where
    F: Fn(&Path) -> bool,
{
    let mut out = BTreeMap::new();
    for (k, v) in env {
        if ENV_KEEP.contains(&k.as_str()) || k.starts_with("LC_") {
            out.insert(k.clone(), v.clone());
        }
    }

    let mut dirs = Vec::new();
    if let Some(p) = codex.parent() {
        dirs.push(p.to_path_buf());
    }
    if let Ok(real) = fs::canonicalize(codex) {
        if let Some(p) = real.parent() {
            dirs.push(p.to_path_buf());
        }
    }
    dirs.extend(candidate_directories(home, nvm_bins));
    dirs.extend(SYSTEM_PATH_DIRS.iter().map(PathBuf::from));

    let mut path_parts: Vec<String> = Vec::new();
    for d in dirs {
        if !d.is_absolute() {
            continue;
        }
        let s = d.to_string_lossy().into_owned();
        if !path_parts.contains(&s) && is_safe_folder(&d) {
            path_parts.push(s);
        }
    }
    out.insert("PATH".to_string(), path_parts.join(":"));
    out
}

/// Classify `codex login status` exit code and output into a [`SignIn`] state.
/// Raw output is never retained (API-key sign-in output can include a masked key).
pub fn classify(exit_code: i32, output: &str) -> SignIn {
    let lower = output.to_ascii_lowercase();
    if exit_code != 0 || lower.contains("not logged in") {
        return SignIn::SignedOut;
    }
    if lower.contains("chatgpt") {
        return SignIn::ChatGpt;
    }
    if lower.contains("api key") {
        return SignIn::ApiKey;
    }
    SignIn::Unknown
}

/// Detect whether the user has an active ChatGPT plan sign-in via the local
/// Codex CLI (`codex login status`).
pub fn detect_sign_in() -> SignIn {
    let Some(me) = current_uid() else {
        return SignIn::Missing;
    };
    let Some(codex) = find_codex() else {
        return SignIn::Missing;
    };
    let home = home_dir();
    let nvm_bins = discover_nvm_bins(&home);
    let current_env: BTreeMap<String, String> = std::env::vars().collect();
    let trimmed_env = child_environment(&current_env, &codex, &home, &nvm_bins, |d| {
        d.is_dir() && safe_item(d, me)
    });

    let Ok(output) = Command::new(&codex)
        .args(["login", "status"])
        .env_clear()
        .envs(&trimmed_env)
        .current_dir(&home)
        .stdin(Stdio::null())
        .output()
    else {
        return SignIn::Unknown;
    };

    let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.stderr.is_empty() {
        combined.push('\n');
        combined.push_str(&String::from_utf8_lossy(&output.stderr));
    }
    classify(output.status.code().unwrap_or(-1), &combined)
}

/// Current effective user ID on Unix without `unsafe` or external crates.
pub fn current_uid() -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = fs::metadata("/proc/self") {
            return Some(meta.uid());
        }
        if let Ok(out) = Command::new("id").arg("-u").output() {
            if out.status.success() {
                if let Ok(uid) = String::from_utf8_lossy(&out.stdout).trim().parse::<u32>() {
                    return Some(uid);
                }
            }
        }
        None
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn expand_tilde(raw: &str, home: &Path) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        home.join(rest)
    } else if raw == "~" {
        home.to_path_buf()
    } else {
        PathBuf::from(raw)
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_NONCE: AtomicU64 = AtomicU64::new(0);

    fn test_dir(tag: &str) -> PathBuf {
        let nonce = TEST_NONCE.fetch_add(1, Ordering::Relaxed);
        let base = std::env::var_os("CARGO_TARGET_TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".test-tmp"));
        let dir = base.join(format!("chatgpt-{tag}-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn classify_matches_swift_and_python() {
        assert_eq!(classify(0, "Logged in using ChatGPT"), SignIn::ChatGpt);
        assert!(SignIn::ChatGpt.usable());
        assert_eq!(
            classify(0, "Logged in using an API key - sk-***"),
            SignIn::ApiKey
        );
        assert!(!SignIn::ApiKey.usable());
        assert_eq!(classify(1, "Not logged in"), SignIn::SignedOut);
        assert_eq!(classify(0, "Not logged in"), SignIn::SignedOut);
        assert_eq!(classify(0, "something unexpected"), SignIn::Unknown);
    }

    #[test]
    fn safe_owner_and_path_filtering() {
        assert!(safe_owner(1000, 1000, 0o755, 1000));
        assert!(safe_owner(0, 0, 0o775, 1000));
        assert!(safe_owner(0, 80, 0o775, 1000));
        assert!(!safe_owner(1000, 1000, 0o777, 1000)); // world-writable
        assert!(!safe_owner(1000, 1000, 0o775, 1000)); // group-writable by non-admin gid
        assert!(!safe_owner(2000, 2000, 0o755, 1000)); // owned by another user

        let cwd = Path::new("/home/alice/project");
        let dirs = path_directories(
            Some(":.:relative/bin:/home/alice/project:/home/alice/project/.:/usr/local/bin"),
            Some(cwd),
        );
        assert_eq!(dirs, vec![PathBuf::from("/usr/local/bin")]);
    }

    #[test]
    fn trusted_executable_and_find_in_temp_home() {
        let dir = test_dir("find");
        let local_bin = dir.join(".local/bin");
        fs::create_dir_all(&local_bin).unwrap();
        let codex = local_bin.join("codex");
        fs::write(&codex, b"#!/bin/sh\necho 'Logged in using ChatGPT'\n").unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
            fs::set_permissions(&local_bin, fs::Permissions::from_mode(0o755)).unwrap();
            fs::set_permissions(&codex, fs::Permissions::from_mode(0o755)).unwrap();

            let me = current_uid().unwrap();
            assert!(trusted_executable(&codex, me));

            let found = find_codex_with(None, &dir, None, &[], None, |p| {
                trusted_executable(p, me)
            });
            assert_eq!(found, Some(codex.clone()));

            // Explicit FREEFALL_CODEX_BIN overrides search and does not fall back.
            let bad_explicit = find_codex_with(
                None,
                &dir,
                Some("~/does-not-exist/codex"),
                &[],
                None,
                |p| trusted_executable(p, me),
            );
            assert_eq!(bad_explicit, None);

            // World-writable binary is rejected.
            fs::set_permissions(&codex, fs::Permissions::from_mode(0o777)).unwrap();
            assert!(!trusted_executable(&codex, me));
            fs::set_permissions(&codex, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn child_environment_strips_api_keys_and_keeps_safe_vars() {
        let dir = test_dir("env");
        let bin_dir = dir.join(".local/bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let codex = bin_dir.join("codex");
        fs::write(&codex, b"#!/bin/sh\n").unwrap();

        let mut env = BTreeMap::new();
        env.insert("HOME".into(), dir.to_string_lossy().into_owned());
        env.insert("LANG".into(), "en_US.UTF-8".into());
        env.insert("LC_ALL".into(), "en_US.UTF-8".into());
        env.insert("CODEX_HOME".into(), dir.join(".codex").to_string_lossy().into_owned());
        env.insert("OPENAI_API_KEY".into(), "sk-secret".into());
        env.insert("ANTHROPIC_API_KEY".into(), "sk-ant-secret".into());

        let out = child_environment(&env, &codex, &dir, &[], |d| d == bin_dir);
        assert_eq!(out.get("HOME"), env.get("HOME"));
        assert_eq!(out.get("LC_ALL").map(String::as_str), Some("en_US.UTF-8"));
        assert_eq!(out.get("CODEX_HOME"), env.get("CODEX_HOME"));
        assert!(!out.contains_key("OPENAI_API_KEY"));
        assert!(!out.contains_key("ANTHROPIC_API_KEY"));
        assert_eq!(
            out.get("PATH").map(String::as_str),
            Some(bin_dir.to_string_lossy().as_ref())
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
