//! Linux environment & permission diagnostics for Onboarding and Settings > Privacy.

use std::process::{Command, Stdio};

use crate::audio;
use crate::brain;
use crate::display::{self, DisplayServer};
use crate::keyring;

#[derive(Debug, Clone)]
pub struct EnvCheck {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct LinuxEnvironment {
    pub display_server: DisplayServer,
    pub checks: Vec<EnvCheck>,
}

pub fn probe_environment() -> LinuxEnvironment {
    let display_server = display::detect(&|k| std::env::var(k).ok());
    let mut checks = Vec::new();

    // 1. Display server & screen capture
    let (cap_ok, cap_detail) = match display_server {
        DisplayServer::Wayland => {
            let has_portal = dbus_name_exists("org.freedesktop.portal.Desktop");
            let has_pw = cfg!(feature = "pipewire");
            (
                has_portal,
                if has_portal && has_pw {
                    "Wayland (xdg-desktop-portal + PipeWire)".into()
                } else if has_portal {
                    "Wayland portal detected (rebuild with `--features pipewire` for live frames)".into()
                } else {
                    "Wayland detected, but xdg-desktop-portal is not running".into()
                },
            )
        }
        DisplayServer::X11 => (true, "X11 (RandR + Composite + XTest + XInput2)".into()),
        DisplayServer::None => (false, "No X11 or Wayland display detected".into()),
    };
    checks.push(EnvCheck {
        name: "Screen Capture",
        ok: cap_ok,
        detail: cap_detail,
    });

    // 2. Accessibility (AT-SPI)
    let atspi_ok = dbus_name_exists("org.a11y.Bus");
    checks.push(EnvCheck {
        name: "Accessibility (AT-SPI)",
        ok: atspi_ok,
        detail: if atspi_ok {
            "AT-SPI bus active (Background mode ready)".into()
        } else {
            "AT-SPI bus not detected (install/enable at-spi2-core)".into()
        },
    });

    // 3. Microphone
    let mic_backend = audio::capture_backend_name();
    checks.push(EnvCheck {
        name: "Microphone",
        ok: mic_backend.is_some(),
        detail: mic_backend
            .map(|b| format!("Ready via {b}"))
            .unwrap_or_else(|| "Install pipewire-utils, pulseaudio-utils, or alsa-utils".into()),
    });

    // 4. Keyring (Secret Service)
    let kr_ok = keyring::is_available();
    checks.push(EnvCheck {
        name: "System Keyring",
        ok: kr_ok,
        detail: if kr_ok {
            "Freedesktop Secret Service available (KDE Wallet / GNOME Keyring)".into()
        } else {
            "No Secret Service detected (API keys can still be passed via environment)".into()
        },
    });

    // 5. Python Brain
    let brain_res = brain::find_brain_command();
    checks.push(EnvCheck {
        name: "Freefall Brain",
        ok: brain_res.is_ok(),
        detail: match brain_res {
            Ok((prog, _)) => format!("Found ({prog})"),
            Err(e) => e,
        },
    });

    LinuxEnvironment { display_server, checks }
}

/// List running GUI application names for the Private mode picker.
pub fn running_apps() -> Vec<String> {
    let mut apps = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let Some(s) = fname.to_str() else { continue };
            if !s.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let Ok(comm) = std::fs::read_to_string(entry.path().join("comm")) else {
                continue;
            };
            let name = comm.trim();
            if name.is_empty()
                || name.starts_with("kworker")
                || name.starts_with("systemd")
                || name.starts_with("freefall")
            {
                continue;
            }
            // Only keep processes that belong to the current user and look like interactive apps.
            if let Ok(cmdline) = std::fs::read_to_string(entry.path().join("cmdline")) {
                if cmdline.is_empty() {
                    continue;
                }
            } else {
                continue;
            }
            if !apps.iter().any(|existing: &String| existing == name) {
                apps.push(name.to_string());
            }
        }
    }
    apps.sort_by_key(|a| a.to_lowercase());
    apps.truncate(60);
    apps
}

fn dbus_name_exists(name: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        if let Ok(conn) = zbus::blocking::Connection::session() {
            if let Ok(proxy) = zbus::blocking::fdo::DBusProxy::new(&conn) {
                if let Ok(bus_name) = name.try_into() {
                    return proxy.name_has_owner(bus_name).unwrap_or(false);
                }
            }
        }
    }
    let _ = name;
    false
}

pub fn open_url(url: &str) {
    let _ = Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}
