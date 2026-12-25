//! The character as a tree: the rows the outliner shows, folding, and moving
//! a component to another place in it.

use std::collections::HashSet;

use phane_format::{Kind, ProjectNode};

use super::{EditorSession, NodePath, decompose_affine2, display_label, node_props_mut, walk_node, walk_node_mut};

/// A visible row of the outliner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlinerRow {
    pub path: NodePath,
    pub label: String,
    pub kind: String,
    pub depth: usize,
    /// The row of its parent.
    pub parent: Option<usize>,
    /// It has children, and whether they are shown.
    pub has_children: bool,
    pub expanded: bool,
    pub hidden: bool,
}

/// Where a component goes, seen from the one it is dropped on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Before,
    Inside,
    After,
}

/// The components whose children the outliner hides, by [`key`]. It is how
/// the user looks at the character, so it is neither saved nor undone.
#[derive(Debug, Default)]
pub(super) struct Folds(HashSet<String>);

/// Names a component for as long as it exists: its ID, or for one without an
/// ID its place under its parent.
fn key(parent: &str, node: &ProjectNode, nth: usize) -> String {
    if node.id.is_empty() {
        format!("{parent}/{}:{}:{nth}", node.type_name(), node.name)
    } else {
        format!("#{}", node.id)
    }
}

/// The key of child `i`: `nth` counts only the siblings it could be mistaken
/// for, so that others can come and go.
fn child_key(parent: &str, siblings: &[ProjectNode], i: usize) -> String {
    let node = &siblings[i];
    let alike = |n: &&ProjectNode| n.type_name() == node.type_name() && n.name == node.name;
    key(parent, node, siblings[..i].iter().filter(alike).count())
}

fn is_spatial(kind: &Kind) -> bool {
    matches!(
        kind,
        Kind::Node(_) | Kind::Sprite(_) | Kind::Shape(_) | Kind::Bone(_)
    )
}

/// Whether a component with a transform can sit in one of this kind.
pub(super) fn holds_spatial(kind: &Kind) -> bool {
    is_spatial(kind) || matches!(kind, Kind::Character(_))
}

/// Lists `node` and what it shows below it.
struct Lister<'a> {
    folds: &'a Folds,
    rows: Vec<OutlinerRow>,
}

impl Lister<'_> {
    fn push(&mut self, node: &ProjectNode, path: NodePath, key: &str, parent: Option<usize>, extra: bool) {
        let row = self.rows.len();
        let expanded = !self.folds.0.contains(key);
        self.rows.push(OutlinerRow {
            label: display_label(node),
            kind: node.type_name().to_string(),
            depth: parent.map_or(0, |p| self.rows[p].depth + 1),
            parent,
            has_children: extra || !node.children.is_empty(),
            expanded,
            hidden: node.hidden,
            path: path.clone(),
        });
        if !expanded {
            return;
        }
        for (i, child) in node.children.iter().enumerate() {
            let child_key = child_key(key, &node.children, i);
            self.push(child, path.child(i), &child_key, Some(row), false);
        }
    }
}

impl NodePath {
    fn child(&self, i: usize) -> Self {
        let mut path = self.clone();
        match &mut path {
            Self::Rig(indices) | Self::Split { indices, .. } => indices.push(i),
        }
        path
    }
}

/// `path` once the component at `removed` is taken out of the tree.
fn without(path: &[usize], removed: &[usize]) -> Vec<usize> {
    let mut path = path.to_vec();
    let Some((&index, parent)) = removed.split_last() else {
        return path;
    };
    if path.len() > parent.len() && path.starts_with(parent) && path[parent.len()] > index {
        path[parent.len()] -= 1;
    }
    path
}

impl EditorSession {
    /// The key of the component at `path`, and of every one above it.
    fn keys_to(&self, path: &NodePath) -> Vec<String> {
        let root = &self.project.rig;
        let mut keys = vec![key("", root, 0)];
        let (mut node, indices) = match path {
            NodePath::Rig(indices) => (root, indices),
            NodePath::Split { file, indices } => {
                let Some(split) = self.project.files.get(*file) else {
                    return keys;
                };
                keys.push(split.path.clone());
                (&split.root, indices)
            }
        };
        for &i in indices {
            let Some(child) = node.children.get(i) else {
                break;
            };
            keys.push(child_key(keys.last().expect("the root's"), &node.children, i));
            node = child;
        }
        keys
    }

    /// The rows the outliner shows: the character, what is in it, and the
    /// components that have files of their own (animations, state machines).
    pub fn outliner_rows(&self) -> Vec<OutlinerRow> {
        let mut list = Lister {
            folds: &self.folds,
            rows: Vec::new(),
        };
        let rig = &self.project.rig;
        let files = &self.project.files;
        list.push(rig, NodePath::root(), &key("", rig, 0), None, !files.is_empty());
        if list.rows[0].expanded {
            for (file, split) in files.iter().enumerate() {
                let path = NodePath::Split { file, indices: Vec::new() };
                list.push(&split.root, path, &split.path, Some(0), false);
            }
        }
        list.rows
    }

    pub fn selected_row_index(&self) -> Option<usize> {
        let sel = self.selected.as_ref()?;
        self.outliner_rows().iter().position(|r| &r.path == sel)
    }

    /// Shows or hides the children of a row. The selection stays visible: it
    /// moves up to a component that is folded over it.
    pub fn toggle_row(&mut self, row: usize) {
        let Some(row) = self.outliner_rows().into_iter().nth(row) else {
            return;
        };
        let key = self.keys_to(&row.path).pop().expect("the row's");
        if !self.folds.0.remove(&key) {
            self.folds.0.insert(key);
            if self.selected.is_some() && self.selected_row_index().is_none() {
                self.finish_pen();
                self.select_path(row.path);
            }
        }
    }

    /// Unfolds what is above the selected component.
    pub(super) fn show_selected(&mut self) {
        if self.folds.0.is_empty() {
            return;
        }
        if let Some(path) = &self.selected {
            let mut keys = self.keys_to(path);
            keys.pop();
            for key in keys {
                self.folds.0.remove(&key);
            }
        }
    }

    /// The parent and index a component of the rig would get from being
    /// dropped at `place` of another one, both as they are now. `None` where
    /// it cannot go: into itself, beside the character, or, for one without a
    /// transform (a skin, a clip mask, ...), out of the part it belongs to.
    fn landing(&self, from: &NodePath, to: &NodePath, place: Place) -> Option<(Vec<usize>, usize)> {
        let (NodePath::Rig(from), NodePath::Rig(to)) = (from, to) else {
            return None;
        };
        let (_, from_parent) = from.split_last()?;
        let (parent, index) = if place == Place::Inside {
            (to.as_slice(), walk_node(&self.project.rig, to)?.children.len())
        } else {
            let (&index, parent) = to.split_last()?;
            (parent, index + usize::from(place == Place::After))
        };
        let allowed = !parent.starts_with(from)
            && (parent == from_parent
                || is_spatial(&walk_node(&self.project.rig, from)?.kind)
                    && holds_spatial(&walk_node(&self.project.rig, parent)?.kind));
        allowed.then(|| (parent.to_vec(), index))
    }

    fn row_landing(&self, from: usize, to: usize, place: Place) -> Option<(NodePath, Vec<usize>, usize)> {
        let rows = self.outliner_rows();
        let from = &rows.get(from)?.path;
        let (parent, index) = self.landing(from, &rows.get(to)?.path, place)?;
        Some((from.clone(), parent, index))
    }

    /// Whether the component of row `from` can be dropped at `place` of `to`.
    pub fn accepts_row(&self, from: usize, to: usize, place: Place) -> bool {
        self.row_landing(from, to, place).is_some()
    }

    /// Moves the component of row `from` to `place` of row `to` and selects it.
    pub fn move_row(&mut self, from: usize, to: usize, place: Place) -> bool {
        let Some((NodePath::Rig(from), parent, index)) = self.row_landing(from, to, place) else {
            return false;
        };
        self.finish_pen();
        self.relocate(&from, &parent, index)
    }

    /// Moves the component at `from` before the child `index` of `parent`
    /// (both as they are now) and selects it. In a new parent it keeps its
    /// place on the canvas.
    fn relocate(&mut self, from: &[usize], parent: &[usize], index: usize) -> bool {
        let Some((&old_index, old_parent)) = from.split_last() else {
            return false;
        };
        let same_parent = old_parent == parent;
        let index = if same_parent && index > old_index { index - 1 } else { index };
        if same_parent && index == old_index {
            return false;
        }
        // The stored transform is the setup pose, whatever is animated now.
        let local = self.setup_world_of_rig_path(parent).inverse() * self.setup_world_of_rig_path(from);

        self.record_undo();
        let siblings = &mut walk_node_mut(&mut self.project.rig, old_parent).expect("its parent").children;
        let mut node = siblings.remove(old_index);
        if !same_parent && let Some(props) = node_props_mut(&mut node.kind) {
            let (scale, angle, translation) = decompose_affine2(local);
            (props.x, props.y) = (translation.x, translation.y);
            props.rotation = angle;
            (props.scale_x, props.scale_y) = (scale.x, scale.y);
        }
        let label = display_label(&node);
        let mut path = without(parent, from);
        let new_parent = walk_node_mut(&mut self.project.rig, &path).expect("the new parent");
        let into = display_label(new_parent);
        new_parent.children.insert(index, node);
        path.push(index);
        self.selected = Some(NodePath::Rig(path));
        self.mark_mutated();
        if !same_parent {
            self.set_status(format!("Moved {label} into {into}"));
        }
        true
    }

    /// What `move_selected_sibling` (up, down) and `reparent_selected_step`
    /// (out, in) can do with the component at `path`.
    pub(super) fn hierarchy_capabilities(&self, path: &NodePath) -> (bool, bool, bool, bool) {
        let step = |delta| self.sibling_landing(path, delta).is_some();
        let nest = |indent| self.step_landing(path, indent).is_some();
        (step(-1), step(1), nest(false), nest(true))
    }

    fn sibling_landing(&self, path: &NodePath, delta: isize) -> Option<(Vec<usize>, usize)> {
        let NodePath::Rig(indices) = path else {
            return None;
        };
        let (&index, parent) = indices.split_last()?;
        let sibling = index.checked_add_signed(delta)?;
        let to = NodePath::Rig(parent.to_vec()).child(sibling);
        self.node_at(&to)?;
        self.landing(path, &to, if delta < 0 { Place::Before } else { Place::After })
    }

    fn step_landing(&self, path: &NodePath, indent: bool) -> Option<(Vec<usize>, usize)> {
        let NodePath::Rig(indices) = path else {
            return None;
        };
        let (&index, parent) = indices.split_last()?;
        if indent {
            let sibling = NodePath::Rig(parent.to_vec()).child(index.checked_sub(1)?);
            self.landing(path, &sibling, Place::Inside)
        } else {
            self.landing(path, &NodePath::Rig(parent.to_vec()), Place::After)
        }
    }

    fn relocate_selected(&mut self, to: Option<(Vec<usize>, usize)>) -> bool {
        match (self.selected.clone(), to) {
            (Some(NodePath::Rig(from)), Some((parent, index))) => self.relocate(&from, &parent, index),
            _ => false,
        }
    }

    /// Moves the selected component up (`-1`) or down (`+1`) among its siblings.
    pub fn move_selected_sibling(&mut self, delta: isize) -> bool {
        let to = self.selected.as_ref().and_then(|p| self.sibling_landing(p, delta));
        self.relocate_selected(to)
    }

    /// Moves the selected component into the sibling before it (`indent`), or
    /// out of its parent, to just after it.
    pub fn reparent_selected_step(&mut self, indent: bool) -> bool {
        let to = self.selected.as_ref().and_then(|p| self.step_landing(p, indent));
        self.relocate_selected(to)
    }
}

#[cfg(test)]
mod tests {
    use glam::Vec2;

    use super::super::Figure;
    use super::*;

    /// Character > a > a1, b, c (all plain nodes, away from the origin).
    fn session() -> EditorSession {
        let mut session = EditorSession::new_blank();
        for name in ["a", "a1", "b", "c"] {
            let parent = if name == "a1" { NodePath::Rig(vec![0]) } else { NodePath::root() };
            session.select_path(parent);
            session.add_node();
            session.set_selected_name(name.into());
            assert!(session.set_selected_transform(10.0, 20.0, 30.0, 1.5, 1.5, 1.0));
        }
        session
    }

    fn tree(session: &EditorSession) -> String {
        let rows = session.outliner_rows();
        let rows = rows.iter().skip(1).map(|r| format!("{}{}", "-".repeat(r.depth - 1), r.label));
        rows.collect::<Vec<_>>().join(" ")
    }

    fn row(session: &EditorSession, label: &str) -> usize {
        session.outliner_rows().iter().position(|r| r.label == label).expect(label)
    }

    fn drop(session: &mut EditorSession, from: &str, place: Place, to: &str) -> bool {
        let (from, to) = (row(session, from), row(session, to));
        session.accepts_row(from, to, place) && session.move_row(from, to, place)
    }

    impl EditorSession {
        fn origin(&self) -> Vec2 {
            self.edit_overlay().selected_origin.expect("a selection with a place")
        }
    }

    #[test]
    fn rows_know_their_parent_and_children() {
        let session = session();
        assert_eq!(tree(&session), "a -a1 b c");
        let rows = session.outliner_rows();
        let parents: Vec<_> = rows.iter().map(|r| r.parent).collect();
        assert_eq!(parents, [None, Some(0), Some(1), Some(0), Some(0)]);
        let folders: Vec<_> = rows.iter().map(|r| r.has_children).collect();
        assert_eq!(folders, [true, true, false, false, false]);
    }

    #[test]
    fn a_dropped_component_lands_there_and_stays_in_place() {
        for (from, place, to, want) in [
            ("c", Place::Before, "a", "c a -a1 b"),
            ("c", Place::Before, "a1", "a -c -a1 b"),
            ("c", Place::After, "a1", "a -a1 -c b"),
            ("c", Place::Inside, "a", "a -a1 -c b"),
            ("a", Place::After, "c", "b c a -a1"),
            ("a", Place::Inside, "c", "b c -a --a1"),
            ("a1", Place::After, "b", "a b a1 c"),
            ("a1", Place::Inside, "b", "a b -a1 c"),
        ] {
            let mut session = session();
            session.select_row(row(&session, from));
            let before = session.origin();
            assert!(drop(&mut session, from, place, to), "{from} {place:?} {to}");
            assert_eq!(tree(&session), want, "{from} {place:?} {to}");
            assert_eq!(session.selected_row_index(), Some(row(&session, from)));
            assert!(session.origin().distance(before) < 1e-2, "{from} {place:?} {to} moved");
            assert!(session.undo());
            assert_eq!(tree(&session), "a -a1 b c");
        }
    }

    #[test]
    fn some_places_are_refused() {
        let mut session = session();
        assert!(!drop(&mut session, "a", Place::Inside, "a1"));
        assert!(!drop(&mut session, "a", Place::Before, "a1"));
        assert!(!drop(&mut session, "a", Place::Inside, "a"));
        let root = 0;
        assert!(!session.accepts_row(row(&session, "a"), root, Place::After));
        assert!(!session.accepts_row(root, row(&session, "a"), Place::Inside));

        // A clip mask belongs to its shape: it only changes its order there.
        session.select_path(NodePath::root());
        for x in [100.0, 150.0] {
            let corners = (Vec2::new(x, 100.0), Vec2::new(x + 80.0, 180.0));
            assert!(session.draw_figure(Figure::Rectangle, corners.0, corners.1, false));
        }
        let mask = session.add_clip_mask_to_selected().expect("a mask");
        let mask = session.outliner_rows().iter().position(|r| r.path == mask).unwrap();
        assert!(!session.accepts_row(mask, row(&session, "a"), Place::Inside));
        assert!(!session.accepts_row(mask, row(&session, "a"), Place::Before));
        assert!(session.accepts_row(mask, mask - 1, Place::Inside));

        // Dropped where it already is, nothing changes.
        let revision = session.revision();
        let (b, c) = (row(&session, "b"), row(&session, "c"));
        assert!(!session.move_row(b, c, Place::Before));
        assert_eq!(session.revision(), revision);
    }

    #[test]
    fn reparenting_does_not_store_the_animated_pose() {
        let mut session = session();
        session.select_row(row(&session, "c"));
        session.create_animation();
        session.set_auto_key(true);
        session.set_playhead(1.0);
        assert!(session.set_selected_transform(300.0, 200.0, 45.0, 1.0, 1.0, 1.0));
        assert!(drop(&mut session, "c", Place::Inside, "b"));
        assert!(drop(&mut session, "c", Place::After, "b"));
        let props = session.node_at(&NodePath::Rig(vec![2])).unwrap().kind.node().unwrap();
        assert!((props.x - 10.0).abs() < 1e-3 && (props.y - 20.0).abs() < 1e-3, "{props:?}");
    }

    #[test]
    fn folding_hides_children_and_keeps_the_selection_visible() {
        let mut session = session();
        session.select_row(row(&session, "a1"));
        session.toggle_row(row(&session, "a"));
        assert_eq!(tree(&session), "a b c");
        assert_eq!(session.selected_row_index(), Some(row(&session, "a")));

        // It stays folded while others move around it, and while it moves.
        assert!(drop(&mut session, "c", Place::Before, "a"));
        assert!(drop(&mut session, "a", Place::After, "b"));
        assert_eq!(tree(&session), "c b a");

        // What is dropped into it is shown.
        assert!(drop(&mut session, "b", Place::Inside, "a"));
        assert_eq!(tree(&session), "c a -a1 -b");

        // Selected on the canvas, it is shown too.
        session.toggle_row(row(&session, "a"));
        session.select_path(NodePath::Rig(vec![1, 0]));
        assert_eq!(tree(&session), "c a -a1 -b");

        // The files of the character fold with it.
        session.create_animation();
        session.toggle_row(0);
        assert_eq!(session.outliner_rows().len(), 1);
    }
}
