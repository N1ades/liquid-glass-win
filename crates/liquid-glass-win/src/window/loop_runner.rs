//! Adaptive zero-idle-CPU sleep cadence for Liquid Glass event loops.

use std::time::Duration;

/// Parameters controlling the adaptive event-loop wait timeout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct LoopCadence {
    /// True while springs, fade transitions, hover pills, or scrubbers are moving.
    pub animating: bool,
    /// True while the user is actively dragging the window or a modal sheet.
    pub dragging: bool,
    /// True when the window currently has foreground focus.
    pub focused: bool,
    /// True when the window is minimized (`IsIconic`).
    pub minimized: bool,
    /// True when live WGC desktop refraction is active and visible.
    pub live_desktop_refraction: bool,
    /// True when another opaque window fully covers this window on screen.
    pub desktop_occluded: bool,
}

/// Computes the optimal `MsgWaitForMultipleObjectsEx` timeout for the current frame state.
///
/// - Animating or dragging: `6 ms` (120–165 Hz crispness).
/// - Minimized: `250 ms` (near-zero idle CPU).
/// - Live desktop refraction (unoccluded): `33 ms` (~30 Hz focused) or `66 ms` (~15 Hz unfocused).
/// - Static / occluded / `HostBackdrop`: `90 ms` focused, `250 ms` unfocused.
#[must_use]
pub const fn adaptive_wait_duration(c: LoopCadence) -> Duration {
    if c.minimized {
        Duration::from_millis(250)
    } else if c.animating || c.dragging {
        Duration::from_millis(6)
    } else if c.live_desktop_refraction && !c.desktop_occluded {
        if c.focused {
            Duration::from_millis(33)
        } else {
            Duration::from_millis(66)
        }
    } else if c.focused {
        Duration::from_millis(90)
    } else {
        Duration::from_millis(250)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_tiers_match_power_and_responsiveness_targets() {
        let base = LoopCadence {
            animating: false,
            dragging: false,
            focused: true,
            minimized: false,
            live_desktop_refraction: false,
            desktop_occluded: false,
        };
        assert_eq!(adaptive_wait_duration(base), Duration::from_millis(90));
        assert_eq!(
            adaptive_wait_duration(LoopCadence {
                animating: true,
                ..base
            }),
            Duration::from_millis(6)
        );
        assert_eq!(
            adaptive_wait_duration(LoopCadence {
                live_desktop_refraction: true,
                ..base
            }),
            Duration::from_millis(33)
        );
        assert_eq!(
            adaptive_wait_duration(LoopCadence {
                live_desktop_refraction: true,
                focused: false,
                ..base
            }),
            Duration::from_millis(66)
        );
        assert_eq!(
            adaptive_wait_duration(LoopCadence {
                live_desktop_refraction: true,
                desktop_occluded: true,
                focused: false,
                ..base
            }),
            Duration::from_millis(250)
        );
        assert_eq!(
            adaptive_wait_duration(LoopCadence {
                animating: true,
                minimized: true,
                ..base
            }),
            Duration::from_millis(250)
        );
    }
}
