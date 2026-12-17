//! Full-screen transparent companion buddy, Cairo InkLayer, speech bubble, and interactive
//! confirmation pill with self-input defense.
//!
//! Mirrors macOS `Overlay.swift`, `Flight.swift`, `BuddyModel.swift`, `BuddyViews.swift`, and
//! `DrawLayer.swift`:
//! - Full-screen transparent overlay covering the primary monitor with a true empty Cairo input
//!   region (`surface.set_input_region`) so clicks pass straight through to underlying apps.
//! - Full Cairo `InkLayer` at real screen coordinates (`circle`, `highlight`, `arrow`, `line`,
//!   `label`, `text`, and dashed `rect`) with hex/named color parsing and smooth TTL fade-out.
//! - Animated Freefall Drop buddy at `flight.pos` with Bezier arc flight, trail dots, click
//!   ripple, 7 states, mic-level listening rings, breathing pulse, error shake, and edge-flipping
//!   speech bubble.
//! - Interactive Confirmation Pill with countdown bar, fail-safe auto-deny on timeout, and
//!   120 ms self-input defense preventing the agent from approving or cancelling its own prompt.

#[path = "flight.rs"]
pub mod flight;

pub use flight::{
    bubble_rect, BubblePlacement, CursorSpeed, FlightEngine, Point, Rect, Ripple, TrailDot,
};

use std::cell::RefCell;
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use freefall_client_core::protocol::{ConfirmRequest, InkDraw};
use gtk4::cairo;
use gtk4::prelude::*;
use gtk4::{
    Application, Box as GtkBox, Button, DrawingArea, EventControllerKey, Label, Orientation,
    ProgressBar, Window,
};
use serde_json::Value;

use crate::worker::{BuddyState, UiCommand};

// ---------------------------------------------------------------------------
// Confirmation Pill self-input defense (120 ms guard window)
// ---------------------------------------------------------------------------

/// `true` while the executor is actively injecting synthetic keyboard/mouse events.
pub static AGENT_INJECTING: AtomicBool = AtomicBool::new(false);

/// Epoch timestamp in milliseconds of the most recent synthetic input injected by the agent.
pub static LAST_AGENT_INPUT_MS: AtomicU64 = AtomicU64::new(0);

/// Reject confirmation pill clicks / Return / Esc within this many milliseconds of agent input.
pub const AGENT_INPUT_GUARD_MS: u64 = crate::own_windows::DEFAULT_INJECTED_WINDOW_MS;

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Record that the agent just injected synthetic input.
pub fn mark_agent_input() {
    LAST_AGENT_INPUT_MS.store(now_epoch_ms(), Ordering::Release);
}

/// Mark whether the agent is currently inside an input-injection critical section.
pub fn set_agent_injecting(injecting: bool) {
    AGENT_INJECTING.store(injecting, Ordering::Release);
    LAST_AGENT_INPUT_MS.store(now_epoch_ms(), Ordering::Release);
}

/// Returns `true` if the agent is injecting input right now or did so within `AGENT_INPUT_GUARD_MS`.
pub fn is_recent_agent_input() -> bool {
    if AGENT_INJECTING.load(Ordering::Acquire)
        || crate::own_windows::is_injected_recent(AGENT_INPUT_GUARD_MS)
    {
        return true;
    }
    let last = LAST_AGENT_INPUT_MS.load(Ordering::Acquire);
    if last == 0 {
        return false;
    }
    now_epoch_ms().saturating_sub(last) <= AGENT_INPUT_GUARD_MS
}

// ---------------------------------------------------------------------------
// Palette & color parsing
// ---------------------------------------------------------------------------

const COLOR_CANOPY: (f64, f64, f64, f64) = (1.0, 0.384, 0.20, 1.0); // #FF6233
const COLOR_CANOPY_HI: (f64, f64, f64, f64) = (1.0, 0.561, 0.380, 1.0); // #FF8F61
const COLOR_CANOPY_DEEP: (f64, f64, f64, f64) = (0.890, 0.290, 0.110, 1.0); // #E34A1C
const COLOR_HOLD: (f64, f64, f64, f64) = (0.949, 0.651, 0.0, 1.0); // #F2A600
const COLOR_CUTAWAY: (f64, f64, f64, f64) = (0.890, 0.212, 0.353, 1.0); // #E3365A
const COLOR_SKY: (f64, f64, f64, f64) = (0.369, 0.608, 1.0, 1.0); // #5E9BFF
const COLOR_LANDED: (f64, f64, f64, f64) = (0.122, 0.663, 0.443, 1.0); // #1FA971

/// Parse `#RRGGBB`, `#RRGGBBAA`, or named colors (`canopy`, `amber`, `red`, `blue`, ...).
pub fn parse_color(spec: Option<&str>) -> (f64, f64, f64, f64) {
    let Some(raw) = spec.map(str::trim).filter(|s| !s.is_empty()) else {
        return COLOR_CANOPY;
    };
    let lower = raw.to_ascii_lowercase();
    match lower.as_str() {
        "canopy" => return COLOR_CANOPY,
        "amber" | "hold" => return COLOR_HOLD,
        "cutaway" => return COLOR_CUTAWAY,
        "landed" => return COLOR_LANDED,
        "sky" => return COLOR_SKY,
        "red" => return rgb_hex(0xFF3B30, 1.0),
        "orange" => return rgb_hex(0xFF9500, 1.0),
        "yellow" => return rgb_hex(0xFFCC00, 1.0),
        "green" => return rgb_hex(0x34C759, 1.0),
        "mint" => return rgb_hex(0x00C7BE, 1.0),
        "teal" => return rgb_hex(0x30B0C7, 1.0),
        "cyan" => return rgb_hex(0x32ADE6, 1.0),
        "blue" => return rgb_hex(0x007AFF, 1.0),
        "indigo" => return rgb_hex(0x5856D6, 1.0),
        "purple" => return rgb_hex(0xAF52DE, 1.0),
        "pink" => return rgb_hex(0xFF2D55, 1.0),
        "brown" => return rgb_hex(0xA2845E, 1.0),
        "gray" | "grey" => return rgb_hex(0x8E8E93, 1.0),
        "white" => return (1.0, 1.0, 1.0, 1.0),
        "black" => return (0.0, 0.0, 0.0, 1.0),
        _ => {}
    }

    let hex = lower.strip_prefix('#').unwrap_or(&lower);
    if hex.len() == 6 {
        if let Ok(v) = u32::from_str_radix(hex, 16) {
            return rgb_hex(v, 1.0);
        }
    } else if hex.len() == 8 {
        if let Ok(v) = u32::from_str_radix(hex, 16) {
            let a = ((v & 0xFF) as f64 / 255.0).max(0.15);
            return rgb_hex(v >> 8, a);
        }
    }
    COLOR_CANOPY
}

fn rgb_hex(rgb: u32, a: f64) -> (f64, f64, f64, f64) {
    (
        ((rgb >> 16) & 0xFF) as f64 / 255.0,
        ((rgb >> 8) & 0xFF) as f64 / 255.0,
        (rgb & 0xFF) as f64 / 255.0,
        a,
    )
}

// ---------------------------------------------------------------------------
// Overlay state model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ActiveInk {
    pub draw: InkDraw,
    pub created: Instant,
    pub ttl: Duration,
}

impl ActiveInk {
    /// Smooth fade-out opacity over the final 0.8 s (matching macOS `BuddyModel.Ink`).
    pub fn opacity_at(&self, now: Instant) -> f64 {
        let elapsed = now.saturating_duration_since(self.created).as_secs_f64();
        let total = self.ttl.as_secs_f64();
        let remain = total - elapsed;
        if remain <= 0.0 {
            return 0.0;
        }
        let fade = 0.8_f64.min(total * 0.4).max(0.15);
        (remain / fade).clamp(0.0, 1.0)
    }

    pub fn is_expired_at(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.created) >= self.ttl
    }
}

#[derive(Debug, Clone)]
pub struct ActiveBubble {
    pub text: String,
    pub created: Instant,
    pub ttl: Duration,
}

impl ActiveBubble {
    pub fn new(text: String, now: Instant) -> Self {
        let words = text.split_whitespace().count() as f64;
        let secs = (3.5 + 0.04 * words + 0.4).clamp(4.0, 10.0);
        Self {
            text,
            created: now,
            ttl: Duration::from_secs_f64(secs),
        }
    }

    /// Opacity with 0.4 s fade-out tail (matching macOS `BuddyModel.Bubble`).
    pub fn opacity_at(&self, now: Instant) -> f64 {
        let elapsed = now.saturating_duration_since(self.created).as_secs_f64();
        let total = self.ttl.as_secs_f64();
        let remain = total - elapsed;
        if remain <= 0.0 {
            return 0.0;
        }
        let fade = 0.4_f64.min(total * 0.3);
        (remain / fade).clamp(0.0, 1.0)
    }

    pub fn is_expired_at(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.created) >= self.ttl
    }
}

#[derive(Debug, Clone)]
pub struct OverlayModel {
    pub visible: bool,
    pub state: BuddyState,
    pub mic_level: f32,
    pub phase: f64,
    pub inks: Vec<ActiveInk>,
    pub flight: FlightEngine,
    pub bubble: Option<ActiveBubble>,
    pub done_burst_started: Option<Instant>,
    pub screen_w: f64,
    pub screen_h: f64,
    pub monitor_origin_x: f64,
    pub monitor_origin_y: f64,
    last_tick: Instant,
}

impl Default for OverlayModel {
    fn default() -> Self {
        Self {
            visible: true,
            state: BuddyState::Idle,
            mic_level: 0.0,
            phase: 0.0,
            inks: Vec::new(),
            flight: FlightEngine::new(140.0, 140.0),
            bubble: None,
            done_burst_started: None,
            screen_w: 1920.0,
            screen_h: 1080.0,
            monitor_origin_x: 0.0,
            monitor_origin_y: 0.0,
            last_tick: Instant::now(),
        }
    }
}

// ---------------------------------------------------------------------------
// Primary monitor geometry & click-through helpers (GTK 4.8.3 compatible)
// ---------------------------------------------------------------------------

fn primary_monitor_geometry() -> (i32, i32, i32, i32) {
    if let Some(display) = gtk4::gdk::Display::default() {
        let monitors = display.monitors();
        if let Some(obj) = monitors.item(0) {
            if let Ok(monitor) = obj.downcast::<gtk4::gdk::Monitor>() {
                let geo = monitor.geometry();
                if geo.width() > 0 && geo.height() > 0 {
                    return (geo.x(), geo.y(), geo.width(), geo.height());
                }
            }
        }
    }
    (0, 0, 1920, 1080)
}

/// Apply an empty Cairo input region to a GTK4 window's `gdk::Surface` so mouse events pass
/// straight through to underlying desktop windows.
fn apply_click_through(window: &Window) {
    if let Some(surface) = window.surface() {
        let empty = cairo::Region::create();
        surface.set_input_region(&empty);
    }
}

// ---------------------------------------------------------------------------
// OverlayController
// ---------------------------------------------------------------------------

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
        let (mon_x, mon_y, mon_w, mon_h) = primary_monitor_geometry();

        let start_x = (mon_w as f64 - 160.0).max(80.0);
        let start_y = 96.0_f64.min((mon_h as f64 * 0.2).max(40.0));

        let model = Rc::new(RefCell::new(OverlayModel {
            visible: show_buddy,
            flight: FlightEngine::new(start_x, start_y),
            screen_w: mon_w as f64,
            screen_h: mon_h as f64,
            monitor_origin_x: mon_x as f64,
            monitor_origin_y: mon_y as f64,
            ..Default::default()
        }));

        // 1. Full-screen transparent overlay window covering the primary monitor with true
        //    click-through input region (empty cairo::Region).
        let buddy_window = Window::builder()
            .application(app)
            .title("Freefall Companion")
            .decorated(false)
            .resizable(false)
            .default_width(mon_w)
            .default_height(mon_h)
            .focusable(false)
            .build();
        buddy_window.add_css_class("ff-overlay-window");

        // Re-apply empty input region whenever the GDK surface is realized or mapped.
        buddy_window.connect_realize(|win| {
            apply_click_through(win);
        });
        buddy_window.connect_map(|win| {
            apply_click_through(win);
        });

        let buddy_area = DrawingArea::builder()
            .content_width(mon_w)
            .content_height(mon_h)
            .hexpand(true)
            .vexpand(true)
            .build();
        buddy_area.set_can_target(false);
        let draw_model = Rc::clone(&model);
        buddy_area.set_draw_func(move |_area, cr, w, h| {
            let m = draw_model.borrow();
            draw_overlay(cr, w as f64, h as f64, &m);
        });
        buddy_window.set_child(Some(&buddy_area));

        if show_buddy {
            buddy_window.present();
            apply_click_through(&buddy_window);
        }

        // 2. Interactive Confirmation Pill Window (only receives clicks/keys when shown, and
        //    rejects any event within 120 ms of agent-injected input).
        let confirm_window = Window::builder()
            .application(app)
            .title("Freefall Confirmation")
            .decorated(false)
            .resizable(false)
            .hide_on_close(true)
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

        let active_confirm: Rc<RefCell<Option<(ConfirmRequest, Instant)>>> =
            Rc::new(RefCell::new(None));

        {
            let ac = Rc::clone(&active_confirm);
            let tx = cmd_tx.clone();
            let cw = confirm_window.clone();
            cancel_btn.connect_clicked(move |_| {
                if is_recent_agent_input() {
                    return;
                }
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
                if is_recent_agent_input() {
                    return;
                }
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
                if is_recent_agent_input() {
                    return gtk4::glib::Propagation::Stop;
                }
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
        {
            let ac = Rc::clone(&active_confirm);
            let tx = cmd_tx.clone();
            let bw = buddy_window.clone();
            confirm_window.connect_close_request(move |w| {
                if is_recent_agent_input() {
                    return gtk4::glib::Propagation::Stop;
                }
                if let Some((req, _)) = ac.borrow_mut().take() {
                    let _ = tx.send(UiCommand::ReplyConfirm {
                        confirm_id: req.confirm_id,
                        approved: false,
                    });
                }
                w.set_visible(false);
                apply_click_through(&bw);
                gtk4::glib::Propagation::Stop
            });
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
        if visible {
            apply_click_through(&self.buddy_window);
            self.buddy_area.queue_draw();
        }
    }

    pub fn set_state(&self, state: BuddyState) {
        {
            let mut m = self.model.borrow_mut();
            let prev = m.state;
            m.state = state;
            if state == BuddyState::Error && prev != BuddyState::Error {
                m.flight.trigger_error_shake();
            }
            if state == BuddyState::Done && prev != BuddyState::Done {
                m.done_burst_started = Some(Instant::now());
            }
        }
        self.buddy_area.queue_draw();
    }

    pub fn set_mic_level(&self, level: f32) {
        self.model.borrow_mut().mic_level = level.clamp(0.0, 1.0);
        self.buddy_area.queue_draw();
    }

    pub fn add_ink(&self, draw: InkDraw) {
        let ttl = Duration::from_millis(draw.ttl_ms.unwrap_or(5000).max(500));
        {
            let mut m = self.model.borrow_mut();
            m.inks.push(ActiveInk {
                draw,
                created: Instant::now(),
                ttl,
            });
            if m.inks.len() > 24 {
                let excess = m.inks.len() - 24;
                m.inks.drain(0..excess);
            }
        }
        if !self.buddy_window.is_visible() {
            self.buddy_window.present();
            apply_click_through(&self.buddy_window);
        }
        self.buddy_area.queue_draw();
    }

    pub fn clear_ink(&self) {
        self.model.borrow_mut().inks.clear();
        self.buddy_area.queue_draw();
    }

    /// Fly the companion buddy smoothly along a Bezier arc to screen coordinates `(x, y)`.
    pub fn fly_to(&self, x: f64, y: f64) {
        {
            let mut m = self.model.borrow_mut();
            let lx = x - m.monitor_origin_x;
            let ly = y - m.monitor_origin_y;
            m.flight.fly_to(lx, ly);
        }
        self.buddy_area.queue_draw();
    }

    /// Trigger an expanding click ripple ring at screen coordinates `(x, y)`.
    pub fn show_ripple(&self, x: f64, y: f64) {
        {
            let mut m = self.model.borrow_mut();
            let lx = x - m.monitor_origin_x;
            let ly = y - m.monitor_origin_y;
            m.flight.trigger_ripple(lx, ly);
        }
        self.buddy_area.queue_draw();
    }

    /// Display a speech bubble next to the companion buddy (auto-fades after a few seconds).
    pub fn show_bubble(&self, text: impl Into<String>) {
        let text = text.into();
        {
            let mut m = self.model.borrow_mut();
            if text.trim().is_empty() {
                m.bubble = None;
            } else {
                m.bubble = Some(ActiveBubble::new(text, Instant::now()));
            }
        }
        self.buddy_area.queue_draw();
    }

    /// Configure the companion buddy's flight speed (`Slow`, `Normal`, `Fast`).
    pub fn set_cursor_speed(&self, speed: CursorSpeed) {
        self.model.borrow_mut().flight.set_speed(speed);
    }

    pub fn show_confirm(&self, req: ConfirmRequest) {
        if let Some((prev, _)) = self.active_confirm.borrow_mut().take() {
            let _ = self.cmd_tx.send(UiCommand::ReplyConfirm {
                confirm_id: prev.confirm_id,
                approved: false,
            });
        }
        let secs = req.countdown_s.max(1.0);
        self.confirm_label.set_text(&req.summary);
        self.confirm_sub.set_text(&format!(
            "Deny automatically in {:.0}s · Return = Now · Esc = Cancel",
            secs
        ));
        self.confirm_bar.set_fraction(1.0);
        *self.active_confirm.borrow_mut() = Some((req, Instant::now()));
        self.confirm_window.present();
    }

    pub fn dismiss_confirm(&self, confirm_id: &str) {
        let matches = self
            .active_confirm
            .borrow()
            .as_ref()
            .is_some_and(|(r, _)| confirm_id == "*" || r.confirm_id == confirm_id);
        if matches {
            *self.active_confirm.borrow_mut() = None;
            self.confirm_window.set_visible(false);
            apply_click_through(&self.buddy_window);
        }
    }

    /// Called on the 30 ms UI tick to advance buddy flight, ink fade-out, bubble decay, and
    /// confirmation countdown.
    pub fn tick(&self) {
        let should_draw = {
            let mut m = self.model.borrow_mut();
            let now = Instant::now();
            let dt = now
                .saturating_duration_since(m.last_tick)
                .as_secs_f64()
                .clamp(0.001, 0.05);
            m.last_tick = now;
            m.phase = (m.phase + dt * 2.6) % TAU;

            m.flight.step(dt, now);
            m.inks.retain(|ink| !ink.is_expired_at(now));
            if let Some(ref b) = m.bubble {
                if b.is_expired_at(now) {
                    m.bubble = None;
                }
            }
            if let Some(started) = m.done_burst_started {
                if now.saturating_duration_since(started) >= Duration::from_millis(650) {
                    m.done_burst_started = None;
                }
            }
            m.visible || !m.inks.is_empty()
        };

        if should_draw {
            self.buddy_area.queue_draw();
        } else if self.buddy_window.is_visible() {
            self.buddy_window.set_visible(false);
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
            apply_click_through(&self.buddy_window);
        }
    }
}

// ---------------------------------------------------------------------------
// Full-screen Cairo renderer (InkLayer + Trail + Ripple + Buddy + Bubble)
// ---------------------------------------------------------------------------

fn draw_overlay(cr: &cairo::Context, w: f64, h: f64, m: &OverlayModel) {
    // Clear transparent background.
    cr.set_operator(cairo::Operator::Source);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
    let _ = cr.paint();
    cr.set_operator(cairo::Operator::Over);

    let now = Instant::now();

    // 1. InkLayer at real screen coordinates.
    for ink in &m.inks {
        draw_ink_item(cr, ink, now, w, h, m.monitor_origin_x, m.monitor_origin_y);
    }

    if !m.visible {
        return;
    }

    // 2. Trail dots fading behind the buddy during flight.
    for dot in &m.flight.trail {
        cr.set_source_rgba(
            COLOR_CANOPY.0,
            COLOR_CANOPY.1,
            COLOR_CANOPY.2,
            dot.alpha.clamp(0.0, 1.0),
        );
        cr.arc(dot.x, dot.y, (dot.size * 0.5).max(0.5), 0.0, TAU);
        let _ = cr.fill();
    }

    // 3. Click ripple ring.
    if let Some(ref ripple) = m.flight.ripple {
        let alpha = ripple.alpha_at(now);
        if alpha > 0.005 {
            cr.set_source_rgba(COLOR_CANOPY.0, COLOR_CANOPY.1, COLOR_CANOPY.2, alpha);
            cr.set_line_width(2.0);
            cr.arc(ripple.x, ripple.y, ripple.radius_at(now), 0.0, TAU);
            let _ = cr.stroke();
        }
    }

    // 4. Animated Companion Buddy (DropShape + state effects).
    draw_buddy_drop(cr, m, now);

    // 5. Speech bubble (edge-flipping, auto-fading).
    if let Some(ref bubble) = m.bubble {
        let alpha = bubble.opacity_at(now);
        if alpha > 0.005 {
            draw_speech_bubble(cr, &bubble.text, alpha, m.flight.pos, w, h);
        }
    }
}

// ---------------------------------------------------------------------------
// Cairo InkLayer matching macOS Overlay.swift
// ---------------------------------------------------------------------------

fn param_f64(params: &Value, keys: &[&str]) -> Option<f64> {
    for &k in keys {
        if let Some(v) = params.get(k).and_then(Value::as_f64) {
            return Some(v);
        }
    }
    None
}

fn param_str<'a>(params: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for &k in keys {
        if let Some(s) = params.get(k).and_then(Value::as_str) {
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

fn rounded_rect_path(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, radius: f64) {
    let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, FRAC_PI_2, PI);
    cr.arc(x + r, y + r, r, PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

fn draw_ink_item(
    cr: &cairo::Context,
    ink: &ActiveInk,
    now: Instant,
    screen_w: f64,
    screen_h: f64,
    origin_x: f64,
    origin_y: f64,
) {
    let fade = ink.opacity_at(now);
    if fade <= 0.005 {
        return;
    }
    let (r, g, b, base_a) = parse_color(ink.draw.color.as_deref());
    let a = (base_a * fade).clamp(0.0, 1.0);
    let params = &ink.draw.params;
    let shape = ink.draw.shape.to_ascii_lowercase();

    let _ = cr.save();
    match shape.as_str() {
        "circle" | "ellipse" => {
            let (cx, cy, rx, ry) = if let Some(rad) = param_f64(params, &["r", "radius"]) {
                let cx = param_f64(params, &["cx", "x"]).unwrap_or(screen_w * 0.5) - origin_x;
                let cy = param_f64(params, &["cy", "y"]).unwrap_or(screen_h * 0.5) - origin_y;
                (cx, cy, rad.max(4.0), rad.max(4.0))
            } else {
                let x = param_f64(params, &["x"]).unwrap_or(screen_w * 0.5 - 30.0) - origin_x;
                let y = param_f64(params, &["y"]).unwrap_or(screen_h * 0.5 - 30.0) - origin_y;
                let w = param_f64(params, &["w", "width"]).unwrap_or(60.0).max(8.0);
                let h = param_f64(params, &["h", "height"]).unwrap_or(w).max(8.0);
                (x + w * 0.5, y + h * 0.5, w * 0.5, h * 0.5)
            };
            cr.translate(cx, cy);
            cr.scale(rx, ry);
            cr.arc(0.0, 0.0, 1.0, 0.0, TAU);
            let _ = cr.restore();
            let _ = cr.save();
            cr.set_source_rgba(r, g, b, a);
            cr.set_line_width(3.0);
            let _ = cr.stroke();
        }
        "highlight" => {
            let x = param_f64(params, &["x"]).unwrap_or(100.0) - origin_x - 3.0;
            let y = param_f64(params, &["y"]).unwrap_or(100.0) - origin_y - 3.0;
            let w = param_f64(params, &["w", "width"]).unwrap_or(120.0).max(8.0) + 6.0;
            let h = param_f64(params, &["h", "height"]).unwrap_or(40.0).max(8.0) + 6.0;
            rounded_rect_path(cr, x, y, w, h, 6.0);
            cr.set_source_rgba(r, g, b, a * 0.14);
            let _ = cr.fill_preserve();
            cr.set_source_rgba(r, g, b, a);
            cr.set_line_width(2.5);
            let _ = cr.stroke();
        }
        "arrow" => {
            let x1 = param_f64(params, &["x1", "x"]).unwrap_or(100.0) - origin_x;
            let y1 = param_f64(params, &["y1", "y"]).unwrap_or(100.0) - origin_y;
            let x2 = param_f64(params, &["x2", "end_x"]).unwrap_or(x1 + 80.0) - origin_x;
            let y2 = param_f64(params, &["y2", "end_y"]).unwrap_or(y1 + 40.0) - origin_y;
            draw_arrow(cr, x1, y1, x2, y2, (r, g, b, a));
        }
        "line" => {
            let x1 = param_f64(params, &["x1", "x"]).unwrap_or(100.0) - origin_x;
            let y1 = param_f64(params, &["y1", "y"]).unwrap_or(100.0) - origin_y;
            let x2 = param_f64(params, &["x2", "end_x"]).unwrap_or(x1 + 100.0) - origin_x;
            let y2 = param_f64(params, &["y2", "end_y"]).unwrap_or(y1) - origin_y;
            cr.set_source_rgba(r, g, b, a);
            cr.set_line_width(3.0);
            cr.set_line_cap(cairo::LineCap::Round);
            cr.move_to(x1, y1);
            cr.line_to(x2, y2);
            let _ = cr.stroke();
        }
        "label" => {
            if let Some(text) = param_str(params, &["text", "label"]) {
                let x = param_f64(params, &["x"]).unwrap_or(screen_w * 0.5) - origin_x;
                let y = param_f64(params, &["y"]).unwrap_or(screen_h * 0.5) - origin_y;
                let w = param_f64(params, &["w", "width"]).unwrap_or(0.0);
                let h = param_f64(params, &["h", "height"]).unwrap_or(0.0);
                draw_label_pill(cr, text, Rect::new(x, y, w, h), screen_w, screen_h, (r, g, b, a));
            }
        }
        "text" => {
            if let Some(text) = param_str(params, &["text", "label"]) {
                let x = param_f64(params, &["x"]).unwrap_or(screen_w * 0.5) - origin_x;
                let y = param_f64(params, &["y"]).unwrap_or(screen_h * 0.5) - origin_y;
                cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
                cr.set_font_size(14.0);
                // Subtle shadow for legibility over arbitrary desktop wallpapers.
                cr.set_source_rgba(0.0, 0.0, 0.0, a * 0.55);
                cr.move_to(x + 1.0, y + 1.0);
                let _ = cr.show_text(text);
                cr.set_source_rgba(r, g, b, a);
                cr.move_to(x, y);
                let _ = cr.show_text(text);
            }
        }
        _ => {
            // Default / rect (inspect): dashed rounded rectangle.
            let x = param_f64(params, &["x"]).unwrap_or(100.0) - origin_x;
            let y = param_f64(params, &["y"]).unwrap_or(100.0) - origin_y;
            let w = param_f64(params, &["w", "width"]).unwrap_or(120.0).max(8.0);
            let h = param_f64(params, &["h", "height"]).unwrap_or(40.0).max(8.0);
            rounded_rect_path(cr, x, y, w, h, 6.0);
            cr.set_source_rgba(r, g, b, a);
            cr.set_line_width(2.0);
            cr.set_dash(&[6.0, 4.0], 0.0);
            let _ = cr.stroke();
        }
    }
    let _ = cr.restore();
}

fn draw_arrow(cr: &cairo::Context, x1: f64, y1: f64, x2: f64, y2: f64, color: (f64, f64, f64, f64)) {
    let angle = (y2 - y1).atan2(x2 - x1);
    let head = 14.0;
    cr.set_source_rgba(color.0, color.1, color.2, color.3);
    cr.set_line_width(3.0);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.move_to(x1, y1);
    cr.line_to(x2 - angle.cos() * head * 0.6, y2 - angle.sin() * head * 0.6);
    let _ = cr.stroke();

    // Filled triangular arrowhead matching Overlay.swift.
    cr.move_to(x2, y2);
    cr.line_to(
        x2 - (angle - PI / 7.0).cos() * head,
        y2 - (angle - PI / 7.0).sin() * head,
    );
    cr.line_to(
        x2 - (angle + PI / 7.0).cos() * head,
        y2 - (angle + PI / 7.0).sin() * head,
    );
    cr.close_path();
    let _ = cr.fill();
}

fn draw_label_pill(
    cr: &cairo::Context,
    text: &str,
    target: Rect,
    screen_w: f64,
    screen_h: f64,
    color: (f64, f64, f64, f64),
) {
    if text.is_empty() {
        return;
    }
    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(13.0);
    let ext = match cr.text_extents(text) {
        Ok(e) => e,
        Err(_) => return,
    };
    let w = (ext.width() + 20.0).min(300.0);
    let h = ext.height().max(16.0) + 10.0;
    let below = target.y + target.h + 10.0 + h < screen_h;
    let raw_x = target.x + target.w * 0.5 - w * 0.5;
    let raw_y = if below {
        target.y + target.h + 10.0
    } else {
        target.y - 10.0 - h
    };
    let x = raw_x.clamp(8.0, (screen_w - w - 8.0).max(8.0));
    let y = raw_y.clamp(8.0, (screen_h - h - 8.0).max(8.0));

    rounded_rect_path(cr, x, y, w, h, h * 0.5);
    cr.set_source_rgba(color.0, color.1, color.2, color.3);
    let _ = cr.fill();

    cr.set_source_rgba(1.0, 1.0, 1.0, color.3);
    let tx = x + (w - ext.width()) * 0.5 - ext.x_bearing();
    let ty = y + (h - ext.height()) * 0.5 - ext.y_bearing();
    cr.move_to(tx, ty);
    let _ = cr.show_text(text);
}

// ---------------------------------------------------------------------------
// Companion Buddy DropShape renderer matching BuddyViews.swift
// ---------------------------------------------------------------------------

fn trace_drop_path(cr: &cairo::Context) {
    // 28x28 coordinate space centered at (16, 16) with hotspot tip at (3, 3), radius 9.
    // Translate so (16, 16) is at local origin (0, 0).
    let tx = 3.0 - 16.0;
    let ty = 3.0 - 16.0;
    let px: f64 = 18.43 - 16.0;
    let py: f64 = 7.34 - 16.0;
    let a0 = py.atan2(px);
    let a1 = px.atan2(py);

    cr.new_sub_path();
    cr.move_to(tx, ty);
    cr.line_to(px, py);
    cr.arc(0.0, 0.0, 9.0, a0, a1);
    cr.close_path();
}

fn draw_buddy_drop(cr: &cairo::Context, m: &OverlayModel, now: Instant) {
    let cx = m.flight.pos.x + flight::TIP_TO_CENTER_X + m.flight.shake_x;
    let cy = m.flight.pos.y + flight::TIP_TO_CENTER_Y - 1.5 * m.flight.breath;
    let scale = m.flight.scale * (1.0 + 0.035 * m.flight.breath);

    let (body_r, body_g, body_b) = match m.state {
        BuddyState::Confirming => (COLOR_HOLD.0, COLOR_HOLD.1, COLOR_HOLD.2),
        BuddyState::Error => (COLOR_CUTAWAY.0, COLOR_CUTAWAY.1, COLOR_CUTAWAY.2),
        BuddyState::Thinking => (COLOR_SKY.0, COLOR_SKY.1, COLOR_SKY.2),
        BuddyState::Done => (COLOR_LANDED.0, COLOR_LANDED.1, COLOR_LANDED.2),
        BuddyState::Idle | BuddyState::Listening | BuddyState::Acting => {
            (COLOR_CANOPY.0, COLOR_CANOPY.1, COLOR_CANOPY.2)
        }
    };

    let _ = cr.save();
    cr.translate(cx, cy);

    // State-specific outer rings / halos (unrotated).
    match m.state {
        BuddyState::Listening => {
            let lv = (m.mic_level as f64).clamp(0.05, 1.0);
            cr.set_source_rgba(COLOR_CANOPY.0, COLOR_CANOPY.1, COLOR_CANOPY.2, 0.55);
            cr.set_line_width(1.6);
            cr.arc(0.0, 0.0, 11.0 * (1.0 + lv * 0.9), 0.0, TAU);
            let _ = cr.stroke();

            cr.set_source_rgba(COLOR_CANOPY.0, COLOR_CANOPY.1, COLOR_CANOPY.2, 0.24);
            cr.set_line_width(1.2);
            cr.arc(0.0, 0.0, 11.0 * (1.3 + lv * 1.3), 0.0, TAU);
            let _ = cr.stroke();
        }
        BuddyState::Thinking | BuddyState::Confirming => {
            let pulse = 0.5 + 0.5 * m.phase.sin();
            cr.set_source_rgba(body_r, body_g, body_b, 0.25 + 0.25 * pulse);
            cr.set_line_width(2.2);
            cr.arc(0.0, 0.0, 14.0 + 4.0 * pulse, 0.0, TAU);
            let _ = cr.stroke();
        }
        BuddyState::Acting => {
            cr.set_source_rgba(COLOR_CANOPY.0, COLOR_CANOPY.1, COLOR_CANOPY.2, 0.30);
            cr.set_line_width(2.5);
            cr.arc(0.0, 0.0, 13.5, 0.0, TAU);
            let _ = cr.stroke();
        }
        BuddyState::Done => {
            if let Some(started) = m.done_burst_started {
                let frac = (now.saturating_duration_since(started).as_secs_f64() / 0.6)
                    .clamp(0.0, 1.0);
                cr.set_source_rgba(
                    COLOR_LANDED.0,
                    COLOR_LANDED.1,
                    COLOR_LANDED.2,
                    0.55 * (1.0 - frac),
                );
                cr.set_line_width(2.0);
                cr.arc(0.0, 0.0, 11.0 * (0.6 + 1.6 * frac), 0.0, TAU);
                let _ = cr.stroke();
            }
        }
        _ => {}
    }

    // Apply flight tilt & scale.
    cr.rotate(m.flight.tilt_deg.to_radians());
    cr.scale(scale, scale);

    // Soft drop shadow behind the Drop.
    let _ = cr.save();
    cr.translate(0.0, 2.5);
    trace_drop_path(cr);
    cr.set_source_rgba(body_r * 0.4, body_g * 0.4, body_b * 0.4, 0.28);
    let _ = cr.fill();
    let _ = cr.restore();

    // Gradient body fill.
    let grad = cairo::LinearGradient::new(-10.0, -10.0, 9.0, 9.0);
    if matches!(
        m.state,
        BuddyState::Idle | BuddyState::Listening | BuddyState::Acting
    ) {
        grad.add_color_stop_rgba(0.0, COLOR_CANOPY_HI.0, COLOR_CANOPY_HI.1, COLOR_CANOPY_HI.2, 1.0);
        grad.add_color_stop_rgba(0.5, COLOR_CANOPY.0, COLOR_CANOPY.1, COLOR_CANOPY.2, 1.0);
        grad.add_color_stop_rgba(
            1.0,
            COLOR_CANOPY_DEEP.0,
            COLOR_CANOPY_DEEP.1,
            COLOR_CANOPY_DEEP.2,
            1.0,
        );
    } else {
        grad.add_color_stop_rgba(0.0, (body_r + 0.12).min(1.0), (body_g + 0.12).min(1.0), (body_b + 0.12).min(1.0), 1.0);
        grad.add_color_stop_rgba(1.0, body_r, body_g, body_b, 1.0);
    }
    trace_drop_path(cr);
    let _ = cr.set_source(&grad);
    let _ = cr.fill_preserve();

    // Specular glossy highlight ellipse.
    let _ = cr.save();
    cr.clip();
    cr.translate(-3.5, -3.5);
    cr.rotate(-45.0_f64.to_radians());
    cr.scale(4.5, 3.0);
    cr.arc(0.0, 0.0, 1.0, 0.0, TAU);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.34);
    let _ = cr.fill();
    let _ = cr.restore();

    // Crisp white outline.
    trace_drop_path(cr);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
    cr.set_line_width(1.6);
    let _ = cr.stroke();

    // Inner state glyph (pause bars, checkmark, or "!").
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.96);
    match m.state {
        BuddyState::Confirming => {
            rounded_rect_path(cr, -3.2, -3.5, 2.2, 7.0, 0.8);
            let _ = cr.fill();
            rounded_rect_path(cr, 1.0, -3.5, 2.2, 7.0, 0.8);
            let _ = cr.fill();
        }
        BuddyState::Error => {
            cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
            cr.set_font_size(11.0);
            cr.move_to(-2.2, 4.0);
            let _ = cr.show_text("!");
        }
        BuddyState::Done => {
            cr.set_line_width(2.0);
            cr.set_line_cap(cairo::LineCap::Round);
            cr.set_line_join(cairo::LineJoin::Round);
            cr.move_to(-3.5, 0.2);
            cr.line_to(-1.0, 2.8);
            cr.line_to(3.8, -2.6);
            let _ = cr.stroke();
        }
        _ => {}
    }

    let _ = cr.restore();
}

// ---------------------------------------------------------------------------
// Speech Bubble renderer matching BuddyViews.swift
// ---------------------------------------------------------------------------

fn wrap_lines(text: &str, max_chars: usize, max_lines: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        if cur.is_empty() {
            cur.push_str(word);
        } else if cur.chars().count() + 1 + word.chars().count() <= max_chars {
            cur.push(' ');
            cur.push_str(word);
        } else {
            lines.push(cur);
            if lines.len() >= max_lines {
                return lines;
            }
            cur = word.to_string();
        }
    }
    if !cur.is_empty() && lines.len() < max_lines {
        lines.push(cur);
    }
    lines
}

fn draw_speech_bubble(
    cr: &cairo::Context,
    text: &str,
    alpha: f64,
    buddy_pos: Point,
    screen_w: f64,
    screen_h: f64,
) {
    let lines = wrap_lines(text, 30, 4);
    if lines.is_empty() {
        return;
    }

    let _ = cr.save();
    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
    cr.set_font_size(13.0);

    let mut max_line_w = 0.0_f64;
    for line in &lines {
        if let Ok(ext) = cr.text_extents(line) {
            max_line_w = max_line_w.max(ext.width());
        }
    }

    let tail_w = 8.0;
    let pad_x = 12.0;
    let pad_y = 9.0;
    let line_h = 17.5;
    let bubble_w = (max_line_w + pad_x * 2.0 + tail_w).clamp(80.0, 264.0);
    let bubble_h = (lines.len() as f64) * line_h + pad_y * 2.0;

    let placement = bubble_rect(buddy_pos.x, buddy_pos.y, bubble_w, bubble_h, screen_w, screen_h);
    let r = placement.rect;
    let body_x = if placement.tail_on_left {
        r.x + tail_w
    } else {
        r.x
    };
    let body_w = r.w - tail_w;
    let lift_y = -4.0 * (1.0 - alpha);
    let body_y = r.y + lift_y;
    let cy = body_y + r.h * 0.5;

    // Frosted dark bubble surface.
    rounded_rect_path(cr, body_x, body_y, body_w, r.h, 12.0);
    cr.set_source_rgba(0.11, 0.12, 0.15, 0.90 * alpha);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.16 * alpha);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    // Directional tail pointing toward the buddy.
    cr.new_sub_path();
    if placement.tail_on_left {
        cr.move_to(body_x + 1.0, cy - 5.0);
        cr.line_to(r.x, cy);
        cr.line_to(body_x + 1.0, cy + 5.0);
    } else {
        cr.move_to(body_x + body_w - 1.0, cy - 5.0);
        cr.line_to(r.x + r.w, cy);
        cr.line_to(body_x + body_w - 1.0, cy + 5.0);
    }
    cr.close_path();
    cr.set_source_rgba(0.11, 0.12, 0.15, 0.90 * alpha);
    let _ = cr.fill();

    // Text lines.
    cr.set_source_rgba(0.95, 0.96, 0.98, alpha);
    for (idx, line) in lines.iter().enumerate() {
        let tx = body_x + pad_x;
        let ty = body_y + pad_y + 12.5 + (idx as f64) * line_h;
        cr.move_to(tx, ty);
        let _ = cr.show_text(line);
    }
    let _ = cr.restore();
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_color_handles_named_and_hex_values() {
        assert_eq!(parse_color(None), COLOR_CANOPY);
        assert_eq!(parse_color(Some("canopy")), COLOR_CANOPY);
        assert_eq!(parse_color(Some("AMBER")), COLOR_HOLD);
        assert_eq!(parse_color(Some("#00ff00")), (0.0, 1.0, 0.0, 1.0));
        let (r, g, b, a) = parse_color(Some("#ff000080"));
        assert!((r - 1.0).abs() < 1e-6);
        assert!(g.abs() < 1e-6);
        assert!(b.abs() < 1e-6);
        assert!((a - 128.0 / 255.0).abs() < 1e-3);
        assert_eq!(parse_color(Some("not-a-color")), COLOR_CANOPY);
    }

    #[test]
    fn agent_input_guard_blocks_recent_and_active_injection() {
        AGENT_INJECTING.store(false, Ordering::Release);
        LAST_AGENT_INPUT_MS.store(0, Ordering::Release);
        assert!(!is_recent_agent_input());

        mark_agent_input();
        assert!(is_recent_agent_input());

        // Simulate timestamp older than 120 ms window.
        let stale = now_epoch_ms().saturating_sub(AGENT_INPUT_GUARD_MS + 50);
        LAST_AGENT_INPUT_MS.store(stale, Ordering::Release);
        assert!(!is_recent_agent_input());

        // Active injection flag always blocks regardless of timestamp.
        AGENT_INJECTING.store(true, Ordering::Release);
        assert!(is_recent_agent_input());
        AGENT_INJECTING.store(false, Ordering::Release);
    }

    #[test]
    fn active_ink_and_bubble_fade_and_expire() {
        let t0 = Instant::now();
        let ink = ActiveInk {
            draw: InkDraw {
                shape: "highlight".to_string(),
                params: serde_json::json!({"x": 10, "y": 20, "w": 100, "h": 40}),
                color: Some("blue".to_string()),
                ttl_ms: Some(2000),
            },
            created: t0,
            ttl: Duration::from_secs(2),
        };
        assert!((ink.opacity_at(t0 + Duration::from_millis(500)) - 1.0).abs() < 1e-6);
        let fading = ink.opacity_at(t0 + Duration::from_millis(1600));
        assert!(fading > 0.0 && fading < 1.0);
        assert!(ink.is_expired_at(t0 + Duration::from_millis(2001)));

        let bubble = ActiveBubble::new("Hello from Freefall".to_string(), t0);
        assert!((bubble.opacity_at(t0 + Duration::from_secs(1)) - 1.0).abs() < 1e-6);
        assert!(bubble.is_expired_at(t0 + bubble.ttl + Duration::from_millis(10)));
    }
}
