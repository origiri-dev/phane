# Nidi

## Project overview

Read `docs/2026-08-29-review.md` first (tech stack decisions: wgpu direct,
QML+QPainter editor via `cxx-qt`, scene management design, Qt licensing).
Workspace crates: `nidi-core` (scene graph + physics, no Qt dependency),
`nidi-viewport` (Vulkan-in-QtQuick embedding + rendering, `cxx-qt`/`ash`),
`nidi-editor` (the QML app shell, built on the user's own `origami-frameworks`/
`ayame` Qt component libraries -- see `~/projects/develop/cettila-projects/`
for those repos and the sibling `cettila` project that also depends on them).

## Language

Write all comments and documentation in English. Chat/conversation replies
to the user are in Japanese.

## Verifying changes

This environment cannot reliably take screenshots or drive the GUI (no
Xvfb/Wayland screenshot support, no X11 automation). Verify with
`cargo build`/`cargo test`, and by running the binary with a short
`timeout` and grepping its stdout/stderr for warnings/errors/panics (a
clean run with no Vulkan/Qt/QML warnings is the strongest signal available
here that something works, but is not visual confirmation). Always ask the
user to confirm visually once a change should be user-visible.

## Task tracking

Before starting implementation on any non-trivial task, create a new file
under `.agents/tasks/` (one file per task, e.g.
`.agents/tasks/<short-task-slug>.md`) that breaks the work into discrete
steps. Update that file immediately after completing each step, marking it
done. Keep it accurate and current so that if work is interrupted partway
through, it can always be resumed from that file alone, without needing
prior conversation context. Multiple task files may coexist under
`.agents/tasks/` when several non-trivial tasks are in flight; do not let
one task's file block or get overwritten by another's. Once all steps for
a task are done and the task is complete, delete that task's file.
