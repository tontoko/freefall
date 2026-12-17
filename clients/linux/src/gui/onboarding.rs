//! 6-step first-run Onboarding wizard matching macOS `OnboardingView.swift`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::Sender;

use gtk4::prelude::*;
use gtk4::{
    Application, Box as GtkBox, Button, DropDown, Entry, Label, Orientation, PasswordEntry, ScrolledWindow, Separator,
    Stack, Switch, Window,
};

use crate::doctor;
use crate::keyring;
use crate::settings::{AppSettings, CaptureMode, PROVIDERS, provider_spec};
use crate::worker::UiCommand;

pub fn open_onboarding_window(
    app: &Application,
    settings: Rc<RefCell<AppSettings>>,
    cmd_tx: Sender<UiCommand>,
    on_finished: impl Fn() + 'static,
) {
    let win = Window::builder()
        .application(app)
        .title("Welcome to Freefall")
        .default_width(580)
        .default_height(460)
        .resizable(false)
        .build();

    let root = GtkBox::new(Orientation::Vertical, 0);
    let stack = Stack::new();
    stack.set_vexpand(true);
    stack.set_hexpand(true);

    // Step 1: Welcome
    let step1 = make_step_box(
        "Step 1 of 6 · Welcome to Freefall",
        "Talk, it clicks. Voice + screen agent for Linux that works with any model.",
    );
    let intro = Label::new(Some(
        "Freefall streams your screen and voice to the model you choose (OpenAI, Anthropic, Gemini, OpenRouter, or local Ollama/LM Studio/vLLM) and enforces safety checks locally on your machine.\n\n\
         • Dry-run is the default — nothing clicks until you allow it.\n\
         • Esc twice always stops everything immediately.\n\
         • API keys stay in your system keyring (KDE Wallet / GNOME Keyring), never in files.",
    ));
    intro.set_wrap(true);
    intro.set_halign(gtk4::Align::Start);
    step1.append(&intro);
    stack.add_named(&step1, Some("step1"));

    // Step 2: Linux Environment & Permissions
    let step2 = make_step_box(
        "Step 2 of 6 · Linux environment check",
        "Checking your display server, accessibility bus, microphone, keyring, and brain.",
    );
    let env_list = GtkBox::new(Orientation::Vertical, 8);
    populate_env_checks(&env_list);
    let refresh_env_btn = Button::with_label("Re-check environment");
    {
        let list = env_list.clone();
        refresh_env_btn.connect_clicked(move |_| populate_env_checks(&list));
    }
    step2.append(&env_list);
    step2.append(&refresh_env_btn);
    stack.add_named(&step2, Some("step2"));

    // Step 3: Pick a model & API key
    let step3 = make_step_box(
        "Step 3 of 6 · Pick a model",
        "Choose a provider and paste its API key, or start with Demo (no key, no network).",
    );
    let provider_names: Vec<&str> = PROVIDERS.iter().map(|p| p.name).collect();
    let provider_dd = DropDown::from_strings(&provider_names);
    let current_prov_idx = PROVIDERS
        .iter()
        .position(|p| p.name == settings.borrow().provider)
        .unwrap_or(PROVIDERS.len() - 1);
    provider_dd.set_selected(current_prov_idx as u32);

    let model_entry = Entry::builder().text(&settings.borrow().model).build();
    let key_entry = PasswordEntry::builder()
        .placeholder_text("Paste API key (stored in system keyring)")
        .show_peek_icon(true)
        .build();
    let key_status = Label::new(None);
    key_status.add_css_class("ff-caption");
    key_status.set_halign(gtk4::Align::Start);

    let save_key_btn = Button::with_label("Save key to Keyring");
    {
        let prov_dd = provider_dd.clone();
        let m_entry = model_entry.clone();
        let s_ref = Rc::clone(&settings);
        prov_dd.connect_selected_notify(move |dd| {
            let idx = dd.selected() as usize;
            if let Some(spec) = PROVIDERS.get(idx) {
                m_entry.set_text(spec.default_model);
                let mut s = s_ref.borrow_mut();
                s.provider = spec.name.to_string();
                s.model = spec.default_model.to_string();
                let _ = s.save();
            }
        });
    }
    {
        let prov_dd = provider_dd.clone();
        let k_entry = key_entry.clone();
        let k_status = key_status.clone();
        save_key_btn.connect_clicked(move |_| {
            let idx = prov_dd.selected() as usize;
            let Some(spec) = PROVIDERS.get(idx) else { return };
            let Some(env_name) = spec.key_env else {
                k_status.set_text("No API key needed for this provider.");
                return;
            };
            match keyring::save_key(env_name, &k_entry.text()) {
                Ok(()) => {
                    k_entry.set_text("");
                    k_status.set_text(&format!("Saved {env_name} in your system keyring."));
                }
                Err(e) => k_status.set_text(&e),
            }
        });
    }

    step3.append(&labeled_row("Provider", &provider_dd));
    step3.append(&labeled_row("Model", &model_entry));
    step3.append(&labeled_row("API Key", &key_entry));
    step3.append(&save_key_btn);
    step3.append(&key_status);
    stack.add_named(&step3, Some("step3"));

    // Step 4: Voice
    let step4 = make_step_box(
        "Step 4 of 6 · Voice & spoken replies",
        &format!(
            "Hold {} to talk, or keep voice 100% local with a Whisper server.",
            settings.borrow().shortcut_talk
        ),
    );
    let local_voice_sw = Switch::builder().active(settings.borrow().voice_local).build();
    let tts_sw = Switch::builder().active(settings.borrow().tts_enabled).build();
    {
        let s_ref = Rc::clone(&settings);
        local_voice_sw.connect_state_set(move |_, active| {
            let mut s = s_ref.borrow_mut();
            s.voice_local = active;
            let _ = s.save();
            gtk4::glib::Propagation::Proceed
        });
    }
    {
        let s_ref = Rc::clone(&settings);
        tts_sw.connect_state_set(move |_, active| {
            let mut s = s_ref.borrow_mut();
            s.tts_enabled = active;
            let _ = s.save();
            gtk4::glib::Propagation::Proceed
        });
    }
    step4.append(&labeled_row("Keep voice local (Whisper server)", &local_voice_sw));
    step4.append(&labeled_row("Speak replies out loud (TTS)", &tts_sw));
    stack.add_named(&step4, Some("step4"));

    // Step 5: Privacy & Safety
    let step5 = make_step_box(
        "Step 5 of 6 · Privacy & Safety",
        "Choose what Freefall can see and whether Drive mode is enabled.",
    );
    let private_sw = Switch::builder()
        .active(settings.borrow().capture_mode == CaptureMode::App)
        .build();
    let confirm_sw = Switch::builder().active(settings.borrow().confirm_risky).build();
    let drive_sw = Switch::builder().active(settings.borrow().drive_consent).build();
    {
        let s_ref = Rc::clone(&settings);
        private_sw.connect_state_set(move |_, active| {
            let mut s = s_ref.borrow_mut();
            s.capture_mode = if active { CaptureMode::App } else { CaptureMode::Screen };
            let _ = s.save();
            gtk4::glib::Propagation::Proceed
        });
    }
    {
        let s_ref = Rc::clone(&settings);
        confirm_sw.connect_state_set(move |_, active| {
            let mut s = s_ref.borrow_mut();
            s.confirm_risky = active;
            let _ = s.save();
            gtk4::glib::Propagation::Proceed
        });
    }
    {
        let s_ref = Rc::clone(&settings);
        drive_sw.connect_state_set(move |_, active| {
            let mut s = s_ref.borrow_mut();
            s.drive_consent = active;
            let _ = s.save();
            gtk4::glib::Propagation::Proceed
        });
    }
    step5.append(&labeled_row("Private mode (share one app only)", &private_sw));
    step5.append(&labeled_row("Ask before sending, deleting, paying", &confirm_sw));
    step5.append(&labeled_row("Allow Drive mode (real mouse & keyboard)", &drive_sw));
    stack.add_named(&step5, Some("step5"));

    // Step 6: Ready / Dry-run tryout
    let step6 = make_step_box(
        "Step 6 of 6 · Ready for a dry run",
        "Freefall starts in Dry-run mode: it shows what it would do and clicks nothing.",
    );
    let ready_lbl = Label::new(Some(
        "Click Finish to save your setup, connect to the Freefall brain, and open the command box.\n\n\
         You can re-run onboarding or adjust any option anytime in Settings.",
    ));
    ready_lbl.set_wrap(true);
    ready_lbl.set_halign(gtk4::Align::Start);
    step6.append(&ready_lbl);
    stack.add_named(&step6, Some("step6"));

    let scroll = ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&stack)
        .build();
    root.append(&scroll);
    root.append(&Separator::new(Orientation::Horizontal));

    // Footer navigation
    let nav = GtkBox::new(Orientation::Horizontal, 8);
    nav.set_margin_top(10);
    nav.set_margin_bottom(10);
    nav.set_margin_start(16);
    nav.set_margin_end(16);

    let back_btn = Button::with_label("Back");
    back_btn.set_sensitive(false);
    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    let next_btn = Button::with_label("Next");
    next_btn.add_css_class("ff-accent-btn");

    nav.append(&back_btn);
    nav.append(&spacer);
    nav.append(&next_btn);
    root.append(&nav);

    let step_idx = Rc::new(RefCell::new(0usize));
    let steps = ["step1", "step2", "step3", "step4", "step5", "step6"];

    {
        let idx = Rc::clone(&step_idx);
        let st = stack.clone();
        let b_btn = back_btn.clone();
        let n_btn = next_btn.clone();
        back_btn.connect_clicked(move |_| {
            let mut i = idx.borrow_mut();
            if *i > 0 {
                *i -= 1;
                st.set_visible_child_name(steps[*i]);
                b_btn.set_sensitive(*i > 0);
                n_btn.set_label("Next");
            }
        });
    }
    {
        let idx = Rc::clone(&step_idx);
        let st = stack.clone();
        let b_btn = back_btn.clone();
        let n_btn = next_btn.clone();
        let s_ref = Rc::clone(&settings);
        let m_entry = model_entry.clone();
        let prov_dd = provider_dd.clone();
        let tx = cmd_tx.clone();
        let w = win.clone();
        next_btn.connect_clicked(move |_| {
            let mut i = idx.borrow_mut();
            if *i + 1 < steps.len() {
                *i += 1;
                st.set_visible_child_name(steps[*i]);
                b_btn.set_sensitive(true);
                if *i + 1 == steps.len() {
                    n_btn.set_label("Finish & Start");
                }
            } else {
                // Save final model choice & mark onboarding done.
                let mut s = s_ref.borrow_mut();
                if let Some(spec) = PROVIDERS.get(prov_dd.selected() as usize) {
                    s.provider = spec.name.to_string();
                }
                let m = m_entry.text().trim().to_string();
                if !m.is_empty() {
                    s.model = m;
                } else {
                    s.model = provider_spec(&s.provider).default_model.to_string();
                }
                s.onboarding_completed = true;
                let _ = s.save();
                let snapshot = s.clone();
                drop(s);
                let _ = tx.send(UiCommand::UpdateSettings(snapshot));
                let _ = tx.send(UiCommand::Connect);
                on_finished();
                w.close();
            }
        });
    }

    win.set_child(Some(&root));
    win.present();
}

fn make_step_box(title: &str, subtitle: &str) -> GtkBox {
    let b = GtkBox::new(Orientation::Vertical, 12);
    b.set_margin_top(18);
    b.set_margin_bottom(18);
    b.set_margin_start(20);
    b.set_margin_end(20);

    let t = Label::new(Some(title));
    t.add_css_class("ff-header-title");
    t.set_halign(gtk4::Align::Start);

    let sub = Label::new(Some(subtitle));
    sub.add_css_class("ff-caption");
    sub.set_halign(gtk4::Align::Start);
    sub.set_wrap(true);

    b.append(&t);
    b.append(&sub);
    b.append(&Separator::new(Orientation::Horizontal));
    b
}

fn labeled_row(label: &str, widget: &impl IsA<gtk4::Widget>) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, 10);
    let lbl = Label::new(Some(label));
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_hexpand(true);
    row.append(&lbl);
    row.append(widget);
    row
}

fn populate_env_checks(container: &GtkBox) {
    while let Some(c) = container.first_child() {
        container.remove(&c);
    }
    let env = doctor::probe_environment();
    for check in env.checks {
        let card = GtkBox::new(Orientation::Vertical, 2);
        card.add_css_class("ff-card");

        let top = GtkBox::new(Orientation::Horizontal, 8);
        let badge = Label::new(Some(if check.ok { "● OK" } else { "○ Action needed" }));
        badge.add_css_class(if check.ok { "ff-status-ready" } else { "ff-status-warn" });

        let name = Label::new(Some(check.name));
        name.set_halign(gtk4::Align::Start);
        name.set_hexpand(true);

        top.append(&name);
        top.append(&badge);

        let detail = Label::new(Some(&check.detail));
        detail.add_css_class("ff-caption");
        detail.set_halign(gtk4::Align::Start);
        detail.set_wrap(true);

        card.append(&top);
        card.append(&detail);
        container.append(&card);
    }
}
