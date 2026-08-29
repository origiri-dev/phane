# Task: 3D viewport camera pan + reference grid

## Context

User's framing: "3D空間の操作をもっとよくしよう" (let's improve 3D-space
manipulation), asked via AskUserQuestion which specific improvement to make
first. User picked "パン操作の追加" (add pan) and, via free text, "グリッド線"
(grid lines). Priority 1 (free-orbit perspective camera) from
`.agents/tasks/editor-editing-workflow.md` is already done and confirmed
visually (see memory `project_3d_camera_decision`) -- this task extends that
camera, doesn't replace it. Priority 2 (mesh editing) in that same file is
implemented but still has an outstanding step 7 (build+smoke-test, not yet
run) -- unrelated to this task, don't touch it.

Current controls (`nidi-viewport/src/camera.rs`, `mesh_render.rs`): empty-
space left-drag orbits (yaw/pitch around a fixed `target`), wheel dollies
(changes `distance`). There is no way to move `target` at all today -- that's
the pan gap. There is also no ground/reference geometry -- only the mesh
node(s) themselves render, so there's no depth/orientation cue while
orbiting.

## Design

**Pan**: middle-mouse-button drag, translating `Camera::target` in the
camera's own right/up plane (not world axes), so it works the same at any
orbit angle. Speed derived from `fov_y_radians`/`distance`/viewport height so
a pixel of drag maps to a roughly constant world-space distance at the
target's depth (matches the "grab and drag the canvas" feel, and keeps pan
speed consistent with how zoomed in/out the view already looks) -- not an
arbitrary constant like `ORBIT_SPEED`.  Same start-relative convention as
`orbit_from`: `pan_from(start_target, delta_x_px, delta_y_px, ...)` computed
from a fixed start value plus total drag delta, not accumulated per-move-
event deltas.

**Grid**: a static reference grid on the world XZ (Y=0) "ground" plane,
lines every 1 unit out to +-10, X/Z axis lines picked out in red/blue
(Blender/Unity convention) so orbiting also teaches orientation. Rendered
with a new small LINE_LIST pipeline sharing the gizmo's push-constant-only
`pipeline_layout` (no descriptor sets needed, same as the gizmo pipeline).
Line endpoints are static in world space but projected to screen (item-
local pixel) space fresh every frame via `camera::project_to_screen`, same
CPU-side-projection approach `mesh_to_vertices`/gizmo instances already use
-- this renderer has no real per-vertex MVP in the vertex shader, world->
screen happens in Rust. Drawn first (before the mesh/gizmo passes) so meshes
draw on top of it, painter's-algorithm style (no depth buffer, same
limitation already accepted elsewhere in this renderer).

## Steps

1. [ ] `nidi-viewport/src/camera.rs`: add `Camera::right()`/`up()` (via
   cross products from `eye()`/`target`/world Y, not yaw/pitch directly, so
   it stays correct at any orbit angle) and `pan_from(start_target: Vec3,
   delta_x_px: f32, delta_y_px: f32, viewport_width: f32, viewport_height:
   f32)` that sets `self.target` from `start_target` plus the screen delta
   scaled by `2.0 * distance * tan(fov_y/2) / viewport_height` (derived so
   pan speed matches the perspective projection's own scale at the target's
   depth -- see Design). Add a unit test alongside the existing
   orbit/dolly-bounds one.
2. [ ] `nidi-viewport/src/mesh_render.rs`: add `panning: bool`,
   `pan_start_cursor_screen: Vec2`, `pan_start_target: Vec3` fields (same
   pattern as the existing `orbiting`/`orbit_start_*` fields). Add
   `on_mouse_middle_press(&mut self, screen_x: f32, screen_y: f32)` (sets
   `panning = true` + the two start fields, no picking -- pan always acts on
   the camera, unlike left-click). Extend `on_mouse_move` with a `panning`
   branch (checked before the existing `orbiting`/`dragging` ones) calling
   `camera.pan_from(...)` with `last_viewport_size`. Extend
   `on_mouse_release` to also clear `panning`.
3. [ ] `nidi-viewport/src/render_bridge.rs`: add `viewportMouseMiddlePress`
   extern "C" fn, same thin-wrapper convention as `viewportMouseRightPress`.
4. [ ] `nidi-viewport/cpp/viewport_render_bridge.h`: declare
   `viewportMouseMiddlePress`. `nidi-viewport/cpp/viewport_render_item.cpp`:
   `setAcceptedMouseButtons` add `Qt::MiddleButton`; `mousePressEvent`
   branch on `Qt::MiddleButton` calling the new bridge fn (same shape as the
   existing `Qt::RightButton` branch, `return`s early so it doesn't also
   fall into the left-click picking path).
5. [ ] `nidi-viewport/src/mesh_render.rs`: add grid constants
   (`GRID_EXTENT`/`GRID_SPACING`/`GRID_LINE_COLOR`/`GRID_AXIS_X_COLOR`/
   `GRID_AXIS_Z_COLOR`), a pure `build_grid_lines() -> Vec<(Vec3, Vec3,
   [f32; 4])>` fn, a `GridVertex { pos: [f32; 2], color_rgba: u32 }` repr(C)
   struct, and a `GRID_SHADER_SRC` WGSL string (per-vertex color passthrough,
   no SDF -- simpler than the gizmo shader). Add `MeshRenderer` fields:
   `grid_lines` (precomputed once in `new()`), `grid_vs_module`/
   `grid_fs_module`, `cached_grid_pipeline`, `grid_vertices:
   GrowableInstanceBuffer<GridVertex>`, `grid_vertex_count: u32`. Add
   `ensure_grid_pipeline` (copy of `ensure_gizmo_pipeline` with
   `PrimitiveTopology::LINE_LIST` and `GridVertex`'s layout, reusing
   `self.pipeline_layout`).
6. [ ] `record()`: after computing `view_proj`, project `grid_lines` into a
   `Vec<GridVertex>` (2 verts per line) and upload via
   `self.grid_vertices.update(...)`, same pattern as `gizmo_instances`.
   After `cmd_set_viewport`/`cmd_set_scissor` and before the mesh pipeline
   bind, bind the grid pipeline, push the same `mvp` constant through
   `self.pipeline_layout`, bind `grid_vertices`' buffer, and
   `cmd_draw(cmd, grid_vertex_count, 1, 0, 0)` (skip if `grid_vertex_count
   == 0`).
7. [ ] `Drop for MeshRenderer`: destroy `grid_vs_module`/`grid_fs_module`/
   `cached_grid_pipeline`/`grid_vertices`, same as the existing gizmo
   teardown.
8. [ ] Build (`cargo build`), then `cargo test -p nidi-viewport` for the new
   `camera.rs` unit test. Run `timeout 5 ./target/debug/nidi-editor 2>&1 |
   grep -iE "warn|error|fail|panic"` (clean run = strongest available signal
   per `AGENTS.md`), `CETTILA_VULKAN_VALIDATION=1` once since this adds a
   new pipeline/vertex format. Ask the user to confirm visually: middle-drag
   pans the view (target moves, orbit/dolly still work normally after), and
   a red/blue-axis reference grid is visible on the ground plane and stays
   correctly positioned while orbiting/dollying/panning.

Deliberately out of scope: no grid visibility toggle/QML control (always-on,
matches what was actually asked for), no near-plane clipping for grid lines
(same no-clipping limitation `project_to_screen` already has for mesh
geometry -- acceptable at this grid's modest extent/the camera's clamped
dolly range).
