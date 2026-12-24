//! Pure Rust shell state of the Orie editor: the pane layout and its views,
//! the commands and their keymap, and where settings are kept.

pub mod keymap;
pub mod paths;
pub mod settings;

pub use keymap::{Keymap, OrieAction, orie_action_registry};
pub use paths::AppPaths;
pub use settings::Settings;

use std::path::Path;

use origiri_panes::edit::DividerDragBaseline;
use origiri_panes::layout::{CellKind, LayoutMetrics, PaneRect, Rect, layout_tree};
use origiri_panes::pane_tree::{PaneNode, PaneTree, SplitChild};
use origiri_panes::registry::{ViewDef, ViewRegistry};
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
    /// Whether the pane's view is pinned: it cannot be switched to another.
    pub locked: bool,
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

pub fn to_cell_info(r: &PaneRect, registry: &ViewRegistry) -> CellInfo {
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
        locked: registry.is_locked(&r.view_type),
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

/// State machine for pane layout in Orie editor.
pub struct PaneState {
    pub tree: PaneTree,
    pub registry: ViewRegistry,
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
            registry: orie_view_registry(),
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
        rects.iter().map(|r| to_cell_info(r, &self.registry)).collect()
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

    /// The layout saved at `path`, or the default one when there is none or
    /// it is not a valid layout of Orie's views (every pinned view present).
    pub fn load_from_file(path: &Path) -> Self {
        let mut state = Self::new();
        let saved = std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str::<PaneNode>(&raw).ok())
            .filter(|root| state.registry.validate_tree(root).is_ok() && has_pinned_views(&state.registry, root));
        if let Some(root) = saved {
            state.tree = PaneTree::new(Some(root));
        }
        state
    }

    /// Settings that fill the window are a visit, not part of the layout.
    pub fn save_to_file(&self, path: &Path) -> std::io::Result<()> {
        let mut tree = PaneTree::new(self.tree.root.clone());
        if let Some(id) = self.filling_settings() {
            tree.remove_standalone(id);
        }
        let Some(root) = tree.root.as_ref() else {
            return Ok(());
        };
        let json = serde_json::to_string_pretty(root).map_err(std::io::Error::other)?;
        std::fs::write(path, json)
    }

    /// Restores the default layout.
    pub fn reset_layout(&mut self) {
        self.tree = PaneTree::new(Some(create_orie_tree()));
        self.maximized_leaf_id = None;
        self.divider_drag = None;
    }

    /// The settings pane, if it is all the window shows.
    pub fn filling_settings(&self) -> Option<i32> {
        let id = self.maximized_leaf_id?;
        let node = self.tree.root.as_ref()?.find(id)?;
        matches!(node, PaneNode::Pane { view_type, .. } if view_type == SETTINGS_VIEW).then_some(id)
    }

    /// Brings up the settings: where the layout has them, or else in a pane
    /// that fills the window until it is closed or restored into the layout.
    pub fn open_settings(&mut self) {
        let place = self.tree.root.as_ref().and_then(|root| find_view(root, SETTINGS_VIEW, None));
        match place {
            Some((id, group)) => {
                let shown = group.map_or(id, |(group, index)| {
                    self.select_tab(group, index);
                    group
                });
                if self.maximized_leaf_id != Some(shown) {
                    self.maximized_leaf_id = None;
                }
            }
            None => {
                self.maximized_leaf_id = self.tree.split_root("horizontal", false, SETTINGS_VIEW, "Settings");
            }
        }
    }

    /// Closes pane `pane`, a tab of `group` if it has one. A pinned view
    /// stays.
    pub fn close_pane(&mut self, pane: i32, group: Option<i32>) -> bool {
        let view = match self.tree.root.as_ref().and_then(|root| root.find(pane)) {
            Some(PaneNode::Pane { view_type, .. }) => view_type.clone(),
            _ => return false,
        };
        if self.registry.is_locked(&view) {
            return false;
        }
        let closed = match group {
            Some(group) => self.tree.close_tab(group, pane),
            None => self.tree.remove_standalone(pane),
        };
        if closed {
            self.tree.prune_empty_groups(&[]);
            let shown = self.maximized_leaf_id;
            let gone = shown.is_some_and(|id| self.tree.root.as_ref().is_none_or(|r| r.find(id).is_none()));
            if gone {
                self.maximized_leaf_id = None;
            }
        }
        closed
    }

    /// Shows view `view_id` in pane `pane_id` instead of its current one.
    pub fn switch_pane_view(&mut self, pane_id: i32, view_id: &str) -> bool {
        self.registry.switch_pane_view(&mut self.tree, pane_id, view_id)
    }

    /// Adds view `view_id` as a new tab of group `group_id`.
    pub fn add_tab_view(&mut self, group_id: i32, view_id: &str) -> bool {
        let Some(def) = self.registry.get(view_id).filter(|v| v.switchable) else {
            return false;
        };
        self.tree.add_tab(group_id, &def.id, &def.title).is_some()
    }
}

/// Whether every pinned view of `registry` appears somewhere in `node`.
fn has_pinned_views(registry: &ViewRegistry, node: &PaneNode) -> bool {
    registry
        .views()
        .iter()
        .filter(|v| !v.switchable)
        .all(|v| contains_view(node, &v.id))
}

/// The first pane that shows `view`: its id, and the group it is a tab of
/// with its place there.
fn find_view(node: &PaneNode, view: &str, group: Option<(i32, usize)>) -> Option<(i32, Option<(i32, usize)>)> {
    match node {
        PaneNode::Pane { id, view_type, .. } => (view_type == view).then_some((*id, group)),
        PaneNode::Split { children, .. } => children.iter().find_map(|c| find_view(&c.node, view, None)),
        PaneNode::Tabs { id, children, .. } | PaneNode::Drawer { id, children, .. } => children
            .iter()
            .enumerate()
            .find_map(|(i, c)| find_view(&c.node, view, Some((*id, i)))),
    }
}

fn contains_view(node: &PaneNode, view: &str) -> bool {
    match node {
        PaneNode::Pane { view_type, .. } => view_type == view,
        PaneNode::Split { children, .. } => children.iter().any(|c| contains_view(&c.node, view)),
        PaneNode::Tabs { children, .. } | PaneNode::Drawer { children, .. } => {
            children.iter().any(|c| contains_view(&c.node, view))
        }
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
    fn an_added_tab_shows_the_picked_view() {
        let mut state = PaneState::new();
        state.tree = PaneTree::new(Some(PaneNode::Tabs {
            id: 1,
            children: Vec::new(),
            current_index: 0,
        }));
        assert!(state.add_tab_view(1, "outliner"));
        assert!(!state.add_tab_view(1, "viewport"), "the viewport is pinned");
        let cells = state.compute_cells();
        let content = cells.iter().find(|c| c.kind == "content").unwrap();
        assert_eq!((content.view_type.as_str(), content.title.as_str()), ("outliner", "Outliner"));
    }

    fn views(state: &PaneState) -> Vec<String> {
        let cells = state.compute_cells();
        cells.into_iter().filter(|c| c.kind == "content").map(|c| c.view_type).collect()
    }

    #[test]
    fn settings_fill_the_window_and_leave_the_layout_as_it_was() {
        let mut state = PaneState::new();
        let before = state.compute_cells();
        state.open_settings();
        assert_eq!(views(&state), ["settings"]);
        let id = state.filling_settings().expect("filling");

        // They are not saved while they fill it.
        let path = std::env::temp_dir().join(format!("orie-panes-{}.json", std::process::id()));
        state.save_to_file(&path).unwrap();
        assert!(!views(&PaneState::load_from_file(&path)).contains(&"settings".into()));

        // Asked for again, nothing changes.
        state.open_settings();
        assert_eq!(state.filling_settings(), Some(id));

        assert!(state.close_pane(id, None));
        let after = state.compute_cells();
        assert_eq!(before.len(), after.len());
        for (a, b) in before.iter().zip(&after) {
            assert_eq!((a.x, a.width, &a.view_type), (b.x, b.width, &b.view_type));
        }

        // Restored into the layout they are part of it.
        state.open_settings();
        let id = state.filling_settings().unwrap();
        state.toggle_maximize(id);
        assert_eq!(state.filling_settings(), None);
        state.save_to_file(&path).unwrap();
        let mut state = PaneState::load_from_file(&path);
        assert!(views(&state).contains(&"settings".into()));
        // Asked for behind another pane, they come to light.
        state.toggle_maximize(2);
        state.open_settings();
        assert!(views(&state).contains(&"settings".into()));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_pinned_view_does_not_close_and_an_empty_group_goes() {
        let mut state = PaneState::new();
        assert!(!state.close_pane(2, None), "the viewport is pinned");
        assert!(state.close_pane(7, None));
        assert!(!views(&state).contains(&"timeline".into()));
        assert!(!state.close_pane(7, None));
    }
}
