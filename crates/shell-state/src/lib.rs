//! Pure Rust shell state of the Orie editor: the pane layout and its views,
//! the commands and their keymap, and where settings are kept.

pub mod keymap;
pub mod paths;
pub mod settings;

pub use keymap::{Keymap, OrieAction, orie_action_registry};
pub use paths::AppPaths;
pub use settings::Settings;

use origiri_panes::pane_tree::{PaneNode, SplitChild};
use origiri_panes::registry::{ViewDef, ViewRegistry};
use origiri_panes::workspace::Panes;
use serde_json::json;

pub fn create_orie_tree() -> PaneNode {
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
                            node: PaneNode::Pane {
                                id: 2,
                                title: "Viewport".into(),
                                view_type: "viewport".into(),
                                props: json!({}),
                            },
                        },
                        SplitChild {
                            size: 0.40,
                            node: PaneNode::Pane {
                                id: 7,
                                title: "Timeline".into(),
                                view_type: "timeline".into(),
                                props: json!({}),
                            },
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
                            node: PaneNode::Pane {
                                id: 4,
                                title: "Outliner".into(),
                                view_type: "outliner".into(),
                                props: json!({}),
                            },
                        },
                        SplitChild {
                            size: 0.60,
                            node: PaneNode::Pane {
                                id: 5,
                                title: "Properties".into(),
                                view_type: "properties".into(),
                                props: json!({}),
                            },
                        },
                    ],
                },
            },
        ],
    }
}

/// The view that shows the settings.
pub const SETTINGS_VIEW: &str = "settings";

/// The views a pane can show. The viewport is pinned; the panels can be
/// switched and added as tabs.
pub fn orie_view_registry() -> ViewRegistry {
    ViewRegistry::new(vec![
        ViewDef::fixed("viewport", "Viewport"),
        ViewDef::new("outliner", "Outliner"),
        ViewDef::new("properties", "Properties"),
        ViewDef::new("timeline", "Timeline"),
        ViewDef::new(SETTINGS_VIEW, "Settings"),
    ])
    .expect("Orie's view registry is valid")
}

/// The editor's panes, in their default layout.
pub fn default_panes() -> Panes {
    Panes::new(orie_view_registry(), create_orie_tree())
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
