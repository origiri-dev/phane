//! Pure Rust shell state of the Phane editor: the pane layout and its views,
//! the commands and their keymap, and where settings are kept.

pub mod keymap;
pub mod paths;
pub mod settings;

pub use keymap::{Keymap, PhaneAction, phane_action_registry};
pub use paths::AppPaths;
pub use settings::Settings;

use origiri_panes::pane_tree::{PaneNode, SplitChild};
use origiri_panes::registry::{ViewDef, ViewRegistry};
use origiri_panes::toolbar::ToolbarDirection;
use origiri_panes::workspace::Panes;

pub fn create_phane_tree() -> PaneNode {
    PaneNode::Split {
        id: Some(8),
        orientation: "vertical".into(),
        children: vec![
            SplitChild {
                size: 0.0,
                node: PaneNode::toolbar(9, "Tools", "tools"),
            },
            SplitChild {
                size: 1.0,
                node: create_columns(),
            },
        ],
    }
}

fn create_columns() -> PaneNode {
    PaneNode::Split {
        id: Some(1),
        orientation: "horizontal".into(),
        children: vec![
            SplitChild {
                size: 0.72,
                node: PaneNode::Split {
                    id: Some(6),
                    orientation: "vertical".into(),
                    children: vec![
                        SplitChild {
                            size: 0.60,
                            node: PaneNode::pane(2, "Viewport", "viewport"),
                        },
                        SplitChild {
                            size: 0.40,
                            node: PaneNode::pane(7, "Timeline", "timeline"),
                        },
                    ],
                },
            },
            SplitChild {
                size: 0.28,
                node: PaneNode::Split {
                    id: Some(3),
                    orientation: "vertical".into(),
                    children: vec![
                        SplitChild {
                            size: 0.40,
                            node: PaneNode::pane(4, "Outliner", "outliner"),
                        },
                        SplitChild {
                            size: 0.60,
                            node: PaneNode::pane(5, "Properties", "properties"),
                        },
                    ],
                },
            },
        ],
    }
}

/// The view that shows the settings.
pub const SETTINGS_VIEW: &str = "settings";
/// The window it opens in.
pub const SETTINGS_SIZE: (f32, f32) = (860.0, 680.0);

/// The views a pane can show. The viewport is pinned; the panels can be
/// switched and added as tabs.
pub fn phane_view_registry() -> ViewRegistry {
    ViewRegistry::new(vec![
        ViewDef::fixed("viewport", "Viewport"),
        ViewDef::new("outliner", "Outliner"),
        ViewDef::new("properties", "Properties"),
        ViewDef::new("timeline", "Timeline"),
        ViewDef::new(SETTINGS_VIEW, "Settings"),
        // Its labels are to be read along a row.
        ViewDef::toolbar("tools", "Tools", ToolbarDirection::Row),
    ])
    .expect("Phane's view registry is valid")
}

/// The editor's panes, in their default layout.
pub fn default_panes() -> Panes {
    Panes::new(phane_view_registry(), create_phane_tree())
}

#[cfg(test)]
mod tests {
    use origiri_panes::workspace::MAIN;

    use super::*;

    #[test]
    fn the_default_layout_has_the_viewport_and_its_panels() {
        let cells = default_panes().cells(MAIN);
        for view in ["viewport", "outliner", "properties", "timeline"] {
            assert!(cells.iter().any(|c| c.view_type == view), "{view}");
        }
    }
}
