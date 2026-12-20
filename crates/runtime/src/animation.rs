//! Keyed animations: sampling a track at a time, with hold, linear and
//! cubic-bezier interpolation, and the animation's loop mode.

use glam::Vec2;
use orie_format::{Interpolation, LoopMode};

#[derive(Debug, Clone, Copy)]
pub(crate) struct Key {
    pub time: f32,
    pub interpolation: Interpolation,
    pub bezier: [f32; 4],
    pub value: f32,
}

#[derive(Debug)]
pub(crate) struct TrackDef {
    pub node: usize,
    /// The animated property's key on the node.
    pub property: u32,
    keys: Vec<Key>,
}

impl TrackDef {
    pub fn new(node: usize, property: u32, mut keys: Vec<Key>) -> Self {
        keys.sort_by(|a, b| a.time.total_cmp(&b.time));
        Self {
            node,
            property,
            keys,
        }
    }

    /// The value at `time` (seconds into the animation), or `None` for a track without keys.
    fn sample(&self, time: f32) -> Option<f32> {
        let first = self.keys.first()?;
        let next = self.keys.partition_point(|k| k.time <= time);
        if next == 0 {
            return Some(first.value);
        }
        let key = &self.keys[next - 1];
        let Some(after) = self.keys.get(next) else {
            return Some(key.value);
        };
        let eased = ease(key, after.time, time);
        Some(key.value + (after.value - key.value) * eased)
    }
}

/// How far from `key` toward the next key (at `next_time`) `time` is, eased
/// by the key's interpolation: 0 holds `key`, 1 is the next key.
fn ease(key: &Key, next_time: f32, time: f32) -> f32 {
    let span = next_time - key.time;
    let f = if span > 0.0 {
        (time - key.time) / span
    } else {
        1.0
    };
    match key.interpolation {
        Interpolation::Hold => 0.0,
        Interpolation::Linear => f,
        Interpolation::Bezier => cubic_bezier(key.bezier, f),
    }
}

/// Per-vertex offsets of one sprite over time (blend shapes).
#[derive(Debug)]
pub(crate) struct DeformTrack {
    pub sprite: usize,
    /// Timing and easing of each key, in `time` order; `offsets` match by index.
    keys: Vec<Key>,
    offsets: Vec<Vec<Vec2>>,
}

impl DeformTrack {
    pub fn new(sprite: usize, mut keys: Vec<(Key, Vec<Vec2>)>) -> Self {
        keys.sort_by(|a, b| a.0.time.total_cmp(&b.0.time));
        let (keys, offsets) = keys.into_iter().unzip();
        Self {
            sprite,
            keys,
            offsets,
        }
    }

    /// Adds `scale` times the offsets at `time` (seconds into the
    /// animation) to `out`; returns false for a track without keys.
    fn accumulate(&self, time: f32, scale: f32, out: &mut [Vec2]) -> bool {
        if self.keys.is_empty() {
            return false;
        }
        let next = self.keys.partition_point(|k| k.time <= time);
        let (a, b, f) = if next == 0 {
            (0, 0, 0.0)
        } else if next == self.keys.len() {
            (next - 1, next - 1, 0.0)
        } else {
            (
                next - 1,
                next,
                ease(&self.keys[next - 1], self.keys[next].time, time),
            )
        };
        for ((o, from), to) in out.iter_mut().zip(&self.offsets[a]).zip(&self.offsets[b]) {
            *o += from.lerp(*to, f) * scale;
        }
        true
    }
}

#[derive(Debug)]
pub(crate) struct AnimationDef {
    duration: f32,
    loop_mode: LoopMode,
    pub tracks: Vec<TrackDef>,
    pub deforms: Vec<DeformTrack>,
    /// (time, event slot), sorted by time.
    pub events: Vec<(f32, usize)>,
}

impl AnimationDef {
    pub fn new(duration: f32, loop_mode: LoopMode) -> Self {
        Self {
            duration: duration.max(0.0),
            loop_mode,
            tracks: Vec::new(),
            deforms: Vec::new(),
            events: Vec::new(),
        }
    }

    /// Whether the animation still changes at `time` since it started.
    pub fn is_playing(&self, time: f32) -> bool {
        self.duration > 0.0 && (self.loop_mode != LoopMode::Once || time < self.duration)
    }

    fn local_time(&self, time: f32) -> f32 {
        let d = self.duration;
        if d <= 0.0 {
            return 0.0;
        }
        match self.loop_mode {
            LoopMode::Once => time.min(d),
            LoopMode::Loop => time.rem_euclid(d),
            LoopMode::PingPong => {
                let t = time.rem_euclid(2.0 * d);
                if t > d { 2.0 * d - t } else { t }
            }
        }
    }

    pub fn duration(&self) -> f32 {
        self.duration
    }

    /// The events whose keys the animation passed going from `from` to `to`
    /// (seconds since it started; `from` negative at the start, so keys at 0 fire).
    pub fn events_passed(&self, from: f32, to: f32, out: &mut Vec<usize>) {
        if self.events.is_empty() || to <= from {
            return;
        }
        let d = self.duration;
        let in_range = |lo: f32, hi: f32, out: &mut Vec<usize>| {
            out.extend(
                self.events
                    .iter()
                    .filter(|(t, _)| *t > lo && *t <= hi)
                    .map(|(_, e)| *e),
            );
        };
        if d <= 0.0 || self.loop_mode == LoopMode::Once {
            let end = if d > 0.0 { d } else { f32::MAX };
            in_range(from.min(end), to.min(end), out);
            return;
        }
        // Looping: walk the cycles between the two times.
        let (from_cycle, to_cycle) = ((from / d).floor(), (to / d).floor());
        if from_cycle == to_cycle {
            in_range(self.local_time(from).min(d), self.local_time(to), out);
            return;
        }
        let start = if from < 0.0 {
            -1.0
        } else {
            self.local_time(from)
        };
        in_range(start, d, out);
        for _ in 0..((to_cycle - from_cycle - 1.0).max(0.0) as usize).min(4) {
            in_range(-1.0, d, out);
        }
        in_range(-1.0, self.local_time(to), out);
    }

    /// Adds `scale` times a deform track's offsets at `time` since the
    /// animation started to `out`.
    pub fn accumulate_deform(
        &self,
        track: &DeformTrack,
        time: f32,
        scale: f32,
        out: &mut [Vec2],
    ) -> bool {
        track.accumulate(self.local_time(time), scale, out)
    }

    /// A track's value at `time` since the animation started.
    pub fn sample(&self, track: &TrackDef, time: f32) -> Option<f32> {
        track.sample(self.local_time(time))
    }
}

/// CSS-style cubic-bezier easing: control points (x1, y1), (x2, y2) between
/// (0, 0) and (1, 1); returns y where the curve's x equals `x`.
fn cubic_bezier([x1, y1, x2, y2]: [f32; 4], x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let (x1, x2) = (x1.clamp(0.0, 1.0), x2.clamp(0.0, 1.0));
    let bez = |a: f32, b: f32, u: f32| {
        let v = 1.0 - u;
        3.0 * v * v * u * a + 3.0 * v * u * u * b + u * u * u
    };
    let d_bez = |a: f32, b: f32, u: f32| {
        let v = 1.0 - u;
        3.0 * v * v * a + 6.0 * v * u * (b - a) + 3.0 * u * u * (1.0 - b)
    };
    // Newton from the linear guess, then bisection if it does not converge.
    let mut u = x;
    for _ in 0..8 {
        let err = bez(x1, x2, u) - x;
        if err.abs() < 1e-6 {
            return bez(y1, y2, u);
        }
        let slope = d_bez(x1, x2, u);
        if slope.abs() < 1e-6 {
            break;
        }
        u = (u - err / slope).clamp(0.0, 1.0);
    }
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    u = x;
    for _ in 0..32 {
        if bez(x1, x2, u) < x {
            lo = u;
        } else {
            hi = u;
        }
        u = 0.5 * (lo + hi);
    }
    bez(y1, y2, u)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(time: f32, value: f32, interpolation: Interpolation) -> Key {
        Key {
            time,
            interpolation,
            bezier: [0.42, 0.0, 0.58, 1.0],
            value,
        }
    }

    #[test]
    fn samples_between_and_beyond_keys() {
        let track = TrackDef::new(
            0,
            orie_format::NodeProps::KEY_X,
            vec![
                key(1.0, 10.0, Interpolation::Linear),
                key(3.0, 30.0, Interpolation::Hold),
            ],
        );
        assert_eq!(track.sample(0.0), Some(10.0));
        assert_eq!(track.sample(2.0), Some(20.0));
        assert_eq!(track.sample(9.0), Some(30.0));
    }

    #[test]
    fn hold_keeps_the_value_until_the_next_key() {
        let track = TrackDef::new(
            0,
            orie_format::NodeProps::KEY_X,
            vec![
                key(0.0, 1.0, Interpolation::Hold),
                key(1.0, 2.0, Interpolation::Hold),
            ],
        );
        assert_eq!(track.sample(0.99), Some(1.0));
        assert_eq!(track.sample(1.0), Some(2.0));
    }

    #[test]
    fn bezier_eases_symmetrically() {
        let ease = [0.42, 0.0, 0.58, 1.0];
        assert!((cubic_bezier(ease, 0.5) - 0.5).abs() < 1e-4);
        assert!(cubic_bezier(ease, 0.2) < 0.2);
        assert!(cubic_bezier(ease, 0.8) > 0.8);
        assert_eq!(cubic_bezier(ease, 0.0), 0.0);
        assert!((cubic_bezier(ease, 1.0) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn loop_modes_map_time() {
        let mut a = AnimationDef::new(2.0, LoopMode::Loop);
        assert_eq!(a.local_time(5.0), 1.0);
        a.loop_mode = LoopMode::PingPong;
        assert_eq!(a.local_time(3.0), 1.0);
        a.loop_mode = LoopMode::Once;
        assert_eq!(a.local_time(5.0), 2.0);
        assert!(!a.is_playing(2.5));
    }
}
