//! 360px Command Popover matching macOS `PopoverView.swift`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::Sender;

use freefall_client_core::protocol::Mode;
use gtk4::prelude::*;
use gtk4::{
    Application, Box as GtkBox, Button, DropDown, Entry, EventControllerKey, Label, Orientation, ScrolledWindow,
    Separator, Switch, Window,
};

use crate::display::DisplayServer;
use crate::history::HistoryStore;
use crate::settings::{AppSettings, CaptureMode};
use crate::worker::{ConnectionStatus, UiCommand};

pub struct PopoverWindow {
    pub window: Window,
    status_label: Label,
    brain_banner: GtkBox,
    brain_note_label: Label,
    shortcut_notice: Label,
    sending_label: Label,
    mic_btn: Button,
    live_switch: Switch,
    live_sub: Label,
    mode_dd: DropDown,
    answer_card: GtkBox,
    answer_label: Label,
    steps_card: GtkBox,
    steps_box: GtkBox,
    recent_box: GtkBox,
    listening: Rc<RefCell<bool>>,
}

/// The keys that stop everything: a Wayland client can not see a global Esc.
fn stop_keys(server: DisplayServer) -> &'static str {
    match server {
        DisplayServer::Wayland => "Super+Alt+Esc",
        _ => "Esc twice",
    }
}

impl PopoverWindow {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app: &Application,
        settings: Rc<RefCell<AppSettings>>,
        cmd_tx: Sender<UiCommand>,
        on_open_settings: impl Fn() + 'static + Clone,
        on_open_history: impl Fn() + 'static + Clone,
        on_quit: impl Fn() + 'static + Clone,
    ) -> Self {
        let window = Window::builder()
            .application(app)
            .title("Freefall")
            .default_width(368)
            .default_height(520)
            .resizable(true)
            .build();
        window.add_css_class("freefall-popover");

        let root = GtkBox::new(Orientation::Vertical, 10);
        root.set_margin_top(12);
        root.set_margin_bottom(10);
        root.set_margin_start(14);
        root.set_margin_end(14);

        // Header
        let header = GtkBox::new(Orientation::Horizontal, 8);
        let title = Label::new(Some("Freefall"));
        title.add_css_class("ff-header-title");
        title.set_halign(gtk4::Align::Start);
        title.set_hexpand(true);

        let status_label = Label::new(Some("● Connecting"));
        status_label.add_css_class("ff-status-warn");

        let settings_btn = Button::with_label("⚙");
        settings_btn.set_tooltip_text(Some("Settings"));
        {
            let cb = on_open_settings.clone();
            settings_btn.connect_clicked(move |_| cb());
        }

        header.append(&title);
        header.append(&status_label);
        header.append(&settings_btn);
        root.append(&header);

        // Brain error / status banner
        let brain_banner = GtkBox::new(Orientation::Horizontal, 8);
        brain_banner.add_css_class("ff-warning-card");
        brain_banner.set_visible(false);
        let brain_note_label = Label::new(None);
        brain_note_label.add_css_class("ff-caption");
        brain_note_label.set_halign(gtk4::Align::Start);
        brain_note_label.set_hexpand(true);
        brain_note_label.set_wrap(true);
        let retry_btn = Button::with_label("Retry");
        {
            let tx = cmd_tx.clone();
            retry_btn.connect_clicked(move |_| {
                let _ = tx.send(UiCommand::Connect);
            });
        }
        brain_banner.append(&brain_note_label);
        brain_banner.append(&retry_btn);
        root.append(&brain_banner);

        // Sending disclosure
        let sending_label = Label::new(Some(&disclosure_line(&settings.borrow())));
        sending_label.add_css_class("ff-caption");
        sending_label.set_halign(gtk4::Align::Start);
        sending_label.set_wrap(true);
        root.append(&sending_label);

        // Ask field + Mic button
        let ask_row = GtkBox::new(Orientation::Horizontal, 8);
        let mic_btn = Button::with_label("🎤");
        mic_btn.add_css_class("ff-mic-idle");
        mic_btn.set_tooltip_text(Some("Talk (Push to talk)"));
        let listening = Rc::new(RefCell::new(false));
        {
            let l_ref = Rc::clone(&listening);
            let tx = cmd_tx.clone();
            mic_btn.connect_clicked(move |_| {
                let is_on = *l_ref.borrow();
                if is_on {
                    let _ = tx.send(UiCommand::StopListening);
                } else {
                    let _ = tx.send(UiCommand::StartListening);
                }
            });
        }

        let ask_entry = Entry::builder()
            .placeholder_text("Ask Freefall to do something")
            .hexpand(true)
            .build();
        {
            let tx = cmd_tx.clone();
            ask_entry.connect_activate(move |e| {
                let text = e.text().trim().to_string();
                if !text.is_empty() {
                    let _ = tx.send(UiCommand::Ask(text));
                    e.set_text("");
                }
            });
        }
        ask_row.append(&mic_btn);
        ask_row.append(&ask_entry);
        root.append(&ask_row);

        // Talk hint
        let hint = Label::new(Some(&format!(
            "Hold {} to talk · {} stops everything",
            settings.borrow().shortcut_talk,
            stop_keys(crate::display::detect(&|k| std::env::var(k).ok()))
        )));
        hint.add_css_class("ff-caption");
        hint.set_halign(gtk4::Align::Start);
        root.append(&hint);
        let shortcut_notice = Label::new(None);
        shortcut_notice.add_css_class("ff-status-warn");
        shortcut_notice.set_halign(gtk4::Align::Start);
        shortcut_notice.set_wrap(true);
        shortcut_notice.set_visible(false);
        root.append(&shortcut_notice);

        // Live mode toggle
        let live_row = GtkBox::new(Orientation::Horizontal, 8);
        let live_col = GtkBox::new(Orientation::Vertical, 1);
        live_col.set_hexpand(true);
        let live_title = Label::new(Some("Live"));
        live_title.set_halign(gtk4::Align::Start);
        let live_sub = Label::new(Some("Talk while it watches and acts"));
        live_sub.add_css_class("ff-caption");
        live_sub.set_halign(gtk4::Align::Start);
        live_col.append(&live_title);
        live_col.append(&live_sub);
        let live_switch = Switch::new();
        {
            let tx = cmd_tx.clone();
            live_switch.connect_state_set(move |_, active| {
                let _ = tx.send(UiCommand::SetLive(active));
                gtk4::glib::Propagation::Proceed
            });
        }
        live_row.append(&live_col);
        live_row.append(&live_switch);
        root.append(&live_row);

        // Mode picker
        let mode_row = GtkBox::new(Orientation::Horizontal, 8);
        let mode_lbl = Label::new(Some("Mode"));
        mode_lbl.set_halign(gtk4::Align::Start);
        mode_lbl.set_hexpand(true);
        let mode_dd = DropDown::from_strings(&["Dry-run", "Background", "Guide", "Drive"]);
        mode_dd.set_selected(mode_to_index(settings.borrow().mode));
        {
            let s_ref = Rc::clone(&settings);
            let tx = cmd_tx.clone();
            let note_lbl = brain_note_label.clone();
            let banner = brain_banner.clone();
            mode_dd.connect_selected_notify(move |dd| {
                let target = index_to_mode(dd.selected());
                let mut s = s_ref.borrow_mut();
                if target == Mode::Drive && !s.drive_consent {
                    note_lbl.set_text("Enable 'Allow Drive mode' in Settings > Safety first.");
                    banner.set_visible(true);
                    dd.set_selected(mode_to_index(s.mode));
                    return;
                }
                s.mode = target;
                let consent = s.drive_consent;
                let _ = s.save();
                let _ = tx.send(UiCommand::SetMode {
                    mode: target,
                    drive_consent: consent,
                });
            });
        }
        mode_row.append(&mode_lbl);
        mode_row.append(&mode_dd);
        root.append(&mode_row);

        // Scrollable activity area (answer card, live steps, recent history)
        let activity = GtkBox::new(Orientation::Vertical, 8);

        let answer_card = GtkBox::new(Orientation::Vertical, 4);
        answer_card.add_css_class("ff-card");
        answer_card.set_visible(false);
        let answer_title = Label::new(Some("Answer"));
        answer_title.add_css_class("ff-section-title");
        answer_title.set_halign(gtk4::Align::Start);
        let answer_label = Label::new(None);
        answer_label.set_halign(gtk4::Align::Start);
        answer_label.set_wrap(true);
        answer_label.set_selectable(true);
        answer_card.append(&answer_title);
        answer_card.append(&answer_label);
        activity.append(&answer_card);

        let steps_card = GtkBox::new(Orientation::Vertical, 4);
        steps_card.add_css_class("ff-card");
        steps_card.set_visible(false);
        let steps_title = Label::new(Some("Current steps"));
        steps_title.add_css_class("ff-section-title");
        steps_title.set_halign(gtk4::Align::Start);
        let steps_box = GtkBox::new(Orientation::Vertical, 2);
        steps_card.append(&steps_title);
        steps_card.append(&steps_box);
        activity.append(&steps_card);

        let recent_title = Label::new(Some("Recent"));
        recent_title.add_css_class("ff-section-title");
        recent_title.set_halign(gtk4::Align::Start);
        let recent_box = GtkBox::new(Orientation::Vertical, 4);
        activity.append(&recent_title);
        activity.append(&recent_box);

        let scroll = ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&activity)
            .build();
        root.append(&scroll);

        root.append(&Separator::new(Orientation::Horizontal));

        // Footer
        let footer = GtkBox::new(Orientation::Horizontal, 6);
        let hist_btn = Button::with_label("History");
        {
            let cb = on_open_history.clone();
            hist_btn.connect_clicked(move |_| cb());
        }
        let stop_btn = Button::with_label("Stop");
        stop_btn.add_css_class("ff-danger-btn");
        {
            let tx = cmd_tx.clone();
            stop_btn.connect_clicked(move |_| {
                let _ = tx.send(UiCommand::StopAll);
            });
        }
        let spacer = GtkBox::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        let quit_btn = Button::with_label("Quit");
        {
            let cb = on_quit.clone();
            quit_btn.connect_clicked(move |_| cb());
        }

        footer.append(&hist_btn);
        footer.append(&stop_btn);
        footer.append(&spacer);
        footer.append(&quit_btn);
        root.append(&footer);

        // Esc inside popover stops or clears drawings.
        let esc_tx = cmd_tx.clone();
        let kc = EventControllerKey::new();
        kc.connect_key_pressed(move |_, key, _, _| {
            if key == gtk4::gdk::Key::Escape {
                let _ = esc_tx.send(UiCommand::ClearDrawings);
            }
            gtk4::glib::Propagation::Proceed
        });
        window.add_controller(kc);

        window.set_child(Some(&root));

        let pop = Self {
            window,
            status_label,
            brain_banner,
            brain_note_label,
            shortcut_notice,
            sending_label,
            mic_btn,
            live_switch,
            live_sub,
            mode_dd,
            answer_card,
            answer_label,
            steps_card,
            steps_box,
            recent_box,
            listening,
        };
        pop.refresh_recent();
        pop
    }

    pub fn set_status(&self, status: ConnectionStatus, note: Option<&str>, settings: &AppSettings) {
        self.status_label.remove_css_class("ff-status-ready");
        self.status_label.remove_css_class("ff-status-warn");
        self.status_label.remove_css_class("ff-status-err");
        self.status_label.remove_css_class("ff-status-idle");
        match status {
            ConnectionStatus::Connected => {
                self.status_label.set_text("● Ready");
                self.status_label.add_css_class("ff-status-ready");
                self.brain_banner.set_visible(false);
            }
            ConnectionStatus::Connecting => {
                self.status_label.set_text("● Connecting");
                self.status_label.add_css_class("ff-status-warn");
                if let Some(n) = note {
                    self.brain_note_label.set_text(n);
                    self.brain_banner.set_visible(true);
                }
            }
            ConnectionStatus::Unreachable => {
                self.status_label.set_text("● Not reachable");
                self.status_label.add_css_class("ff-status-err");
                self.brain_note_label
                    .set_text(note.unwrap_or("Brain is not reachable."));
                self.brain_banner.set_visible(true);
            }
            ConnectionStatus::Off => {
                self.status_label.set_text("● Off");
                self.status_label.add_css_class("ff-status-idle");
            }
        }
        self.sending_label.set_text(&disclosure_line(settings));
        self.mode_dd.set_selected(mode_to_index(settings.mode));
    }

    /// Shortcut problems have their own line: connecting clears the banner.
    pub fn set_shortcut_notice(&self, notice: Option<&str>) {
        let text = notice.unwrap_or("");
        if self.shortcut_notice.text() != text {
            self.shortcut_notice.set_text(text);
            self.shortcut_notice.set_visible(!text.is_empty());
        }
    }

    pub fn set_listening(&self, on: bool) {
        *self.listening.borrow_mut() = on;
        if on {
            self.mic_btn.remove_css_class("ff-mic-idle");
            self.mic_btn.add_css_class("ff-mic-active");
        } else {
            self.mic_btn.remove_css_class("ff-mic-active");
            self.mic_btn.add_css_class("ff-mic-idle");
        }
    }

    pub fn set_live(&self, on: bool, detail: Option<&str>) {
        if self.live_switch.is_active() != on {
            self.live_switch.set_active(on);
        }
        self.live_sub.set_text(if on {
            detail.unwrap_or("Listening and watching")
        } else {
            "Talk while it watches and acts"
        });
    }

    pub fn set_answer(&self, text: &str) {
        self.answer_label.set_text(text);
        self.answer_card.set_visible(true);
    }

    pub fn push_step(&self, line: &str) {
        self.steps_card.set_visible(true);
        let l = Label::new(Some(line));
        l.add_css_class("ff-mono");
        l.set_halign(gtk4::Align::Start);
        l.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        self.steps_box.append(&l);
    }

    pub fn clear_steps(&self) {
        while let Some(c) = self.steps_box.first_child() {
            self.steps_box.remove(&c);
        }
        self.steps_card.set_visible(false);
    }

    pub fn show_error(&self, msg: &str) {
        self.brain_note_label.set_text(msg);
        self.brain_banner.set_visible(true);
    }

    pub fn refresh_recent(&self) {
        while let Some(c) = self.recent_box.first_child() {
            self.recent_box.remove(&c);
        }
        let items = HistoryStore::default_store().load();
        if items.is_empty() {
            let l = Label::new(Some("No recent tasks yet."));
            l.add_css_class("ff-caption");
            l.set_halign(gtk4::Align::Start);
            self.recent_box.append(&l);
            return;
        }
        for item in items.iter().take(5) {
            let l = Label::new(Some(&format!("• {} ({})", item.request, item.mode)));
            l.add_css_class("ff-caption");
            l.set_halign(gtk4::Align::Start);
            l.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            self.recent_box.append(&l);
        }
    }
}

fn disclosure_line(s: &AppSettings) -> String {
    let scope = if s.capture_mode == CaptureMode::App && !s.private_app.is_empty() {
        format!("Private ({})", s.private_app)
    } else {
        "Whole screen".to_string()
    };
    format!("Sharing: {scope} → {}", s.provider_string())
}

fn mode_to_index(m: Mode) -> u32 {
    match m {
        Mode::DryRun => 0,
        Mode::Background => 1,
        Mode::Guide => 2,
        Mode::Drive => 3,
    }
}

fn index_to_mode(idx: u32) -> Mode {
    match idx {
        1 => Mode::Background,
        2 => Mode::Guide,
        3 => Mode::Drive,
        _ => Mode::DryRun,
    }
}
