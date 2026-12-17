//! Managed local Freefall brain lifecycle.
//!
//! Mirrors macOS `BrainProcess.swift`: when `auto_start_brain` is enabled and nothing
//! answers on the local loopback brain URL, Freefall launches the Python brain
//! (`.venv/bin/python`, `FREEFALL_PYTHON`, bundled AppImage python, `uv`, or `freefall`),
//! passes API keys from the Secret Service keyring ONLY via the child's environment
//! (never written to files or logs), logs to `$XDG_STATE_HOME/freefall/brain.log`,
//! and stops the child cleanly on quit or settings change.

use std::fs::{self, OpenOptions};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::keyring;
use crate::settings::{AppSettings, KEY_ACCOUNTS};

pub struct BrainManager {
    child: Option<Child>,
    log_path: PathBuf,
}

impl Default for BrainManager {
    fn default() -> Self {
        Self::new()
    }
}

impl BrainManager {
    pub fn new() -> Self {
        let log_path = AppSettings::state_dir().join("brain.log");
        Self { child: None, log_path }
    }

    pub fn log_path(&self) -> &PathBuf {
        &self.log_path
    }

    /// Parse `ws://127.0.0.1:8765/v1/session` into `(host, port)` if local loopback.
    pub fn parse_local_host_port(url: &str) -> Option<(String, u16)> {
        let rest = url.strip_prefix("ws://")?;
        let authority = rest.split('/').next()?;
        let (host, port_str) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, p),
            None => (authority, "8765"),
        };
        let is_local = matches!(host, "127.0.0.1" | "localhost" | "[::1]");
        if !is_local {
            return None;
        }
        let port: u16 = port_str.parse().ok()?;
        Some((host.to_string(), port))
    }

    pub fn is_reachable(url: &str) -> bool {
        let Some((host, port)) = Self::parse_local_host_port(url) else {
            return false;
        };
        let ip = if host == "localhost" { "127.0.0.1" } else { host.as_str() };
        let Ok(addr) = format!("{ip}:{port}").parse::<SocketAddr>() else {
            return false;
        };
        TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok()
    }

    /// Ensure the local brain is running if `settings.auto_start_brain` is true.
    pub fn ensure_started(&mut self, settings: &AppSettings) -> Result<(), String> {
        if Self::is_reachable(&settings.brain_url) {
            return Ok(());
        }
        if !settings.auto_start_brain {
            return Err(format!("Brain not reachable at {}", settings.brain_url));
        }
        let Some((host, port)) = Self::parse_local_host_port(&settings.brain_url) else {
            return Err("Auto-start only supports local loopback URLs (ws://127.0.0.1:...).".into());
        };

        self.stop();

        let (program, mut args) = find_brain_command()?;
        args.extend([
            "serve".to_string(),
            "--host".to_string(),
            if host == "localhost" { "127.0.0.1".into() } else { host },
            "--port".to_string(),
            port.to_string(),
            "--provider".to_string(),
            settings.provider_string(),
            "--decider".to_string(),
            settings.decider.clone(),
        ]);

        if let Some(parent) = self.log_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let log_out = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_path)
            .map_err(|e| format!("open brain log: {e}"))?;
        let log_err = log_out.try_clone().map_err(|e| format!("clone brain log: {e}"))?;

        let mut cmd = Command::new(&program);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_out))
            .stderr(Stdio::from(log_err));

        // Hand API keys from Secret Service ONLY to this child's environment.
        for &account in KEY_ACCOUNTS {
            if std::env::var(account).is_err() {
                if let Some(secret) = keyring::get_key(account) {
                    cmd.env(account, secret);
                }
            }
        }
        if settings.voice_local && crate::whisper::parse_server_url(&settings.voice_local_url).is_some() {
            cmd.env("FREEFALL_VOICE_LOCAL_URL", settings.voice_local_url.trim());
        }
        if !settings.voice_language.trim().is_empty() {
            cmd.env("FREEFALL_VOICE_LANGUAGE", settings.voice_language.trim());
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("Failed to start brain ({program}): {e}"))?;
        self.child = Some(child);

        // Wait up to 8 seconds for the loopback socket to accept connections.
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if Self::is_reachable(&settings.brain_url) {
                return Ok(());
            }
            if let Some(c) = self.child.as_mut() {
                if let Ok(Some(status)) = c.try_wait() {
                    return Err(format!(
                        "Brain exited early ({status}). Check {}",
                        self.log_path.display()
                    ));
                }
            }
            std::thread::sleep(Duration::from_millis(120));
        }
        Err(format!(
            "Brain did not answer on {} within 8 s. Check {}",
            settings.brain_url,
            self.log_path.display()
        ))
    }

    pub fn restart(&mut self, settings: &AppSettings) -> Result<(), String> {
        self.stop();
        self.ensure_started(settings)
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for BrainManager {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Locate a Python interpreter with `freefall` installed or the `freefall` CLI binary.
pub fn find_brain_command() -> Result<(String, Vec<String>), String> {
    if let Ok(py) = std::env::var("FREEFALL_PYTHON") {
        if PathBuf::from(&py).is_file() {
            return Ok((py, vec!["-m".into(), "freefall.cli".into()]));
        }
    }
    // Check sibling/repo `.venv/bin/python` relative to cwd or executable.
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join(".venv/bin/python"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("freefall-brain"));
            candidates.push(dir.join("../brain/bin/python"));
            candidates.push(dir.join("../../../.venv/bin/python"));
        }
    }
    for path in candidates {
        if path.is_file() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name == "freefall-brain" {
                return Ok((path.to_string_lossy().into_owned(), Vec::new()));
            }
            return Ok((
                path.to_string_lossy().into_owned(),
                vec!["-m".into(), "freefall.cli".into()],
            ));
        }
    }
    if command_exists("freefall") {
        return Ok(("freefall".into(), Vec::new()));
    }
    if command_exists("uv") {
        return Ok(("uv".into(), vec!["run".into(), "freefall".into()]));
    }
    Err("Could not find the Freefall Python brain (.venv/bin/python, freefall, or uv). Run `make venv` or install freefall.".into())
}

fn command_exists(name: &str) -> bool {
    Command::new("which")
        .arg(name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_local_brain_urls_only() {
        assert_eq!(
            BrainManager::parse_local_host_port("ws://127.0.0.1:8765/v1/session"),
            Some(("127.0.0.1".into(), 8765))
        );
        assert_eq!(
            BrainManager::parse_local_host_port("ws://localhost:9000/v1/session"),
            Some(("localhost".into(), 9000))
        );
        assert_eq!(
            BrainManager::parse_local_host_port("ws://example.com:8765/v1/session"),
            None
        );
        assert_eq!(
            BrainManager::parse_local_host_port("wss://127.0.0.1:8765/v1/session"),
            None
        );
    }
}
