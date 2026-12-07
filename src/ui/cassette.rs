//! Cassette (SPEC §5.4g): tape packs follow the song progress and the
//! reels turn at constant tape speed (the smaller pack spins faster).

use std::f32::consts::TAU;

/// Hub radius relative to a full tape pack.
pub const HUB: f32 = 0.36;
/// Tape speed in full-pack radii per second (visual, not real 4.76 cm/s).
const TAPE_SPEED: f32 = 0.55;
/// Run-up and run-out time constants (seconds).
const RUN_UP: f32 = 0.12;
const RUN_OUT: f32 = 0.3;

/// Tape pack radii (relative, `HUB`..1) of the left (supply) and right
/// (take-up) reel at `progress` 0..1; the tape area moves from left to
/// right, so the radius follows a square root.
pub fn pack_radii(progress: f32) -> [f32; 2] {
    let p = progress.clamp(0.0, 1.0);
    let r = |share: f32| (HUB * HUB + share * (1.0 - HUB * HUB)).sqrt();
    [r(1.0 - p), r(p)]
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Deck {
    angles: [f32; 2],
    /// 0 = stopped, 1 = playing speed.
    run: f32,
}

impl Deck {
    /// Advances by `dt`; returns the reel angles (radians, clockwise).
    pub fn update(&mut self, dt: f32, playing: bool, radii: [f32; 2]) -> [f32; 2] {
        let dt = dt.clamp(0.0, 0.25);
        let (target, tau) = if playing {
            (1.0, RUN_UP)
        } else {
            (0.0, RUN_OUT)
        };
        self.run += (target - self.run) * (1.0 - (-dt / tau).exp());
        if !playing && self.run < 0.002 {
            self.run = 0.0;
        }
        for (a, r) in self.angles.iter_mut().zip(radii) {
            *a = (*a + self.run * TAPE_SPEED / r.max(HUB) * dt * TAU).rem_euclid(TAU);
        }
        self.angles
    }

    #[cfg(test)]
    pub fn angles(&self) -> [f32; 2] {
        self.angles
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tape_moves_left_to_right() {
        let [l0, r0] = pack_radii(0.0);
        assert!((l0 - 1.0).abs() < 1e-5 && (r0 - HUB).abs() < 1e-5);
        let [l1, r1] = pack_radii(1.0);
        assert!((l1 - HUB).abs() < 1e-5 && (r1 - 1.0).abs() < 1e-5);
        // Tape area is conserved.
        for p in [0.2, 0.5, 0.8] {
            let [l, r] = pack_radii(p);
            assert!((l * l + r * r - (1.0 + HUB * HUB)).abs() < 1e-4);
        }
    }

    #[test]
    fn small_pack_spins_faster_and_pause_stops() {
        let mut d = Deck::default();
        let radii = pack_radii(0.1); // left full, right nearly empty
        for _ in 0..120 {
            d.update(1.0 / 60.0, true, radii);
        }
        let a = d.angles();
        let b = d.update(0.1, true, radii);
        let turn = |x: f32, y: f32| (y - x).rem_euclid(TAU);
        assert!(turn(a[1], b[1]) > turn(a[0], b[0]) * 1.5);
        for _ in 0..240 {
            d.update(1.0 / 60.0, false, radii);
        }
        let s = d.angles();
        assert_eq!(d.update(0.1, false, radii), s);
    }
}
