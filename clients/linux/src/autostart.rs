//! XDG autostart (`~/.config/autostart/freefall.desktop`) and opt-in GitHub update check.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub fn autostart_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("autostart").join("freefall.desktop")
}

pub fn is_autostart_enabled() -> bool {
    autostart_path().is_file()
}

pub fn set_autostart(enabled: bool) -> Result<(), String> {
    let path = autostart_path();
    if !enabled {
        if path.exists() {
            fs::remove_file(&path).map_err(|e| format!("remove autostart file: {e}"))?;
        }
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create autostart dir: {e}"))?;
    }
    let exec = std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "freefall-linux-app".to_string());
    if exec.contains('\n') || exec.contains('\r') {
        return Err("Executable path contains invalid newline characters".into());
    }
    let escaped_exec = exec
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('`', "\\`")
        .replace('$', "\\$")
        .replace('%', "%%");
    let desktop = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Freefall\n\
         Comment=Voice and screen agent for Linux\n\
         Exec=\"{escaped_exec}\"\n\
         Icon=freefall\n\
         Terminal=false\n\
         Categories=Utility;Accessibility;\n\
         X-GNOME-Autostart-enabled=true\n"
    );
    fs::write(&path, desktop).map_err(|e| format!("write autostart file: {e}"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub url: String,
}

/// Opt-in check against GitHub Releases. Never downloads anything automatically.
pub fn check_for_updates(repo: &str, current_version: &str) -> Option<UpdateInfo> {
    let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let out = Command::new("curl")
        .args([
            "-sS",
            "--max-time",
            "5",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: Freefall-Linux",
            &api_url,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let val: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let tag = val.get("tag_name")?.as_str()?.trim_start_matches('v');
    let html_url = val.get("html_url")?.as_str()?;
    if is_newer_version(tag, current_version) {
        Some(UpdateInfo {
            version: tag.to_string(),
            url: html_url.to_string(),
        })
    } else {
        None
    }
}

pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    let parse = |v: &str| -> Vec<u32> {
        v.trim_start_matches('v')
            .split('.')
            .filter_map(|p| p.split('-').next()?.parse::<u32>().ok())
            .collect()
    };
    parse(candidate) > parse(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_versions() {
        assert!(is_newer_version("0.3.0", "0.2.0"));
        assert!(is_newer_version("v0.2.1", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.2.0"));
        assert!(!is_newer_version("0.1.9", "0.2.0"));
    }
}
