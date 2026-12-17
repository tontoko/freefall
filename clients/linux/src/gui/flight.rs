//! Pure-Rust companion buddy flight, physics, trail, ripple, and speech-bubble layout engine.
//!
//! Mirrors macOS `Flight.swift` and `BuddyModel.swift` without any GTK dependency so all
//! trajectory math, decay curves, and screen-edge clamping are fast and fully unit-tested.

use std::f64::consts::{PI, TAU};
use std::time::{Duration, Instant};

/// Companion flight speed setting (matches macOS `Theme.Buddy.Speed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorSpeed {
    Slow,
    #[default]
    Normal,
    Fast,
}

impl CursorSpeed {
    /// Speed multiplier applied to flight duration and spring responsiveness.
    pub fn factor(self) -> f64 {
        match self {
            CursorSpeed::Slow => 0.65,
            CursorSpeed::Normal => 1.0,
            CursorSpeed::Fast => 1.6,
        }
    }
}

/// 2D point in screen coordinates (origin at top-left, Y down).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn distance_to(self, other: Point) -> f64 {
        (other.x - self.x).hypot(other.y - self.y)
    }
}

/// Axis-aligned rectangle in screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }
}

/// A single fading dot trailing behind the companion during flight.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrailDot {
    pub x: f64,
    pub y: f64,
    pub size: f64,
    pub alpha: f64,
}

/// Expanding click-ripple ring anchored at a landing or click location.
#[derive(Debug, Clone)]
pub struct Ripple {
    pub x: f64,
    pub y: f64,
    pub started: Instant,
}

impl Ripple {
    /// Total duration of a click ripple animation (0.6 s, matching macOS `Overlay.swift`).
    pub const DURATION: Duration = Duration::from_millis(600);
    /// Base diameter of the ripple circle before scale-out.
    pub const BASE_DIAMETER: f64 = 26.0;

    pub fn new(x: f64, y: f64, started: Instant) -> Self {
        Self { x, y, started }
    }

    /// Normalized progress in `0.0..=1.0` at `now`.
    pub fn progress_at(&self, now: Instant) -> f64 {
        let elapsed = now.saturating_duration_since(self.started).as_secs_f64();
        (elapsed / Self::DURATION.as_secs_f64()).clamp(0.0, 1.0)
    }

    /// True once the ripple has finished expanding and faded out.
    pub fn is_expired_at(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.started) >= Self::DURATION
    }

    /// Current radius in pixels (`scale = 0.4 + 1.2 * k`).
    pub fn radius_at(&self, now: Instant) -> f64 {
        let k = self.progress_at(now);
        (Self::BASE_DIAMETER * 0.5) * (0.4 + 1.2 * k)
    }

    /// Current opacity (`0.7 * (1 - k)`).
    pub fn alpha_at(&self, now: Instant) -> f64 {
        let k = self.progress_at(now);
        (0.7 * (1.0 - k)).max(0.0)
    }
}

/// Computed placement for the companion's speech bubble.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BubblePlacement {
    pub rect: Rect,
    /// When `true`, the bubble sits to the right of the buddy with its tail pointing left.
    /// When `false`, the bubble flipped to the left of the buddy with its tail pointing right.
    pub tail_on_left: bool,
}

/// Offset from the Drop's hotspot tip `(3, 3)` to its circular body center `(16, 16)`.
pub const TIP_TO_CENTER_X: f64 = 13.0;
pub const TIP_TO_CENTER_Y: f64 = 13.0;

/// Breathing cycle period in seconds (matches `Theme.Buddy.breathPeriod`).
pub const BREATH_PERIOD_SECS: f64 = 3.6;

/// Error shake duration in seconds (3 cycles, 6 px amplitude, matches `BuddyModel.swift`).
pub const ERROR_SHAKE_DURATION_SECS: f64 = 0.4;
pub const ERROR_SHAKE_AMPLITUDE_PX: f64 = 6.0;

/// Maximum tilt angle in degrees toward flight direction (matches `Theme.Buddy.maxTilt`).
pub const MAX_TILT_DEG: f64 = 40.0;

/// Number of trail samples behind the buddy during flight.
pub const TRAIL_SAMPLES: usize = 12;
pub const TRAIL_STEP_SECS: f64 = 0.022;

/// Quadratic Bezier arc flight matching macOS `Flight.swift`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ArcFlight {
    start: Point,
    control: Point,
    end: Point,
    duration: f64,
    elapsed: f64,
}

impl ArcFlight {
    fn plan(from: Point, to: Point, speed: CursorSpeed) -> Self {
        let dx = to.x - from.x;
        let dy = to.y - from.y;
        let d = dx.hypot(dy).max(0.001);
        let mid = Point::new((from.x + to.x) * 0.5, (from.y + to.y) * 0.5);

        // Pick the unit normal pointing up the screen (negative Y).
        let mut nx = -dy / d;
        let mut ny = dx / d;
        if ny > 0.0 || (ny == 0.0 && nx > 0.0) {
            nx = -nx;
            ny = -ny;
        }
        let lift = (d * 0.22).min(110.0);
        let control = Point::new(mid.x + nx * lift, mid.y + ny * lift);
        let duration = (d / 900.0).clamp(0.55, 1.2) / speed.factor();

        Self {
            start: from,
            control,
            end: to,
            duration,
            elapsed: 0.0,
        }
    }

    fn ease_in_out_cubic(u: f64) -> f64 {
        let u = u.clamp(0.0, 1.0);
        if u < 0.5 {
            4.0 * u * u * u
        } else {
            1.0 - (-2.0 * u + 2.0).powi(3) / 2.0
        }
    }

    fn progress_at(&self, t: f64) -> f64 {
        if self.duration <= 0.0 {
            1.0
        } else {
            (t / self.duration).clamp(0.0, 1.0)
        }
    }

    fn point(&self, e: f64) -> Point {
        let inv = 1.0 - e;
        let a = inv * inv;
        let b = 2.0 * inv * e;
        let c = e * e;
        Point::new(
            a * self.start.x + b * self.control.x + c * self.end.x,
            a * self.start.y + b * self.control.y + c * self.end.y,
        )
    }

    fn tangent(&self, e: f64) -> Point {
        let inv = 1.0 - e;
        Point::new(
            2.0 * inv * (self.control.x - self.start.x) + 2.0 * e * (self.end.x - self.control.x),
            2.0 * inv * (self.control.y - self.start.y) + 2.0 * e * (self.end.y - self.control.y),
        )
    }

    fn pose_at(&self, t: f64) -> (Point, f64, f64) {
        let u = self.progress_at(t);
        let e = Self::ease_in_out_cubic(u);
        let tan = self.tangent(e);

        // The Drop's tip points up-left (-135 deg) at rest.
        let mut angle = tan.y.atan2(tan.x).to_degrees() + 135.0;
        while angle > 180.0 {
            angle -= 360.0;
        }
        while angle < -180.0 {
            angle += 360.0;
        }
        let w = (PI * u).sin();
        let tilt = (angle * w).clamp(-MAX_TILT_DEG, MAX_TILT_DEG);
        let scale = 1.0 + 0.12 * w;
        (self.point(e), tilt, scale)
    }

    fn trail_at(&self, t: f64) -> Vec<TrailDot> {
        if t >= self.duration {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(TRAIL_SAMPLES);
        for i in 1..=TRAIL_SAMPLES {
            let sample_t = t - (i as f64) * TRAIL_STEP_SECS;
            if sample_t <= 0.0 {
                break;
            }
            let k = (i - 1) as f64 / (TRAIL_SAMPLES - 1) as f64;
            let p = self.point(Self::ease_in_out_cubic(self.progress_at(sample_t)));
            out.push(TrailDot {
                x: p.x,
                y: p.y,
                size: 7.0 - 6.0 * k,
                alpha: 0.45 * (1.0 - k),
            });
        }
        out
    }

    fn finished(&self) -> bool {
        self.elapsed >= self.duration
    }
}

/// Complete kinematic & animation state of the companion buddy.
#[derive(Debug, Clone)]
pub struct FlightEngine {
    /// Current screen position of the buddy's hotspot tip.
    pub pos: Point,
    /// Destination screen position.
    pub target: Point,
    /// Configured flight speed.
    pub speed: CursorSpeed,
    /// Current spring velocity (px/s) when tracking a target without an arc flight.
    pub velocity: Point,
    /// Rotation angle in degrees toward flight direction.
    pub tilt_deg: f64,
    /// Transient scale factor (1.0 at rest, slightly larger mid-flight).
    pub scale: f64,
    /// Smooth idle breathing factor in `0.0..=1.0`.
    pub breath: f64,
    /// Horizontal error shake offset in pixels.
    pub shake_x: f64,
    /// Fading trail dots behind the buddy.
    pub trail: Vec<TrailDot>,
    /// Active click ripple ring, if any.
    pub ripple: Option<Ripple>,

    active_flight: Option<ArcFlight>,
    breath_elapsed: f64,
    error_shake_elapsed: Option<f64>,
    spawn_ripple_on_land: bool,
}

impl Default for FlightEngine {
    fn default() -> Self {
        Self::new(120.0, 120.0)
    }
}

impl FlightEngine {
    pub fn new(start_x: f64, start_y: f64) -> Self {
        let p = Point::new(start_x, start_y);
        Self {
            pos: p,
            target: p,
            speed: CursorSpeed::Normal,
            velocity: Point::default(),
            tilt_deg: 0.0,
            scale: 1.0,
            breath: 0.0,
            shake_x: 0.0,
            trail: Vec::new(),
            ripple: None,
            active_flight: None,
            breath_elapsed: 0.0,
            error_shake_elapsed: None,
            spawn_ripple_on_land: true,
        }
    }

    pub fn set_speed(&mut self, speed: CursorSpeed) {
        self.speed = speed;
    }

    /// Launch a smooth quadratic Bezier arc flight from the current position to `(x, y)`.
    pub fn fly_to(&mut self, x: f64, y: f64) {
        let dest = Point::new(x, y);
        self.target = dest;
        self.velocity = Point::default();
        self.spawn_ripple_on_land = true;

        if self.pos.distance_to(dest) < 1.0 {
            self.pos = dest;
            self.active_flight = None;
            self.tilt_deg = 0.0;
            self.scale = 1.0;
            return;
        }
        self.active_flight = Some(ArcFlight::plan(self.pos, dest, self.speed));
    }

    /// Update the spring target for smooth ease-out / damped-spring convergence (no arc).
    pub fn set_spring_target(&mut self, x: f64, y: f64) {
        self.target = Point::new(x, y);
        self.active_flight = None;
    }

    /// Trigger a click ripple at `(x, y)` using `Instant::now()`.
    pub fn trigger_ripple(&mut self, x: f64, y: f64) {
        self.trigger_ripple_at(x, y, Instant::now());
    }

    /// Trigger a click ripple at `(x, y)` with an explicit timestamp (for deterministic tests).
    pub fn trigger_ripple_at(&mut self, x: f64, y: f64, now: Instant) {
        self.ripple = Some(Ripple::new(x, y, now));
    }

    /// Start the 0.4 s horizontal error shake animation.
    pub fn trigger_error_shake(&mut self) {
        self.error_shake_elapsed = Some(0.0);
    }

    /// Returns `true` while an arc flight is actively in progress.
    pub fn is_flying(&self) -> bool {
        self.active_flight.is_some()
    }

    /// Advance physics, trail decay, breathing pulse, error shake, and ripple lifecycle.
    pub fn step(&mut self, dt_secs: f64, now: Instant) {
        let dt = dt_secs.clamp(0.0, 0.05);

        if let Some(mut flight) = self.active_flight {
            flight.elapsed += dt;
            let (pt, tilt, scale) = flight.pose_at(flight.elapsed);
            self.pos = pt;
            self.tilt_deg = tilt;
            self.scale = scale;

            if flight.finished() {
                self.pos = flight.end;
                self.tilt_deg = 0.0;
                self.scale = 1.0;
                self.active_flight = None;
                if self.spawn_ripple_on_land {
                    self.ripple = Some(Ripple::new(flight.end.x, flight.end.y, now));
                }
                // Let any remaining trail dots fade out smoothly on subsequent frames.
                self.decay_trail(dt);
            } else {
                self.trail = flight.trail_at(flight.elapsed);
                self.active_flight = Some(flight);
            }
        } else {
            // Critically-damped spring toward target.
            let dist = self.pos.distance_to(self.target);
            if dist > 0.25 || self.velocity.x.hypot(self.velocity.y) > 0.5 {
                let k = 120.0 * self.speed.factor();
                let damp = 2.0 * k.sqrt() * 0.78;
                let ax = k * (self.target.x - self.pos.x) - damp * self.velocity.x;
                let ay = k * (self.target.y - self.pos.y) - damp * self.velocity.y;
                self.velocity.x += ax * dt;
                self.velocity.y += ay * dt;
                self.pos.x += self.velocity.x * dt;
                self.pos.y += self.velocity.y * dt;

                // Subtle tilt toward spring velocity.
                let speed_px = self.velocity.x.hypot(self.velocity.y);
                let target_tilt = if speed_px > 20.0 {
                    let mut angle = self.velocity.y.atan2(self.velocity.x).to_degrees() + 135.0;
                    while angle > 180.0 {
                        angle -= 360.0;
                    }
                    while angle < -180.0 {
                        angle += 360.0;
                    }
                    let weight = (speed_px / 600.0).min(1.0);
                    (angle * weight).clamp(-MAX_TILT_DEG, MAX_TILT_DEG)
                } else {
                    0.0
                };
                self.tilt_deg += (target_tilt - self.tilt_deg) * (dt * 12.0).min(1.0);
                self.scale = 1.0;

                if self.pos.distance_to(self.target) < 0.25
                    && self.velocity.x.hypot(self.velocity.y) < 1.0
                {
                    self.pos = self.target;
                    self.velocity = Point::default();
                    self.tilt_deg = 0.0;
                }
            } else {
                self.pos = self.target;
                self.velocity = Point::default();
                self.tilt_deg = 0.0;
                self.scale = 1.0;
            }
            self.decay_trail(dt);
        }

        // Idle breathing pulse (0..1 cosine wave).
        if self.active_flight.is_none() {
            self.breath_elapsed = (self.breath_elapsed + dt) % BREATH_PERIOD_SECS;
            self.breath = (1.0 - (TAU * self.breath_elapsed / BREATH_PERIOD_SECS).cos()) * 0.5;
        } else {
            self.breath = 0.0;
        }

        // Error shake: 3 cycles, 6 px decaying over 0.4 s.
        if let Some(elapsed) = self.error_shake_elapsed {
            let next = elapsed + dt;
            if next >= ERROR_SHAKE_DURATION_SECS {
                self.error_shake_elapsed = None;
                self.shake_x = 0.0;
            } else {
                let frac = next / ERROR_SHAKE_DURATION_SECS;
                self.shake_x = ERROR_SHAKE_AMPLITUDE_PX * (frac * 3.0 * TAU).sin() * (1.0 - frac);
                self.error_shake_elapsed = Some(next);
            }
        } else {
            self.shake_x = 0.0;
        }

        // Expire completed click ripple.
        if let Some(ref r) = self.ripple {
            if r.is_expired_at(now) {
                self.ripple = None;
            }
        }
    }

    fn decay_trail(&mut self, dt: f64) {
        if self.trail.is_empty() {
            return;
        }
        // Exponential fade so residual trail vanishes cleanly in ~0.25 s after landing.
        let fade = (-dt * 14.0).exp();
        for dot in &mut self.trail {
            dot.alpha *= fade;
            dot.size *= 0.96_f64.powf(dt * 60.0);
        }
        self.trail.retain(|d| d.alpha > 0.01 && d.size > 0.5);
    }
}

/// Compute on-screen speech bubble placement next to the buddy.
///
/// Mirrors macOS `Overlay.swift`: places the bubble to the right of the buddy body center
/// (`tail_on_left = true`), flips to the left (`tail_on_left = false`) when near the right
/// screen edge, and clamps the rectangle inside the display with an 8 px margin.
pub fn bubble_rect(
    buddy_x: f64,
    buddy_y: f64,
    bubble_w: f64,
    bubble_h: f64,
    screen_w: f64,
    screen_h: f64,
) -> BubblePlacement {
    const MARGIN: f64 = 8.0;
    const TAIL_GAP: f64 = 16.0;
    const EDGE_PAD: f64 = 24.0;

    let center_x = buddy_x + TIP_TO_CENTER_X;
    let center_y = buddy_y + TIP_TO_CENTER_Y;

    let flip = center_x + EDGE_PAD + bubble_w > screen_w;
    let raw_x = if flip {
        center_x - TAIL_GAP - bubble_w
    } else {
        center_x + TAIL_GAP
    };
    let raw_y = center_y - bubble_h * 0.5;

    let max_x = (screen_w - bubble_w - MARGIN).max(MARGIN);
    let max_y = (screen_h - bubble_h - MARGIN).max(MARGIN);

    let x = raw_x.clamp(MARGIN, max_x);
    let y = raw_y.clamp(MARGIN, max_y);

    BubblePlacement {
        rect: Rect::new(x, y, bubble_w, bubble_h),
        tail_on_left: !flip,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flight_converges_to_target_and_respects_speed() {
        let t0 = Instant::now();
        let mut normal = FlightEngine::new(100.0, 500.0);
        normal.set_speed(CursorSpeed::Normal);
        normal.fly_to(900.0, 500.0);
        assert!(normal.is_flying());

        let mut fast = FlightEngine::new(100.0, 500.0);
        fast.set_speed(CursorSpeed::Fast);
        fast.fly_to(900.0, 500.0);

        let mut slow = FlightEngine::new(100.0, 500.0);
        slow.set_speed(CursorSpeed::Slow);
        slow.fly_to(900.0, 500.0);

        let mut saw_upward_arc = false;
        let mut saw_tilt = false;
        let mut fast_steps = 0usize;
        let mut normal_steps = 0usize;
        let mut slow_steps = 0usize;

        for step in 1..=200 {
            let now = t0 + Duration::from_millis(step * 16);
            if fast.is_flying() {
                fast.step(0.016, now);
                fast_steps += 1;
            }
            if normal.is_flying() {
                normal.step(0.016, now);
                normal_steps += 1;
                if normal.pos.y < 490.0 {
                    saw_upward_arc = true;
                }
                if normal.tilt_deg.abs() > 1.0 {
                    saw_tilt = true;
                }
            }
            if slow.is_flying() {
                slow.step(0.016, now);
                slow_steps += 1;
            }
        }

        assert!(!fast.is_flying());
        assert!(!normal.is_flying());
        assert!(!slow.is_flying());

        assert!(saw_upward_arc, "expected Bezier flight to arc upward");
        assert!(saw_tilt, "expected non-zero tilt during flight");
        assert!(fast_steps < normal_steps, "fast ({fast_steps}) should finish before normal ({normal_steps})");
        assert!(normal_steps < slow_steps, "normal ({normal_steps}) should finish before slow ({slow_steps})");

        assert!((normal.pos.x - 900.0).abs() < 1e-6);
        assert!((normal.pos.y - 500.0).abs() < 1e-6);
        assert_eq!(normal.tilt_deg, 0.0);
        assert_eq!(normal.scale, 1.0);
    }

    #[test]
    fn spring_movement_converges_smoothly() {
        let t0 = Instant::now();
        let mut engine = FlightEngine::new(50.0, 50.0);
        engine.set_spring_target(450.0, 300.0);

        for step in 1..=120 {
            engine.step(0.016, t0 + Duration::from_millis(step * 16));
        }

        assert!((engine.pos.x - 450.0).abs() < 1.0);
        assert!((engine.pos.y - 300.0).abs() < 1.0);
    }

    #[test]
    fn trail_spawns_during_flight_and_decays_after_landing() {
        let t0 = Instant::now();
        let mut engine = FlightEngine::new(100.0, 400.0);
        engine.set_speed(CursorSpeed::Fast);
        engine.fly_to(700.0, 400.0);

        // Mid-flight: trail dots should be present and monotonically fading.
        let mut now = t0;
        for _ in 0..12 {
            now += Duration::from_millis(16);
            engine.step(0.016, now);
        }
        assert!(engine.is_flying());
        assert!(!engine.trail.is_empty(), "expected trail dots mid-flight");
        for pair in engine.trail.windows(2) {
            assert!(pair[0].alpha >= pair[1].alpha);
            assert!(pair[0].size >= pair[1].size);
        }

        // Step until well after landing so trail completely decays.
        for _ in 0..100 {
            now += Duration::from_millis(16);
            engine.step(0.016, now);
        }
        assert!(!engine.is_flying());
        assert!(engine.trail.is_empty(), "trail should decay to empty after landing");
    }

    #[test]
    fn ripple_lifecycle_expands_fades_and_expires() {
        let t0 = Instant::now();
        let mut engine = FlightEngine::new(200.0, 200.0);
        engine.trigger_ripple_at(320.0, 240.0, t0);

        let r0 = engine.ripple.as_ref().expect("ripple should be active");
        let rad0 = r0.radius_at(t0);
        let alpha0 = r0.alpha_at(t0);
        assert!(alpha0 > 0.65);

        let t_mid = t0 + Duration::from_millis(300);
        engine.step(0.016, t_mid);
        let r_mid = engine.ripple.as_ref().expect("ripple should still be active at 300ms");
        assert!(r_mid.radius_at(t_mid) > rad0);
        assert!(r_mid.alpha_at(t_mid) < alpha0);
        assert!(r_mid.alpha_at(t_mid) > 0.0);

        let t_end = t0 + Duration::from_millis(650);
        engine.step(0.016, t_end);
        assert!(engine.ripple.is_none(), "ripple should expire after 600ms");
    }

    #[test]
    fn breath_and_error_shake_behave_as_expected() {
        let t0 = Instant::now();
        let mut engine = FlightEngine::new(200.0, 200.0);
        engine.trigger_error_shake();

        let mut saw_positive_shake = false;
        let mut saw_negative_shake = false;
        let mut max_breath = 0.0_f64;

        for step in 1..=30 {
            let now = t0 + Duration::from_millis(step * 16);
            engine.step(0.016, now);
            if engine.shake_x > 1.0 {
                saw_positive_shake = true;
            }
            if engine.shake_x < -1.0 {
                saw_negative_shake = true;
            }
            max_breath = max_breath.max(engine.breath);
            assert!((0.0..=1.0).contains(&engine.breath));
        }

        assert!(saw_positive_shake && saw_negative_shake, "error shake should oscillate");
        assert!(max_breath > 0.1, "idle breathing should oscillate above 0");
        assert_eq!(engine.shake_x, 0.0, "error shake should settle back to 0 after 0.4s");
    }

    #[test]
    fn bubble_rect_places_right_flips_left_and_clamps_on_screen() {
        let screen_w = 1920.0;
        let screen_h = 1080.0;
        let bw = 260.0;
        let bh = 100.0;

        // Middle-left buddy -> bubble sits to the right, tail on left.
        let left_case = bubble_rect(300.0, 500.0, bw, bh, screen_w, screen_h);
        assert!(left_case.tail_on_left);
        assert!(left_case.rect.x > 300.0);
        assert!(left_case.rect.x + left_case.rect.w <= screen_w - 8.0);

        // Near right edge -> bubble flips to the left, tail on right.
        let right_case = bubble_rect(1800.0, 500.0, bw, bh, screen_w, screen_h);
        assert!(!right_case.tail_on_left);
        assert!(right_case.rect.x < 1800.0);
        assert!(right_case.rect.x + right_case.rect.w <= screen_w - 8.0);

        // Near top edge -> clamped inside top margin.
        let top_case = bubble_rect(400.0, 2.0, bw, bh, screen_w, screen_h);
        assert!(top_case.rect.y >= 8.0);

        // Near bottom edge -> clamped inside bottom margin.
        let bottom_case = bubble_rect(400.0, 1075.0, bw, bh, screen_w, screen_h);
        assert!(bottom_case.rect.y + bottom_case.rect.h <= screen_h - 8.0);
    }
}
