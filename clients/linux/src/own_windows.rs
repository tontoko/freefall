//! Freefall's own-window capture exclusion and injected-input tracking (Linux
//! parity with macOS `OwnWindows.swift` and `InjectedInput.swift`).
//!
//! Pure Rust (`std` only) so it compiles and is unit-tested on every OS.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// Default grace period (ms) after XTest/remote input finishes during which
/// incoming UI events still count as agent-injected (matches macOS 0.3 s).
pub const DEFAULT_INJECTED_WINDOW_MS: u64 = 300;

/// Global flag controlling whether full-screen capture may include Freefall's
/// own windows (default `false`, matching macOS).
static LET_MODEL_SEE_FREEFALL: AtomicBool = AtomicBool::new(false);

/// Thread-safe registry for Freefall's own windows (click-through windows,
/// interactive regions like the confirmation pill, and drawing overlay state).
#[derive(Debug, Default)]
struct OwnWindowRegistry {
    click_through: HashSet<u32>,
    taking_clicks: HashMap<String, Vec<[i32; 4]>>,
    draw_windows: Vec<u32>,
    draw_visible: bool,
}

static REGISTRY: OnceLock<Mutex<OwnWindowRegistry>> = OnceLock::new();

fn registry() -> &'static Mutex<OwnWindowRegistry> {
    REGISTRY.get_or_init(|| {
        Mutex::new(OwnWindowRegistry {
            click_through: HashSet::new(),
            taking_clicks: HashMap::new(),
            draw_windows: Vec::new(),
            draw_visible: true,
        })
    })
}

/// Set whether full-screen captures may show Freefall's own windows.
pub fn set_let_model_see_freefall(visible: bool) {
    LET_MODEL_SEE_FREEFALL.store(visible, Ordering::Release);
}

/// Whether full-screen captures may show Freefall's own windows (default `false`).
pub fn let_model_see_freefall() -> bool {
    LET_MODEL_SEE_FREEFALL.load(Ordering::Acquire)
}

/// Record whether window `id` currently ignores pointer events (click-through).
pub fn set_click_through(id: u32, ignores_mouse_events: bool) {
    if id == 0 {
        return;
    }
    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    if ignores_mouse_events {
        reg.click_through.insert(id);
    } else {
        reg.click_through.remove(&id);
    }
}

/// Record interactive rectangles `[x, y, w, h]` within click-through windows
/// (e.g. `"pill"` for the confirmation pill or `"drawings"`).
pub fn set_taking_clicks(source: &str, rects: Vec<[i32; 4]>) {
    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    reg.taking_clicks.insert(source.to_string(), rects);
}

/// Snapshot of registered click-through window IDs and interactive rectangles.
pub fn snapshot() -> (HashSet<u32>, Vec<[i32; 4]>) {
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let mut keys: Vec<&String> = reg.taking_clicks.keys().collect();
    keys.sort();
    let rects = keys
        .into_iter()
        .flat_map(|k| reg.taking_clicks.get(k).into_iter().flatten().copied())
        .collect();
    (reg.click_through.clone(), rects)
}

/// Update the drawing overlay's window IDs and visibility flag.
pub fn set_draw_windows(ids: Vec<u32>, visible: bool) {
    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    reg.draw_windows = ids;
    reg.draw_visible = visible;
}

/// Current drawing overlay window IDs and visibility flag.
pub fn draw_layer() -> (Vec<u32>, bool) {
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    (reg.draw_windows.clone(), reg.draw_visible)
}

/// Returns `true` if a window belongs to Freefall itself:
/// - `pid == Some(std::process::id())`, or
/// - `wm_class` contains `"freefall"` or `"run.freefall.Freefall"` (case-insensitive),
///   excluding the E2E test fixtures (`"freefall-fixture"`, `"freefall-other"`).
pub fn is_own_window(pid: Option<u32>, wm_class: Option<&str>) -> bool {
    if pid == Some(std::process::id()) {
        return true;
    }
    if let Some(class) = wm_class {
        let lower = class.to_ascii_lowercase();
        if lower.contains("freefall-fixture") || lower.contains("freefall-other") {
            return false;
        }
        for tok in lower.split(|c: char| c == '\0' || c.is_whitespace() || c == ',' || c == ':') {
            if matches!(
                tok,
                "freefall" | "freefall-linux" | "freefall-linux-app" | "run.freefall.freefall" | "com.freefall.linux"
            ) {
                return true;
            }
        }
    }
    false
}

/// Pure, bounds-checked helper that zeros out `rects` (`[x, y, w, h]`) in a
/// tightly-packed pixel buffer with `bpp` bytes per pixel. Never panics.
fn mask_rects_bytes(buf: &mut [u8], width: u32, height: u32, bpp: usize, rects: &[[i32; 4]]) {
    if width == 0 || height == 0 || bpp == 0 || rects.is_empty() {
        return;
    }
    let Some(row_bytes) = (width as usize).checked_mul(bpp) else {
        return;
    };
    let Some(expected_len) = row_bytes.checked_mul(height as usize) else {
        return;
    };
    if buf.len() < expected_len {
        return;
    }

    let w_i64 = width as i64;
    let h_i64 = height as i64;

    for &[rx, ry, rw, rh] in rects {
        if rw <= 0 || rh <= 0 {
            continue;
        }
        let x1 = (rx as i64).clamp(0, w_i64) as usize;
        let y1 = (ry as i64).clamp(0, h_i64) as usize;
        let x2 = (rx as i64 + rw as i64).clamp(0, w_i64) as usize;
        let y2 = (ry as i64 + rh as i64).clamp(0, h_i64) as usize;
        if x1 >= x2 || y1 >= y2 {
            continue;
        }
        let col_start = x1 * bpp;
        let col_end = x2 * bpp;
        for y in y1..y2 {
            let row_start = y * row_bytes;
            buf[row_start + col_start..row_start + col_end].fill(0);
        }
    }
}

/// Blacks out `rects` (`[x, y, w, h]`) in a captured RGBA/BGRA (4 bytes/pixel)
/// frame buffer when [`let_model_see_freefall()`] is `false`.
///
/// Pure bounds-checked operation; negative, empty, or out-of-bounds rectangles
/// and undersized buffers are handled safely without panicking.
pub fn mask_own_rects_rgba(buf: &mut [u8], width: u32, height: u32, rects: &[[i32; 4]]) {
    if let_model_see_freefall() {
        return;
    }
    mask_rects_bytes(buf, width, height, 4, rects);
}

/// Blacks out `rects` (`[x, y, w, h]`) in a captured RGB (3 bytes/pixel)
/// frame buffer (such as [`crate::pixels::Canvas::rgb`]) when
/// [`let_model_see_freefall()`] is `false`.
pub fn mask_own_rects_rgb(buf: &mut [u8], width: u32, height: u32, rects: &[[i32; 4]]) {
    if let_model_see_freefall() {
        return;
    }
    mask_rects_bytes(buf, width, height, 3, rects);
}

/// Lock-free tracker for agent-injected input (XTest / RemoteDesktop), used by
/// the confirmation pill so the agent can never approve its own confirmations.
#[derive(Debug)]
pub struct InjectedInputGuard {
    epoch: Instant,
    /// Monotonic nanoseconds since `epoch` (`0` means never injected).
    last_injected_ns: AtomicU64,
    /// Number of currently active injection sequences (`begin` / `end`).
    active: AtomicUsize,
    /// Total number of `mark_injected` calls.
    count: AtomicU64,
}

impl Default for InjectedInputGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl InjectedInputGuard {
    pub fn new() -> Self {
        Self {
            epoch: Instant::now(),
            last_injected_ns: AtomicU64::new(0),
            active: AtomicUsize::new(0),
            count: AtomicU64::new(0),
        }
    }

    fn now_ns(&self) -> u64 {
        (self.epoch.elapsed().as_nanos().min(u64::MAX as u128) as u64).max(1)
    }

    /// Record that an agent-injected input event is being posted right now.
    pub fn mark_injected(&self) {
        self.last_injected_ns.store(self.now_ns(), Ordering::Release);
        self.count.fetch_add(1, Ordering::Relaxed);
    }

    /// Mark the start of a multi-event injection sequence (matching macOS
    /// `InjectedInput.begin()`). Pair with [`Self::end`].
    pub fn begin(&self) {
        self.active.fetch_add(1, Ordering::AcqRel);
        self.last_injected_ns.store(self.now_ns(), Ordering::Release);
    }

    /// Mark the end of a multi-event injection sequence (matching macOS
    /// `InjectedInput.end()`), refreshing the timestamp for the grace window.
    pub fn end(&self) {
        self.last_injected_ns.store(self.now_ns(), Ordering::Release);
        let _ = self
            .active
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| Some(v.saturating_sub(1)));
    }

    /// Returns `true` if an injection sequence is currently active or if an
    /// injected event was recorded within the last `window_ms` milliseconds.
    pub fn is_injected_recent(&self, window_ms: u64) -> bool {
        if self.active.load(Ordering::Acquire) > 0 {
            return true;
        }
        let last = self.last_injected_ns.load(Ordering::Acquire);
        if last == 0 || window_ms == 0 {
            return false;
        }
        let elapsed_ns = self.now_ns().saturating_sub(last);
        let window_ns = (window_ms as u128).saturating_mul(1_000_000);
        (elapsed_ns as u128) < window_ns
    }

    /// Total number of `mark_injected` calls recorded by this guard.
    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }

    /// Clear recorded injection state (useful in tests).
    pub fn reset(&self) {
        self.active.store(0, Ordering::Release);
        self.last_injected_ns.store(0, Ordering::Release);
    }
}

static INJECTED_INPUT: OnceLock<InjectedInputGuard> = OnceLock::new();

/// Global [`InjectedInputGuard`] shared between XTest input posting and the
/// confirmation pill.
pub fn injected_input() -> &'static InjectedInputGuard {
    INJECTED_INPUT.get_or_init(InjectedInputGuard::new)
}

/// Record that an agent-injected input event was just posted.
pub fn mark_injected() {
    injected_input().mark_injected();
}

/// Mark the start of an agent-injected input batch.
pub fn begin_injected() {
    injected_input().begin();
}

/// Mark the end of an agent-injected input batch.
pub fn end_injected() {
    injected_input().end();
}

/// RAII guard that calls `begin_injected()` on entry and guarantees `end_injected()`
/// on every exit path (including `?` early returns).
pub struct InjectedScope;

impl InjectedScope {
    pub fn enter() -> Self {
        begin_injected();
        Self
    }
}

impl Drop for InjectedScope {
    fn drop(&mut self) {
        end_injected();
    }
}

/// Returns `true` if an agent-injected event is active or occurred within
/// `window_ms` milliseconds.
pub fn is_injected_recent(window_ms: u64) -> bool {
    injected_input().is_injected_recent(window_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Serializes tests that mutate the global `LET_MODEL_SEE_FREEFALL` flag.
    static GLOBAL_FLAG_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn is_own_window_matches_pid_and_wm_class() {
        let my_pid = std::process::id();
        let other_pid = my_pid.wrapping_add(99_999);

        assert!(is_own_window(Some(my_pid), None));
        assert!(is_own_window(Some(my_pid), Some("firefox")));

        assert!(is_own_window(None, Some("freefall")));
        assert!(is_own_window(None, Some("Freefall")));
        assert!(is_own_window(None, Some("run.freefall.Freefall")));
        assert!(is_own_window(None, Some("RUN.FREEFALL.FREEFALL")));
        assert!(is_own_window(Some(other_pid), Some("freefall-linux-app")));

        assert!(!is_own_window(None, None));
        assert!(!is_own_window(Some(other_pid), None));
        assert!(!is_own_window(Some(other_pid), Some("firefox")));
        assert!(!is_own_window(Some(other_pid), Some("gnome-terminal")));
        // E2E test fixtures simulate third-party apps and must not be masked.
        assert!(!is_own_window(Some(other_pid), Some("freefall-fixture")));
        assert!(!is_own_window(Some(other_pid), Some("freefall-other")));
    }

    #[test]
    fn mask_own_rects_rgba_in_bounds() {
        let _guard = GLOBAL_FLAG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_let_model_see_freefall(false);

        let mut buf = vec![200u8; 4 * 4 * 4];
        mask_own_rects_rgba(&mut buf, 4, 4, &[[1, 1, 2, 2]]);

        for y in 0..4usize {
            for x in 0..4usize {
                let off = (y * 4 + x) * 4;
                let inside = (1..3).contains(&x) && (1..3).contains(&y);
                let expected = if inside { [0, 0, 0, 0] } else { [200, 200, 200, 200] };
                assert_eq!(&buf[off..off + 4], &expected, "pixel ({x}, {y})");
            }
        }
    }

    #[test]
    fn mask_own_rects_rgba_out_of_bounds_and_negative_coords() {
        let _guard = GLOBAL_FLAG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_let_model_see_freefall(false);

        let mut buf = vec![150u8; 4 * 4 * 4];
        // Partially off top-left, partially off bottom-right, completely off-screen,
        // and extreme i32 values (must not overflow or panic).
        let rects = [
            [-2, -2, 3, 3],      // covers (0, 0) only
            [3, 3, 10, 10],      // covers (3, 3) only
            [100, 100, 50, 50],  // completely out of bounds
            [-50, -50, 10, 10],  // completely negative
            [i32::MAX, i32::MAX, i32::MAX, i32::MAX],
            [i32::MIN, i32::MIN, 5, 5],
            [1, 1, 0, 2],        // zero width
            [1, 1, 2, -3],       // negative height
        ];
        mask_own_rects_rgba(&mut buf, 4, 4, &rects);

        for y in 0..4usize {
            for x in 0..4usize {
                let off = (y * 4 + x) * 4;
                let masked = (x == 0 && y == 0) || (x == 3 && y == 3);
                let expected = if masked { [0, 0, 0, 0] } else { [150, 150, 150, 150] };
                assert_eq!(&buf[off..off + 4], &expected, "pixel ({x}, {y})");
            }
        }
    }

    #[test]
    fn mask_own_rects_rgba_empty_rects_and_edge_buffers() {
        let _guard = GLOBAL_FLAG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_let_model_see_freefall(false);

        let mut buf = vec![99u8; 4 * 4 * 4];
        mask_own_rects_rgba(&mut buf, 4, 4, &[]);
        assert!(buf.iter().all(|&b| b == 99));

        // Undersized buffer and zero dimensions must not panic.
        let mut short = vec![77u8; 10];
        mask_own_rects_rgba(&mut short, 4, 4, &[[0, 0, 4, 4]]);
        assert!(short.iter().all(|&b| b == 77));
        mask_own_rects_rgba(&mut short, 0, 4, &[[0, 0, 4, 4]]);
        mask_own_rects_rgba(&mut short, 4, 0, &[[0, 0, 4, 4]]);
    }

    #[test]
    fn mask_own_rects_respects_let_model_see_freefall_flag() {
        let _guard = GLOBAL_FLAG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!let_model_see_freefall(), "default is false");

        set_let_model_see_freefall(true);
        assert!(let_model_see_freefall());

        let mut rgba = vec![255u8; 4 * 4 * 4];
        mask_own_rects_rgba(&mut rgba, 4, 4, &[[0, 0, 4, 4]]);
        assert!(rgba.iter().all(|&b| b == 255), "unmasked when let_model_see_freefall=true");

        let mut rgb = vec![255u8; 4 * 4 * 3];
        mask_own_rects_rgb(&mut rgb, 4, 4, &[[0, 0, 4, 4]]);
        assert!(rgb.iter().all(|&b| b == 255));

        set_let_model_see_freefall(false);
        mask_own_rects_rgb(&mut rgb, 4, 4, &[[1, 1, 2, 2]]);
        assert_eq!(&rgb[0..3], &[255, 255, 255]);
        let center = (4 + 1) * 3;
        assert_eq!(&rgb[center..center + 3], &[0, 0, 0]);
    }

    #[test]
    fn injected_input_guard_tracks_recent_and_active() {
        let guard = InjectedInputGuard::new();
        assert!(!guard.is_injected_recent(300));
        assert_eq!(guard.count(), 0);

        guard.mark_injected();
        assert_eq!(guard.count(), 1);
        assert!(guard.is_injected_recent(300));
        assert!(!guard.is_injected_recent(0));

        // After sleeping past a small window, it is no longer recent for that window.
        std::thread::sleep(Duration::from_millis(25));
        assert!(!guard.is_injected_recent(10));
        assert!(guard.is_injected_recent(1_000));

        // Active begin/end keeps it recent even for a 0 ms window while active.
        guard.begin();
        assert!(guard.is_injected_recent(0));
        guard.end();
        assert!(guard.is_injected_recent(300));

        guard.reset();
        assert!(!guard.is_injected_recent(300));
    }

    #[test]
    fn registry_tracks_click_through_and_draw_layer() {
        set_click_through(42, true);
        set_taking_clicks("pill", vec![[10, 20, 100, 40]]);
        let (ct, rects) = snapshot();
        assert!(ct.contains(&42));
        assert!(rects.contains(&[10, 20, 100, 40]));

        set_click_through(42, false);
        set_taking_clicks("pill", vec![]);
        let (ct, _) = snapshot();
        assert!(!ct.contains(&42));

        set_draw_windows(vec![7, 8], false);
        assert_eq!(draw_layer(), (vec![7, 8], false));
        set_draw_windows(vec![], true);
    }

    #[test]
    fn injected_scope_clears_in_flight_on_drop() {
        injected_input().reset();
        {
            let _scope = InjectedScope::enter();
            assert!(is_injected_recent(0), "in_flight must report active while scope is held");
        }
        // Once dropped, in_flight must be 0; a 0ms window must not stay stuck true.
        std::thread::sleep(std::time::Duration::from_millis(2));
        assert!(
            !is_injected_recent(1),
            "in_flight leaked after InjectedScope dropped"
        );
        injected_input().reset();
    }
}
