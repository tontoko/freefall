//! Global keyboard shortcuts for Freefall on Linux (X11 and Wayland).
//!
//! Pure shortcut parsing, formatting, reserved-shortcut validation, and
//! hold-to-talk key auto-repeat filtering compile and test on any OS. The X11
//! (`x11rb`) and Wayland (`zbus` / `org.freedesktop.portal.GlobalShortcuts`)
//! backends are gated behind `#[cfg(target_os = "linux")]`.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;

use serde::{Deserialize, Serialize};

use crate::display::DisplayServer;

/// XDG Desktop Portal GlobalShortcuts IDs bound by Freefall.
pub const PORTAL_TALK_ID: &str = "freefall-talk";
pub const PORTAL_OPEN_ID: &str = "freefall-open";
pub const PORTAL_STOP_ID: &str = "freefall-stop";

/// Default push-to-talk keys, in `ShortcutSpec::format` form.
pub const DEFAULT_TALK: &str = "Alt+Super+Space";

/// X11 modifier mask bits (from X11/X.h, matching `xproto::ModMask`).
pub const X11_MOD_SHIFT: u16 = 1 << 0; // ShiftMask (0x0001)
pub const X11_MOD_LOCK: u16 = 1 << 1; // LockMask (CapsLock, 0x0002)
pub const X11_MOD_CTRL: u16 = 1 << 2; // ControlMask (0x0004)
pub const X11_MOD_ALT: u16 = 1 << 3; // Mod1Mask (Alt, 0x0008)
pub const X11_MOD_NUM: u16 = 1 << 4; // Mod2Mask (NumLock, 0x0010)
pub const X11_MOD_SUPER: u16 = 1 << 6; // Mod4Mask (Super/Logo, 0x0040)

/// Lock-modifier bitmask ignored when matching X11 shortcut state.
pub const X11_MOD_RELEVANT: u16 = X11_MOD_SHIFT | X11_MOD_CTRL | X11_MOD_ALT | X11_MOD_SUPER;

/// Maximum gap (ms) between a synthetic X11 `KeyRelease` and the following
/// `KeyPress` that belongs to the same auto-repeat cycle.
pub const REPEAT_WINDOW_MS: u32 = 20;

/// Modifier keys in canonical display order (`Ctrl`, `Alt`, `Super`, `Shift`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Modifier {
    Ctrl,
    Alt,
    Super,
    Shift,
}

impl Modifier {
    pub fn display_name(self) -> &'static str {
        match self {
            Modifier::Ctrl => "Ctrl",
            Modifier::Alt => "Alt",
            Modifier::Super => "Super",
            Modifier::Shift => "Shift",
        }
    }

    pub fn spoken_name(self) -> &'static str {
        match self {
            Modifier::Ctrl => "Control",
            Modifier::Alt => "Alt",
            Modifier::Super => "Super",
            Modifier::Shift => "Shift",
        }
    }

    /// Freedesktop XDG Shortcuts Specification modifier token.
    pub fn portal_name(self) -> &'static str {
        match self {
            Modifier::Ctrl => "CTRL",
            Modifier::Alt => "ALT",
            Modifier::Super => "LOGO",
            Modifier::Shift => "SHIFT",
        }
    }

    pub fn x11_mask(self) -> u16 {
        match self {
            Modifier::Ctrl => X11_MOD_CTRL,
            Modifier::Alt => X11_MOD_ALT,
            Modifier::Super => X11_MOD_SUPER,
            Modifier::Shift => X11_MOD_SHIFT,
        }
    }

    fn parse(token: &str) -> Option<Self> {
        match token.to_ascii_lowercase().as_str() {
            "ctrl" | "control" | "ctl" | "primary" | "rightctrl" | "rightcontrol" | "⌃" => {
                Some(Modifier::Ctrl)
            }
            "alt" | "option" | "opt" | "mod1" | "rightalt" | "rightoption" | "⌥" => {
                Some(Modifier::Alt)
            }
            "super" | "cmd" | "command" | "meta" | "win" | "logo" | "mod4" | "rightcmd"
            | "rightwin" | "rightsuper" | "⌘" => Some(Modifier::Super),
            "shift" | "rightshift" | "⇧" => Some(Modifier::Shift),
            _ => None,
        }
    }
}

/// Canonical metadata for a non-modifier key.
#[derive(Debug, Clone, Copy)]
struct KeyDef {
    canonical: &'static str,
    keysym: u32,
    portal: &'static str,
    aliases: &'static [&'static str],
}

const NAMED_KEYS: &[KeyDef] = &[
    KeyDef { canonical: "Space", keysym: 0x0020, portal: "space", aliases: &["space", "spacebar"] },
    KeyDef { canonical: "Return", keysym: 0xff0d, portal: "Return", aliases: &["return", "enter", "ret", "↩"] },
    KeyDef { canonical: "Tab", keysym: 0xff09, portal: "Tab", aliases: &["tab"] },
    KeyDef { canonical: "Escape", keysym: 0xff1b, portal: "Escape", aliases: &["escape", "esc"] },
    KeyDef { canonical: "Backspace", keysym: 0xff08, portal: "BackSpace", aliases: &["backspace", "bksp"] },
    KeyDef { canonical: "Delete", keysym: 0xffff, portal: "Delete", aliases: &["delete", "del", "forwarddelete"] },
    KeyDef { canonical: "Print", keysym: 0xff61, portal: "Print", aliases: &["print", "printscreen", "prtsc", "sysreq", "sys_req"] },
    KeyDef { canonical: "Insert", keysym: 0xff63, portal: "Insert", aliases: &["insert", "ins"] },
    KeyDef { canonical: "Home", keysym: 0xff50, portal: "Home", aliases: &["home"] },
    KeyDef { canonical: "End", keysym: 0xff57, portal: "End", aliases: &["end"] },
    KeyDef { canonical: "PageUp", keysym: 0xff55, portal: "Page_Up", aliases: &["pageup", "pgup", "page_up"] },
    KeyDef { canonical: "PageDown", keysym: 0xff56, portal: "Page_Down", aliases: &["pagedown", "pgdn", "page_down"] },
    KeyDef { canonical: "Left", keysym: 0xff51, portal: "Left", aliases: &["left", "arrowleft"] },
    KeyDef { canonical: "Up", keysym: 0xff52, portal: "Up", aliases: &["up", "arrowup"] },
    KeyDef { canonical: "Right", keysym: 0xff53, portal: "Right", aliases: &["right", "arrowright"] },
    KeyDef { canonical: "Down", keysym: 0xff54, portal: "Down", aliases: &["down", "arrowdown"] },
    KeyDef { canonical: "-", keysym: 0x002d, portal: "minus", aliases: &["-", "minus"] },
    KeyDef { canonical: "=", keysym: 0x003d, portal: "equal", aliases: &["=", "equal", "equals"] },
    KeyDef { canonical: "[", keysym: 0x005b, portal: "bracketleft", aliases: &["[", "bracketleft"] },
    KeyDef { canonical: "]", keysym: 0x005d, portal: "bracketright", aliases: &["]", "bracketright"] },
    KeyDef { canonical: "\\", keysym: 0x005c, portal: "backslash", aliases: &["\\", "backslash"] },
    KeyDef { canonical: ";", keysym: 0x003b, portal: "semicolon", aliases: &[";", "semicolon"] },
    KeyDef { canonical: "'", keysym: 0x0027, portal: "apostrophe", aliases: &["'", "quote", "apostrophe"] },
    KeyDef { canonical: ",", keysym: 0x002c, portal: "comma", aliases: &[",", "comma"] },
    KeyDef { canonical: ".", keysym: 0x002e, portal: "period", aliases: &[".", "period"] },
    KeyDef { canonical: "/", keysym: 0x002f, portal: "slash", aliases: &["/", "slash"] },
    KeyDef { canonical: "`", keysym: 0x0060, portal: "grave", aliases: &["`", "backtick", "grave"] },
];

fn normalize_key(raw: &str) -> Option<(String, u32, String)> {
    let low = raw.trim().to_ascii_lowercase();
    if low.is_empty() {
        return None;
    }
    for def in NAMED_KEYS {
        if def.aliases.contains(&low.as_str()) {
            return Some((def.canonical.to_string(), def.keysym, def.portal.to_string()));
        }
    }
    if let Some(rest) = low.strip_prefix('f') {
        if let Ok(n) = rest.parse::<u32>() {
            if (1..=20).contains(&n) {
                let name = format!("F{n}");
                return Some((name.clone(), 0xffbe + n - 1, name));
            }
        }
    }
    let mut chars = low.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii_alphabetic() {
            let upper = c.to_ascii_uppercase().to_string();
            let lower = c.to_ascii_lowercase();
            return Some((upper, lower as u32, lower.to_string()));
        }
        if c.is_ascii_digit() {
            let s = c.to_string();
            return Some((s.clone(), c as u32, s));
        }
    }
    None
}

/// A parsed global keyboard shortcut: zero or more modifiers plus one key.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ShortcutSpec {
    /// Sorted, deduplicated modifiers in canonical order (`Ctrl`, `Alt`, `Super`, `Shift`).
    pub modifiers: Vec<Modifier>,
    /// Canonical key name (`"Space"`, `"F"`, `"F12"`, `"Delete"`, etc.).
    pub key: String,
}

impl ShortcutSpec {
    /// Parse a shortcut string such as `"Ctrl+Space"`, `"Super+Shift+F"`,
    /// `"ctrl + alt + del"`, or `"F8"`.
    pub fn parse(input: &str) -> Result<Self, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err("shortcut cannot be empty".into());
        }
        let mut modifiers = Vec::new();
        let mut key: Option<String> = None;

        for raw_part in trimmed.split('+') {
            let part = raw_part.trim();
            if part.is_empty() {
                return Err(format!("invalid shortcut syntax: {input:?}"));
            }
            if let Some(m) = Modifier::parse(part) {
                if !modifiers.contains(&m) {
                    modifiers.push(m);
                }
            } else if key.is_some() {
                return Err(format!("shortcut has more than one non-modifier key: {input:?}"));
            } else if let Some((canonical, _, _)) = normalize_key(part) {
                key = Some(canonical);
            } else {
                return Err(format!("unknown key in shortcut: {part:?}"));
            }
        }

        let Some(key) = key else {
            return Err(format!("shortcut needs a non-modifier key: {input:?}"));
        };
        modifiers.sort();
        Ok(ShortcutSpec { modifiers, key })
    }

    /// Canonical display representation, e.g. `"Ctrl+Space"`, `"Super+Shift+F"`.
    pub fn format(&self) -> String {
        let mut parts: Vec<&str> = self.modifiers.iter().map(|m| m.display_name()).collect();
        parts.push(&self.key);
        parts.join("+")
    }

    /// Accessible spoken description (mirrors macOS `Shortcut.words`), e.g.
    /// `"Control and Space"`, `"Super, Shift and F"`.
    pub fn words(&self) -> String {
        let mut parts: Vec<&str> = self.modifiers.iter().map(|m| m.spoken_name()).collect();
        parts.push(&self.key);
        if parts.len() == 1 {
            return parts[0].to_string();
        }
        let last = parts.pop().unwrap();
        format!("{} and {}", parts.join(", "), last)
    }

    /// Push-to-talk default: hold `Alt+Super+Space`. Not macOS's `Ctrl+Space`,
    /// which Fcitx and IBus use to switch the input method on Linux.
    pub fn default_talk() -> Self {
        Self::parse(DEFAULT_TALK).expect("valid default talk shortcut")
    }

    /// Fallback talk shortcut (mirrors macOS `SystemShortcuts.fallbackTalk`).
    pub fn fallback_talk() -> Self {
        Self::parse("Ctrl+Shift+Space").expect("valid fallback talk shortcut")
    }

    /// Open command box default on Linux: `Super+Shift+F` (matches `AppSettings::default`).
    pub fn default_open() -> Self {
        Self::parse("Super+Shift+F").expect("valid default open shortcut")
    }

    /// True if the primary key is a function key (`F1`..=`F20`).
    pub fn is_function_key(&self) -> bool {
        self.key
            .strip_prefix('F')
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(|n| (1..=20).contains(&n))
    }

    pub fn is_escape(&self) -> bool {
        self.key == "Escape"
    }

    pub fn is_print(&self) -> bool {
        self.key == "Print"
    }

    /// X11 keysym for the primary key.
    pub fn x11_keysym(&self) -> u32 {
        normalize_key(&self.key).map(|(_, sym, _)| sym).unwrap_or(0)
    }

    /// Combined X11 modifier mask (`Shift`, `Ctrl`, `Alt`, `Super`).
    pub fn x11_mod_mask(&self) -> u16 {
        self.modifiers.iter().fold(0u16, |acc, m| acc | m.x11_mask())
    }

    /// Trigger string formatted for `org.freedesktop.portal.GlobalShortcuts`
    /// (`preferred_trigger`, e.g. `"CTRL+space"`, `"LOGO+SHIFT+f"`, `"LOGO+Escape"`).
    pub fn to_portal_trigger(&self) -> String {
        let mut parts: Vec<String> = self
            .modifiers
            .iter()
            .map(|m| m.portal_name().to_string())
            .collect();
        let portal_key = normalize_key(&self.key)
            .map(|(_, _, p)| p)
            .unwrap_or_else(|| self.key.clone());
        parts.push(portal_key);
        parts.join("+")
    }
}

impl fmt::Display for ShortcutSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format())
    }
}

/// A validation finding for a chosen shortcut (mirrors macOS `ShortcutRules.Conflict`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutConflict {
    pub message: String,
    /// When `true`, Settings must refuse this shortcut; when `false`, show a warning only.
    pub blocking: bool,
}

struct ReservedEntry {
    combo: &'static str,
    name: &'static str,
    blocking: bool,
}

/// Reserved Linux desktop & universal application shortcuts (mirrors macOS `ShortcutRules.known`).
const RESERVED_SHORTCUTS: &[ReservedEntry] = &[
    // Desktop / window manager reserved
    ReservedEntry { combo: "Alt+Tab", name: "switching windows", blocking: true },
    ReservedEntry { combo: "Alt+Shift+Tab", name: "switching windows", blocking: true },
    ReservedEntry { combo: "Super+Tab", name: "the desktop app switcher", blocking: true },
    ReservedEntry { combo: "Super+Shift+Tab", name: "the desktop app switcher", blocking: true },
    ReservedEntry { combo: "Super+L", name: "Lock Screen", blocking: true },
    ReservedEntry { combo: "Ctrl+Alt+Delete", name: "System / Log Out", blocking: true },
    ReservedEntry { combo: "Ctrl+Alt+Backspace", name: "restarting the display server", blocking: true },
    ReservedEntry { combo: "Ctrl+Alt+L", name: "Lock Screen", blocking: true },
    ReservedEntry { combo: "Ctrl+Alt+T", name: "opening a terminal", blocking: true },
    ReservedEntry { combo: "Alt+F4", name: "Close Window", blocking: true },
    ReservedEntry { combo: "Alt+F2", name: "Run Command", blocking: true },
    ReservedEntry { combo: "Alt+Space", name: "the window menu", blocking: true },
    // Universal app shortcuts (Linux Ctrl equivalent of macOS Cmd shortcuts)
    ReservedEntry { combo: "Ctrl+C", name: "Copy", blocking: true },
    ReservedEntry { combo: "Ctrl+V", name: "Paste", blocking: true },
    ReservedEntry { combo: "Ctrl+X", name: "Cut", blocking: true },
    ReservedEntry { combo: "Ctrl+Z", name: "Undo", blocking: true },
    ReservedEntry { combo: "Ctrl+Shift+Z", name: "Redo", blocking: true },
    ReservedEntry { combo: "Ctrl+Y", name: "Redo", blocking: true },
    ReservedEntry { combo: "Ctrl+A", name: "Select All", blocking: true },
    ReservedEntry { combo: "Ctrl+S", name: "Save", blocking: true },
    ReservedEntry { combo: "Ctrl+P", name: "Print", blocking: true },
    ReservedEntry { combo: "Ctrl+N", name: "New", blocking: true },
    ReservedEntry { combo: "Ctrl+O", name: "Open", blocking: true },
    ReservedEntry { combo: "Ctrl+F", name: "Find", blocking: true },
    ReservedEntry { combo: "Ctrl+T", name: "New Tab", blocking: true },
    ReservedEntry { combo: "Ctrl+W", name: "Close Tab or Window", blocking: true },
    ReservedEntry { combo: "Ctrl+Q", name: "Quit", blocking: true },
    // Non-blocking warnings (mirrors macOS input-source warning on Ctrl+Space)
    ReservedEntry {
        combo: "Ctrl+Space",
        name: "switching the keyboard input method (IBus/Fcitx) when multiple layouts are enabled",
        blocking: false,
    },
    ReservedEntry {
        combo: "Super+Space",
        name: "switching the keyboard layout on GNOME/KDE",
        blocking: false,
    },
];

/// Validate a shortcut against reserved Linux desktop keys, typing safety, and
/// other Freefall shortcuts (`others`). Returns `None` when completely clear.
pub fn validate_shortcut(spec: &ShortcutSpec, others: &[ShortcutSpec]) -> Option<ShortcutConflict> {
    if spec.is_escape() {
        return Some(ShortcutConflict {
            message: "Esc is kept for stopping: Esc twice always stops everything.".into(),
            blocking: true,
        });
    }
    if spec.is_print() {
        return Some(ShortcutConflict {
            message: format!("{} is reserved by the desktop for Screenshots / SysRq.", spec.format()),
            blocking: true,
        });
    }
    if others.contains(spec) {
        return Some(ShortcutConflict {
            message: format!(
                "{} is already a Freefall shortcut. Each one needs its own keys.",
                spec.format()
            ),
            blocking: true,
        });
    }
    // Virtual console switching: Ctrl+Alt+F1..F12
    if spec.is_function_key()
        && spec.modifiers.len() == 2
        && spec.modifiers.contains(&Modifier::Ctrl)
        && spec.modifiers.contains(&Modifier::Alt)
    {
        if let Some(n) = spec.key.strip_prefix('F').and_then(|s| s.parse::<u32>().ok()) {
            if (1..=12).contains(&n) {
                return Some(ShortcutConflict {
                    message: format!(
                        "{} is reserved by Linux for switching virtual consoles (TTY).",
                        spec.format()
                    ),
                    blocking: true,
                });
            }
        }
    }
    let has_strong_mod = spec.modifiers.iter().any(|m| *m != Modifier::Shift);
    if !has_strong_mod && !spec.is_function_key() {
        return Some(ShortcutConflict {
            message: "Add Ctrl, Alt, or Super so normal typing never triggers it.".into(),
            blocking: true,
        });
    }
    for entry in RESERVED_SHORTCUTS {
        if let Ok(known) = ShortcutSpec::parse(entry.combo) {
            if &known == spec {
                return Some(ShortcutConflict {
                    message: format!("{} is used by the desktop for {}.", spec.format(), entry.name),
                    blocking: entry.blocking,
                });
            }
        }
    }
    None
}

/// True when Settings may save `spec` (no blocking conflict).
pub fn is_allowed(spec: &ShortcutSpec, others: &[ShortcutSpec]) -> bool {
    !validate_shortcut(spec, others).is_some_and(|c| c.blocking)
}

/// High-level events emitted by the global shortcut listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalShortcutEvent {
    TalkPressed,
    TalkReleased,
    OpenPopover,
    StopAll,
}

/// Which global shortcut slot a low-level key or portal event belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutAction {
    Talk,
    Open,
    Stop,
}

/// Pure key auto-repeat filter for X11 global shortcuts.
///
/// Handles both:
/// 1. Detectable auto-repeat (repeated `KeyPress` while already held).
/// 2. Classic X11 synthetic auto-repeat pairs (`KeyRelease(k, t)` immediately
///    followed by `KeyPress(k, t)` with the same keycode and timestamp).
#[derive(Debug, Default)]
pub struct RepeatFilter {
    talk_held: bool,
    talk_keycode: Option<u8>,
    pending_talk_release: Option<(u8, u32)>,
    open_held: bool,
    stop_held: bool,
}

impl RepeatFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_talk_held(&self) -> bool {
        self.talk_held
    }

    pub fn has_pending_release(&self) -> bool {
        self.pending_talk_release.is_some()
    }

    /// Process a key press for `action`. Returns an event only on the initial
    /// press (never on auto-repeat).
    pub fn on_press(
        &mut self,
        action: ShortcutAction,
        keycode: u8,
        time_ms: u32,
    ) -> Option<GlobalShortcutEvent> {
        match action {
            ShortcutAction::Talk => {
                // Cancel a synthetic X11 auto-repeat KeyRelease/KeyPress pair.
                if let Some((rel_code, rel_time)) = self.pending_talk_release {
                    if rel_code == keycode && time_ms.wrapping_sub(rel_time) <= REPEAT_WINDOW_MS {
                        self.pending_talk_release = None;
                        return None;
                    }
                }
                if self.talk_held {
                    return None;
                }
                self.talk_held = true;
                self.talk_keycode = Some(keycode);
                self.pending_talk_release = None;
                Some(GlobalShortcutEvent::TalkPressed)
            }
            ShortcutAction::Open => {
                if self.open_held {
                    return None;
                }
                self.open_held = true;
                Some(GlobalShortcutEvent::OpenPopover)
            }
            ShortcutAction::Stop => {
                if self.stop_held {
                    return None;
                }
                self.stop_held = true;
                Some(GlobalShortcutEvent::StopAll)
            }
        }
    }

    /// Process a key release for `action`.
    ///
    /// For `Talk`, this defers emitting `TalkReleased` until `flush_pending`
    /// confirms no matching synthetic X11 auto-repeat `KeyPress` immediately
    /// followed. Call `force_release_talk` when the caller has already verified
    /// (e.g. via X11 `query_keymap`) that the key is physically up.
    pub fn on_release(&mut self, action: ShortcutAction, keycode: u8, time_ms: u32) {
        match action {
            ShortcutAction::Talk => {
                if self.talk_held && self.talk_keycode == Some(keycode) {
                    self.pending_talk_release = Some((keycode, time_ms));
                }
            }
            ShortcutAction::Open => {
                self.open_held = false;
            }
            ShortcutAction::Stop => {
                self.stop_held = false;
            }
        }
    }

    /// Emit `TalkReleased` if a pending talk release has aged past `REPEAT_WINDOW_MS`.
    pub fn flush_pending(&mut self, now_ms: u32) -> Option<GlobalShortcutEvent> {
        let (_, rel_time) = self.pending_talk_release?;
        if now_ms.wrapping_sub(rel_time) > REPEAT_WINDOW_MS {
            self.force_release_talk()
        } else {
            None
        }
    }

    /// Immediately emit `TalkReleased` if talk is currently held (used when
    /// `query_keymap` or shutdown confirms the key is no longer pressed).
    pub fn force_release_talk(&mut self) -> Option<GlobalShortcutEvent> {
        if self.talk_held {
            self.talk_held = false;
            self.talk_keycode = None;
            self.pending_talk_release = None;
            Some(GlobalShortcutEvent::TalkReleased)
        } else {
            self.pending_talk_release = None;
            None
        }
    }
}

/// The requested shortcuts the desktop bound to no keys (missing from its
/// answer, or with an empty `trigger_description`), by their display name.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn unbound_names(requested: &[&str], bound: &[(String, String)]) -> Vec<String> {
    requested
        .iter()
        .filter(|id| !bound.iter().any(|(b, keys)| b == *id && !keys.trim().is_empty()))
        .map(|id| match *id {
            PORTAL_TALK_ID => "push to talk".to_string(),
            PORTAL_OPEN_ID => "open Freefall".to_string(),
            PORTAL_STOP_ID => "stop".to_string(),
            other => other.to_string(),
        })
        .collect()
}

/// Map a Freedesktop `GlobalShortcuts` portal signal (`Activated`/`Deactivated`)
/// and shortcut ID to a `GlobalShortcutEvent`.
pub fn portal_signal_to_event(member: &str, shortcut_id: &str) -> Option<GlobalShortcutEvent> {
    match (member, shortcut_id) {
        ("Activated", PORTAL_TALK_ID) => Some(GlobalShortcutEvent::TalkPressed),
        ("Deactivated", PORTAL_TALK_ID) => Some(GlobalShortcutEvent::TalkReleased),
        ("Activated", PORTAL_OPEN_ID) => Some(GlobalShortcutEvent::OpenPopover),
        ("Activated", PORTAL_STOP_ID) => Some(GlobalShortcutEvent::StopAll),
        _ => None,
    }
}

/// Which runtime backend is active for `GlobalShortcutManager`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutBackend {
    X11,
    Wayland,
    /// No graphical display or shortcut backend available (graceful degradation).
    None,
}

/// A started Wayland portal session. Dropping it stops the listener and closes
/// the session, also when nobody picked the result up any more.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct WaylandSession {
    stop_flag: Arc<AtomicBool>,
    close: Option<Box<dyn FnOnce() + Send>>,
    /// Shortcuts the desktop registered without any keys.
    unbound: Vec<String>,
}

impl Drop for WaylandSession {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(close) = self.close.take() {
            close();
        }
    }
}

/// Manages the background global shortcut listener thread.
///
/// Automatically stops the background listener and releases grabs / closes the
/// portal session when dropped.
pub struct GlobalShortcutManager {
    backend: ShortcutBackend,
    warning: Option<String>,
    stop_flag: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// The Wayland portal may show a dialog: its answer arrives here.
    pending: Option<Receiver<Result<WaylandSession, String>>>,
    session: Option<WaylandSession>,
}

const PENDING_NOTICE: &str = "Your desktop is asking to allow Freefall's shortcuts. Look for its dialog.";

/// What to tell the user when the desktop registered shortcuts without keys.
fn unbound_warning(unbound: &[String]) -> Option<String> {
    (!unbound.is_empty()).then(|| {
        format!(
            "No keys are set for: {}. Choose them in your desktop's shortcut settings, under Freefall.",
            unbound.join(", ")
        )
    })
}

impl GlobalShortcutManager {
    /// Start listening for global shortcuts (`talk`, optional `open`, optional `stop`).
    ///
    /// Detects X11 vs Wayland via `crate::display::detect` and gracefully degrades
    /// to an inactive manager (recording the reason in [`Self::warning`]) if no
    /// display server or portal backend is available.
    pub fn start(
        talk: ShortcutSpec,
        open: Option<ShortcutSpec>,
        stop: Option<ShortcutSpec>,
        tx: Sender<GlobalShortcutEvent>,
    ) -> Self {
        let server = crate::display::detect(&|k| std::env::var(k).ok());
        Self::start_for_server(server, talk, open, stop, tx)
    }

    fn inactive(warning: impl Into<String>) -> Self {
        Self {
            backend: ShortcutBackend::None,
            warning: Some(warning.into()),
            stop_flag: Arc::new(AtomicBool::new(true)),
            thread: None,
            pending: None,
            session: None,
        }
    }

    /// Run a portal bind off the caller's thread: the desktop may wait up to
    /// 120 s for the user's answer, and the caller is the GTK main loop.
    fn in_background(bind: impl FnOnce() -> Result<WaylandSession, String> + Send + 'static) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("freefall-shortcut-bind".into())
            .spawn(move || {
                let _ = tx.send(bind());
            });
        match spawned {
            Ok(_) => Self {
                backend: ShortcutBackend::Wayland,
                warning: None,
                stop_flag: Arc::new(AtomicBool::new(false)),
                thread: None,
                pending: Some(rx),
                session: None,
            },
            Err(err) => Self::inactive(format!("shortcut thread: {err}")),
        }
    }

    /// Take the desktop's answer if it has arrived. Never blocks.
    pub fn poll(&mut self) {
        let Some(rx) = &self.pending else { return };
        let answer = match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("the shortcut thread ended".into()),
            Ok(answer) => answer,
        };
        self.pending = None;
        match answer {
            Ok(session) => {
                self.warning = unbound_warning(&session.unbound);
                self.session = Some(session);
            }
            Err(err) => *self = Self::inactive(format!("Global shortcuts are off: {err}")),
        }
    }

    /// What the user should know now: a dialog is waiting, or keys are missing.
    pub fn notice(&self) -> Option<&str> {
        if self.pending.is_some() {
            Some(PENDING_NOTICE)
        } else {
            self.warning()
        }
    }

    #[cfg(target_os = "linux")]
    fn start_for_server(
        server: DisplayServer,
        talk: ShortcutSpec,
        open: Option<ShortcutSpec>,
        stop: Option<ShortcutSpec>,
        tx: Sender<GlobalShortcutEvent>,
    ) -> Self {
        match server {
            DisplayServer::X11 => match x11_backend::start(talk, open, stop, tx) {
                Ok((stop_flag, thread)) => Self {
                    backend: ShortcutBackend::X11,
                    warning: None,
                    stop_flag,
                    thread: Some(thread),
                    pending: None,
                    session: None,
                },
                Err(err) => Self::inactive(format!("X11 global shortcuts unavailable: {err}")),
            },
            DisplayServer::Wayland => Self::in_background(move || wayland_backend::start(talk, open, stop, tx)),
            DisplayServer::None => {
                Self::inactive("no graphical display detected (DISPLAY / WAYLAND_DISPLAY unset)")
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn start_for_server(
        _server: DisplayServer,
        _talk: ShortcutSpec,
        _open: Option<ShortcutSpec>,
        _stop: Option<ShortcutSpec>,
        _tx: Sender<GlobalShortcutEvent>,
    ) -> Self {
        Self::inactive("Linux global shortcut backends are only available on Linux")
    }

    pub fn backend(&self) -> ShortcutBackend {
        self.backend
    }

    pub fn is_active(&self) -> bool {
        self.backend != ShortcutBackend::None && !self.stop_flag.load(Ordering::Relaxed)
    }

    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    /// Signal the background listener to stop and release resources.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.pending = None;
        self.session = None;
        if let Some(handle) = self.thread.take() {
            if handle.thread().id() != std::thread::current().id() {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for GlobalShortcutManager {
    fn drop(&mut self) {
        self.stop();
    }
}

// ------------------------------------------------------------------ Linux X11 backend

#[cfg(target_os = "linux")]
mod x11_backend {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Sender;
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{ConnectionExt as _, GrabMode, ModMask, Window};
    use x11rb::rust_connection::RustConnection;

    use super::{
        GlobalShortcutEvent, RepeatFilter, ShortcutAction, ShortcutSpec, X11_MOD_LOCK,
        X11_MOD_NUM, X11_MOD_RELEVANT,
    };

    const LOCK_VARIANTS: [u16; 4] = [0, X11_MOD_LOCK, X11_MOD_NUM, X11_MOD_LOCK | X11_MOD_NUM];

    struct GrabbedKey {
        action: ShortcutAction,
        keycode: u8,
        mod_mask: u16,
    }

    fn keycodes_for_keysym(conn: &RustConnection, keysym: u32) -> Result<Vec<u8>, String> {
        let min = conn.setup().min_keycode;
        let max = conn.setup().max_keycode;
        let reply = conn
            .get_keyboard_mapping(min, max.saturating_sub(min).saturating_add(1))
            .map_err(|e| format!("x11 get_keyboard_mapping: {e}"))?
            .reply()
            .map_err(|e| format!("x11 get_keyboard_mapping reply: {e}"))?;
        let per = (reply.keysyms_per_keycode as usize).max(1);
        let mut codes = Vec::new();
        for (i, chunk) in reply.keysyms.chunks(per).enumerate() {
            if chunk.first() == Some(&keysym) || chunk.get(1) == Some(&keysym) {
                codes.push(min.saturating_add(i as u8));
            }
        }
        Ok(codes)
    }

    fn grab_spec(
        conn: &RustConnection,
        root: Window,
        action: ShortcutAction,
        spec: &ShortcutSpec,
        out: &mut Vec<GrabbedKey>,
    ) -> Result<(), String> {
        let sym = spec.x11_keysym();
        if sym == 0 {
            return Err(format!("no X11 keysym for {}", spec.format()));
        }
        let codes = keycodes_for_keysym(conn, sym)?;
        if codes.is_empty() {
            return Err(format!("key {} is not mapped in current X11 keymap", spec.format()));
        }
        let base_mask = spec.x11_mod_mask();
        for keycode in codes {
            for variant in LOCK_VARIANTS {
                let mask = ModMask::from(base_mask | variant);
                conn.grab_key(false, root, mask, keycode, GrabMode::ASYNC, GrabMode::ASYNC)
                    .map_err(|e| format!("x11 grab_key {}: {e}", spec.format()))?;
            }
            out.push(GrabbedKey {
                action,
                keycode,
                mod_mask: base_mask,
            });
        }
        Ok(())
    }

    fn ungrab_all(conn: &RustConnection, root: Window, grabs: &[GrabbedKey]) {
        for g in grabs {
            for variant in LOCK_VARIANTS {
                let mask = ModMask::from(g.mod_mask | variant);
                let _ = conn.ungrab_key(g.keycode, root, mask);
            }
        }
        let _ = conn.flush();
    }

    fn is_key_physically_down(conn: &RustConnection, keycode: u8) -> bool {
        let Ok(cookie) = conn.query_keymap() else {
            return false;
        };
        let Ok(reply) = cookie.reply() else {
            return false;
        };
        let byte_idx = (keycode / 8) as usize;
        let bit = 1u8 << (keycode % 8);
        reply.keys.get(byte_idx).is_some_and(|b| (b & bit) != 0)
    }

    fn match_grab(grabs: &[GrabbedKey], keycode: u8, state_bits: u16) -> Option<ShortcutAction> {
        let clean = state_bits & X11_MOD_RELEVANT;
        grabs
            .iter()
            .find(|g| g.keycode == keycode && g.mod_mask == clean)
            .map(|g| g.action)
    }

    pub fn start(
        talk: ShortcutSpec,
        open: Option<ShortcutSpec>,
        stop: Option<ShortcutSpec>,
        tx: Sender<GlobalShortcutEvent>,
    ) -> Result<(Arc<AtomicBool>, JoinHandle<()>), String> {
        let (conn, screen) =
            RustConnection::connect(None).map_err(|e| format!("x11 connect: {e}"))?;
        let root = conn.setup().roots[screen].root;

        let mut grabs = Vec::new();
        grab_spec(&conn, root, ShortcutAction::Talk, &talk, &mut grabs)?;
        if let Some(ref open_spec) = open {
            let _ = grab_spec(&conn, root, ShortcutAction::Open, open_spec, &mut grabs);
        }
        if let Some(ref stop_spec) = stop {
            let _ = grab_spec(&conn, root, ShortcutAction::Stop, stop_spec, &mut grabs);
        }
        conn.flush().map_err(|e| format!("x11 flush: {e}"))?;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop_flag);

        let handle = thread::Builder::new()
            .name("freefall-x11-shortcuts".into())
            .spawn(move || {
                let mut filter = RepeatFilter::new();
                let started = Instant::now();
                let mut last_event_ms: u32 = 0;

                while !flag.load(Ordering::Relaxed) {
                    let mut had_event = false;
                    loop {
                        match conn.poll_for_event() {
                            Ok(Some(ev)) => {
                                had_event = true;
                                match ev {
                                    Event::KeyPress(kp) => {
                                        last_event_ms = kp.time;
                                        let state = u16::from(kp.state);
                                        if let Some(action) = match_grab(&grabs, kp.detail, state) {
                                            if let Some(out) =
                                                filter.on_press(action, kp.detail, kp.time)
                                            {
                                                if tx.send(out).is_err() {
                                                    ungrab_all(&conn, root, &grabs);
                                                    return;
                                                }
                                            }
                                        }
                                    }
                                    Event::KeyRelease(kr) => {
                                        last_event_ms = kr.time;
                                        let state = u16::from(kr.state);
                                        if let Some(action) = match_grab(&grabs, kr.detail, state) {
                                            filter.on_release(action, kr.detail, kr.time);
                                        } else if filter.is_talk_held()
                                            && grabs.iter().any(|g| {
                                                g.action == ShortcutAction::Talk
                                                    && g.keycode == kr.detail
                                            })
                                        {
                                            // User released the modifier before the primary key.
                                            filter.on_release(
                                                ShortcutAction::Talk,
                                                kr.detail,
                                                kr.time,
                                            );
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            Ok(None) => break,
                            Err(_) => {
                                ungrab_all(&conn, root, &grabs);
                                return;
                            }
                        }
                    }

                    // If a talk KeyRelease is pending and no immediate synthetic
                    // KeyPress arrived in the same X11 flush, confirm via keymap
                    // or repeat-window timeout.
                    if filter.has_pending_release() {
                        let talk_still_down = grabs
                            .iter()
                            .filter(|g| g.action == ShortcutAction::Talk)
                            .any(|g| is_key_physically_down(&conn, g.keycode));
                        let released = if !talk_still_down {
                            filter.force_release_talk()
                        } else {
                            let elapsed_ms = started.elapsed().as_millis() as u32;
                            filter.flush_pending(last_event_ms.max(elapsed_ms))
                        };
                        if let Some(out) = released {
                            if tx.send(out).is_err() {
                                ungrab_all(&conn, root, &grabs);
                                return;
                            }
                        }
                    }

                    if !had_event {
                        thread::sleep(Duration::from_millis(10));
                    }
                }

                ungrab_all(&conn, root, &grabs);
            })
            .map_err(|e| format!("spawn x11 shortcuts thread: {e}"))?;

        Ok((stop_flag, handle))
    }
}

// ------------------------------------------------------------------ Linux Wayland backend

#[cfg(target_os = "linux")]
mod wayland_backend {
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Sender;
    use std::thread;
    use std::time::Duration;

    use zbus::blocking::Connection;
    use zbus::proxy::CacheProperties;
    use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

    use crate::monitor;
    use crate::portal::{self, DESTINATION, OBJECT};

    use super::{
        GlobalShortcutEvent, PORTAL_OPEN_ID, PORTAL_STOP_ID, PORTAL_TALK_ID, ShortcutSpec,
        WaylandSession, portal_signal_to_event, unbound_names,
    };

    const GS_IFACE: &str = "org.freedesktop.portal.GlobalShortcuts";
    const CALL_TIMEOUT: Duration = Duration::from_secs(10);
    const RESPONSE_TIMEOUT: Duration = Duration::from_secs(120);

    type Options<'a> = HashMap<&'a str, Value<'a>>;

    fn portal_request<B>(
        conn: &Connection,
        method: &str,
        token: &str,
        body: &B,
    ) -> Result<HashMap<String, OwnedValue>, String>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        let unique = conn
            .unique_name()
            .ok_or("no unique name on session bus")?
            .to_string();
        let req_path = portal::request_path(&unique, token);
        let proxy = zbus::blocking::proxy::Builder::<zbus::blocking::Proxy>::new(conn)
            .destination(DESTINATION)
            .map_err(|e| format!("portal proxy dest: {e}"))?
            .path(req_path)
            .map_err(|e| format!("portal proxy path: {e}"))?
            .interface("org.freedesktop.portal.Request")
            .map_err(|e| format!("portal proxy iface: {e}"))?
            .cache_properties(CacheProperties::No)
            .build()
            .map_err(|e| format!("portal proxy build: {e}"))?;

        let mut responses = proxy
            .receive_signal("Response")
            .map_err(|e| format!("portal receive Response: {e}"))?;
        let (tx, rx) = std::sync::mpsc::channel();
        thread::Builder::new()
            .name("freefall-gs-response".into())
            .spawn(move || {
                let _ = tx.send(responses.next());
            })
            .map_err(|e| format!("spawn portal response thread: {e}"))?;

        conn.call_method(Some(DESTINATION), OBJECT, Some(GS_IFACE), method, body)
            .map_err(|e| format!("portal {method}: {e}"))?;

        let msg = match rx.recv_timeout(RESPONSE_TIMEOUT) {
            Ok(Some(msg)) => msg,
            Ok(None) => return Err("the GlobalShortcuts portal closed".into()),
            Err(_) => {
                return Err(format!(
                    "GlobalShortcuts portal did not answer {method} within {} s",
                    RESPONSE_TIMEOUT.as_secs()
                ));
            }
        };
        let (code, results): (u32, HashMap<String, OwnedValue>) = msg
            .body()
            .deserialize()
            .map_err(|e| format!("portal {method} response body: {e}"))?;
        portal::response(code)?;
        Ok(results)
    }

    pub fn start(
        talk: ShortcutSpec,
        open: Option<ShortcutSpec>,
        stop: Option<ShortcutSpec>,
        tx: Sender<GlobalShortcutEvent>,
    ) -> Result<WaylandSession, String> {
        let conn = zbus::blocking::connection::Builder::session()
            .map_err(|e| format!("session bus builder: {e}"))?
            .method_timeout(CALL_TIMEOUT)
            .build()
            .map_err(|e| format!("session bus connect: {e}"))?;

        // Best-effort host app ID registration (required on GNOME / xdg-desktop-portal >= 1.19).
        let app_id = monitor::app_id(std::env::var("FREEFALL_APP_ID").ok());
        let registered = conn
            .call_method(
                Some(DESTINATION),
                OBJECT,
                Some("org.freedesktop.host.portal.Registry"),
                "Register",
                &(app_id.as_str(), Options::new()),
            )
            .map(|_| ())
            .map_err(|e| format!("portal registry: {e}"));

        let pid = std::process::id();
        let create_token = format!("freefall_gs_create_{pid}");
        let session_token = format!("freefall_gs_session_{pid}");
        let mut create_opts = Options::new();
        create_opts.insert("handle_token", Value::from(create_token.as_str()));
        create_opts.insert("session_handle_token", Value::from(session_token.as_str()));
        let create_res = portal_request(&conn, "CreateSession", &create_token, &(create_opts,))?;

        let session_str = match create_res.get("session_handle").map(|v| &**v) {
            Some(Value::Str(s)) => s.to_string(),
            Some(Value::ObjectPath(p)) => p.to_string(),
            _ => return Err("GlobalShortcuts CreateSession returned no session_handle".into()),
        };
        let session = OwnedObjectPath::try_from(session_str)
            .map_err(|e| format!("invalid session_handle: {e}"))?;

        let talk_trigger = talk.to_portal_trigger();
        let open_trigger = open.as_ref().map(ShortcutSpec::to_portal_trigger);
        let stop_trigger = stop.as_ref().map(ShortcutSpec::to_portal_trigger);

        let mut bindings: Vec<(&str, HashMap<&str, Value<'_>>)> = Vec::new();
        {
            let mut props = HashMap::new();
            props.insert("description", Value::from("Push to talk (hold)"));
            props.insert("preferred_trigger", Value::from(talk_trigger.as_str()));
            bindings.push((PORTAL_TALK_ID, props));
        }
        if let Some(ref trig) = open_trigger {
            let mut props = HashMap::new();
            props.insert("description", Value::from("Open Freefall command box"));
            props.insert("preferred_trigger", Value::from(trig.as_str()));
            bindings.push((PORTAL_OPEN_ID, props));
        }
        if let Some(ref trig) = stop_trigger {
            let mut props = HashMap::new();
            props.insert("description", Value::from("Stop Freefall (everything it is doing)"));
            props.insert("preferred_trigger", Value::from(trig.as_str()));
            bindings.push((PORTAL_STOP_ID, props));
        }

        let bind_token = format!("freefall_gs_bind_{pid}");
        let mut bind_opts = Options::new();
        bind_opts.insert("handle_token", Value::from(bind_token.as_str()));
        let requested: Vec<&str> = bindings.iter().map(|(id, _)| *id).collect();
        let results = portal_request(
            &conn,
            "BindShortcuts",
            &bind_token,
            &(ObjectPath::from(&session), bindings, "", bind_opts),
        )
        .map_err(|err| monitor::bind_error(err, &app_id, &registered))?;
        let bound = results
            .get("shortcuts")
            .map(|v| crate::portal_dbus::parse_shortcuts(v))
            .unwrap_or_default();
        let unbound = unbound_names(&requested, &bound);

        let proxy = zbus::blocking::proxy::Builder::<zbus::blocking::Proxy>::new(&conn)
            .destination(DESTINATION)
            .map_err(|e| format!("gs proxy dest: {e}"))?
            .path(OBJECT)
            .map_err(|e| format!("gs proxy path: {e}"))?
            .interface(GS_IFACE)
            .map_err(|e| format!("gs proxy iface: {e}"))?
            .cache_properties(CacheProperties::No)
            .build()
            .map_err(|e| format!("gs proxy build: {e}"))?;

        let signals = proxy
            .receive_all_signals()
            .map_err(|e| format!("gs receive_all_signals: {e}"))?;

        let close_conn = conn.clone();
        let close_session = session.clone();
        let close_fn: Box<dyn FnOnce() + Send> = Box::new(move || {
            let _ = close_conn.call_method(
                Some(DESTINATION),
                ObjectPath::from(&close_session),
                Some("org.freedesktop.portal.Session"),
                "Close",
                &(),
            );
        });

        let stop_flag = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop_flag);

        thread::Builder::new()
            .name("freefall-wayland-shortcuts".into())
            .spawn(move || {
                let _keep_conn = conn;
                for msg in signals {
                    if flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let member = msg.header().member().map(|m| m.as_str().to_string());
                    let Some(member) = member else {
                        continue;
                    };
                    if member != "Activated" && member != "Deactivated" {
                        continue;
                    }
                    let Ok((handle, id, _ts, _opts)) = msg.body().deserialize::<(
                        OwnedObjectPath,
                        String,
                        u64,
                        HashMap<String, OwnedValue>,
                    )>() else {
                        continue;
                    };
                    if handle != session {
                        continue;
                    }
                    if let Some(ev) = portal_signal_to_event(&member, &id) {
                        if tx.send(ev).is_err() {
                            break;
                        }
                    }
                }
            })
            .map_err(|e| format!("spawn wayland shortcuts thread: {e}"))?;

        Ok(WaylandSession {
            stop_flag,
            close: Some(close_fn),
            unbound,
        })
    }
}

// ------------------------------------------------------------------ unit tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_shortcuts_canonically() {
        let s = ShortcutSpec::parse("Ctrl+Space").unwrap();
        assert_eq!(s.modifiers, vec![Modifier::Ctrl]);
        assert_eq!(s.key, "Space");
        assert_eq!(s.format(), "Ctrl+Space");
        assert_eq!(s.words(), "Control and Space");
        assert_eq!(s.to_portal_trigger(), "CTRL+space");
        assert_eq!(s.x11_keysym(), 0x0020);
        assert_eq!(s.x11_mod_mask(), X11_MOD_CTRL);

        // Reorders modifiers into canonical order (Ctrl, Alt, Super, Shift)
        // and normalizes aliases and casing.
        let s2 = ShortcutSpec::parse("shift + cmd + f").unwrap();
        assert_eq!(s2.format(), "Super+Shift+F");
        assert_eq!(s2.words(), "Super, Shift and F");
        assert_eq!(s2.to_portal_trigger(), "LOGO+SHIFT+f");
        assert_eq!(s2.x11_keysym(), b'f' as u32);
        assert_eq!(s2.x11_mod_mask(), X11_MOD_SUPER | X11_MOD_SHIFT);

        // Deduplicates repeated modifiers and accepts macOS symbols.
        let s3 = ShortcutSpec::parse("⌃+ctrl+⌥+del").unwrap();
        assert_eq!(s3.format(), "Ctrl+Alt+Delete");
        assert_eq!(s3.x11_keysym(), 0xffff);

        // Function keys work without modifiers.
        let f8 = ShortcutSpec::parse("f8").unwrap();
        assert_eq!(f8.format(), "F8");
        assert!(f8.is_function_key());
        assert_eq!(f8.words(), "F8");
        assert_eq!(f8.to_portal_trigger(), "F8");
    }

    #[test]
    fn rejects_invalid_shortcut_strings() {
        assert!(ShortcutSpec::parse("").is_err());
        assert!(ShortcutSpec::parse("   ").is_err());
        assert!(ShortcutSpec::parse("Ctrl+Shift").is_err());
        assert!(ShortcutSpec::parse("Ctrl+A+B").is_err());
        assert!(ShortcutSpec::parse("Ctrl+").is_err());
        assert!(ShortcutSpec::parse("+Space").is_err());
        assert!(ShortcutSpec::parse("Ctrl+BogusKey").is_err());
    }

    #[test]
    fn shortcuts_without_keys_are_reported() {
        let b = |id: &str, keys: &str| (id.to_string(), keys.to_string());
        let asked = [PORTAL_TALK_ID, PORTAL_OPEN_ID];
        // KDE answers with empty triggers when an earlier dialog was missed.
        let none = unbound_names(&asked, &[b(PORTAL_TALK_ID, ""), b(PORTAL_OPEN_ID, " ")]);
        assert!(unbound_warning(&none).unwrap().contains("push to talk, open Freefall"));
        assert_eq!(unbound_names(&asked, &[b(PORTAL_TALK_ID, "Meta+F9")]), ["open Freefall"]);
        let all = unbound_names(&asked, &[b(PORTAL_TALK_ID, "Meta+F9"), b(PORTAL_OPEN_ID, "F8")]);
        assert_eq!(unbound_warning(&all), None);
    }

    #[test]
    fn a_waiting_dialog_never_blocks_and_a_late_session_is_closed() {
        let closed = Arc::new(AtomicBool::new(false));
        let start = |closed: &Arc<AtomicBool>| {
            let (answer, dialog) = std::sync::mpsc::channel::<Result<(), String>>();
            let c = Arc::clone(closed);
            let m = GlobalShortcutManager::in_background(move || {
                dialog.recv().unwrap()?;
                Ok(WaylandSession {
                    stop_flag: Arc::new(AtomicBool::new(false)),
                    close: Some(Box::new(move || c.store(true, Ordering::SeqCst))),
                    unbound: Vec::new(),
                })
            });
            (m, answer)
        };
        let wait = |done: &mut dyn FnMut() -> bool| {
            for _ in 0..500 {
                if done() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("timed out");
        };

        let (mut m, answer) = start(&closed);
        m.poll();
        assert_eq!(m.notice(), Some(PENDING_NOTICE));
        answer.send(Ok(())).unwrap();
        wait(&mut || {
            m.poll();
            m.notice().is_none()
        });
        assert!(m.is_active() && !closed.load(Ordering::SeqCst));
        drop(m);
        assert!(closed.swap(false, Ordering::SeqCst));

        // Settings restarted the shortcuts while the dialog was still open.
        let (m, answer) = start(&closed);
        drop(m);
        answer.send(Ok(())).unwrap();
        wait(&mut || closed.load(Ordering::SeqCst));

        let (mut m, answer) = start(&closed);
        answer.send(Err("the user cancelled".into())).unwrap();
        wait(&mut || {
            m.poll();
            !m.is_active()
        });
        assert!(m.notice().unwrap().contains("the user cancelled"));
    }

    #[test]
    fn defaults_match_linux_settings() {
        assert_eq!(ShortcutSpec::default_talk().format(), DEFAULT_TALK);
        assert_eq!(crate::settings::AppSettings::default().shortcut_talk, DEFAULT_TALK);
        assert!(validate_shortcut(&ShortcutSpec::default_talk(), &[ShortcutSpec::default_open()]).is_none());
        assert_eq!(ShortcutSpec::fallback_talk().format(), "Ctrl+Shift+Space");
        assert_eq!(ShortcutSpec::default_open().format(), "Super+Shift+F");
    }

    #[test]
    fn refuses_reserved_desktop_and_app_shortcuts() {
        let reserved = [
            "Alt+Tab",
            "Alt+Shift+Tab",
            "Super+Tab",
            "Super+L",
            "Ctrl+Alt+Del",
            "Ctrl+Alt+Delete",
            "Ctrl+Alt+Backspace",
            "Ctrl+Alt+F1",
            "Ctrl+Alt+F7",
            "Alt+F4",
            "Print",
            "Alt+Print",
            "Super+Print",
            "Escape",
            "Ctrl+Escape",
            "Ctrl+C",
            "Ctrl+V",
            "Ctrl+Z",
            "Ctrl+Q",
            "A",
            "Shift+A",
        ];
        for combo in reserved {
            let spec = ShortcutSpec::parse(combo).unwrap();
            let conflict = validate_shortcut(&spec, &[]);
            assert!(
                conflict.as_ref().is_some_and(|c| c.blocking),
                "expected blocking conflict for {combo}, got {conflict:?}"
            );
            assert!(!is_allowed(&spec, &[]), "{combo} must not be allowed");
        }
    }

    #[test]
    fn warns_without_blocking_on_ctrl_space_and_allows_safe_combos() {
        let talk = ShortcutSpec::parse("Ctrl+Space").unwrap();
        let conflict = validate_shortcut(&talk, &[]).expect("Ctrl+Space should warn");
        assert!(!conflict.blocking, "Ctrl+Space warning must be non-blocking");
        assert!(is_allowed(&talk, &[]));

        let open = ShortcutSpec::default_open();
        assert_eq!(validate_shortcut(&open, &[talk.clone()]), None);
        assert!(is_allowed(&open, &[talk.clone()]));

        // Duplicate of another Freefall shortcut is blocking.
        let dup = validate_shortcut(&talk, &[talk.clone()]).expect("duplicate must block");
        assert!(dup.blocking);
        assert!(!is_allowed(&talk.clone(), &[talk]));

        // Standalone function key is allowed.
        let f9 = ShortcutSpec::parse("F9").unwrap();
        assert_eq!(validate_shortcut(&f9, &[]), None);
        assert!(is_allowed(&f9, &[]));
    }

    #[test]
    fn repeat_filter_ignores_detectable_and_synthetic_x11_auto_repeat() {
        let mut rf = RepeatFilter::new();

        // 1. Detectable auto-repeat: multiple KeyPress events while held.
        assert_eq!(
            rf.on_press(ShortcutAction::Talk, 65, 1000),
            Some(GlobalShortcutEvent::TalkPressed)
        );
        assert_eq!(rf.on_press(ShortcutAction::Talk, 65, 1250), None);
        assert_eq!(rf.on_press(ShortcutAction::Talk, 65, 1280), None);

        // 2. Classic X11 synthetic auto-repeat: KeyRelease + KeyPress at same timestamp.
        rf.on_release(ShortcutAction::Talk, 65, 1310);
        assert!(rf.has_pending_release());
        assert_eq!(rf.on_press(ShortcutAction::Talk, 65, 1310), None);
        assert!(!rf.has_pending_release());
        assert!(rf.is_talk_held());

        // 3. Synthetic auto-repeat within REPEAT_WINDOW_MS is also suppressed.
        rf.on_release(ShortcutAction::Talk, 65, 1340);
        assert_eq!(rf.on_press(ShortcutAction::Talk, 65, 1350), None);
        assert!(rf.is_talk_held());

        // 4. Genuine release: no press follows within REPEAT_WINDOW_MS.
        rf.on_release(ShortcutAction::Talk, 65, 1500);
        assert_eq!(rf.flush_pending(1510), None);
        assert_eq!(
            rf.flush_pending(1525),
            Some(GlobalShortcutEvent::TalkReleased)
        );
        assert!(!rf.is_talk_held());

        // Extra flush or stray release emits nothing.
        assert_eq!(rf.flush_pending(2000), None);
        assert_eq!(rf.force_release_talk(), None);
    }

    #[test]
    fn repeat_filter_suppresses_repeat_on_open_and_stop() {
        let mut rf = RepeatFilter::new();
        assert_eq!(
            rf.on_press(ShortcutAction::Open, 41, 100),
            Some(GlobalShortcutEvent::OpenPopover)
        );
        assert_eq!(rf.on_press(ShortcutAction::Open, 41, 130), None);
        rf.on_release(ShortcutAction::Open, 41, 200);
        assert_eq!(
            rf.on_press(ShortcutAction::Open, 41, 300),
            Some(GlobalShortcutEvent::OpenPopover)
        );

        assert_eq!(
            rf.on_press(ShortcutAction::Stop, 9, 400),
            Some(GlobalShortcutEvent::StopAll)
        );
        assert_eq!(rf.on_press(ShortcutAction::Stop, 9, 430), None);
        rf.on_release(ShortcutAction::Stop, 9, 500);
    }

    #[test]
    fn maps_wayland_portal_signals_to_events() {
        assert_eq!(
            portal_signal_to_event("Activated", PORTAL_TALK_ID),
            Some(GlobalShortcutEvent::TalkPressed)
        );
        assert_eq!(
            portal_signal_to_event("Deactivated", PORTAL_TALK_ID),
            Some(GlobalShortcutEvent::TalkReleased)
        );
        assert_eq!(
            portal_signal_to_event("Activated", PORTAL_OPEN_ID),
            Some(GlobalShortcutEvent::OpenPopover)
        );
        assert_eq!(portal_signal_to_event("Deactivated", PORTAL_OPEN_ID), None);
        assert_eq!(
            portal_signal_to_event("Activated", PORTAL_STOP_ID),
            Some(GlobalShortcutEvent::StopAll)
        );
        assert_eq!(portal_signal_to_event("Activated", "other-app-shortcut"), None);
    }

    #[test]
    fn manager_degrades_gracefully_without_display() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let mgr = GlobalShortcutManager::start_for_server(
            DisplayServer::None,
            ShortcutSpec::default_talk(),
            Some(ShortcutSpec::default_open()),
            None,
            tx,
        );
        assert_eq!(mgr.backend(), ShortcutBackend::None);
        assert!(!mgr.is_active());
        assert!(mgr.warning().is_some());
    }
}
