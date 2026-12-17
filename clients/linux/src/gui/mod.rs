//! Native GTK4 desktop application for Freefall on Linux.
//!
//! Brings full macOS feature parity to Linux:
//! - System tray (`StatusNotifierItem` over D-Bus)
//! - Command Popover (ask, push-to-talk, Live mode, Dry-run/Background/Guide/Drive, steps, recent)
//! - 7-pane Settings window (General, Voice, Models + Keyring, Safety, Shortcuts, Privacy, About)
//! - 6-step Onboarding wizard
//! - Transparent Companion Buddy, Draw-on-Screen Ink Layer, and Interactive Confirmation Pill
//! - Run History viewer

pub mod history;
pub mod onboarding;
pub mod overlay;
pub mod popover;
pub mod settings;
pub mod style;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use gtk4::glib;
use gtk4::prelude::*;
use gtk4::Application;

use crate::settings::{AppSettings, CursorSpeed as SettingsCursorSpeed};
use crate::shortcuts::{GlobalShortcutEvent, GlobalShortcutManager, ShortcutSpec};
use crate::tray::{self, TrayEvent};
use crate::worker::{UiCommand, UiUpdate, WorkerHandle};

const APP_ID: &str = "run.freefall.Freefall";

pub fn run(fake_backends: bool, force_onboarding: bool, self_test: bool) -> i32 {
    let app = Application::builder().application_id(APP_ID).build();

    app.connect_activate(move |app| {
        style::install_css();

        let initial_settings = AppSettings::load();
        let show_buddy = initial_settings.show_buddy;
        let needs_onboarding = force_onboarding || !initial_settings.onboarding_completed;
        let settings = Rc::new(RefCell::new(initial_settings.clone()));

        let worker = WorkerHandle::spawn(initial_settings, fake_backends);
        let cmd_tx = worker.tx.clone();
        let worker_rx = Rc::new(RefCell::new(worker.rx));

        // Start Freedesktop StatusNotifierItem system tray.
        let (tray_tx, tray_rx) = mpsc::channel::<TrayEvent>();
        tray::dbus_tray::start(tray_tx);
        let tray_rx = Rc::new(RefCell::new(tray_rx));

        // Global shortcuts (X11 XGrabKey / Wayland GlobalShortcuts portal).
        let (sc_tx, sc_rx) = mpsc::channel::<GlobalShortcutEvent>();
        let sc_tx_reload = sc_tx.clone();
        let shortcut_mgr = if self_test {
            None
        } else {
            let talk = ShortcutSpec::parse(&settings.borrow().shortcut_talk)
                .unwrap_or_else(|_| ShortcutSpec::default_talk());
            let open = ShortcutSpec::parse(&settings.borrow().shortcut_open).ok();
            let stop = ShortcutSpec::parse(&settings.borrow().shortcut_stop).ok();
            Some(GlobalShortcutManager::start(talk, open, stop, sc_tx))
        };
        let _shortcut_guard = Rc::new(RefCell::new(shortcut_mgr));
        let sc_rx = Rc::new(RefCell::new(sc_rx));

        // Companion overlay & confirmation pill.
        let overlay = Rc::new(overlay::OverlayController::new(app, cmd_tx.clone(), show_buddy));
        overlay.set_cursor_speed(match settings.borrow().cursor_speed {
            SettingsCursorSpeed::Slow => overlay::CursorSpeed::Slow,
            SettingsCursorSpeed::Normal => overlay::CursorSpeed::Normal,
            SettingsCursorSpeed::Fast => overlay::CursorSpeed::Fast,
        });

        let open_settings_cb = {
            let app_c = app.clone();
            let s_ref = Rc::clone(&settings);
            let tx = cmd_tx.clone();
            let ov = Rc::clone(&overlay);
            let sc_guard = Rc::clone(&_shortcut_guard);
            let sc_tx_c = sc_tx_reload.clone();
            move || {
                let ov2 = Rc::clone(&ov);
                let ov3 = Rc::clone(&ov);
                let s_sc = Rc::clone(&s_ref);
                let sc_g = Rc::clone(&sc_guard);
                let sc_t = sc_tx_c.clone();
                settings::open_settings_window(
                    &app_c,
                    Rc::clone(&s_ref),
                    tx.clone(),
                    move |vis| {
                        ov2.set_visible(vis);
                    },
                    move |speed| {
                        ov3.set_cursor_speed(match speed {
                            SettingsCursorSpeed::Slow => overlay::CursorSpeed::Slow,
                            SettingsCursorSpeed::Normal => overlay::CursorSpeed::Normal,
                            SettingsCursorSpeed::Fast => overlay::CursorSpeed::Fast,
                        });
                    },
                    move || {
                        if self_test {
                            return;
                        }
                        *sc_g.borrow_mut() = None;
                        let st = s_sc.borrow();
                        let talk = ShortcutSpec::parse(&st.shortcut_talk)
                            .unwrap_or_else(|_| ShortcutSpec::default_talk());
                        let open = ShortcutSpec::parse(&st.shortcut_open).ok();
                        let stop = ShortcutSpec::parse(&st.shortcut_stop).ok();
                        *sc_g.borrow_mut() = Some(GlobalShortcutManager::start(talk, open, stop, sc_t.clone()));
                    },
                );
            }
        };

        let open_history_cb = {
            let app_c = app.clone();
            move || history::open_history_window(&app_c)
        };

        let quit_cb = {
            let app_c = app.clone();
            let tx = cmd_tx.clone();
            move || {
                let _ = tx.send(UiCommand::Shutdown);
                app_c.quit();
            }
        };

        let popover = Rc::new(popover::PopoverWindow::new(
            app,
            Rc::clone(&settings),
            cmd_tx.clone(),
            open_settings_cb.clone(),
            open_history_cb.clone(),
            quit_cb.clone(),
        ));

        popover.window.present();

        if needs_onboarding && !self_test {
            let pop_w = popover.window.clone();
            onboarding::open_onboarding_window(app, Rc::clone(&settings), cmd_tx.clone(), move || {
                pop_w.present();
            });
        } else if !self_test {
            let _ = cmd_tx.send(UiCommand::Connect);
        }

        // Poll worker updates, tray events, and overlay animation at ~33 fps.
        let pop_poll = Rc::clone(&popover);
        let ov_poll = Rc::clone(&overlay);
        let s_poll = Rc::clone(&settings);
        let rx_poll = Rc::clone(&worker_rx);
        let tray_poll = Rc::clone(&tray_rx);
        let open_settings_tray = open_settings_cb.clone();
        let open_history_tray = open_history_cb.clone();
        let quit_tray = quit_cb.clone();
        let stop_tx = cmd_tx.clone();
        let sc_poll = Rc::clone(&sc_rx);
        let sc_guard_poll = Rc::clone(&_shortcut_guard);

        glib::timeout_add_local(Duration::from_millis(30), move || {
            ov_poll.tick();

            while let Ok(upd) = rx_poll.borrow().try_recv() {
                match upd {
                    UiUpdate::Status { status, note, .. } => {
                        pop_poll.set_status(status, note.as_deref(), &s_poll.borrow());
                    }
                    UiUpdate::BuddyState(st) => ov_poll.set_state(st),
                    UiUpdate::MicLevel(lvl) => ov_poll.set_mic_level(lvl),
                    UiUpdate::Listening(on) => pop_poll.set_listening(on),
                    UiUpdate::LiveState { on, detail } => pop_poll.set_live(on, detail.as_deref()),
                    UiUpdate::Answer(text) => pop_poll.set_answer(&text),
                    UiUpdate::Label { .. } => {}
                    UiUpdate::Step(line) => pop_poll.push_step(&line),
                    UiUpdate::ConfirmRequest(req) => ov_poll.show_confirm(req),
                    UiUpdate::ConfirmDismissed(id) => ov_poll.dismiss_confirm(&id),
                    UiUpdate::InkDraw(ink) => ov_poll.add_ink(ink),
                    UiUpdate::InkClear => ov_poll.clear_ink(),
                    UiUpdate::BuddyFlyTo { x, y, click } => {
                        ov_poll.fly_to(x, y);
                        if click {
                            ov_poll.show_ripple(x, y);
                        }
                    }
                    UiUpdate::Bubble(text) => ov_poll.show_bubble(&text),
                    UiUpdate::WhisperStatus(msg) => pop_poll.set_answer(&msg),
                    UiUpdate::TaskFinished { .. } => {
                        pop_poll.clear_steps();
                        pop_poll.refresh_recent();
                    }
                    UiUpdate::Error(msg) => pop_poll.show_error(&msg),
                }
            }

            while let Ok(tev) = tray_poll.borrow().try_recv() {
                match tev {
                    TrayEvent::TogglePopover => {
                        if pop_poll.window.is_visible() {
                            pop_poll.window.set_visible(false);
                        } else {
                            pop_poll.window.present();
                        }
                    }
                    TrayEvent::OpenSettings => open_settings_tray(),
                    TrayEvent::OpenHistory => open_history_tray(),
                    TrayEvent::StopAll => {
                        let _ = stop_tx.send(UiCommand::StopAll);
                    }
                    TrayEvent::Quit => quit_tray(),
                }
            }

            if let Some(mgr) = sc_guard_poll.borrow_mut().as_mut() {
                mgr.poll();
                pop_poll.set_shortcut_notice(mgr.notice());
            }
            while let Ok(sev) = sc_poll.borrow().try_recv() {
                match sev {
                    GlobalShortcutEvent::TalkPressed => {
                        let _ = stop_tx.send(UiCommand::StartListening);
                    }
                    GlobalShortcutEvent::TalkReleased => {
                        let _ = stop_tx.send(UiCommand::StopListening);
                    }
                    GlobalShortcutEvent::OpenPopover => {
                        if pop_poll.window.is_visible() {
                            pop_poll.window.set_visible(false);
                        } else {
                            pop_poll.window.present();
                        }
                    }
                    GlobalShortcutEvent::StopAll => {
                        let _ = stop_tx.send(UiCommand::StopAll);
                    }
                }
            }

            glib::ControlFlow::Continue
        });

        // Self-test mode: open Settings, History, Onboarding, tick once, then quit cleanly.
        if self_test {
            open_settings_cb();
            open_history_cb();
            onboarding::open_onboarding_window(app, Rc::clone(&settings), cmd_tx.clone(), || {});
            let app_quit = app.clone();
            let tx_quit = cmd_tx.clone();
            glib::timeout_add_local_once(Duration::from_millis(400), move || {
                let _ = tx_quit.send(UiCommand::Shutdown);
                app_quit.quit();
            });
        }
    });

    // Pass empty argv to GTK so custom CLI flags (--fake, --onboarding, --self-test) don't trip GTK's parser.
    app.run_with_args::<&str>(&[]).into()
}
