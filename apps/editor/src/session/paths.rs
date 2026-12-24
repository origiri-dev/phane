//! Editing the outline of a vector path. A path is seen as contours of
//! anchors, each with the handles that bend the segments beside it.
//!
//! An edit says of every point of the new path which points of the old one it
//! is a mix of ([`Mix`]). Whatever is stored per point (deform keys, bone
//! weights) is carried over by the same mixes, so it keeps its effect: a point
//! added to a curve moves along wherever the curve was animated to go.

use glam::Vec2;
use laminis_render::{Path, Verb};

/// A handle this close to its anchor is not one.
const NO_HANDLE: f32 = 1e-3;

/// Where an anchor's points are in the path.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AnchorPoints {
    pub at: usize,
    /// A closed contour may store its first point again as its last.
    pub again: Option<usize>,
    pub before: Option<usize>,
    pub after: Option<usize>,
}

impl AnchorPoints {
    /// Every point that moves when the anchor does.
    pub fn all(&self) -> impl Iterator<Item = usize> {
        [Some(self.at), self.again, self.before, self.after]
            .into_iter()
            .flatten()
    }

    /// The handles that can be seen, before and after.
    pub fn handles(&self, points: &[Vec2]) -> [Option<usize>; 2] {
        let seen = |p: &usize| points[*p].distance(points[self.at]) > NO_HANDLE;
        [self.before.filter(seen), self.after.filter(seen)]
    }

    /// Whether the outline goes straight through: the handles are in line.
    pub fn is_smooth(&self, points: &[Vec2]) -> bool {
        let [Some(before), Some(after)] = self.handles(points) else {
            return false;
        };
        let at = points[self.at];
        let (a, b) = (points[before] - at, points[after] - at);
        a.normalize_or_zero().dot(b.normalize_or_zero()) < -0.9995
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContourPoints {
    pub anchors: Vec<AnchorPoints>,
    pub closed: bool,
}

impl ContourPoints {
    /// The anchors each segment joins, in order.
    pub fn segments(&self) -> impl Iterator<Item = (usize, usize)> + use<> {
        let count = self.anchors.len();
        let segments = if self.closed && count > 1 {
            count
        } else {
            count.saturating_sub(1)
        };
        (0..segments).map(move |n| (n, (n + 1) % count))
    }

    /// A segment as a curve: its ends and what bends it between them.
    pub fn curve(&self, (from, to): (usize, usize), points: &[Vec2]) -> [Vec2; 4] {
        let (from, to) = (&self.anchors[from], &self.anchors[to]);
        if from.after.is_none() && to.before.is_none() {
            // Evenly gone through, as a line is.
            let (a, b) = (points[from.at], points[to.at]);
            return [a, a.lerp(b, 1.0 / 3.0), a.lerp(b, 2.0 / 3.0), b];
        }
        [
            points[from.at],
            points[from.after.unwrap_or(from.at)],
            points[to.before.unwrap_or(to.at)],
            points[to.at],
        ]
    }
}

pub fn on_curve([a, b, c, d]: [Vec2; 4], t: f32) -> Vec2 {
    let s = 1.0 - t;
    a * (s * s * s) + b * (3.0 * s * s * t) + c * (3.0 * s * t * t) + d * (t * t * t)
}

pub fn contours(path: &Path) -> Vec<ContourPoints> {
    let points = path.points();
    let mut contours: Vec<ContourPoints> = Vec::new();
    let mut next = 0;
    for verb in path.verbs() {
        let first = next;
        next += verb.points();
        // After a close, the next part starts where the last one did.
        if *verb != Verb::Move && contours.last().is_none_or(|c| c.closed) {
            let start = contours.last().map_or(0, |c| c.anchors[0].at);
            contours.push(ContourPoints {
                anchors: vec![AnchorPoints {
                    at: start,
                    ..Default::default()
                }],
                closed: false,
            });
        }
        let end = AnchorPoints {
            at: (first + verb.points()).saturating_sub(1),
            ..Default::default()
        };
        if *verb == Verb::Move {
            contours.push(ContourPoints {
                anchors: vec![end],
                closed: false,
            });
            continue;
        }
        let Some(ContourPoints { anchors, closed }) = contours.last_mut() else {
            continue;
        };
        match verb {
            Verb::Line => anchors.push(end),
            Verb::Cubic => {
                if let Some(last) = anchors.last_mut() {
                    last.after = Some(first);
                }
                anchors.push(AnchorPoints {
                    before: Some(first + 1),
                    ..end
                });
            }
            _ => {
                *closed = true;
                let ends = anchors.last().map(|a| points[a.at]);
                let meets = ends.is_some_and(|e| e.distance(points[anchors[0].at]) < NO_HANDLE);
                if anchors.len() > 1
                    && meets
                    && let Some(last) = anchors.pop()
                {
                    anchors[0].again = Some(last.at);
                    anchors[0].before = last.before;
                }
            }
        }
    }
    contours
}

/// A point as shares of the points before the edit, which sum to 1, and what
/// it is moved from there.
#[derive(Clone, Debug, PartialEq)]
pub struct Mix {
    pub shares: Vec<(usize, f32)>,
    offset: Vec2,
}

impl Mix {
    pub fn only(point: usize) -> Self {
        Self {
            shares: vec![(point, 1.0)],
            offset: Vec2::ZERO,
        }
    }

    pub fn of(&self, values: &[Vec2]) -> Vec2 {
        self.shares.iter().map(|(p, share)| values[*p] * *share).sum()
    }

    fn at(&self, points: &[Vec2]) -> Vec2 {
        self.of(points) + self.offset
    }

    /// This point plus some of another.
    fn plus(mut self, other: &Self, part: f32) -> Self {
        for &(point, share) in &other.shares {
            match self.shares.iter_mut().find(|(p, _)| *p == point) {
                Some((_, sum)) => *sum += share * part,
                None => self.shares.push((point, share * part)),
            }
        }
        self.offset += other.offset * part;
        self
    }

    fn toward(&self, other: &Self, t: f32) -> Self {
        self.clone().plus(self, -t).plus(other, t)
    }
}

#[derive(Clone, Debug)]
struct Anchor {
    at: Mix,
    before: Option<Mix>,
    after: Option<Mix>,
}

/// A path being edited.
pub struct Edit<'a> {
    points: &'a [Vec2],
    contours: Vec<(Vec<Anchor>, bool)>,
}

impl<'a> Edit<'a> {
    pub fn new(path: &'a Path) -> Self {
        let contours = contours(path).into_iter().map(|contour| {
            let anchors = contour.anchors.iter().map(|a| Anchor {
                at: Mix::only(a.at),
                before: a.before.map(Mix::only),
                after: a.after.map(Mix::only),
            });
            (anchors.collect(), contour.closed)
        });
        Self {
            points: path.points(),
            contours: contours.collect(),
        }
    }

    /// The path, and what each of its points is made of.
    pub fn finish(self) -> (Path, Vec<Mix>) {
        let mut verbs = Vec::new();
        let mut mixes: Vec<Mix> = Vec::new();
        for (anchors, closed) in &self.contours {
            let Some((first, last)) = anchors.first().zip(anchors.last()) else {
                continue;
            };
            verbs.push(Verb::Move);
            mixes.push(first.at.clone());
            // A straight way back needs no segment: closing makes it.
            let bends_back = *closed && (last.after.is_some() || first.before.is_some());
            let back = bends_back.then_some((last, first));
            for (from, to) in anchors.iter().zip(&anchors[1..]).chain(back) {
                if from.after.is_none() && to.before.is_none() {
                    verbs.push(Verb::Line);
                } else {
                    verbs.push(Verb::Cubic);
                    mixes.push(from.after.as_ref().unwrap_or(&from.at).clone());
                    mixes.push(to.before.as_ref().unwrap_or(&to.at).clone());
                }
                mixes.push(to.at.clone());
            }
            if *closed {
                verbs.push(Verb::Close);
            }
        }
        let points = mixes.iter().map(|m| m.at(self.points)).collect();
        let path = Path::from_parts(verbs, points).unwrap_or_default();
        (path, mixes)
    }

    fn contour(&mut self, contour: usize) -> &mut Vec<Anchor> {
        &mut self.contours[contour].0
    }

    /// Adds an anchor on a segment without changing the outline.
    pub fn split(&mut self, contour: usize, (from, to): (usize, usize), t: f32) {
        let anchors = self.contour(contour);
        let (a, b) = (&anchors[from], &anchors[to]);
        let mut added = Anchor {
            at: a.at.toward(&b.at, t),
            before: None,
            after: None,
        };
        if a.after.is_some() || b.before.is_some() {
            let (p0, p3) = (a.at.clone(), b.at.clone());
            let p1 = a.after.as_ref().unwrap_or(&p0).clone();
            let p2 = b.before.as_ref().unwrap_or(&p3).clone();
            let (p01, p12, p23) = (p0.toward(&p1, t), p1.toward(&p2, t), p2.toward(&p3, t));
            let (p012, p123) = (p01.toward(&p12, t), p12.toward(&p23, t));
            added.at = p012.toward(&p123, t);
            (added.before, added.after) = (Some(p012), Some(p123));
            anchors[from].after = Some(p01);
            anchors[to].before = Some(p23);
        }
        anchors.insert(from + 1, added);
    }

    /// Takes away the anchors `gone` says; what is left of a contour with
    /// fewer than two goes with them.
    pub fn remove(&mut self, gone: impl Fn(usize, usize) -> bool) {
        let points = self.points;
        for (c, (anchors, closed)) in self.contours.iter_mut().enumerate() {
            // Where something was between two anchors, no handles that do
            // nothing are left on the new segment.
            let count = anchors.len();
            let idle = |handle: &Option<Mix>, at: &Mix| {
                let handle = handle.as_ref().map_or(at.at(points), |h| h.at(points));
                handle.distance(at.at(points)) < NO_HANDLE
            };
            for from in (0..count).filter(|n| !gone(c, *n)) {
                let steps = if *closed { count } else { count - from };
                let next = (1..steps).find(|by| !gone(c, (from + by) % count));
                let Some(by) = next.filter(|by| *by > 1) else {
                    continue;
                };
                let to = (from + by) % count;
                if idle(&anchors[from].after, &anchors[from].at)
                    && idle(&anchors[to].before, &anchors[to].at)
                {
                    anchors[from].after = None;
                    anchors[to].before = None;
                }
            }
            let mut n = 0;
            anchors.retain(|_| {
                n += 1;
                !gone(c, n - 1)
            });
        }
        self.contours.retain(|(anchors, _)| anchors.len() > 1);
    }

    /// Takes an anchor's handles away, or gives it handles in line with its
    /// neighbors.
    pub fn set_smooth(&mut self, contour: usize, anchor: usize, smooth: bool) {
        let (anchors, closed) = &mut self.contours[contour];
        let count = anchors.len();
        let beside = |by: usize| match (anchor + by) % count {
            _ if count < 2 => None,
            n if *closed || n.abs_diff(anchor) == 1 => Some(anchors[n].at.clone()),
            _ => None,
        };
        let (previous, next) = (beside(count - 1), beside(1));
        let at = anchors[anchor].at.clone();
        (anchors[anchor].before, anchors[anchor].after) = match (smooth, previous, next) {
            (false, ..) | (_, None, None) => (None, None),
            (_, Some(previous), Some(next)) => (
                Some(at.clone().plus(&next, -1.0 / 6.0).plus(&previous, 1.0 / 6.0)),
                Some(at.plus(&next, 1.0 / 6.0).plus(&previous, -1.0 / 6.0)),
            ),
            (_, Some(previous), None) => (Some(at.toward(&previous, 1.0 / 3.0)), None),
            (_, None, Some(next)) => (None, Some(at.toward(&next, 1.0 / 3.0))),
        };
    }

    /// Goes on from a contour's last anchor to a new one at `to`.
    pub fn extend(&mut self, contour: usize, to: Vec2) {
        let points = self.points;
        let anchors = self.contour(contour);
        let Some(last) = anchors.last() else { return };
        let mut at = last.at.clone();
        at.offset += to - at.at(points);
        anchors.push(Anchor {
            at,
            before: None,
            after: None,
        });
    }

    /// Bends the outline at an anchor. `None` leaves a side as it is.
    pub fn bend(&mut self, contour: usize, anchor: usize, sides: [Option<Vec2>; 2]) {
        let points = self.points;
        let anchor = &mut self.contour(contour)[anchor];
        let handle = |to: Vec2| {
            let mut at = anchor.at.clone();
            at.offset += to - at.at(points);
            at
        };
        let [before, after] = sides.map(|side| side.map(handle));
        anchor.before = before.or(anchor.before.take());
        anchor.after = after.or(anchor.after.take());
    }

    pub fn close(&mut self, contour: usize) {
        self.contours[contour].1 = true;
    }

    /// Makes a contour's first anchor its last.
    pub fn reverse(&mut self, contour: usize) {
        let anchors = self.contour(contour);
        anchors.reverse();
        for anchor in anchors {
            std::mem::swap(&mut anchor.before, &mut anchor.after);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drop_shape() -> Path {
        let mut path = Path::new();
        path.move_to(Vec2::ZERO)
            .cubic_to(Vec2::new(30.0, 0.0), Vec2::new(40.0, 30.0), Vec2::new(40.0, 60.0))
            .line_to(Vec2::new(0.0, 60.0))
            .close();
        path
    }

    /// Points along every segment, by the share of its contour gone through.
    fn along(path: &Path) -> Vec<Vec2> {
        let contour = &contours(path)[0];
        let curves = contour.segments().map(|s| contour.curve(s, path.points()));
        curves
            .flat_map(|c| (0..=300).map(move |n| on_curve(c, n as f32 / 300.0)))
            .collect()
    }

    fn nearest(p: Vec2, line: &[Vec2]) -> f32 {
        line.iter().map(|q| q.distance(p)).fold(f32::MAX, f32::min)
    }

    #[test]
    fn a_path_is_read_and_written_as_it_is() {
        let mut circle = Path::new();
        circle.circle(Vec2::ONE, 5.0);
        for path in [drop_shape(), circle.clone()] {
            let (same, mixes) = Edit::new(&path).finish();
            assert_eq!(same, path);
            assert!(mixes.iter().enumerate().all(|(n, m)| m.of(path.points()) == path.points()[n]));
        }
        let contours = contours(&circle);
        assert_eq!(contours[0].anchors.len(), 4, "the end is the start again");
        assert_eq!(contours[0].anchors[0].again, Some(12));
        assert!(contours[0].anchors.iter().all(|a| a.is_smooth(circle.points())));
    }

    #[test]
    fn splitting_keeps_the_outline_wherever_it_moves() {
        let path = drop_shape();
        for segment in [(0, 1), (1, 2), (2, 0)] {
            let mut edit = Edit::new(&path);
            edit.split(0, segment, 0.3);
            let (split, mixes) = edit.finish();
            assert_eq!(contours(&split)[0].anchors.len(), 4);
            // Bend the old path and carry the bend over to the new one.
            let mut bent = path.clone();
            for (n, p) in bent.points_mut().iter_mut().enumerate() {
                *p += Vec2::new((n as f32 * 2.0).sin(), (n as f32).cos()) * 12.0;
            }
            let mut carried = split.clone();
            for (p, mix) in carried.points_mut().iter_mut().zip(&mixes) {
                *p = mix.of(bent.points());
            }
            for (old, new) in [(&path, &split), (&bent, &carried)] {
                let (old, new) = (along(old), along(new));
                assert!(new.iter().all(|p| nearest(*p, &old) < 0.3), "{segment:?}");
            }
            let (from, to) = segment;
            let curve = contours(&bent)[0].curve((from, to), bent.points());
            let added = contours(&carried)[0].anchors[from + 1].at;
            assert!(carried.points()[added].distance(on_curve(curve, 0.3)) < 1e-3);
        }
    }

    #[test]
    fn anchors_turn_smooth_and_back() {
        let path = drop_shape();
        let mut edit = Edit::new(&path);
        edit.set_smooth(0, 2, true);
        let (smooth, _) = edit.finish();
        assert!(contours(&smooth)[0].anchors[2].is_smooth(smooth.points()));
        let mut edit = Edit::new(&smooth);
        edit.set_smooth(0, 2, false);
        let (corner, _) = edit.finish();
        let anchor = &contours(&corner)[0].anchors[2];
        assert_eq!(anchor.handles(corner.points()), [None, None]);
    }

    #[test]
    fn a_path_grows_bends_closes_and_shrinks() {
        let mut path = Path::new();
        path.move_to(Vec2::ZERO);
        for to in [Vec2::new(10.0, 0.0), Vec2::new(10.0, 10.0)] {
            let mut edit = Edit::new(&path);
            edit.extend(0, to);
            path = edit.finish().0;
        }
        assert_eq!(path.verbs(), [Verb::Move, Verb::Line, Verb::Line]);
        let mut edit = Edit::new(&path);
        edit.bend(0, 2, [Some(Vec2::new(14.0, 10.0)), Some(Vec2::new(6.0, 10.0))]);
        edit.close(0);
        let (closed, _) = edit.finish();
        use Verb::{Close, Cubic, Line, Move};
        assert_eq!(closed.verbs(), [Move, Line, Cubic, Cubic, Close]);
        assert!(contours(&closed)[0].anchors[2].is_smooth(closed.points()));

        let mut edit = Edit::new(&path);
        edit.reverse(0);
        edit.extend(0, Vec2::new(-5.0, 0.0));
        let (longer, _) = edit.finish();
        assert_eq!(longer.points()[0], Vec2::new(10.0, 10.0));
        assert_eq!(longer.points()[3], Vec2::new(-5.0, 0.0));

        let mut edit = Edit::new(&closed);
        edit.remove(|_, anchor| anchor == 1);
        assert_eq!(contours(&edit.finish().0)[0].anchors.len(), 2);
        let mut edit = Edit::new(&closed);
        edit.remove(|_, anchor| anchor > 0);
        assert!(edit.finish().0.is_empty(), "one point is no path");
    }
}
