//! Pure Rust shell state and layout management for Orie editor.

use origiri_panes::edit::DividerDragBaseline;
use origiri_panes::layout::{CellKind, LayoutMetrics, PaneRect, Rect, layout_tree};
use origiri_panes::pane_tree::{PaneNode, PaneTree, SplitChild};
use serde_json::json;

/// Information describing a laid-out pane cell, free of Slint types.
#[derive(Debug, Clone, PartialEq)]
pub struct CellInfo {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub z: i32,
    pub kind: &'static str,
    pub id: i32,
    pub child_id: i32,
    pub index: i32,
    pub extra: f32,
    pub view_type: String,
    pub title: String,
    pub active: bool,
}

pub fn kind_str(kind: CellKind) -> &'static str {
    match kind {
        CellKind::Content => "content",
        CellKind::TabLabel => "tab-label",
        CellKind::TabAdd => "tab-add",
        CellKind::DrawerRail => "drawer-rail",
        CellKind::Divider => "divider",
        CellKind::GroupFrame => "group-frame",
        CellKind::Leaf => "leaf",
        CellKind::Header => "header",
    }
}

pub fn snap_px(v: f32) -> f32 {
    v.round()
}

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
                            size: 0.72,
                            node: PaneNode::Pane {
                                id: 2,
                                title: "Viewport".into(),
                                view_type: "viewport".into(),
                                props: json!({}),
                            },
                        },
                        SplitChild {
                            size: 0.28,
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

pub fn to_cell_info(r: &PaneRect) -> CellInfo {
    let x0 = snap_px(r.rect.x);
    let y0 = snap_px(r.rect.y);
    let x1 = snap_px(r.rect.x + r.rect.w);
    let y1 = snap_px(r.rect.y + r.rect.h);
    CellInfo {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
        z: r.z,
        kind: kind_str(r.kind),
        id: r.id,
        child_id: r.child_id,
        index: r.index,
        extra: r.extra,
        view_type: r.view_type.clone(),
        title: r.title.clone(),
        active: r.active,
    }
}

/// State machine for pane layout in Orie editor.
pub struct PaneState {
    pub tree: PaneTree,
    pub viewport: Rect,
    pub metrics: LayoutMetrics,
    pub maximized_leaf_id: Option<i32>,
    pub divider_drag: Option<DividerDragBaseline>,
}

impl Default for PaneState {
    fn default() -> Self {
        Self::new()
    }
}

impl PaneState {
    pub fn new() -> Self {
        Self {
            tree: PaneTree::new(Some(create_orie_tree())),
            viewport: Rect::new(0.0, 0.0, 1280.0, 748.0),
            metrics: LayoutMetrics::default(),
            maximized_leaf_id: None,
            divider_drag: None,
        }
    }

    pub fn compute_cells(&self) -> Vec<CellInfo> {
        let rects = match &self.tree.root {
            Some(root) => {
                layout_tree(root, self.viewport, &self.metrics, None, self.maximized_leaf_id)
            }
            None => Vec::new(),
        };
        rects.iter().map(to_cell_info).collect()
    }

    pub fn resize_viewport(&mut self, width: f32, height: f32) {
        self.viewport = Rect::new(0.0, 0.0, width, height);
    }

    pub fn select_tab(&mut self, group_id: i32, index: usize) {
        if let Some(root) = self.tree.root.as_mut()
            && let Some(PaneNode::Tabs { current_index, .. }) = root.find_node_mut(group_id)
        {
            *current_index = index;
        }
    }

    pub fn toggle_drawer(&mut self, drawer_id: i32) {
        self.tree.toggle_drawer_expanded(drawer_id);
    }

    pub fn convert_group(&mut self, group_id: i32) {
        self.tree.convert_group(group_id);
    }

    pub fn toggle_maximize(&mut self, leaf_id: i32) {
        self.maximized_leaf_id = if self.maximized_leaf_id == Some(leaf_id) {
            None
        } else {
            Some(leaf_id)
        };
    }

    pub fn start_resize_divider(&mut self, split_id: i32, index: usize) {
        self.divider_drag = self.tree.divider_baseline(split_id, index);
    }

    pub fn resize_divider(&mut self, split_id: i32, pair_px: f32, total_delta_px: f32) {
        let baseline = self.divider_drag.filter(|b| b.split_id == split_id);
        if let Some(baseline) = baseline {
            self.tree.resize_pair(baseline, pair_px, total_delta_px);
        }
    }

    pub fn end_resize_divider(&mut self) {
        self.divider_drag = None;
    }
}

/// Actions mapped from keyboard press in viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewportKeyAction {
    Grab,
    DeleteVertex,
    DeleteNode,
    Escape,
    Return,
}

impl ViewportKeyAction {
    pub fn to_action_code(self) -> Option<u8> {
        match self {
            Self::Grab => Some(0),
            Self::DeleteVertex => Some(1),
            Self::DeleteNode => None, // Handled specifically by node removal
            Self::Escape => Some(2),
            Self::Return => Some(3),
        }
    }
}

pub fn map_key_press(key: &str, in_edit_mode: bool) -> Option<ViewportKeyAction> {
    match key {
        "g" | "G" => Some(ViewportKeyAction::Grab),
        "x" | "X" | "\u{7f}" | "\u{8}" => {
            if in_edit_mode {
                Some(ViewportKeyAction::DeleteVertex)
            } else {
                Some(ViewportKeyAction::DeleteNode)
            }
        }
        "\u{1b}" => Some(ViewportKeyAction::Escape),
        "\n" | "\r" => Some(ViewportKeyAction::Return),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_initial_layout() {
        let state = PaneState::new();
        let cells = state.compute_cells();
        assert!(!cells.is_empty());
        // Verify Viewport exists
        assert!(cells.iter().any(|c| c.title == "Viewport"));
        assert!(cells.iter().any(|c| c.title == "Outliner"));
        assert!(cells.iter().any(|c| c.title == "Properties"));
    }

    #[test]
    fn test_key_mapping() {
        assert_eq!(map_key_press("g", false), Some(ViewportKeyAction::Grab));
        assert_eq!(map_key_press("x", false), Some(ViewportKeyAction::DeleteNode));
        assert_eq!(map_key_press("x", true), Some(ViewportKeyAction::DeleteVertex));
        assert_eq!(map_key_press("\u{1b}", false), Some(ViewportKeyAction::Escape));
        assert_eq!(map_key_press("z", false), None);
    }
}
