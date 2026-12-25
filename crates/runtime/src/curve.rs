//! Keyed curves: the one place that says what a track's value is between its
//! keys. The runtime plays them; the editor samples the same curves.

use glam::Vec2;
use phane_format::{Interpolation, KeyDeform, KeyFloat, LoopMode};

/// The keys around a time in a list sorted by time.
enum Span {
    /// Before the first key, after the last one, or exactly on one.
    At(usize),
    /// Between key `n` and `n + 1`.
    Between(usize),
}

fn span(count: usize, time_of: impl Fn(usize) -> f32, time: f32) -> Option<Span> {
    if count == 0 {
        return None;
    }
    let (mut next, mut end) = (0, count);
    while next < end {
        let mid = (next + end) / 2;
        if time_of(mid) <= time {
            next = mid + 1;
        } else {
            end = mid;
        }
    }
    Some(match next {
        0 => Span::At(0),
        n if n == count => Span::At(count - 1),
        n => Span::Between(n - 1),
    })
}

/// A number over time, from `KeyFloat`s.
#[derive(Debug, Clone, Default)]
pub struct FloatCurve {
    keys: Vec<KeyFloat>,
}

impl FloatCurve {
    pub fn new(keys: impl IntoIterator<Item = KeyFloat>) -> Self {
        let mut keys: Vec<_> = keys.into_iter().collect();
        keys.sort_by(|a, b| a.key.time.total_cmp(&b.key.time));
        Self { keys }
    }

    /// The value at `time`, held before the first key and after the last;
    /// `None` without keys.
    pub fn sample(&self, time: f32) -> Option<f32> {
        let n = match span(self.keys.len(), |n| self.keys[n].key.time, time)? {
            Span::At(n) => return Some(self.keys[n].value),
            Span::Between(n) => n,
        };
        let (a, b) = (&self.keys[n], &self.keys[n + 1]);
        let dt = b.key.time - a.key.time;
        let f = (time - a.key.time) / dt;
        Some(match a.interpolation {
            Interpolation::Hold => a.value,
            Interpolation::Linear => a.value + (b.value - a.value) * f,
            Interpolation::Bezier => {
                let (x1, y1) = fit_handle(a.out_time, a.out_value, dt);
                let (x2, y2) = fit_handle(-b.in_time, b.in_value, dt);
                let u = solve(x1 / dt, 1.0 - x2 / dt, f);
                cubic([a.value, a.value + y1, b.value + y2, b.value], u)
            }
        })
    }
}

/// A handle reaching `time` seconds into a segment of `dt` seconds, kept
/// inside it with its slope unchanged. Time then never runs backwards along
/// the curve, so every time has one value.
fn fit_handle(time: f32, value: f32, dt: f32) -> (f32, f32) {
    if time <= 0.0 {
        (0.0, value)
    } else if time > dt {
        (dt, value * dt / time)
    } else {
        (time, value)
    }
}

/// Vertex offsets over time, from `KeyDeform`s and the arrays they refer to.
#[derive(Debug, Clone, Default)]
pub struct DeformCurve {
    keys: Vec<(KeyDeform, Vec<Vec2>)>,
}

impl DeformCurve {
    pub fn new(keys: impl IntoIterator<Item = (KeyDeform, Vec<Vec2>)>) -> Self {
        let mut keys: Vec<_> = keys.into_iter().collect();
        keys.sort_by(|a, b| a.0.key.time.total_cmp(&b.0.key.time));
        Self { keys }
    }

    /// Adds `scale` times the offsets at `time` to `out`; false without keys.
    pub fn accumulate(&self, time: f32, scale: f32, out: &mut [Vec2]) -> bool {
        let (a, b, f) = match span(self.keys.len(), |n| self.keys[n].0.key.time, time) {
            None => return false,
            Some(Span::At(n)) => (n, n, 0.0),
            Some(Span::Between(n)) => {
                let (from, to) = (&self.keys[n].0, &self.keys[n + 1].0);
                let f = (time - from.key.time) / (to.key.time - from.key.time);
                (n, n + 1, progress(from, f))
            }
        };
        for ((o, from), to) in out.iter_mut().zip(&self.keys[a].1).zip(&self.keys[b].1) {
            *o += from.lerp(*to, f) * scale;
        }
        true
    }
}

/// How far from `key` toward the next one a fraction `f` of the time is.
fn progress(key: &KeyDeform, f: f32) -> f32 {
    match key.interpolation {
        Interpolation::Hold => 0.0,
        Interpolation::Linear => f,
        Interpolation::Bezier => {
            let u = solve(key.ease_x1.clamp(0.0, 1.0), key.ease_x2.clamp(0.0, 1.0), f);
            cubic([0.0, key.ease_y1, key.ease_y2, 1.0], u)
        }
    }
}

/// Where in an animation of `duration` seconds `time` seconds of playing it are.
pub fn position(time: f32, duration: f32, loop_mode: LoopMode) -> f32 {
    if duration <= 0.0 {
        return 0.0;
    }
    match loop_mode {
        LoopMode::Once => time.min(duration),
        LoopMode::Loop => time.rem_euclid(duration),
        LoopMode::PingPong => {
            let t = time.rem_euclid(2.0 * duration);
            if t > duration { 2.0 * duration - t } else { t }
        }
    }
}

/// The cubic with control values `p` at parameter `u`.
fn cubic(p: [f32; 4], u: f32) -> f32 {
    let v = 1.0 - u;
    v * v * v * p[0] + 3.0 * v * v * u * p[1] + 3.0 * v * u * u * p[2] + u * u * u * p[3]
}

/// The parameter where the cubic (0, `x1`, `x2`, 1), rising for `x1` and
/// `x2` in 0 to 1, passes `x`.
fn solve(x1: f32, x2: f32, x: f32) -> f32 {
    let at = |u: f32| cubic([0.0, x1, x2, 1.0], u);
    let slope = |u: f32| {
        let v = 1.0 - u;
        3.0 * v * v * x1 + 6.0 * v * u * (x2 - x1) + 3.0 * u * u * (1.0 - x2)
    };
    // Newton from the linear guess, then bisection if it does not converge.
    let mut u = x;
    for _ in 0..8 {
        let err = at(u) - x;
        if err.abs() < 1e-6 {
            return u;
        }
        let d = slope(u);
        if d.abs() < 1e-6 {
            break;
        }
        u = (u - err / d).clamp(0.0, 1.0);
    }
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..32 {
        u = 0.5 * (lo + hi);
        if at(u) < x {
            lo = u;
        } else {
            hi = u;
        }
    }
    u
}

#[cfg(test)]
mod tests {
    use super::*;
    use phane_format::KeyFrame;

    fn key(time: f32, value: f32, interpolation: Interpolation) -> KeyFloat {
        KeyFloat {
            key: KeyFrame { time },
            value,
            interpolation,
            ..KeyFloat::default()
        }
    }

    #[test]
    fn holds_beyond_the_keys_and_steps_or_runs_between_them() {
        let curve = FloatCurve::new([
            key(3.0, 30.0, Interpolation::Hold),
            key(1.0, 10.0, Interpolation::Linear),
            key(5.0, 0.0, Interpolation::Linear),
        ]);
        assert_eq!(curve.sample(0.0), Some(10.0));
        assert_eq!(curve.sample(2.0), Some(20.0));
        assert_eq!(curve.sample(4.99), Some(30.0));
        assert_eq!(curve.sample(5.0), Some(0.0));
        assert_eq!(curve.sample(9.0), Some(0.0));
        assert_eq!(FloatCurve::default().sample(0.0), None);
    }

    #[test]
    fn handles_shape_the_curve_in_the_values_own_space() {
        // CSS ease-in-out over 2 s from 10 to 30, as handles.
        let a = KeyFloat {
            out_time: 0.84,
            ..key(1.0, 10.0, Interpolation::Bezier)
        };
        let b = KeyFloat {
            in_time: -0.84,
            ..key(3.0, 30.0, Interpolation::Linear)
        };
        let curve = FloatCurve::new([a, b]);
        assert!((curve.sample(2.0).unwrap() - 20.0).abs() < 1e-3);
        assert!(curve.sample(1.4).unwrap() < 14.0);
        assert!(curve.sample(2.6).unwrap() > 26.0);
    }

    #[test]
    fn a_curve_between_equal_values_can_overshoot() {
        let a = KeyFloat {
            out_time: 0.3,
            out_value: 12.0,
            ..key(0.0, 5.0, Interpolation::Bezier)
        };
        let b = KeyFloat {
            in_time: -0.3,
            in_value: 12.0,
            ..key(1.0, 5.0, Interpolation::Linear)
        };
        assert!((FloatCurve::new([a, b]).sample(0.5).unwrap() - 14.0).abs() < 1e-3);
    }

    #[test]
    fn a_handle_longer_than_its_segment_keeps_its_slope() {
        let long = KeyFloat {
            out_time: 4.0,
            out_value: 8.0,
            ..key(0.0, 0.0, Interpolation::Bezier)
        };
        let fit = KeyFloat {
            out_time: 1.0,
            out_value: 2.0,
            ..long
        };
        let end = key(1.0, 1.0, Interpolation::Linear);
        for t in [0.1, 0.5, 0.9] {
            let (a, b) = (FloatCurve::new([long, end]), FloatCurve::new([fit, end]));
            assert_eq!(a.sample(t), b.sample(t));
        }
    }

    #[test]
    fn deform_keys_ease_their_progress() {
        let at = |time: f32, x: f32| {
            let key = KeyDeform {
                key: KeyFrame { time },
                interpolation: Interpolation::Bezier,
                ..KeyDeform::default()
            };
            (key, vec![Vec2::new(x, 0.0)])
        };
        let curve = DeformCurve::new([at(0.0, 0.0), at(1.0, 10.0)]);
        let sample = |time: f32| {
            let mut out = [Vec2::ZERO];
            assert!(curve.accumulate(time, 1.0, &mut out));
            out[0].x
        };
        assert!((sample(0.5) - 5.0).abs() < 1e-3);
        assert!(sample(0.2) < 2.0);
        assert_eq!(sample(2.0), 10.0);
    }

    #[test]
    fn loop_modes_map_time() {
        assert_eq!(position(5.0, 2.0, LoopMode::Loop), 1.0);
        assert_eq!(position(3.0, 2.0, LoopMode::PingPong), 1.0);
        assert_eq!(position(5.0, 2.0, LoopMode::Once), 2.0);
        assert_eq!(position(5.0, 0.0, LoopMode::Loop), 0.0);
    }
}
