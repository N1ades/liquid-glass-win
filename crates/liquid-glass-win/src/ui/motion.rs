//! Owned 2nd-order underdamped spring and exponential motion engine (zero `thread_local!`).
//!
//! Automatically prunes stale animation channels after 2 unseen frames and settles cleanly
//! to `0%` idle CPU when all active springs and transitions reach equilibrium.

use crate::canvas::Rect;

/// Integrates a 2nd-order harmonic spring using 2 substeps of semi-implicit Euler for stability
/// across 30–240 Hz frame intervals. Returns `true` while still in motion.
#[allow(clippy::too_many_arguments)]
pub fn integrate_spring(
    pos: &mut f32,
    vel: &mut f32,
    target: f32,
    dt: f32,
    stiffness: f32,
    damping: f32,
    eps: f32,
    still: bool,
) -> bool {
    let vel_eps = eps * 8.0;
    if still || ((*pos - target).abs() <= eps && vel.abs() <= vel_eps) {
        *pos = target;
        *vel = 0.0;
        return false;
    }
    let h = dt.clamp(0.001, 0.032) * 0.5;
    for _ in 0..2 {
        let acc = stiffness * (target - *pos) - damping * *vel;
        *vel += acc * h;
        *pos += *vel * h;
    }
    if (*pos - target).abs() <= eps && vel.abs() <= vel_eps {
        *pos = target;
        *vel = 0.0;
        false
    } else {
        true
    }
}

/// Computes a deterministic FNV-1a animation key from a widget `tag` and rounded logical [`Rect`].
#[must_use]
pub fn anim_key(tag: u64, r: Rect) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ tag;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    for v in [
        r.x.round() as i32,
        r.y.round() as i32,
        r.w.round() as i32,
        r.h.round() as i32,
    ] {
        h ^= u64::from(v as u32);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Computes a deterministic FNV-1a animation key from a stable `tag` and string/integer ID
/// (preferred for scrolling or resizing widgets whose `Rect` changes frame-to-frame).
#[must_use]
pub fn stable_id(tag: u64, name: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ tag;
    for &b in name.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Per-window animation state bank storing exponential transitions and 2nd-order springs.
#[derive(Clone, Debug)]
pub struct AnimBank {
    dt: f32,
    still: bool,
    active: bool,
    frame: u64,
    entries: Vec<(u64, f32, u64)>,
    springs: Vec<(u64, f32, f32, u64)>,
}

impl Default for AnimBank {
    fn default() -> Self {
        Self::new()
    }
}

impl AnimBank {
    /// Creates an empty animation bank.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            dt: 0.016,
            still: false,
            active: false,
            frame: 0,
            entries: Vec::new(),
            springs: Vec::new(),
        }
    }

    /// Starts a new animation frame with elapsed `dt` seconds and `still` (`Reduce Motion`) flag.
    pub fn begin(&mut self, dt: f32, still: bool) {
        self.dt = dt.clamp(0.001, 0.032);
        self.still = still;
        self.active = false;
        self.frame = self.frame.wrapping_add(1);
    }

    /// Finishes the frame, pruning unused entries older than 2 frames, and returns `true` if any
    /// transition or spring is still moving.
    pub fn end(&mut self) -> bool {
        let cur = self.frame;
        self.entries.retain(|e| cur.wrapping_sub(e.2) <= 2);
        self.springs.retain(|s| cur.wrapping_sub(s.3) <= 2);
        self.active
    }

    /// Clears all stored animation state (useful on full resets or deterministic tests).
    pub fn reset(&mut self) {
        self.entries.clear();
        self.springs.clear();
        self.active = false;
        self.frame = 0;
    }

    /// True if any animation stepped this frame has not settled yet.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// Peeks the current value of an exponential transition without advancing it.
    #[must_use]
    pub fn peek(&self, key: u64) -> Option<f32> {
        self.entries.iter().find(|e| e.0 == key).map(|e| e.1)
    }

    /// Peeks the current position of a 2nd-order spring without advancing it.
    #[must_use]
    pub fn spring_peek(&self, key: u64) -> Option<f32> {
        self.springs.iter().find(|s| s.0 == key).map(|s| s.1)
    }

    /// Advances an exponential decay channel toward `target` (initializes directly at `target`).
    pub fn step(&mut self, key: u64, target: f32, speed: f32) -> f32 {
        self.step_from(key, target, target, speed)
    }

    /// Advances an exponential decay channel toward `target`, starting from `initial` on first sight.
    pub fn step_from(&mut self, key: u64, initial: f32, target: f32, speed: f32) -> f32 {
        let cur_frame = self.frame;
        let still = self.still;
        let dt = self.dt;
        let mut moving = false;
        let out = if let Some(entry) = self.entries.iter_mut().find(|e| e.0 == key) {
            entry.2 = cur_frame;
            if still || (entry.1 - target).abs() < 0.003 {
                entry.1 = target;
            } else {
                let k = 1.0 - (-speed * dt).exp();
                entry.1 += (target - entry.1) * k;
                if (entry.1 - target).abs() < 0.003 {
                    entry.1 = target;
                } else {
                    moving = true;
                }
            }
            entry.1
        } else {
            let start = if still { target } else { initial };
            if !still && (start - target).abs() >= 0.003 {
                moving = true;
            }
            self.entries.push((key, start, cur_frame));
            start
        };
        if moving {
            self.active = true;
        }
        out
    }

    fn spring_inner(
        &mut self,
        key: u64,
        target: f32,
        stiffness: f32,
        damping: f32,
        eps: f32,
        snap_now: bool,
    ) -> (f32, f32) {
        let cur_frame = self.frame;
        let still = self.still;
        let dt = self.dt;
        let mut moving = false;
        let out = if let Some(entry) = self.springs.iter_mut().find(|s| s.0 == key) {
            entry.3 = cur_frame;
            if snap_now {
                entry.1 = target;
                entry.2 = 0.0;
            } else {
                moving = integrate_spring(
                    &mut entry.1,
                    &mut entry.2,
                    target,
                    dt,
                    stiffness,
                    damping,
                    eps,
                    still,
                );
            }
            (entry.1, entry.2)
        } else {
            self.springs.push((key, target, 0.0, cur_frame));
            (target, 0.0)
        };
        if moving {
            self.active = true;
        }
        out
    }

    /// Steps a 2nd-order spring for normalized `[0, 1]` or index values (`eps = 0.002`).
    pub fn spring(&mut self, key: u64, target: f32, stiffness: f32, damping: f32) -> (f32, f32) {
        self.spring_inner(key, target, stiffness, damping, 0.002, false)
    }

    /// Steps a 2nd-order spring for normalized values with optional instant snap.
    pub fn spring_snap(
        &mut self,
        key: u64,
        target: f32,
        stiffness: f32,
        damping: f32,
        snap_now: bool,
    ) -> (f32, f32) {
        self.spring_inner(key, target, stiffness, damping, 0.002, snap_now)
    }

    /// Steps a 2nd-order spring for logical pixel coordinates (`eps = 0.15 px`).
    pub fn spring_px(
        &mut self,
        key: u64,
        target: f32,
        stiffness: f32,
        damping: f32,
        snap_now: bool,
    ) -> (f32, f32) {
        self.spring_inner(key, target, stiffness, damping, 0.15, snap_now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_converges_and_reaches_zero_idle_activity() {
        let mut bank = AnimBank::new();
        bank.begin(0.016, false);
        let (p0, _) = bank.spring(1, 0.0, 340.0, 25.0);
        assert!((p0 - 0.0).abs() < 1e-6);
        assert!(!bank.end());

        let mut moved = false;
        let mut settled = false;
        for _ in 0..180 {
            bank.begin(0.016, false);
            let (p, _) = bank.spring(1, 1.0, 340.0, 25.0);
            if p > 0.1 && p < 0.99 {
                moved = true;
            }
            if !bank.end() {
                settled = true;
                break;
            }
        }
        assert!(moved);
        assert!(settled);
        assert!((bank.spring_peek(1).unwrap_or(0.0) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn reduce_motion_snaps_instantly_and_prunes_stale_entries() {
        let mut bank = AnimBank::new();
        bank.begin(0.016, true);
        let v = bank.step_from(42, 0.0, 1.0, 20.0);
        assert!((v - 1.0).abs() < 1e-6);
        assert!(!bank.end());

        // Advance 3 frames without touching key 42 -> pruned cleanly
        for _ in 0..3 {
            bank.begin(0.016, false);
            let _ = bank.end();
        }
        assert_eq!(bank.peek(42), None);
    }
}
