//! `origiri-keyframes`' view as the Slint types of this shell.

use origiri_keyframes::{KeyShape, Mode, View};
use slint::{ModelRc, VecModel};

use crate::{
    KeyframeCurve, KeyframeData, KeyframeHandle, KeyframeKey, KeyframeRow, KeyframeShape,
    KeyframeValueTick, TimeTick,
};

pub fn keyframe_data(view: View) -> KeyframeData {
    let color = |color: Option<usize>| color.map_or(-1, |c| c as i32);
    let (span_start, span_end) = view.selected_span.unwrap_or_default();
    KeyframeData {
        curves_mode: view.mode == Mode::Curves,
        ticks: model(view.ticks, |t| TimeTick {
            x: t.x as f32,
            label: t.label.into(),
        }),
        value_ticks: model(view.value_ticks, |t| KeyframeValueTick {
            y: t.y as f32,
            label: t.label.into(),
        }),
        rows: model(view.rows, |r| KeyframeRow {
            index: r.index as i32,
            y: r.y as f32,
            label: r.label.into(),
            depth: r.depth as i32,
            folds: r.folds,
            folded: r.folded,
            selected: r.selected,
            color: color(r.color),
        }),
        keys: model(view.keys, |k| KeyframeKey {
            x: k.x as f32,
            y: k.y as f32,
            shape: match k.shape {
                KeyShape::Hold => KeyframeShape::Hold,
                KeyShape::Linear => KeyframeShape::Linear,
                KeyShape::Bezier => KeyframeShape::Bezier,
                KeyShape::Event => KeyframeShape::Event,
                KeyShape::Summary => KeyframeShape::Summary,
            },
            color: color(k.color),
            selected: k.selected,
        }),
        curves: model(view.curves, |c| KeyframeCurve {
            path: c.path.into(),
            color: c.color as i32,
        }),
        handles: model(view.handles, |h| KeyframeHandle {
            x: h.x as f32,
            y: h.y as f32,
        }),
        handle_lines: view.handle_lines.into(),
        content_start: view.start as f32,
        content_end: view.end as f32,
        has_playhead: view.playhead.is_some(),
        playhead: view.playhead.unwrap_or_default() as f32,
        has_span: view.selected_span.is_some(),
        span_start: span_start as f32,
        span_end: span_end as f32,
        has_marquee: view.marquee.is_some(),
        marquee_x: view.marquee.map_or(0.0, |m| m.x as f32),
        marquee_y: view.marquee.map_or(0.0, |m| m.y as f32),
        marquee_width: view.marquee.map_or(0.0, |m| m.width as f32),
        marquee_height: view.marquee.map_or(0.0, |m| m.height as f32),
        range_start: view.range_bar.start as f32,
        range_size: view.range_bar.size as f32,
    }
}

fn model<T, U: Clone + 'static>(items: Vec<T>, map: impl Fn(T) -> U) -> ModelRc<U> {
    ModelRc::new(VecModel::from(
        items.into_iter().map(map).collect::<Vec<U>>(),
    ))
}
