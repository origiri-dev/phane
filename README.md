<!-- Generated from tmtroot/readme.tmt. Edit that, then `tomet export .`. -->

# Orie

Interactive 2D physics and animation editor built with Rust, Slint, and Origiri Frameworks.

## Overview

Orie (formerly known as Nidi) provides a node-based and scene-graph driven visual simulation environment. It combines hardware-accelerated Vulkan rendering with a modern Slint UI shell.

## Workspace Layout

- `apps/editor` (`orie-editor`) -- Desktop application binary entrypoint.
- `apps/editor-shell` (`orie-editor-shell`) -- Slint desktop UI shell built with Origiri Frameworks.
- `crates/core` (`orie-core`) -- Core scene graph, simulation state, physics, and asset pipeline.
- `crates/shell-state` (`orie-shell-state`) -- Pure Rust editor shell state and layout management.
- `crates/viewport` (`orie-viewport`) -- Hardware-accelerated Vulkan offscreen renderer using `ash` and Slint bridge.

## Building and Running

### Prerequisites

- Rust stable (2024 edition)
- Vulkan loader and development headers (`vulkan-headers`, `vulkan-loader`)
- Wayland / X11 graphics libraries (`libxkbcommon`, `fontconfig`)
- Or use Nix: `nix develop`

### Run Editor

```bash
cargo run -p orie-editor
```

### Run Tests

```bash
cargo test --workspace
```

