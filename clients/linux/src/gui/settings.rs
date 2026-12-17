//! 7-pane Settings window (700 x 520) matching macOS `SettingsView.swift`:
//! General, Voice, Models, Safety, Shortcuts, Privacy, About.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::Sender;

use freefall_client_core::protocol::Mode;
use gtk4::prelude::*;
use gtk4::{
    Adjustment, Application, Box as GtkBox, Button, DropDown, Entry, Label, Orientation, PasswordEntry, Scale,
    ScrolledWindow, Separator, SpinButton, Stack, StackSidebar, Switch, Window,
};

use crate::audio;
use crate::autostart;
use crate::doctor;
use crate::gui::onboarding;
use crate::keyring;
use crate::chatgpt_plan;
use crate::memory::{AppNotes, MemoryStore};
use crate::own_windows;
use crate::routines::{self, Routine, RoutineStore};
use crate::shortcuts::{self, ShortcutSpec};
use crate::whisper;
use crate::settings::{
    AppSettings, CLOUD_VOICES, CaptureMode, CursorSpeed, KEY_ACCOUNTS, PROVIDERS, PointerTolerance, TtsEngine,
    VOICE_LANGUAGES,
};
use crate::worker::UiCommand;

pub fn open_settings_window(
    app: &Application,
    settings: Rc<RefCell<AppSettings>>,
    cmd_tx: Sender<UiCommand>,
    on_buddy_visibility: impl Fn(bool) + 'static + Clone,
    on_cursor_speed: impl Fn(CursorSpeed) + 'static + Clone,
    on_shortcuts_changed: impl Fn() + 'static + Clone,
) {
    let win = Window::builder()
        .application(app)
        .title("Freefall — Settings")
        .default_width(720)
        .default_height(540)
        .build();

    let hbox = GtkBox::new(Orientation::Horizontal, 0);
    let stack = Stack::new();
    stack.set_hexpand(true);
    stack.set_vexpand(true);

    let sidebar = StackSidebar::new();
    sidebar.set_stack(&stack);
    sidebar.set_width_request(170);

    // 1. General
    let general_pane = build_general_pane(app, Rc::clone(&settings), cmd_tx.clone(), on_buddy_visibility, on_cursor_speed);
    stack.add_titled(&wrap_scroll(&general_pane), Some("general"), "General");

    // 2. Voice
    let voice_pane = build_voice_pane(Rc::clone(&settings), cmd_tx.clone());
    stack.add_titled(&wrap_scroll(&voice_pane), Some("voice"), "Voice");

    // 3. Models
    let models_pane = build_models_pane(Rc::clone(&settings), cmd_tx.clone());
    stack.add_titled(&wrap_scroll(&models_pane), Some("models"), "Models");

    // 4. Safety
    let safety_pane = build_safety_pane(Rc::clone(&settings), cmd_tx.clone());
    stack.add_titled(&wrap_scroll(&safety_pane), Some("safety"), "Safety");

    // 5. Shortcuts
    let shortcuts_pane = build_shortcuts_pane(Rc::clone(&settings), on_shortcuts_changed);
    stack.add_titled(&wrap_scroll(&shortcuts_pane), Some("shortcuts"), "Shortcuts");

    // 6. Privacy
    let privacy_pane = build_privacy_pane(Rc::clone(&settings), cmd_tx.clone());
    stack.add_titled(&wrap_scroll(&privacy_pane), Some("privacy"), "Privacy");

    // 7. Routines
    let routines_pane = build_routines_pane(cmd_tx.clone());
    stack.add_titled(&wrap_scroll(&routines_pane), Some("routines"), "Routines");

    // 8. About
    let about_pane = build_about_pane();
    stack.add_titled(&wrap_scroll(&about_pane), Some("about"), "About");

    hbox.append(&sidebar);
    hbox.append(&Separator::new(Orientation::Vertical));
    hbox.append(&stack);

    win.set_child(Some(&hbox));
    win.present();
}

fn wrap_scroll(child: &GtkBox) -> ScrolledWindow {
    ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .child(child)
        .build()
}

fn pane_box(title: &str) -> GtkBox {
    let b = GtkBox::new(Orientation::Vertical, 12);
    b.set_margin_top(16);
    b.set_margin_bottom(18);
    b.set_margin_start(20);
    b.set_margin_end(20);
    let h = Label::new(Some(title));
    h.add_css_class("ff-header-title");
    h.set_halign(gtk4::Align::Start);
    b.append(&h);
    b
}

fn section_header(text: &str) -> Label {
    let l = Label::new(Some(text));
    l.add_css_class("ff-section-title");
    l.set_halign(gtk4::Align::Start);
    l.set_margin_top(6);
    l
}

fn row_with(label: &str, subtitle: Option<&str>, control: &impl IsA<gtk4::Widget>) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, 12);
    let left = GtkBox::new(Orientation::Vertical, 2);
    left.set_hexpand(true);
    let l = Label::new(Some(label));
    l.set_halign(gtk4::Align::Start);
    left.append(&l);
    if let Some(sub) = subtitle {
        let s = Label::new(Some(sub));
        s.add_css_class("ff-caption");
        s.set_halign(gtk4::Align::Start);
        s.set_wrap(true);
        left.append(&s);
    }
    row.append(&left);
    row.append(control);
    row
}

fn build_general_pane(
    app: &Application,
    settings: Rc<RefCell<AppSettings>>,
    cmd_tx: Sender<UiCommand>,
    on_buddy_visibility: impl Fn(bool) + 'static + Clone,
    on_cursor_speed: impl Fn(CursorSpeed) + 'static + Clone,
) -> GtkBox {
    let b = pane_box("General");
    b.append(&section_header("Behaviour"));

    let modes = ["dry-run", "background", "guide", "drive"];
    let mode_dd = DropDown::from_strings(&modes);
    let cur_mode_idx = match settings.borrow().mode {
        Mode::DryRun => 0,
        Mode::Background => 1,
        Mode::Guide => 2,
        Mode::Drive => 3,
    };
    mode_dd.set_selected(cur_mode_idx);
    {
        let s_ref = Rc::clone(&settings);
        let tx = cmd_tx.clone();
        mode_dd.connect_selected_notify(move |dd| {
            let m = match dd.selected() {
                1 => Mode::Background,
                2 => Mode::Guide,
                3 => Mode::Drive,
                _ => Mode::DryRun,
            };
            let mut s = s_ref.borrow_mut();
            if m == Mode::Drive && !s.drive_consent {
                let prev_idx = match s.mode {
                    Mode::DryRun => 0,
                    Mode::Background => 1,
                    Mode::Guide => 2,
                    Mode::Drive => 3,
                };
                drop(s);
                dd.set_selected(prev_idx);
                return;
            }
            s.mode = m;
            let consent = s.drive_consent;
            let _ = s.save();
            let _ = tx.send(UiCommand::SetMode {
                mode: m,
                drive_consent: consent,
            });
        });
    }
    b.append(&row_with("Input mode", Some("Drive requires enabling Allow Drive mode in Safety."), &mode_dd));

    let speed_adj = Adjustment::new(settings.borrow().speed, 0.0, 1.0, 0.5, 0.5, 0.0);
    let speed_scale = Scale::new(Orientation::Horizontal, Some(&speed_adj));
    speed_scale.set_width_request(150);
    speed_scale.set_draw_value(false);
    {
        let s_ref = Rc::clone(&settings);
        speed_scale.connect_value_changed(move |sc| {
            let mut s = s_ref.borrow_mut();
            s.speed = sc.value();
            let _ = s.save();
        });
    }
    b.append(&row_with(
        "Speed (Careful ↔ Fast)",
        Some("Careful waits for the screen to settle after every step."),
        &speed_scale,
    ));

    let show_buddy_sw = Switch::builder().active(settings.borrow().show_buddy).build();
    {
        let s_ref = Rc::clone(&settings);
        let cb = on_buddy_visibility.clone();
        show_buddy_sw.connect_state_set(move |_, active| {
            let mut s = s_ref.borrow_mut();
            s.show_buddy = active;
            let _ = s.save();
            cb(active);
            gtk4::glib::Propagation::Proceed
        });
    }
    b.append(&row_with("Show the buddy", None, &show_buddy_sw));

    let follow_sw = Switch::builder().active(settings.borrow().follow_cursor).build();
    {
        let s_ref = Rc::clone(&settings);
        follow_sw.connect_state_set(move |_, active| {
            let mut s = s_ref.borrow_mut();
            s.follow_cursor = active;
            let _ = s.save();
            gtk4::glib::Propagation::Proceed
        });
    }
    b.append(&row_with("Follow my cursor when idle", None, &follow_sw));

    b.append(&Separator::new(Orientation::Horizontal));
    b.append(&section_header("Drawing on screen"));

    let draw_sw = Switch::builder().active(settings.borrow().drawing_on).build();
    {
        let s_ref = Rc::clone(&settings);
        let tx = cmd_tx.clone();
        draw_sw.connect_state_set(move |_, active| {
            let mut s = s_ref.borrow_mut();
            s.drawing_on = active;
            let _ = s.save();
            let _ = tx.send(UiCommand::UpdateSettings(s.clone()));
            gtk4::glib::Propagation::Proceed
        });
    }
    b.append(&row_with(
        "Let Freefall draw on my screen",
        Some("Boxes, arrows, numbered steps, notes and written answers. Esc clears them."),
        &draw_sw,
    ));

    let draw_vis_sw = Switch::builder().active(settings.borrow().drawings_visible).build();
    {
        let s_ref = Rc::clone(&settings);
        let tx = cmd_tx.clone();
        draw_vis_sw.connect_state_set(move |_, active| {
            let mut s = s_ref.borrow_mut();
            s.drawings_visible = active;
            let _ = s.save();
            let _ = tx.send(UiCommand::UpdateSettings(s.clone()));
            gtk4::glib::Propagation::Proceed
        });
    }
    b.append(&row_with(
        "Let the model see its drawings",
        Some("Private mode never includes drawings in screenshots."),
        &draw_vis_sw,
    ));

    let cspeed_dd = DropDown::from_strings(&["Slow", "Normal", "Fast"]);
    cspeed_dd.set_selected(match settings.borrow().cursor_speed {
        CursorSpeed::Slow => 0,
        CursorSpeed::Normal => 1,
        CursorSpeed::Fast => 2,
    });
    {
        let s_ref = Rc::clone(&settings);
        let cb = on_cursor_speed.clone();
        cspeed_dd.connect_selected_notify(move |dd| {
            let speed = match dd.selected() {
                0 => CursorSpeed::Slow,
                2 => CursorSpeed::Fast,
                _ => CursorSpeed::Normal,
            };
            let mut s = s_ref.borrow_mut();
            s.cursor_speed = speed;
            let _ = s.save();
            drop(s);
            cb(speed);
        });
    }
    b.append(&row_with("Pointer speed", None, &cspeed_dd));

    b.append(&Separator::new(Orientation::Horizontal));
    b.append(&section_header("Startup"));

    let autostart_sw = Switch::builder().active(autostart::is_autostart_enabled()).build();
    {
        let s_ref = Rc::clone(&settings);
        autostart_sw.connect_state_set(move |_, active| {
            if autostart::set_autostart(active).is_ok() {
                let mut s = s_ref.borrow_mut();
                s.launch_at_login = active;
                let _ = s.save();
            }
            gtk4::glib::Propagation::Proceed
        });
    }
    b.append(&row_with(
        "Open Freefall at login",
        Some("Creates ~/.config/autostart/freefall.desktop"),
        &autostart_sw,
    ));

    let update_sw = Switch::builder().active(settings.borrow().update_daily).build();
    {
        let s_ref = Rc::clone(&settings);
        update_sw.connect_state_set(move |_, active| {
            let mut s = s_ref.borrow_mut();
            s.update_daily = active;
            let _ = s.save();
            gtk4::glib::Propagation::Proceed
        });
    }
    b.append(&row_with(
        "Check for updates once a day",
        Some("Checks GitHub Releases and notifies you; never downloads automatically."),
        &update_sw,
    ));

    b.append(&Separator::new(Orientation::Horizontal));
    let onboard_btn = Button::with_label("Run onboarding again");
    {
        let app_c = app.clone();
        let s_ref = Rc::clone(&settings);
        let tx = cmd_tx.clone();
        onboard_btn.connect_clicked(move |_| {
            onboarding::open_onboarding_window(&app_c, Rc::clone(&s_ref), tx.clone(), || {});
        });
    }
    b.append(&row_with("Onboarding", Some("Re-open the 6-step setup wizard."), &onboard_btn));
    b
}

fn build_voice_pane(settings: Rc<RefCell<AppSettings>>, cmd_tx: Sender<UiCommand>) -> GtkBox {
    let b = pane_box("Voice");
    b.append(&section_header("Microphone"));

    let devices = audio::list_input_devices();
    let mut mic_labels = vec!["System default".to_string()];
    let mut mic_ids = vec![String::new()];
    for d in devices {
        mic_labels.push(d.name);
        mic_ids.push(d.id);
    }
    let mic_strs: Vec<&str> = mic_labels.iter().map(String::as_str).collect();
    let mic_dd = DropDown::from_strings(&mic_strs);
    if let Some(cur) = settings.borrow().microphone_id.as_deref() {
        if let Some(idx) = mic_ids.iter().position(|id| id == cur) {
            mic_dd.set_selected(idx as u32);
        }
    }
    {
        let s_ref = Rc::clone(&settings);
        let tx = cmd_tx.clone();
        mic_dd.connect_selected_notify(move |dd| {
            let idx = dd.selected() as usize;
            let mut s = s_ref.borrow_mut();
            s.microphone_id = mic_ids.get(idx).filter(|id| !id.is_empty()).cloned();
            let _ = s.save();
            let _ = tx.send(UiCommand::UpdateSettings(s.clone()));
        });
    }
    b.append(&row_with("Microphone", Some("Format: 24 kHz mono PCM16, 40 ms chunks"), &mic_dd));

    b.append(&Separator::new(Orientation::Horizontal));
    b.append(&section_header("Speech to text"));

    let local_sw = Switch::builder().active(settings.borrow().voice_local).build();
    let local_url_entry = Entry::builder().text(&settings.borrow().voice_local_url).build();
    local_url_entry.set_width_request(240);
    {
        let s_ref = Rc::clone(&settings);
        let tx = cmd_tx.clone();
        local_sw.connect_state_set(move |_, active| {
            let mut s = s_ref.borrow_mut();
            s.voice_local = active;
            let _ = s.save();
            let _ = tx.send(UiCommand::UpdateSettings(s.clone()));
            gtk4::glib::Propagation::Proceed
        });
    }
    {
        let s_ref = Rc::clone(&settings);
        local_url_entry.connect_changed(move |e| {
            let mut s = s_ref.borrow_mut();
            s.voice_local_url = e.text().to_string();
            let _ = s.save();
        });
    }
    b.append(&row_with(
        "Voice stays on this machine",
        Some("Use a local Whisper server instead of cloud STT. Live mode stays off while enabled."),
        &local_sw,
    ));
    b.append(&row_with("Local Whisper URL", None, &local_url_entry));

    let whisper_bin = whisper::find_whisper_binary();
    let whisper_models = whisper::list_local_models();
    let whisper_healthy = whisper::is_server_healthy(&settings.borrow().voice_local_url);
    let whisper_info = format!(
        "Server: {} · Binary: {} · Local models: {}",
        if whisper_healthy { "running" } else { "stopped" },
        whisper_bin.as_deref().unwrap_or("not found"),
        whisper_models.len()
    );
    let whisper_btns = GtkBox::new(Orientation::Horizontal, 6);
    let start_w = Button::with_label("Start Whisper");
    let stop_w = Button::with_label("Stop");
    {
        let tx = cmd_tx.clone();
        start_w.connect_clicked(move |_| {
            let _ = tx.send(UiCommand::StartLocalWhisper);
        });
    }
    {
        let tx = cmd_tx.clone();
        stop_w.connect_clicked(move |_| {
            let _ = tx.send(UiCommand::StopLocalWhisper);
        });
    }
    whisper_btns.append(&start_w);
    whisper_btns.append(&stop_w);
    b.append(&row_with("Local Whisper server", Some(&whisper_info), &whisper_btns));

    let lang_names: Vec<&str> = VOICE_LANGUAGES.iter().map(|(_, n)| *n).collect();
    let lang_dd = DropDown::from_strings(&lang_names);
    if let Some(idx) = VOICE_LANGUAGES
        .iter()
        .position(|(code, _)| *code == settings.borrow().voice_language)
    {
        lang_dd.set_selected(idx as u32);
    }
    {
        let s_ref = Rc::clone(&settings);
        let tx = cmd_tx.clone();
        lang_dd.connect_selected_notify(move |dd| {
            if let Some((code, _)) = VOICE_LANGUAGES.get(dd.selected() as usize) {
                let mut s = s_ref.borrow_mut();
                s.voice_language = (*code).to_string();
                let _ = s.save();
                let _ = tx.send(UiCommand::UpdateSettings(s.clone()));
            }
        });
    }
    b.append(&row_with("Language", None, &lang_dd));

    b.append(&Separator::new(Orientation::Horizontal));
    b.append(&section_header("Spoken replies (TTS)"));

    let tts_sw = Switch::builder().active(settings.borrow().tts_enabled).build();
    {
        let s_ref = Rc::clone(&settings);
        let tx = cmd_tx.clone();
        tts_sw.connect_state_set(move |_, active| {
            let mut s = s_ref.borrow_mut();
            s.tts_enabled = active;
            let _ = s.save();
            let _ = tx.send(UiCommand::UpdateSettings(s.clone()));
            gtk4::glib::Propagation::Proceed
        });
    }
    b.append(&row_with(
        "Speak replies",
        Some("Off by default. Esc or Push-to-Talk stops speech immediately."),
        &tts_sw,
    ));

    let engine_dd = DropDown::from_strings(&["On this machine (spd-say / espeak-ng)", "OpenAI (cloud)"]);
    engine_dd.set_selected(match settings.borrow().tts_engine {
        TtsEngine::System => 0,
        TtsEngine::OpenAI => 1,
    });
    {
        let s_ref = Rc::clone(&settings);
        let tx = cmd_tx.clone();
        engine_dd.connect_selected_notify(move |dd| {
            let mut s = s_ref.borrow_mut();
            s.tts_engine = if dd.selected() == 1 {
                TtsEngine::OpenAI
            } else {
                TtsEngine::System
            };
            let _ = s.save();
            let _ = tx.send(UiCommand::UpdateSettings(s.clone()));
        });
    }
    b.append(&row_with("Voice engine", None, &engine_dd));

    let mut voices = vec!["Default"];
    voices.extend_from_slice(CLOUD_VOICES);
    let voice_dd = DropDown::from_strings(&voices);
    {
        let s_ref = Rc::clone(&settings);
        let tx = cmd_tx.clone();
        voice_dd.connect_selected_notify(move |dd| {
            let idx = dd.selected() as usize;
            let mut s = s_ref.borrow_mut();
            s.tts_voice = if idx == 0 {
                String::new()
            } else {
                CLOUD_VOICES.get(idx - 1).copied().unwrap_or("").to_string()
            };
            let _ = s.save();
            let _ = tx.send(UiCommand::UpdateSettings(s.clone()));
        });
    }
    b.append(&row_with("Voice", None, &voice_dd));

    let rate_adj = Adjustment::new(settings.borrow().tts_rate, 0.0, 1.0, 0.05, 0.1, 0.0);
    let rate_scale = Scale::new(Orientation::Horizontal, Some(&rate_adj));
    rate_scale.set_width_request(150);
    rate_scale.set_draw_value(false);
    {
        let s_ref = Rc::clone(&settings);
        let tx = cmd_tx.clone();
        rate_scale.connect_value_changed(move |sc| {
            let mut s = s_ref.borrow_mut();
            s.tts_rate = sc.value();
            let _ = s.save();
            let _ = tx.send(UiCommand::UpdateSettings(s.clone()));
        });
    }
    b.append(&row_with("Rate (Slow ↔ Fast)", None, &rate_scale));

    let test_btn = Button::with_label("Play a test reply");
    {
        let tx = cmd_tx.clone();
        test_btn.connect_clicked(move |_| {
            let _ = tx.send(UiCommand::PlayTestSpeech);
        });
    }
    b.append(&row_with("Test", None, &test_btn));
    b
}

fn build_models_pane(settings: Rc<RefCell<AppSettings>>, cmd_tx: Sender<UiCommand>) -> GtkBox {
    let b = pane_box("Models & Brain");
    b.append(&section_header("Brain"));

    let url_entry = Entry::builder().text(&settings.borrow().brain_url).build();
    url_entry.set_width_request(240);
    {
        let s_ref = Rc::clone(&settings);
        url_entry.connect_changed(move |e| {
            let mut s = s_ref.borrow_mut();
            s.brain_url = e.text().to_string();
            let _ = s.save();
        });
    }
    b.append(&row_with("Brain URL", None, &url_entry));

    let auto_sw = Switch::builder().active(settings.borrow().auto_start_brain).build();
    {
        let s_ref = Rc::clone(&settings);
        auto_sw.connect_state_set(move |_, active| {
            let mut s = s_ref.borrow_mut();
            s.auto_start_brain = active;
            let _ = s.save();
            gtk4::glib::Propagation::Proceed
        });
    }
    b.append(&row_with(
        "Start the brain automatically",
        Some("Starts local Python brain with your selected model and keyring API keys."),
        &auto_sw,
    ));

    let prov_names: Vec<&str> = PROVIDERS.iter().map(|p| p.name).collect();
    let prov_dd = DropDown::from_strings(&prov_names);
    let cur_idx = PROVIDERS
        .iter()
        .position(|p| p.name == settings.borrow().provider)
        .unwrap_or(PROVIDERS.len() - 1);
    prov_dd.set_selected(cur_idx as u32);

    let model_entry = Entry::builder().text(&settings.borrow().model).build();
    model_entry.set_width_request(200);

    let apply_btn = Button::with_label("Apply & Restart Brain");
    apply_btn.add_css_class("ff-accent-btn");
    {
        let m_e = model_entry.clone();
        prov_dd.connect_selected_notify(move |dd| {
            if let Some(spec) = PROVIDERS.get(dd.selected() as usize) {
                m_e.set_text(spec.default_model);
                m_e.set_placeholder_text(spec.default_model.is_empty().then_some("Default model"));
            }
        });
    }
    {
        let s_ref = Rc::clone(&settings);
        let p_dd = prov_dd.clone();
        let m_e = model_entry.clone();
        let tx = cmd_tx.clone();
        apply_btn.connect_clicked(move |_| {
            let mut s = s_ref.borrow_mut();
            if let Some(spec) = PROVIDERS.get(p_dd.selected() as usize) {
                s.provider = spec.name.to_string();
            }
            s.model = m_e.text().trim().to_string();
            let _ = s.save();
            let snap = s.clone();
            drop(s);
            let _ = tx.send(UiCommand::UpdateSettings(snap));
            let _ = tx.send(UiCommand::RestartBrainAndConnect);
        });
    }
    b.append(&row_with("Provider", None, &prov_dd));
    b.append(&row_with("Model", None, &model_entry));
    b.append(&apply_btn);

    let chatgpt_lbl = Label::new(Some("Checking..."));
    chatgpt_lbl.add_css_class("ff-caption");
    {
        let (tx_cg, rx_cg) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx_cg.send(chatgpt_plan::detect_sign_in());
        });
        let lbl_c = chatgpt_lbl.clone();
        gtk4::glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
            match rx_cg.try_recv() {
                Ok(status) => {
                    lbl_c.set_text(status.summary());
                    if status.usable() {
                        lbl_c.remove_css_class("ff-caption");
                        lbl_c.add_css_class("ff-status-ready");
                    }
                    gtk4::glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => gtk4::glib::ControlFlow::Continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => gtk4::glib::ControlFlow::Break,
            }
        });
    }
    b.append(&row_with(
        chatgpt_plan::PROVIDER_NAME,
        Some(chatgpt_plan::EXPLAINER),
        &chatgpt_lbl,
    ));

    b.append(&Separator::new(Orientation::Horizontal));
    b.append(&section_header("API keys (System Keyring)"));

    let key_dd = DropDown::from_strings(KEY_ACCOUNTS);
    let key_entry = PasswordEntry::builder()
        .placeholder_text("Paste API key")
        .show_peek_icon(true)
        .build();
    key_entry.set_width_request(220);
    let key_status = Label::new(None);
    key_status.add_css_class("ff-caption");
    key_status.set_halign(gtk4::Align::Start);

    let update_key_status = {
        let st = key_status.clone();
        move |idx: u32| {
            if let Some(&acct) = KEY_ACCOUNTS.get(idx as usize) {
                if keyring::has_key(acct) {
                    st.set_text(&format!("{acct}: Saved in system keyring."));
                } else {
                    st.set_text(&format!("{acct}: Not saved yet."));
                }
            }
        }
    };
    update_key_status(0);
    {
        let upd = update_key_status.clone();
        key_dd.connect_selected_notify(move |dd| upd(dd.selected()));
    }

    let save_btn = Button::with_label("Save to Keyring");
    {
        let k_dd = key_dd.clone();
        let k_e = key_entry.clone();
        let st = key_status.clone();
        let tx = cmd_tx.clone();
        save_btn.connect_clicked(move |_| {
            let Some(&acct) = KEY_ACCOUNTS.get(k_dd.selected() as usize) else { return };
            match keyring::save_key(acct, &k_e.text()) {
                Ok(()) => {
                    k_e.set_text("");
                    st.set_text(&format!("{acct}: Saved in system keyring. Restarting brain..."));
                    let _ = tx.send(UiCommand::RestartBrainAndConnect);
                }
                Err(e) => st.set_text(&e),
            }
        });
    }

    b.append(&row_with("Key", None, &key_dd));
    b.append(&row_with("Secret", None, &key_entry));
    b.append(&save_btn);
    b.append(&key_status);
    b
}

fn build_safety_pane(settings: Rc<RefCell<AppSettings>>, cmd_tx: Sender<UiCommand>) -> GtkBox {
    let b = pane_box("Safety");

    let confirm_sw = Switch::builder().active(settings.borrow().confirm_risky).build();
    {
        let s_ref = Rc::clone(&settings);
        let tx = cmd_tx.clone();
        confirm_sw.connect_state_set(move |_, active| {
            let mut s = s_ref.borrow_mut();
            s.confirm_risky = active;
            let _ = s.save();
            let _ = tx.send(UiCommand::UpdateSettings(s.clone()));
            gtk4::glib::Propagation::Proceed
        });
    }
    b.append(&row_with(
        "Ask before sending, deleting, paying or entering a password",
        Some("Off: Freefall runs without confirmation pills."),
        &confirm_sw,
    ));

    let cd_spin = SpinButton::with_range(1.0, 10.0, 1.0);
    cd_spin.set_value(settings.borrow().countdown_secs as f64);
    {
        let s_ref = Rc::clone(&settings);
        cd_spin.connect_value_changed(move |sp| {
            let mut s = s_ref.borrow_mut();
            s.countdown_secs = sp.value() as u32;
            let _ = s.save();
        });
    }
    b.append(&row_with(
        "Countdown (seconds)",
        Some("If you don't click Now before the countdown ends, Freefall denies the action."),
        &cd_spin,
    ));

    let drive_sw = Switch::builder().active(settings.borrow().drive_consent).build();
    {
        let s_ref = Rc::clone(&settings);
        let tx = cmd_tx.clone();
        drive_sw.connect_state_set(move |_, active| {
            let mut s = s_ref.borrow_mut();
            s.drive_consent = active;
            if !active && s.mode == Mode::Drive {
                s.mode = Mode::DryRun;
            }
            let mode = s.mode;
            let _ = s.save();
            let _ = tx.send(UiCommand::SetMode {
                mode,
                drive_consent: active,
            });
            gtk4::glib::Propagation::Proceed
        });
    }
    b.append(&row_with(
        "Allow Drive mode",
        Some("Drive uses your real mouse and keyboard (XTest on X11, RemoteDesktop portal on Wayland). Esc twice stops."),
        &drive_sw,
    ));

    let stop_lbl = Label::new(Some("Esc twice, always on"));
    stop_lbl.add_css_class("ff-caption");
    b.append(&row_with("Emergency stop", None, &stop_lbl));

    let tol_dd = DropDown::from_strings(&["Tight", "Normal", "Generous"]);
    tol_dd.set_selected(match settings.borrow().pointer_tolerance {
        PointerTolerance::Tight => 0,
        PointerTolerance::Normal => 1,
        PointerTolerance::Generous => 2,
    });
    {
        let s_ref = Rc::clone(&settings);
        tol_dd.connect_selected_notify(move |dd| {
            let mut s = s_ref.borrow_mut();
            s.pointer_tolerance = match dd.selected() {
                0 => PointerTolerance::Tight,
                2 => PointerTolerance::Generous,
                _ => PointerTolerance::Normal,
            };
            let _ = s.save();
        });
    }
    b.append(&row_with(
        "Pointer tolerance",
        Some(settings.borrow().pointer_tolerance.note()),
        &tol_dd,
    ));
    b
}

fn build_shortcuts_pane(settings: Rc<RefCell<AppSettings>>, on_shortcuts_changed: impl Fn() + 'static + Clone) -> GtkBox {
    let b = pane_box("Shortcuts");

    let talk_entry = Entry::builder().text(&settings.borrow().shortcut_talk).build();
    let open_entry = Entry::builder().text(&settings.borrow().shortcut_open).build();
    let stop_entry = Entry::builder().text(&settings.borrow().shortcut_stop).build();
    let apply_if_valid = {
        let s_ref = Rc::clone(&settings);
        let te = talk_entry.clone();
        let oe = open_entry.clone();
        let se = stop_entry.clone();
        let reload = on_shortcuts_changed.clone();
        move || {
            let Ok(talk) = ShortcutSpec::parse(&te.text()) else {
                return;
            };
            let open = if oe.text().trim().is_empty() {
                None
            } else {
                match ShortcutSpec::parse(&oe.text()) {
                    Ok(v) => Some(v),
                    Err(_) => return,
                }
            };
            let stop = if se.text().trim().is_empty() {
                None
            } else {
                match ShortcutSpec::parse(&se.text()) {
                    Ok(v) => Some(v),
                    Err(_) => return,
                }
            };
            let mut others_talk = Vec::new();
            if let Some(o) = open.clone() { others_talk.push(o); }
            if let Some(st) = stop.clone() { others_talk.push(st); }
            if !shortcuts::is_allowed(&talk, &others_talk) {
                return;
            }
            if let Some(ref o) = open {
                let mut others = vec![talk.clone()];
                if let Some(st) = stop.clone() { others.push(st); }
                if !shortcuts::is_allowed(o, &others) {
                    return;
                }
            }
            if let Some(ref st) = stop {
                let mut others = vec![talk.clone()];
                if let Some(o) = open.clone() { others.push(o); }
                if !shortcuts::is_allowed(st, &others) {
                    return;
                }
            }
            let mut s = s_ref.borrow_mut();
            s.shortcut_talk = talk.format();
            s.shortcut_open = open.map(|o| o.format()).unwrap_or_default();
            s.shortcut_stop = stop.map(|st| st.format()).unwrap_or_default();
            let _ = s.save();
            drop(s);
            reload();
        }
    };
    {
        let a = apply_if_valid.clone();
        talk_entry.connect_changed(move |_| a());
    }
    {
        let a = apply_if_valid.clone();
        open_entry.connect_changed(move |_| a());
    }
    {
        let a = apply_if_valid.clone();
        stop_entry.connect_changed(move |_| a());
    }

    b.append(&row_with("Push to talk (hold)", None, &talk_entry));
    b.append(&row_with("Open command box", None, &open_entry));
    let esc_lbl = Label::new(Some("Esc Esc (Wayland: Super+Alt+Esc)"));
    esc_lbl.add_css_class("ff-mono");
    b.append(&row_with("Stop everything", Some("Always on, cannot be disabled."), &esc_lbl));
    b.append(&row_with("Also stop with", None, &stop_entry));

    let conflict_lbl = Label::new(None);
    conflict_lbl.add_css_class("ff-caption");
    conflict_lbl.set_halign(gtk4::Align::Start);
    conflict_lbl.set_wrap(true);
    let update_conflict = {
        let lbl = conflict_lbl.clone();
        let te = talk_entry.clone();
        let oe = open_entry.clone();
        let se = stop_entry.clone();
        move || {
            let mut msgs = Vec::new();
            let parsed_open = ShortcutSpec::parse(&oe.text()).ok();
            let parsed_stop = ShortcutSpec::parse(&se.text()).ok();
            if let Ok(talk) = ShortcutSpec::parse(&te.text()) {
                let mut others = Vec::new();
                if let Some(o) = parsed_open.clone() {
                    others.push(o);
                }
                if let Some(s) = parsed_stop.clone() {
                    others.push(s);
                }
                if let Some(c) = shortcuts::validate_shortcut(&talk, &others) {
                    msgs.push(format!("Talk: {}", c.message));
                }
            } else if !te.text().trim().is_empty() {
                msgs.push("Talk: invalid shortcut format (e.g. Alt+Super+Space)".into());
            }
            lbl.set_text(&msgs.join(" | "));
        }
    };
    update_conflict();
    {
        let u = update_conflict.clone();
        talk_entry.connect_changed(move |_| u());
    }
    {
        let u = update_conflict.clone();
        open_entry.connect_changed(move |_| u());
    }
    {
        let u = update_conflict.clone();
        stop_entry.connect_changed(move |_| u());
    }
    b.append(&conflict_lbl);

    let restore_btn = Button::with_label(&format!("Restore {}", shortcuts::DEFAULT_TALK));
    {
        let te = talk_entry.clone();
        restore_btn.connect_clicked(move |_| te.set_text(shortcuts::DEFAULT_TALK));
    }
    b.append(&restore_btn);
    b
}

fn build_privacy_pane(settings: Rc<RefCell<AppSettings>>, cmd_tx: Sender<UiCommand>) -> GtkBox {
    let b = pane_box("Privacy");
    b.append(&section_header("What leaves your machine"));

    let share_dd = DropDown::from_strings(&["Whole screen", "Private mode: one app"]);
    share_dd.set_selected(match settings.borrow().capture_mode {
        CaptureMode::Screen => 0,
        CaptureMode::App => 1,
    });
    {
        let s_ref = Rc::clone(&settings);
        let tx = cmd_tx.clone();
        share_dd.connect_selected_notify(move |dd| {
            let mut s = s_ref.borrow_mut();
            s.capture_mode = if dd.selected() == 1 {
                CaptureMode::App
            } else {
                CaptureMode::Screen
            };
            let _ = s.save();
            let _ = tx.send(UiCommand::UpdateSettings(s.clone()));
        });
    }
    b.append(&row_with("Share", None, &share_dd));

    let mut apps = vec!["Pick an app".to_string()];
    let saved_app = settings.borrow().private_app.clone();
    if !saved_app.is_empty() {
        apps.push(saved_app.clone());
    }
    for a in doctor::running_apps() {
        if !apps.contains(&a) {
            apps.push(a);
        }
    }
    let app_refs: Vec<&str> = apps.iter().map(String::as_str).collect();
    let app_dd = DropDown::from_strings(&app_refs);
    if !saved_app.is_empty() {
        app_dd.set_selected(1);
    }
    {
        let s_ref = Rc::clone(&settings);
        let apps_c = apps.clone();
        let tx = cmd_tx.clone();
        app_dd.connect_selected_notify(move |dd| {
            let idx = dd.selected() as usize;
            let mut s = s_ref.borrow_mut();
            s.private_app = if idx == 0 {
                String::new()
            } else {
                apps_c.get(idx).cloned().unwrap_or_default()
            };
            let _ = s.save();
            let _ = tx.send(UiCommand::UpdateSettings(s.clone()));
        });
    }
    b.append(&row_with(
        "App to share (Private mode)",
        Some("Only that app's windows are sent; everything else is blacked out."),
        &app_dd,
    ));

    let see_sw = Switch::builder()
        .active(settings.borrow().let_model_see_freefall)
        .build();
    {
        let s_ref = Rc::clone(&settings);
        see_sw.connect_state_set(move |_, active| {
            let mut s = s_ref.borrow_mut();
            s.let_model_see_freefall = active;
            own_windows::set_let_model_see_freefall(active);
            let _ = s.save();
            gtk4::glib::Propagation::Proceed
        });
    }
    b.append(&row_with(
        "Let the model see Freefall",
        Some("Off: buddy, confirmation pills, and popover stay out of capture."),
        &see_sw,
    ));

    b.append(&Separator::new(Orientation::Horizontal));
    b.append(&section_header("Memory (~/.freefall/memory.json)"));

    let mem_sw = Switch::builder().active(settings.borrow().memory_enabled).build();
    {
        let s_ref = Rc::clone(&settings);
        let tx = cmd_tx.clone();
        mem_sw.connect_state_set(move |_, active| {
            let mut s = s_ref.borrow_mut();
            s.memory_enabled = active;
            let _ = s.save();
            let _ = tx.send(UiCommand::UpdateSettings(s.clone()));
            gtk4::glib::Propagation::Proceed
        });
    }
    b.append(&row_with(
        "Remember my recent tasks and preferences",
        Some("Stored locally with mode 0600."),
        &mem_sw,
    ));

    let mem_summary = Label::new(None);
    mem_summary.add_css_class("ff-caption");
    mem_summary.set_halign(gtk4::Align::Start);
    mem_summary.set_wrap(true);
    let current_mem = MemoryStore::default_store().load();
    mem_summary.set_text(&if current_mem.is_empty() {
        "Nothing remembered yet.".to_string()
    } else {
        current_mem.summary()
    });
    b.append(&mem_summary);

    let clear_mem_btn = Button::with_label("Clear memory");
    {
        let ms = mem_summary.clone();
        let tx = cmd_tx.clone();
        clear_mem_btn.connect_clicked(move |_| {
            let _ = MemoryStore::default_store().clear();
            ms.set_text("Nothing remembered yet.");
            let _ = tx.send(UiCommand::SyncMemory);
        });
    }
    b.append(&clear_mem_btn);

    b.append(&Separator::new(Orientation::Horizontal));
    b.append(&section_header("Notes for one app"));

    let notes_box = GtkBox::new(Orientation::Vertical, 4);
    refresh_notes_box(&notes_box);
    b.append(&notes_box);

    let note_app_entry = Entry::builder().placeholder_text("App name (e.g. thunderbird)").build();
    let note_text_entry = Entry::builder()
        .placeholder_text("One line instruction, up to 200 chars")
        .build();
    let add_note_btn = Button::with_label("Add note");
    {
        let nb = notes_box.clone();
        let na = note_app_entry.clone();
        let nt = note_text_entry.clone();
        add_note_btn.connect_clicked(move |_| {
            let mut notes = AppNotes::load();
            if notes.add(&na.text(), &nt.text()).is_ok() {
                let _ = notes.save();
                let _ = routines::sync_app_notes_to_brain_config(&notes.apps);
                nt.set_text("");
                refresh_notes_box(&nb);
            }
        });
    }
    b.append(&note_app_entry);
    b.append(&note_text_entry);
    b.append(&add_note_btn);

    b.append(&Separator::new(Orientation::Horizontal));
    b.append(&section_header("Linux Environment & Permissions"));
    let env = doctor::probe_environment();
    for check in env.checks {
        let badge = Label::new(Some(if check.ok { "OK" } else { "Check" }));
        badge.add_css_class(if check.ok { "ff-status-ready" } else { "ff-status-warn" });
        b.append(&row_with(check.name, Some(&check.detail), &badge));
    }
    b
}

fn refresh_notes_box(container: &GtkBox) {
    while let Some(c) = container.first_child() {
        container.remove(&c);
    }
    let notes = AppNotes::load();
    if notes.apps.is_empty() {
        let l = Label::new(Some("No per-app notes yet."));
        l.add_css_class("ff-caption");
        l.set_halign(gtk4::Align::Start);
        container.append(&l);
        return;
    }
    for (app_name, lines) in notes.apps {
        let row = GtkBox::new(Orientation::Horizontal, 8);
        let lbl = Label::new(Some(&format!("{app_name}: {}", lines.join(" | "))));
        lbl.add_css_class("ff-caption");
        lbl.set_halign(gtk4::Align::Start);
        lbl.set_hexpand(true);
        lbl.set_wrap(true);
        let rm = Button::with_label("Remove");
        let nb = container.clone();
        rm.connect_clicked(move |_| {
            let mut n = AppNotes::load();
            n.remove_app(&app_name);
            let _ = n.save();
            let _ = routines::sync_app_notes_to_brain_config(&n.apps);
            refresh_notes_box(&nb);
        });
        row.append(&lbl);
        row.append(&rm);
        container.append(&row);
    }
}

fn build_about_pane() -> GtkBox {
    let b = pane_box("About Freefall");
    let v = Label::new(Some(&format!(
        "Freefall for Linux v{}\nOpen-source, model-agnostic voice + screen agent (MIT license).\n\nFork: https://github.com/tontoko/freefall",
        env!("CARGO_PKG_VERSION")
    )));
    v.set_halign(gtk4::Align::Start);
    v.set_wrap(true);
    b.append(&v);

    let open_gh = Button::with_label("Open GitHub Repository");
    open_gh.connect_clicked(|_| doctor::open_url("https://github.com/tontoko/freefall"));
    b.append(&open_gh);
    b
}

fn build_routines_pane(cmd_tx: Sender<UiCommand>) -> GtkBox {
    let b = pane_box("Routines");
    let desc = Label::new(Some(
        "Save multi-step shortcuts you can trigger by name (synced to the brain via routines.set).",
    ));
    desc.add_css_class("ff-caption");
    desc.set_halign(gtk4::Align::Start);
    desc.set_wrap(true);
    b.append(&desc);

    let list_box = GtkBox::new(Orientation::Vertical, 6);
    refresh_routines_box(&list_box, cmd_tx.clone());
    b.append(&list_box);

    b.append(&Separator::new(Orientation::Horizontal));
    b.append(&section_header("Add routine"));

    let name_entry = Entry::builder().placeholder_text("Name (e.g. Morning check)").build();
    let trigger_entry = Entry::builder().placeholder_text("Trigger / request phrase").build();
    let steps_entry = Entry::builder()
        .placeholder_text("Steps (one per line or semicolon-separated)")
        .build();
    let add_btn = Button::with_label("Save routine");
    add_btn.add_css_class("ff-accent-btn");
    {
        let lb = list_box.clone();
        let ne = name_entry.clone();
        let te = trigger_entry.clone();
        let se = steps_entry.clone();
        let tx = cmd_tx.clone();
        add_btn.connect_clicked(move |_| {
            let name = ne.text().trim().to_string();
            if name.is_empty() {
                return;
            }
            let trigger = te.text().trim().to_string();
            let steps = se.text().replace(';', "\n");
            let store = RoutineStore::default_store();
            if store
                .upsert(Routine {
                    name,
                    trigger,
                    steps,
                })
                .is_ok()
            {
                ne.set_text("");
                te.set_text("");
                se.set_text("");
                let _ = tx.send(UiCommand::SyncRoutines);
                refresh_routines_box(&lb, tx.clone());
            }
        });
    }

    b.append(&name_entry);
    b.append(&trigger_entry);
    b.append(&steps_entry);
    b.append(&add_btn);
    b
}

fn refresh_routines_box(container: &GtkBox, cmd_tx: Sender<UiCommand>) {
    while let Some(c) = container.first_child() {
        container.remove(&c);
    }
    let store = RoutineStore::default_store();
    let items = store.load();
    if items.is_empty() {
        let l = Label::new(Some("No routines saved yet."));
        l.add_css_class("ff-caption");
        l.set_halign(gtk4::Align::Start);
        container.append(&l);
        return;
    }
    for r in items {
        let row = GtkBox::new(Orientation::Horizontal, 8);
        let summary = if r.trigger.is_empty() {
            r.name.clone()
        } else {
            format!("{} — {}", r.name, r.trigger)
        };
        let lbl = Label::new(Some(&summary));
        lbl.add_css_class("ff-caption");
        lbl.set_halign(gtk4::Align::Start);
        lbl.set_hexpand(true);
        lbl.set_wrap(true);
        let rm = Button::with_label("Remove");
        let lb = container.clone();
        let tx = cmd_tx.clone();
        let name = r.name.clone();
        rm.connect_clicked(move |_| {
            let s = RoutineStore::default_store();
            if s.remove(&name).is_ok() {
                let _ = tx.send(UiCommand::SyncRoutines);
                refresh_routines_box(&lb, tx.clone());
            }
        });
        row.append(&lbl);
        row.append(&rm);
        container.append(&row);
    }
}
