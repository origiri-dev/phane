//! Animations: their tracks, their loop mode and the events they pass.

use glam::Vec2;
use phane_format::LoopMode;

use crate::curve::{DeformCurve, FloatCurve, position};

/// One animated number of one node.
#[derive(Debug)]
pub(crate) struct TrackDef {
    pub node: usize,
    /// The animated property's key on the node.
    pub property: u32,
    pub curve: FloatCurve,
}

/// Per-vertex offsets of one sprite over time (blend shapes).
#[derive(Debug)]
pub(crate) struct DeformTrack {
    pub sprite: usize,
    pub curve: DeformCurve,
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
        position(time, self.duration, self.loop_mode)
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
        track.curve.accumulate(self.local_time(time), scale, out)
    }

    /// A track's value at `time` since the animation started.
    pub fn sample(&self, track: &TrackDef, time: f32) -> Option<f32> {
        track.curve.sample(self.local_time(time))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_one_shot_animation_ends() {
        let mut a = AnimationDef::new(2.0, LoopMode::Loop);
        assert!(a.is_playing(2.5));
        a.loop_mode = LoopMode::Once;
        assert!(a.is_playing(1.5));
        assert!(!a.is_playing(2.5));
    }
}
