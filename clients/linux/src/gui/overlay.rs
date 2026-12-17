//! Transparent companion buddy, draw-on-screen ink layer, and interactive confirmation pill.
//!
//! Mirrors macOS `Overlay.swift` and `DrawOverlay.swift`:
//! - Companion overlay shows the animated Freefall buddy (7 states + mic listening rings)
//!   and on-screen ink shapes (circle, rect, arrow, line, text) with TTL fade-out.
//! - Confirmation pill floats above other windows with a countdown bar, Cancel (Esc),
//!   and Now (Return) buttons; if the countdown expires, the action is automatically denied.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use freefall_client_core::protocol::{ConfirmRequest, InkDraw};
use gtk4::prelude::*;
use gtk4::{Application, Box as GtkBox, Button, DrawingArea, EventControllerKey, Label, Orientation, ProgressBar, Window};

use crate::worker::{BuddyState, UiCommand};

#[derive(Debug, Clone)]
pub struct ActiveInk {
    pub draw: InkDraw,
    pub created: Instant,
    pub ttl: Duration,
}

#[derive(Debug, Clone)]
pub struct OverlayModel {
    pub visible: bool,
    pub state: BuddyState,
    pub mic_level: f32,
    pub phase: f64,
    pub inks: Vec<ActiveInk>,
}

impl Default for OverlayModel {
    fn default() -> Self {
        Self {
            visible: true,
            state: BuddyState::Idle,
            mic_level: 0.0,
            phase: 0.0,
            inks: Vec::new(),
        }
    }
}

pub struct OverlayController {
    pub model: Rc<RefCell<OverlayModel>>,
    buddy_window: Window,
    buddy_area: DrawingArea,
    confirm_window: Window,
    confirm_label: Label,
    confirm_sub: Label,
    confirm_bar: ProgressBar,
    active_confirm: Rc<RefCell<Option<(ConfirmRequest, Instant)>>>,
    cmd_tx: Sender<UiCommand>,
}

impl OverlayController {
    pub fn new(app: &Application, cmd_tx: Sender<UiCommand>, show_buddy: bool) -> Self {
        let model = Rc::new(RefCell::new(OverlayModel {
            visible: show_buddy,
            ..Default::default()
        }));

        // 1. Companion Buddy & Ink floating window (compact transparent companion badge).
        let buddy_window = Window::builder()
            .application(app)
            .title("Freefall Companion")
            .decorated(false)
            .resizable(false)
            .default_width(88)
            .default_height(88)
            .focusable(false)
            .build();
        buddy_window.add_css_class("ff-overlay-window");

        let buddy_area = DrawingArea::builder()
            .content_width(88)
            .content_height(88)
            .build();
        let draw_model = Rc::clone(&model);
        buddy_area.set_draw_func(move |_area, cr, w, h| {
            let m = draw_model.borrow();
            draw_buddy(cr, w as f64, h as f64, &m);
        });
        buddy_window.set_child(Some(&buddy_area));

        // Esc on overlay clears drawings.
        let esc_tx = cmd_tx.clone();
        let key_ctrl = EventControllerKey::new();
        key_ctrl.connect_key_pressed(move |_, key, _, _| {
            if key == gtk4::gdk::Key::Escape {
                let _ = esc_tx.send(UiCommand::ClearDrawings);
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
        buddy_window.add_controller(key_ctrl);

        if show_buddy {
            buddy_window.present();
        }

        // 2. Interactive Confirmation Pill Window (always asks before risky actions).
        let confirm_window = Window::builder()
            .application(app)
            .title("Freefall Confirmation")
            .decorated(false)
            .resizable(false)
            .default_width(420)
            .build();
        confirm_window.add_css_class("ff-pill-window");

        let pill_box = GtkBox::new(Orientation::Vertical, 8);
        pill_box.set_margin_top(12);
        pill_box.set_margin_bottom(12);
        pill_box.set_margin_start(16);
        pill_box.set_margin_end(16);

        let top_row = GtkBox::new(Orientation::Horizontal, 10);
        let text_col = GtkBox::new(Orientation::Vertical, 2);
        text_col.set_hexpand(true);

        let confirm_label = Label::new(Some("Confirm action"));
        confirm_label.add_css_class("ff-pill-title");
        confirm_label.set_halign(gtk4::Align::Start);
        confirm_label.set_wrap(true);

        let confirm_sub = Label::new(Some("Esc to cancel · Return to run now"));
        confirm_sub.add_css_class("ff-pill-sub");
        confirm_sub.set_halign(gtk4::Align::Start);

        text_col.append(&confirm_label);
        text_col.append(&confirm_sub);

        let cancel_btn = Button::with_label("Cancel");
        let now_btn = Button::with_label("Now");
        now_btn.add_css_class("ff-accent-btn");

        top_row.append(&text_col);
        top_row.append(&cancel_btn);
        top_row.append(&now_btn);

        let confirm_bar = ProgressBar::new();
        confirm_bar.set_fraction(1.0);

        pill_box.append(&top_row);
        pill_box.append(&confirm_bar);
        confirm_window.set_child(Some(&pill_box));

        let active_confirm: Rc<RefCell<Option<(ConfirmRequest, Instant)>>> = Rc::new(RefCell::new(None));

        {
            let ac = Rc::clone(&active_confirm);
            let tx = cmd_tx.clone();
            let cw = confirm_window.clone();
            cancel_btn.connect_clicked(move |_| {
                if let Some((req, _)) = ac.borrow_mut().take() {
                    let _ = tx.send(UiCommand::ReplyConfirm {
                        confirm_id: req.confirm_id,
                        approved: false,
                    });
                }
                cw.set_visible(false);
            });
        }
        {
            let ac = Rc::clone(&active_confirm);
            let tx = cmd_tx.clone();
            let cw = confirm_window.clone();
            now_btn.connect_clicked(move |_| {
                if let Some((req, _)) = ac.borrow_mut().take() {
                    let _ = tx.send(UiCommand::ReplyConfirm {
                        confirm_id: req.confirm_id,
                        approved: true,
                    });
                }
                cw.set_visible(false);
            });
        }
        {
            let ac = Rc::clone(&active_confirm);
            let tx = cmd_tx.clone();
            let cw = confirm_window.clone();
            let kc = EventControllerKey::new();
            kc.connect_key_pressed(move |_, key, _, _| {
                if key == gtk4::gdk::Key::Escape {
                    if let Some((req, _)) = ac.borrow_mut().take() {
                        let _ = tx.send(UiCommand::ReplyConfirm {
                            confirm_id: req.confirm_id,
                            approved: false,
                        });
                    }
                    cw.set_visible(false);
                    return gtk4::glib::Propagation::Stop;
                }
                if key == gtk4::gdk::Key::Return || key == gtk4::gdk::Key::KP_Enter {
                    if let Some((req, _)) = ac.borrow_mut().take() {
                        let _ = tx.send(UiCommand::ReplyConfirm {
                            confirm_id: req.confirm_id,
                            approved: true,
                        });
                    }
                    cw.set_visible(false);
                    return gtk4::glib::Propagation::Stop;
                }
                gtk4::glib::Propagation::Proceed
            });
            confirm_window.add_controller(kc);
        }

        Self {
            model,
            buddy_window,
            buddy_area,
            confirm_window,
            confirm_label,
            confirm_sub,
            confirm_bar,
            active_confirm,
            cmd_tx,
        }
    }

    pub fn set_visible(&self, visible: bool) {
        self.model.borrow_mut().visible = visible;
        self.buddy_window.set_visible(visible);
    }

    pub fn set_state(&self, state: BuddyState) {
        self.model.borrow_mut().state = state;
        self.buddy_area.queue_draw();
    }

    pub fn set_mic_level(&self, level: f32) {
        self.model.borrow_mut().mic_level = level;
        self.buddy_area.queue_draw();
    }

    pub fn add_ink(&self, draw: InkDraw) {
        let ttl = Duration::from_millis(draw.ttl_ms.unwrap_or(5000).max(500));
        self.model.borrow_mut().inks.push(ActiveInk {
            draw,
            created: Instant::now(),
            ttl,
        });
        self.buddy_area.queue_draw();
    }

    pub fn clear_ink(&self) {
        self.model.borrow_mut().inks.clear();
        self.buddy_area.queue_draw();
    }

    pub fn show_confirm(&self, req: ConfirmRequest) {
        let secs = req.countdown_s.max(1.0);
        self.confirm_label.set_text(&req.summary);
        self.confirm_sub
            .set_text(&format!("Deny automatically in {:.0}s · Return = Now · Esc = Cancel", secs));
        self.confirm_bar.set_fraction(1.0);
        *self.active_confirm.borrow_mut() = Some((req, Instant::now()));
        self.confirm_window.present();
    }

    pub fn dismiss_confirm(&self, confirm_id: &str) {
        let matches = self
            .active_confirm
            .borrow()
            .as_ref()
            .is_some_and(|(r, _)| r.confirm_id == confirm_id);
        if matches {
            *self.active_confirm.borrow_mut() = None;
            self.confirm_window.set_visible(false);
        }
    }

    /// Called on the 30ms UI tick to advance buddy animation and confirmation countdown.
    pub fn tick(&self) {
        {
            let mut m = self.model.borrow_mut();
            m.phase = (m.phase + 0.08) % (std::f64::consts::TAU);
            let now = Instant::now();
            m.inks.retain(|ink| now.duration_since(ink.created) < ink.ttl);
        }
        if self.model.borrow().visible {
            self.buddy_area.queue_draw();
        }

        // Update countdown pill and auto-deny on timeout (fail-safe, matches macOS).
        let expired = {
            let borrow = self.active_confirm.borrow();
            if let Some((req, started)) = borrow.as_ref() {
                let total = req.countdown_s.max(1.0);
                let elapsed = started.elapsed().as_secs_f64();
                let remain = (total - elapsed).max(0.0);
                self.confirm_bar.set_fraction((remain / total).clamp(0.0, 1.0));
                self.confirm_sub.set_text(&format!(
                    "Cancels in {:.1}s · Return = Now · Esc = Cancel",
                    remain
                ));
                remain <= 0.0
            } else {
                false
            }
        };
        if expired {
            if let Some((req, _)) = self.active_confirm.borrow_mut().take() {
                let _ = self.cmd_tx.send(UiCommand::ReplyConfirm {
                    confirm_id: req.confirm_id,
                    approved: false,
                });
            }
            self.confirm_window.set_visible(false);
        }
    }
}

fn draw_buddy(cr: &gtk4::cairo::Context, w: f64, h: f64, m: &OverlayModel) {
    // Clear transparent background.
    cr.set_operator(gtk4::cairo::Operator::Source);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
    let _ = cr.paint();
    cr.set_operator(gtk4::cairo::Operator::Over);

    let cx = w / 2.0;
    let cy = h / 2.0;
    let breath = 1.0 + 0.05 * m.phase.sin();
    let r = 18.0 * breath;

    let (red, green, blue) = match m.state {
        BuddyState::Idle => (0.06, 0.66, 0.41),       // Canopy
        BuddyState::Listening => (0.06, 0.66, 0.41),  // Canopy + rings
        BuddyState::Thinking => (0.20, 0.56, 0.92),   // Sky
        BuddyState::Acting => (0.06, 0.66, 0.41),     // Canopy active
        BuddyState::Confirming => (0.90, 0.61, 0.0),  // Hold amber
        BuddyState::Done => (0.06, 0.66, 0.41),       // Landed
        BuddyState::Error => (0.88, 0.24, 0.24),      // Cutaway red
    };

    // Listening mic rings
    if m.state == BuddyState::Listening {
        let lvl = m.mic_level.clamp(0.05, 1.0) as f64;
        for i in 1..=2 {
            let rr = r + (i as f64) * (8.0 + 10.0 * lvl);
            let alpha = (0.45 / (i as f64)) * (0.5 + 0.5 * lvl);
            cr.set_source_rgba(red, green, blue, alpha);
            cr.set_line_width(2.0);
            cr.arc(cx, cy, rr, 0.0, std::f64::consts::TAU);
            let _ = cr.stroke();
        }
    } else if m.state == BuddyState::Thinking || m.state == BuddyState::Confirming {
        let pulse = 0.5 + 0.5 * m.phase.sin();
        cr.set_source_rgba(red, green, blue, 0.25 + 0.25 * pulse);
        cr.set_line_width(2.5);
        cr.arc(cx, cy, r + 6.0 + 4.0 * pulse, 0.0, std::f64::consts::TAU);
        let _ = cr.stroke();
    }

    // Main buddy drop-mark circle
    cr.set_source_rgba(red, green, blue, 0.94);
    cr.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
    let _ = cr.fill();

    // Inner highlight dot
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.92);
    cr.arc(cx - 4.0, cy - 4.0, 4.2, 0.0, std::f64::consts::TAU);
    let _ = cr.fill();
}
