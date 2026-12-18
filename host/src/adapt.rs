//! Adaptive quality for slow Wi-Fi.
//!
//! The stream loop reports how long it spent blocked sending to the phone. Sends only block
//! when the network can't keep up, so a high blocked share means "too much data": step the
//! bitrate (and at the bottom, the frame rate) down at once. When the link has been calm for a
//! while, step back up slowly toward the user's setting.

use std::time::{Duration, Instant};

/// Bitrate steps as a share of the configured bitrate.
const STEPS: [f64; 5] = [1.0, 0.6, 0.4, 0.25, 0.15];
/// Lowest bitrate we go to, in Mbit/s.
const MIN_MBPS: u32 = 2;
/// The bottom steps also halve the frame rate (to at most this).
const LOW_FPS: u32 = 30;
const WINDOW: Duration = Duration::from_secs(1);
/// Blocked for more than this share of a second = congested.
const CONGESTED: f64 = 0.35;
/// Blocked for less than this share = calm.
const CALM: f64 = 0.10;
const MIN_GAP_DOWN: Duration = Duration::from_secs(2);
const MIN_GAP_UP: Duration = Duration::from_secs(20);
const CALM_WINDOWS_TO_STEP_UP: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level {
    pub mbps: u32,
    pub fps: u32,
}

pub struct Adapter {
    levels: Vec<Level>,
    idx: usize,
    last_change: Instant,
    window_start: Instant,
    blocked: Duration,
    calm: u32,
}

impl Adapter {
    pub fn new(max_mbps: u32, max_fps: u32, now: Instant) -> Adapter {
        let mut levels: Vec<Level> = Vec::new();
        for (i, f) in STEPS.iter().enumerate() {
            let mbps = ((max_mbps as f64 * f).round() as u32).max(MIN_MBPS).min(max_mbps.max(1));
            let fps = if i >= 3 { max_fps.min(LOW_FPS) } else { max_fps };
            let l = Level { mbps, fps };
            if levels.last() != Some(&l) {
                levels.push(l);
            }
        }
        Adapter { levels, idx: 0, last_change: now, window_start: now, blocked: Duration::ZERO, calm: 0 }
    }

    /// Starts at the highest level at or below `mbps` (used for mobile-data connections).
    pub fn start_at_most(&mut self, mbps: u32) {
        while self.idx + 1 < self.levels.len() && self.levels[self.idx].mbps > mbps {
            self.idx += 1;
        }
    }

    pub fn current(&self) -> Level {
        self.levels[self.idx]
    }

    pub fn add_blocked(&mut self, d: Duration) {
        self.blocked += d;
    }

    /// Call often. Returns a new level when quality should change.
    pub fn tick(&mut self, now: Instant) -> Option<Level> {
        let span = now.duration_since(self.window_start);
        if span < WINDOW {
            return None;
        }
        let share = self.blocked.as_secs_f64() / span.as_secs_f64();
        self.window_start = now;
        self.blocked = Duration::ZERO;

        if share > CONGESTED {
            self.calm = 0;
            if self.idx + 1 < self.levels.len() && now.duration_since(self.last_change) >= MIN_GAP_DOWN {
                self.idx += 1;
                self.last_change = now;
                return Some(self.current());
            }
            return None;
        }
        if share < CALM {
            self.calm += 1;
        } else {
            self.calm = 0;
        }
        if self.idx > 0 && self.calm >= CALM_WINDOWS_TO_STEP_UP && now.duration_since(self.last_change) >= MIN_GAP_UP {
            self.idx -= 1;
            self.calm = 0;
            self.last_change = now;
            return Some(self.current());
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ladder_for_20_mbps_60_fps() {
        let a = Adapter::new(20, 60, Instant::now());
        let v: Vec<(u32, u32)> = a.levels.iter().map(|l| (l.mbps, l.fps)).collect();
        assert_eq!(v, vec![(20, 60), (12, 60), (8, 60), (5, 30), (3, 30)]);
    }

    #[test]
    fn start_lower_for_remote() {
        let mut a = Adapter::new(20, 60, Instant::now());
        a.start_at_most(8);
        assert_eq!(a.current(), Level { mbps: 8, fps: 60 });
    }

    #[test]
    fn small_bitrates_collapse_duplicates() {
        let a = Adapter::new(2, 30, Instant::now());
        assert_eq!(a.levels.len(), 1);
    }

    #[test]
    fn steps_down_fast_and_up_slowly() {
        let t0 = Instant::now();
        let mut a = Adapter::new(20, 60, t0);
        let sec = |n: u64| t0 + Duration::from_secs(n);
        // Congested second, but too soon after start (2 s gap) -> no change at 1 s.
        a.add_blocked(Duration::from_millis(800));
        assert_eq!(a.tick(sec(1)), None);
        a.add_blocked(Duration::from_millis(800));
        assert_eq!(a.tick(sec(2)), Some(Level { mbps: 12, fps: 60 }));
        a.add_blocked(Duration::from_millis(800));
        assert_eq!(a.tick(sec(3)), None); // gap
        a.add_blocked(Duration::from_millis(800));
        assert_eq!(a.tick(sec(4)), Some(Level { mbps: 8, fps: 60 }));
        // Calm: needs 10 calm windows and 20 s since the last change.
        let mut up = None;
        for s in 5..=24 {
            up = a.tick(sec(s));
            if up.is_some() {
                assert_eq!(s, 24);
            }
        }
        assert_eq!(up, Some(Level { mbps: 12, fps: 60 }));
    }
}
