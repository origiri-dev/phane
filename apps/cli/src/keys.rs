//! Animation tracks as directory JSON.

use serde_json::{Value, json};

/// CSS's `ease-in-out`.
pub const EASE: [f32; 4] = [0.42, 0.0, 0.58, 1.0];

/// A key: time, value and, to reach the next key along a curve, the
/// cubic-bezier control points of the segment between them (0 to 1 each).
pub type Key = (f32, f32, Option<[f32; 4]>);

/// A track of numbers named `id`; its keys are named after it.
pub fn float_track(id: &str, target: &str, property: &str, keys: &[Key]) -> Value {
    let mut out: Vec<Value> = keys
        .iter()
        .enumerate()
        .map(|(n, (time, value, _))| {
            json!({ "type": "KeyFloat", "id": format!("{id}-{n}"), "time": time, "value": value })
        })
        .collect();
    for (n, pair) in keys.windows(2).enumerate() {
        let ((t0, v0, ease), (t1, v1, _)) = (pair[0], pair[1]);
        let Some([x1, y1, x2, y2]) = ease else {
            continue;
        };
        let (dt, dv) = (t1 - t0, v1 - v0);
        out[n]["interpolation"] = json!("bezier");
        out[n]["out_time"] = json!(x1 * dt);
        out[n]["out_value"] = json!(y1 * dv);
        out[n]["handles"] = json!("free");
        out[n + 1]["in_time"] = json!((x2 - 1.0) * dt);
        out[n + 1]["in_value"] = json!((y2 - 1.0) * dv);
        out[n + 1]["handles"] = json!("free");
    }
    json!({ "type": "Track", "id": id, "target": target, "property": property, "children": out })
}
