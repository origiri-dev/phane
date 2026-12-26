<!-- Generated from tmtroot/readme.tmt. Edit that, then `tomet export .`. -->

# Phane

Interactive 2D physics and animation editor built with Rust, Slint, and Origiri Frameworks.

## Overview

Phane (formerly known as Nidi) provides a node-based and scene-graph driven visual simulation environment. It combines hardware-accelerated Vulkan rendering with a modern Slint UI shell.

## Workspace Layout

- `apps/editor` (`phane-editor`) -- Desktop application binary entrypoint.
- `apps/editor-shell` (`phane-editor-shell`) -- Slint desktop UI shell built with Origiri Frameworks.
- `crates/core` (`phane-core`) -- Core scene graph, simulation state, physics, and asset pipeline.
- `crates/shell-state` (`phane-shell-state`) -- Pure Rust editor shell state and layout management.
- `crates/viewport` (`phane-viewport`) -- Hardware-accelerated Vulkan offscreen renderer using `ash` and Slint bridge.

## Building and Running

### Prerequisites

- Rust stable (2024 edition)
- Vulkan loader and development headers (`vulkan-headers`, `vulkan-loader`)
- Wayland / X11 graphics libraries (`libxkbcommon`, `fontconfig`)
- Or use Nix: `nix develop`

### Run Editor

```bash
cargo run -p phane-editor
```

### Run Tests

```bash
cargo test --workspace
```

