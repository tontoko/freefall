//! Freedesktop `StatusNotifierItem` system tray integration over D-Bus (`zbus`).
//!
//! Works natively on KDE Plasma, GNOME (with AppIndicator extension), Hyprland/Waybar,
//! Sway, and XFCE without any C AppIndicator dependency.

use std::sync::mpsc::Sender;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayEvent {
    TogglePopover,
    OpenSettings,
    OpenHistory,
    StopAll,
    Quit,
}

#[cfg(target_os = "linux")]
pub mod dbus_tray {
    use super::*;
    use std::thread;
    use zbus::blocking::Connection;
    use zbus::interface;

    struct FreefallSni {
        tx: Sender<TrayEvent>,
    }

    #[interface(name = "org.kde.StatusNotifierItem")]
    impl FreefallSni {
        #[zbus(property)]
        fn category(&self) -> &'static str {
            "ApplicationStatus"
        }

        #[zbus(property)]
        fn id(&self) -> &'static str {
            "run.freefall.Freefall"
        }

        #[zbus(property)]
        fn title(&self) -> &'static str {
            "Freefall"
        }

        #[zbus(property)]
        fn status(&self) -> &'static str {
            "Active"
        }

        #[zbus(property)]
        fn icon_name(&self) -> &'static str {
            "freefall"
        }

        #[zbus(property)]
        fn item_is_menu(&self) -> bool {
            false
        }

        fn activate(&self, _x: i32, _y: i32) {
            let _ = self.tx.send(TrayEvent::TogglePopover);
        }

        fn secondary_activate(&self, _x: i32, _y: i32) {
            let _ = self.tx.send(TrayEvent::StopAll);
        }

        fn context_menu(&self, _x: i32, _y: i32) {
            let _ = self.tx.send(TrayEvent::OpenSettings);
        }
    }

    /// Spawn a background thread hosting the `StatusNotifierItem` D-Bus object.
    /// Fails silently if no session D-Bus or StatusNotifierWatcher is running (e.g. headless Xvfb).
    pub fn start(tx: Sender<TrayEvent>) {
        thread::spawn(move || {
            let Ok(conn) = Connection::session() else {
                return;
            };
            let sni = FreefallSni { tx };
            if conn.object_server().at("/StatusNotifierItem", sni).is_err() {
                return;
            }
            let bus_name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
            if conn.request_name(bus_name.as_str()).is_err() {
                return;
            }
            if let Ok(watcher) = zbus::blocking::Proxy::new(
                &conn,
                "org.kde.StatusNotifierWatcher",
                "/StatusNotifierWatcher",
                "org.kde.StatusNotifierWatcher",
            ) {
                let _ = watcher.call::<_, _, ()>("RegisterStatusNotifierItem", &(bus_name.as_str(),));
            }
            // Keep the D-Bus connection alive for the lifetime of the app.
            loop {
                thread::sleep(std::time::Duration::from_secs(60));
            }
        });
    }
}
