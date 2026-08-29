# Task: Editor editing workflow (3D, mesh editing, properties)

## Context

User's framing: "編集できないと、こっち何もできないんだよね" (without editing
capability, nothing else can happen from my end) -- these three are all
things the user needs before they can do real work in the editor.
Stated priority order: **3D-ification highest**, then mesh editing and
properties (not explicitly ranked against each other). None of the three
have been started yet; all three are still open. Pick 3D-ification first
unless the user says otherwise when resuming.

## Current state (already built, for context -- don't redo)

Workspace: `nidi-core` (scene graph + physics), `nidi-viewport` (Vulkan-in-
QtQuick rendering via `cxx-qt`/`ash`), `nidi-editor` (QML shell on
`origami-frameworks`/`ayame`).

- `nidi-core::scene`: `Scene`/`Node`/`NodeId`, `HashMap`-backed, dirty-flag
  Transform propagation (`Scene::update()` only recomputes dirty subtrees).
  `Transform` is already full 3D TRS (`translation`/`rotation`: `Vec3`/
  `Quat`, not a 2D-only representation) -- chosen specifically so 3D work
  doesn't need a data-model migration, only the *rendering/camera* side.
  `Node` also carries `Geometry` (currently only `Geometry::PbdMesh`),
  `Material` (flat `base_color`, unused by the renderer yet), `Physics`
  (rigid-body-style velocity/mass, separate from `PbdMesh`'s own internal
  vertex physics -- not wired to anything yet), `Interaction` (just a hit
  radius, unused).
- `nidi-viewport::mesh_render::MeshRenderer`: owns the `Scene`, a
  `Vec<NodeId>` of mesh nodes (`add_mesh_node()`, `select_node(index)`),
  each with its own `PbdMesh` stepped every frame regardless of selection.
  Rendering is **all screen-space 2D right now**: `viewport_transform()`/
  `camera_transform()` compute a flat `(scale: f32, center: Vec2)` pair
  (viewport-fill fraction * zoom, + pan offset) with **no real camera/
  projection matrix, no Z, no perspective** -- `mesh_to_vertices()` maps a
  node's `world_matrix`-transformed XY straight to item-local pixels. This
  is the thing 3D-ification has to replace.
- Rendering: one shared `VkPipeline` (mesh, textured) + one shared gizmo
  pipeline (grabbed-particle highlight, instanced circles), both recorded
  directly into Qt's in-flight command buffer via a `QSGRenderNode` (see
  `nidi-viewport/cpp/viewport_render_item.cpp`'s module doc and
  `mesh_render.rs`'s). Texture: single shared asset
  (`assets/openmoji_1F600_test.png`), one descriptor set reused by every
  node's draw call.
- Interaction: mouse press picks the nearest node by particle-proximity
  (`GRAB_RADIUS`, in each node's own local space via `world_matrix`
  inverse) and selects it; drag moves grabbed particles (pinned via
  `inv_mass = 0`) until release, when `PbdMesh`'s anchor-spring integration
  takes back over. No press hit -> pans the camera. Wheel zooms. All mouse/
  wheel routing is `ViewportRenderItem` (C++) -> `render_bridge.rs`
  (`extern "C"`) -> `MeshRenderer` methods, same thin-bridge convention
  throughout.
- Editor UI: `Origami.PaneView` with three panes -- Viewport
  (`ViewportRenderItem`), Outliner (`OutlinerPanel.qml`, node list +
  "+ Add" button, backed by `ViewportRenderItem::nodeLabels`/
  `selectedNodeIndex`/`addNode()`), Properties (`PropertiesPanel.qml`,
  `Origami.NumberInput` fields for the *selected* node's X/Y/rotation-
  degrees/uniform-scale, backed by `nodeX`/`nodeY`/`nodeRotationDegrees`/
  `nodeScale` Q_PROPERTYs). Cross-pane references go through the
  `AppContext` QML singleton (`nidi-editor/qml/AppContext.qml`), since
  separate `PaneView` pane Components can't share QML ids.
- Verification convention in this environment: no screenshots/GUI driving
  possible (see `AGENTS.md`). Build + `timeout N ./target/debug/nidi-
  editor 2>&1 | grep -i warn/error/fail/panic`, `CETTILA_VULKAN_VALIDATION=1`
  for a stricter check on Vulkan-specific changes, then ask the user to
  confirm visually.

## Priority 1: 3D-ification

Doc's stated goal (`docs/2026-08-29-review.md`): place 2D images in 3D
space, with camera/parallax/depth, extended in stages (2D -> 2.5D -> 3D).
`Transform`'s data model is already 3D-ready (see above); what's missing
is entirely on the rendering/camera side.

**Decided with user (2026-08-29):** go straight to a free-orbit
perspective camera (not an intermediate fixed/orthographic "2.5D" step).
`Camera` is a standalone concept living outside `Scene`/`Node` (owned by
`MeshRenderer`, not a node kind) -- no `NodeId`, no Transform-hierarchy
participation.

Mapping of existing 2D controls onto the new camera (decided while
implementing, consistent with the direction above): empty-space drag
(currently pans) becomes orbit (yaw/pitch around a fixed `target`, default
the origin); mouse wheel (currently scales `zoom`) becomes dolly (moves
`distance` from target). Particle grab-drag is unaffected in behavior,
just re-implemented on top of a ray-cast (see step 3).

Design for `Camera` (new `nidi-viewport/src/camera.rs`): orbit-style,
fields `target: Vec3`, `yaw`/`pitch: f32` (radians, pitch clamped to
avoid pole flip), `distance: f32` (clamped min/max, replaces
`ZOOM_MIN`/`ZOOM_MAX`), `fov_y_radians`/`near`/`far`. `eye()` via
spherical coords about `target` (yaw=0/pitch=0 -> `target + (0,0,distance)`,
i.e. same front-on view the current flat renderer shows, so the default
view doesn't visually jump when this lands). `view_matrix()` =
`Mat4::look_at_rh(eye, target, Vec3::Y)`, `projection_matrix(aspect)` =
`Mat4::perspective_rh(fov_y, aspect, near, far)`.

### Steps

1. [x] Add `nidi-viewport/src/camera.rs`: `Camera` struct as designed
   above, plus `view_projection(aspect)`, `orbit(delta_x_px, delta_y_px)`,
   `dolly(factor)`, and free functions `project_to_screen(world_pos,
   view_proj, width, height) -> Vec2` (clip -> perspective divide -> NDC
   -> pixel, matching the existing Y-down pixel convention) and
   `screen_to_ray(screen_x, screen_y, width, height, inverse_view_proj) ->
   (origin: Vec3, dir: Vec3)` (unproject near/far NDC points, matches
   `Mat4::perspective_rh`'s -1..1 NDC z convention). Declare `mod camera;`
   in `lib.rs`. Pure math, no Vulkan/Qt touch -- unit-testable in
   isolation (e.g. yaw=0/pitch=0 default view projects the origin to the
   viewport center).
2. [x] In `mesh_render.rs`, replace `MeshRenderer`'s `zoom`/`pan_offset`/
   `panning`/`pan_start_cursor_screen`/`pan_start_offset` fields with a
   `camera: Camera` field and `orbiting`/`orbit_start_cursor_screen`/
   `orbit_start_yaw_pitch`. Delete `viewport_transform()`/
   `camera_transform()`. Update `on_mouse_press`'s empty-space fallback to
   start an orbit (was: start a pan). Update `on_mouse_move` to apply
   `camera.orbit()` from the drag delta when `orbiting` (was: pan offset).
   Update `on_wheel` to call `camera.dolly()` (was: scale `zoom`).
3. [x] Rewrite `mesh_to_vertices()` to take `view_proj: Mat4` + viewport
   width/height instead of `scale`/`center`, and call
   `camera::project_to_screen` per particle (still via the node's
   `world_matrix` first, unchanged). Rewrite `screen_to_node_local()` to
   build a ray via `camera::screen_to_ray` and intersect it with the
   node's own world-space XY plane (point = `world_matrix.transform_point3
   (Vec3::ZERO)`, normal = `world_matrix.transform_vector3(Vec3::Z)
   .normalize()`), then inverse-transform the hit point into local space.
   Guard the near-zero-denominator (ray parallel to plane) case. Update
   the gizmo screen-position calc in `record()` (currently inline
   scale/center math) to also use `project_to_screen`.
4. [x] `on_mouse_press`'s per-node loop and `record()`'s draw loop both
   need a camera-distance-based node order now that nodes can occlude
   each other in Z: nearest-first for picking (so the frontmost mesh under
   the cursor wins), farthest-first for drawing (painter's algorithm --
   there's still no depth buffer/testing, matching today's single shared
   render pass). Add a small helper on `MeshRenderer` that sorts
   `self.mesh_nodes` by distance from `camera.eye()` to each node's
   `world_matrix` translation.
5. [x] Build (`cargo build`), then run with `timeout 5
   ./target/debug/nidi-editor 2>&1 | grep -iE
   "warn|error|fail|panic"` (clean run = strongest available signal per
   `AGENTS.md`) and `CETTILA_VULKAN_VALIDATION=1` once for the Vulkan-
   specific matrix/projection changes. Ask the user to confirm visually
   (drag empty space orbits, wheel dollies in/out, particle grab still
   works, multiple nodes at different depths occlude correctly).

Deliberately out of scope for this pass (left as-is, revisit later if
needed): a real depth buffer/test (painter's-algorithm sort is judged
good enough while meshes are flat, mostly-non-intersecting planes),
multi-node occlusion-aware picking beyond nearest-node-wins, and any
keyboard-based camera controls.

## Priority 2: Mesh editing (2026-08-29, implemented -- awaiting visual confirmation)

User's framing: today it's physics-drag only (grab a particle, it springs
back on release). Wants persistent editing -- move/pin vertices, not just
transient physics interaction.

Design decided while scoping (no open questions raised to the user for this
one -- the doc's own framing already implied this shape): a global,
editor-wide `edit_mode: bool` on `MeshRenderer` (not per-node -- there's
only one viewport/one interaction state today). While `edit_mode` is on:
physics stepping is paused for every node (`PbdMesh::step` not called --
static-pose editing, matching typical 3D editors' edit/play split, and
avoids the anchor spring fighting an in-progress edit); dragging a particle
moves *both* `pos` and `rest_pos` together (so the new position sticks
without a step() ever running that could spring it back); right-click on a
particle toggles a *permanent* pin (`inv_mass` 0/1, persisting past
release, distinct from today's transient drag-pin). Left-drag/orbit/dolly
behavior is otherwise unchanged; edit_mode only changes what a grab *does*,
not how one is initiated.

Explicitly out of scope for this pass (per the doc's own "possibly" framing
-- bigger, separate features): add/remove vertices, per-node grid
resolution. `GRID_COLS`/`GRID_ROWS`/`MESH_SIZE` stay compile-time constants
shared by every node; that's Priority 3 territory if it happens at all.

### Steps

1. [x] `nidi-viewport/src/mesh_render.rs`: add `edit_mode: bool` field
   (default `false`, i.e. today's Simulate behavior) to `MeshRenderer`,
   plus `pub fn edit_mode(&self) -> bool` / `pub fn set_edit_mode(&mut self,
   on: bool)`. Change `grabbed`'s element type from `(usize, Vec2)` to
   `(usize, Vec2, f32)`, storing each particle's `inv_mass` *at grab time*
   as the third field. `on_mouse_release` restores that captured value
   instead of hardcoding `1.0` -- this is what makes a permanent pin (see
   step 2) survive being re-grabbed and released, with no other code
   needing to know about pinning.
2. [x] Add `MeshRenderer::on_mouse_right_press(&mut self, screen_x: f32,
   screen_y: f32)`: only does anything if `self.edit_mode`; otherwise a
   no-op (so right-click is inert outside edit mode -- no accidental pins).
   Reuses `nodes_sorted_by_distance(true)` + `screen_to_node_local` +
   `particles_near(cursor, GRAB_RADIUS)` exactly like `on_mouse_press`'s
   picking, but instead of grabbing, flips the nearest particle's
   `inv_mass` (`0.0` if currently non-zero, else `1.0` -- i.e. an
   unconditional toggle, not a set) and returns after the first node with
   a hit (same "first/nearest node wins" convention as left-click picking).
3. [x] `record()`: gate `mesh.step(dt)` behind `if !self.edit_mode` (a
   frozen `last_step`/`dt` while paused is fine -- `dt` is naturally
   clamped and unused when step is skipped). In the `is_dragging_this_node`
   branch, when `self.edit_mode` is true, additionally set `p.rest_pos =
   cursor + offset` alongside the existing `p.pos = cursor + offset` (still
   only while actively dragging; the position that's already been written
   stays put once you release, physics-paused, so no separate "commit on
   release" step is needed).
4. [x] Bridge (`render_bridge.rs`): add `viewportGetEditMode`,
   `viewportSetEditMode`, `viewportMouseRightPress` extern "C" fns, same
   thin-wrapper convention as the existing mouse/transform ones.
5. [x] C++ (`viewport_render_item.h`/`.cpp`): `setAcceptedMouseButtons`
   needs `Qt::LeftButton | Qt::RightButton` (currently left-only).
   `mousePressEvent` branches on `event->button()`, calling the existing
   left-click path or the new right-click bridge fn. Add `Q_PROPERTY(bool
   editMode READ editMode WRITE setEditMode NOTIFY editModeChanged)` +
   getter/setter/signal, same pattern as `nodeX`/etc.
6. [x] QML (`main.qml`): add a toggle button to the header `ToolBar` (the
   `Item { Layout.fillWidth: true }` already reserves space to its right),
   bound to `AppContext.viewportItem.editMode` -- `Origami.ActionButton`
   (a `QQC2.Button` subclass, so plain `checked`/`onClicked` toggling
   works) with text switching between e.g. "Edit Mode: ON"/"Edit Mode:
   OFF" is enough; no icon asset exists for a checkable `Origami
   .ToggleButton`, so don't reach for that component here.
7. [ ] Build + smoke-test per `AGENTS.md` convention (`cargo build`,
   `timeout 5 ./target/debug/nidi-editor 2>&1 | grep -iE
   "warn|error|fail|panic"`). Ask the user to confirm visually: toggle
   edit mode, drag a particle and release -- it should stay put instead of
   springing back; right-click a particle to pin it, drag a *different*
   particle near it to confirm the pinned one doesn't move; toggle back to
   Simulate mode and confirm normal physics (including the now-edited rest
   shape) resumes.

## Priority 3: Properties expansion (not yet scoped into steps)

Today's `PropertiesPanel.qml` only edits Transform (X/Y/rotation/scale).
Wants Geometry/Material/Physics parameters editable too:
- Geometry: grid resolution, mesh size (currently `GRID_COLS`/`GRID_ROWS`/
  `MESH_SIZE` constants, same for every node -- would need to become
  per-node fields on `Geometry::PbdMesh` or a new struct wrapping it).
- Physics/material: damping, anchor strength, solver iterations (currently
  also baked into the constants above and `PbdMesh::new_grid`'s fixed
  arguments) -- these already exist as fields on `PbdMesh` itself
  (`damping`/`anchor_strength`/`solver_iterations`), so exposing them is
  mostly plumbing (new `MeshRenderer`/bridge/Q_PROPERTY getters+setters,
  same pattern as the existing Transform ones), not new data-model work.
