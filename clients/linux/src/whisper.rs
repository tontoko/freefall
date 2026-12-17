//! Local Whisper server manager for Linux ("Voice stays on this machine").
//!
//! Locates an installed `whisper-server` / `whisper-cpp-server` binary,
//! discovers local ggml `.bin` / `.gguf` models, checks loopback server health
//! with a short 300 ms timeout, and manages a local child process cleanly.

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

pub const DEFAULT_WHISPER_HOST: &str = "127.0.0.1";
pub const DEFAULT_WHISPER_PORT: u16 = 8178;
pub const DEFAULT_WHISPER_URL: &str = "http://127.0.0.1:8178";
pub const HEALTH_TIMEOUT_MS: u64 = 300;
pub const EXPLICIT_BIN_ENV: &str = "FREEFALL_WHISPER_BIN";

const WHISPER_BINARIES: &[&str] = &["whisper-server", "whisper-cpp-server"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedServerUrl {
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl ParsedServerUrl {
    pub fn socket_addr_str(&self) -> String {
        if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    pub fn host_header(&self) -> String {
        self.socket_addr_str()
    }
}

/// Parse an HTTP(S) or `host:port` Whisper server URL into host, port, and path.
pub fn parse_server_url(url: &str) -> Option<ParsedServerUrl> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }

    let (default_port, rest) = if let Some(after) = trimmed.strip_prefix("http://") {
        (80u16, after)
    } else if let Some(after) = trimmed.strip_prefix("https://") {
        (443u16, after)
    } else if trimmed.contains("://") {
        return None;
    } else {
        (DEFAULT_WHISPER_PORT, trimmed)
    };

    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') || authority.contains(char::is_whitespace) {
        return None;
    }

    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let close = after_open.find(']')?;
        let ipv6 = &after_open[..close];
        if ipv6.is_empty() {
            return None;
        }
        let remainder = &after_open[close + 1..];
        let port = if remainder.is_empty() {
            default_port
        } else if let Some(p) = remainder.strip_prefix(':') {
            p.parse::<u16>().ok()?
        } else {
            return None;
        };
        (ipv6.to_string(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        if h.is_empty() || h.contains(':') {
            return None;
        }
        let port = p.parse::<u16>().ok()?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), default_port)
    };

    if port == 0 {
        return None;
    }
    if path.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let host_lower = host.to_ascii_lowercase();
    let is_loopback = host_lower == "localhost"
        || host_lower == "127.0.0.1"
        || host_lower == "::1"
        || host_lower.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if !is_loopback {
        return None;
    }

    Some(ParsedServerUrl {
        host,
        port,
        path: path.to_string(),
    })
}

/// Check whether a local Whisper HTTP server is reachable and responding
/// within a short 300 ms timeout.
pub fn is_server_healthy(url: &str) -> bool {
    let Some(parsed) = parse_server_url(url) else {
        return false;
    };
    let timeout = Duration::from_millis(HEALTH_TIMEOUT_MS);
    let Ok(addrs) = parsed.socket_addr_str().to_socket_addrs() else {
        return false;
    };
    let Some(addr) = addrs.into_iter().next() else {
        return false;
    };

    let probe_path = if parsed.path.is_empty() || parsed.path == "/" {
        "/health"
    } else {
        parsed.path.as_str()
    };

    match http_get_status(addr, &parsed.host_header(), probe_path, timeout) {
        Some(code) if (200..300).contains(&code) => true,
        Some(404) if probe_path == "/health" => {
            matches!(http_get_status(addr, &parsed.host_header(), "/", timeout), Some(code) if (200..300).contains(&code))
        }
        _ => false,
    }
}

fn http_get_status(
    addr: std::net::SocketAddr,
    host_header: &str,
    path: &str,
    timeout: Duration,
) -> Option<u16> {
    let mut stream = TcpStream::connect_timeout(&addr, timeout).ok()?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host_header}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).ok()?;
    let mut buf = [0u8; 256];
    let n = stream.read(&mut buf).ok()?;
    if n == 0 {
        return None;
    }
    let head = String::from_utf8_lossy(&buf[..n]);
    let status_line = head.lines().next()?;
    let mut parts = status_line.split_whitespace();
    let proto = parts.next()?;
    if !proto.starts_with("HTTP/") {
        return None;
    }
    parts.next()?.parse::<u16>().ok()
}

/// Find an installed local Whisper server binary (`whisper-server`,
/// `whisper-cpp-server`, or `~/.local/bin/whisper-server`).
pub fn find_whisper_binary() -> Option<String> {
    let home = home_dir();
    let path_env = std::env::var("PATH").ok();
    let explicit = std::env::var(EXPLICIT_BIN_ENV).ok();
    find_whisper_binary_in(&home, path_env.as_deref(), explicit.as_deref())
}

/// Pure helper for locating the Whisper server binary from explicit config,
/// standard Linux install directories, and `PATH`.
pub fn find_whisper_binary_in(
    home: &Path,
    path_env: Option<&str>,
    explicit: Option<&str>,
) -> Option<String> {
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let expanded = expand_tilde(raw, home);
        if is_executable_file(&expanded) {
            return Some(expanded.to_string_lossy().into_owned());
        }
        return None;
    }

    let mut candidate_dirs = vec![
        home.join(".local/bin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/usr/bin"),
    ];
    if let Some(path_str) = path_env {
        for entry in std::env::split_paths(path_str) {
            if entry.is_absolute() {
                candidate_dirs.push(entry);
            }
        }
    }

    let mut seen = HashSet::new();
    for dir in candidate_dirs {
        if !seen.insert(dir.clone()) {
            continue;
        }
        for bin in WHISPER_BINARIES {
            let candidate = dir.join(bin);
            if is_executable_file(&candidate) {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
    }
    None
}

/// Default directories scanned for local Whisper ggml `.bin` / `.gguf` models.
pub fn default_model_dirs() -> Vec<PathBuf> {
    let home = home_dir();
    let data_dir = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"))
        .join("freefall/whisper");
    let cache_dir = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".cache"))
        .join("whisper");
    vec![data_dir, cache_dir]
}

/// Scan `~/.local/share/freefall/whisper/` and `~/.cache/whisper/` for local
/// `.bin` and `.gguf` ggml Whisper models.
pub fn list_local_models() -> Vec<PathBuf> {
    list_local_models_in(&default_model_dirs())
}

/// Scan the given directories for `.bin` and `.gguf` Whisper model files,
/// returning a sorted, deduplicated list of paths.
pub fn list_local_models_in(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let is_model = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "bin" | "gguf"))
                .unwrap_or(false);
            if is_model && seen.insert(path.clone()) {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Lifecycle manager for a locally spawned `whisper-server` bound to `127.0.0.1`.
pub struct ManagedWhisperServer {
    child: Option<Child>,
    binary: String,
    model_path: PathBuf,
    port: u16,
}

impl ManagedWhisperServer {
    /// Start a local `whisper-server` on `127.0.0.1:<port>` with the given model.
    pub fn start(model_path: impl AsRef<Path>, port: u16) -> Result<Self, String> {
        let binary = find_whisper_binary().ok_or_else(|| {
            "whisper-server not found (install whisper.cpp or place whisper-server in ~/.local/bin)"
                .to_string()
        })?;
        Self::start_with_binary(binary, model_path, port)
    }

    /// Start on the default loopback port (`127.0.0.1:8178`).
    pub fn start_default(model_path: impl AsRef<Path>) -> Result<Self, String> {
        Self::start(model_path, DEFAULT_WHISPER_PORT)
    }

    /// Start using an explicit `whisper-server` binary path.
    pub fn start_with_binary(
        binary: impl Into<String>,
        model_path: impl AsRef<Path>,
        port: u16,
    ) -> Result<Self, String> {
        let binary = binary.into();
        let model_path = model_path.as_ref().to_path_buf();
        if port == 0 {
            return Err("Whisper server port must be non-zero".into());
        }
        if !model_path.is_file() {
            return Err(format!("Whisper model not found: {}", model_path.display()));
        }

        let child = Command::new(&binary)
            .args([
                "--model",
                &model_path.to_string_lossy(),
                "--host",
                DEFAULT_WHISPER_HOST,
                "--port",
                &port.to_string(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("spawn {binary}: {e}"))?;

        Ok(Self {
            child: Some(child),
            binary,
            model_path,
            port,
        })
    }

    pub fn url(&self) -> String {
        format!("http://{DEFAULT_WHISPER_HOST}:{}", self.port)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn binary(&self) -> &str {
        &self.binary
    }

    pub fn model_path(&self) -> &Path {
        &self.model_path
    }

    pub fn is_running(&mut self) -> bool {
        let Some(child) = self.child.as_mut() else {
            return false;
        };
        matches!(child.try_wait(), Ok(None))
    }

    pub fn is_healthy(&self) -> bool {
        is_server_healthy(&self.url())
    }

    /// Stop the managed `whisper-server` process and reap it cleanly.
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ManagedWhisperServer {
    fn drop(&mut self) {
        self.stop();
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

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;

    static TEST_NONCE: AtomicU64 = AtomicU64::new(0);

    fn test_dir(tag: &str) -> PathBuf {
        let nonce = TEST_NONCE.fetch_add(1, Ordering::Relaxed);
        let base = std::env::var_os("CARGO_TARGET_TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".test-tmp"));
        let dir = base.join(format!("whisper-{tag}-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn url_parsing_handles_schemes_ports_ipv6_and_invalid_inputs() {
        assert_eq!(
            parse_server_url("http://127.0.0.1:8178"),
            Some(ParsedServerUrl {
                host: "127.0.0.1".into(),
                port: 8178,
                path: "/".into(),
            })
        );
        assert_eq!(
            parse_server_url("http://localhost:9000/inference"),
            Some(ParsedServerUrl {
                host: "localhost".into(),
                port: 9000,
                path: "/inference".into(),
            })
        );
        assert_eq!(
            parse_server_url("http://[::1]:8178/health"),
            Some(ParsedServerUrl {
                host: "::1".into(),
                port: 8178,
                path: "/health".into(),
            })
        );
        assert_eq!(
            parse_server_url("127.0.0.1:8178"),
            Some(ParsedServerUrl {
                host: "127.0.0.1".into(),
                port: 8178,
                path: "/".into(),
            })
        );
        assert_eq!(parse_server_url("http://127.0.0.1:0"), None);
        assert_eq!(parse_server_url("ftp://127.0.0.1:8178"), None);
        assert_eq!(parse_server_url(""), None);
    }

    #[test]
    fn model_scanning_finds_bin_and_gguf_only() {
        let dir = test_dir("models");
        let dir_a = dir.join("freefall-whisper");
        let dir_b = dir.join("cache-whisper");
        fs::create_dir_all(&dir_a).unwrap();
        fs::create_dir_all(&dir_b).unwrap();

        let m1 = dir_a.join("ggml-base.en.bin");
        let m2 = dir_b.join("ggml-small.gguf");
        let ignored_txt = dir_a.join("README.txt");
        let ignored_dir = dir_a.join("subdir.bin");
        fs::write(&m1, b"model1").unwrap();
        fs::write(&m2, b"model2").unwrap();
        fs::write(&ignored_txt, b"notes").unwrap();
        fs::create_dir_all(&ignored_dir).unwrap();

        let found = list_local_models_in(&[dir_a.clone(), dir_b.clone(), dir.join("missing")]);
        assert_eq!(found.len(), 2);
        assert!(found.contains(&m1));
        assert!(found.contains(&m2));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn health_check_detects_local_http_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 256];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
            }
        });

        assert!(is_server_healthy(&format!("http://127.0.0.1:{port}")));
        let _ = handle.join();
    }

    #[test]
    fn find_binary_prefers_local_bin_and_respects_explicit() {
        let dir = test_dir("bin");
        let local_bin = dir.join(".local/bin");
        fs::create_dir_all(&local_bin).unwrap();
        let bin_path = local_bin.join("whisper-server");
        fs::write(&bin_path, b"#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&bin_path, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let found = find_whisper_binary_in(&dir, None, None);
        assert_eq!(found, Some(bin_path.to_string_lossy().into_owned()));

        let missing_explicit = find_whisper_binary_in(&dir, None, Some("/nonexistent/whisper"));
        assert_eq!(missing_explicit, None);

        let _ = fs::remove_dir_all(&dir);
    }
}
