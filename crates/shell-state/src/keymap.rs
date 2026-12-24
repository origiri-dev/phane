//! Orie's commands and their rebindable keyboard shortcuts.
//!
//! Every command the editor offers is an [`OrieAction`]: the keymap binds
//! keys to them, and the menu bar lists them. A key press and a menu click
//! run the same action.

use std::path::Path;

use origiri_shortcuts::{
    ActionDef, ActionRegistry, KeyStroke, Keymap as EngineKeymap, Modifiers, normalize_key_name,
};

/// A command of the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OrieAction {
    NewProject,
    OpenProject,
    SaveProject,
    SaveProjectAs,
    ExportOrie,
    ImportImage,
    Undo,
    Redo,
    DeleteSelected,
    KeyboardShortcuts,
    ToolSelect,
    ToolMesh,
    ToolPinPaint,
    TogglePreview,
    FitView,
    ResetLayout,
    KeyPose,
    TogglePlay,
}

impl OrieAction {
    pub const ALL: [Self; 18] = [
        Self::NewProject,
        Self::OpenProject,
        Self::SaveProject,
        Self::SaveProjectAs,
        Self::ExportOrie,
        Self::ImportImage,
        Self::Undo,
        Self::Redo,
        Self::DeleteSelected,
        Self::KeyboardShortcuts,
        Self::ToolSelect,
        Self::ToolMesh,
        Self::ToolPinPaint,
        Self::TogglePreview,
        Self::FitView,
        Self::ResetLayout,
        Self::KeyPose,
        Self::TogglePlay,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::NewProject => "new_project",
            Self::OpenProject => "open_project",
            Self::SaveProject => "save_project",
            Self::SaveProjectAs => "save_project_as",
            Self::ExportOrie => "export_orie",
            Self::ImportImage => "import_image",
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::DeleteSelected => "delete_selected",
            Self::KeyboardShortcuts => "keyboard_shortcuts",
            Self::ToolSelect => "tool_select",
            Self::ToolMesh => "tool_mesh",
            Self::ToolPinPaint => "tool_pin_paint",
            Self::TogglePreview => "toggle_preview",
            Self::FitView => "fit_view",
            Self::ResetLayout => "reset_layout",
            Self::KeyPose => "key_pose",
            Self::TogglePlay => "toggle_play",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::NewProject => "New",
            Self::OpenProject => "Open...",
            Self::SaveProject => "Save",
            Self::SaveProjectAs => "Save As...",
            Self::ExportOrie => "Export .orie...",
            Self::ImportImage => "Import Image...",
            Self::Undo => "Undo",
            Self::Redo => "Redo",
            Self::DeleteSelected => "Delete",
            Self::KeyboardShortcuts => "Keyboard Shortcuts...",
            Self::ToolSelect => "Select Tool",
            Self::ToolMesh => "Mesh Tool",
            Self::ToolPinPaint => "Pin Paint Tool",
            Self::TogglePreview => "Toggle Preview",
            Self::FitView => "Fit View",
            Self::ResetLayout => "Reset Layout",
            Self::KeyPose => "Key Pose",
            Self::TogglePlay => "Play / Pause",
        }
    }

    /// The menu this action appears in, which is also its shortcut category.
    pub fn category(self) -> &'static str {
        match self {
            Self::NewProject
            | Self::OpenProject
            | Self::SaveProject
            | Self::SaveProjectAs
            | Self::ExportOrie
            | Self::ImportImage => "File",
            Self::Undo | Self::Redo | Self::DeleteSelected | Self::KeyboardShortcuts => "Edit",
            Self::ToolSelect | Self::ToolMesh | Self::ToolPinPaint => "Tools",
            Self::TogglePreview | Self::FitView | Self::ResetLayout => "View",
            Self::KeyPose | Self::TogglePlay => "Animation",
        }
    }

    /// Whether the action edits the character, so it applies in Edit mode
    /// only (not while previewing).
    pub fn edits(self) -> bool {
        matches!(
            self,
            Self::DeleteSelected
                | Self::ToolSelect
                | Self::ToolMesh
                | Self::ToolPinPaint
                | Self::KeyPose
                | Self::TogglePlay
        )
    }

    pub fn default_bindings(self) -> Vec<KeyStroke> {
        let key = |k: &str| KeyStroke::new(Modifiers::NONE, k);
        let ctrl = |k: &str| KeyStroke::new(Modifiers::new(true, false, false, false), k);
        let ctrl_shift = |k: &str| KeyStroke::new(Modifiers::new(true, true, false, false), k);
        match self {
            Self::NewProject => vec![ctrl("n")],
            Self::OpenProject => vec![ctrl("o")],
            Self::SaveProject => vec![ctrl("s")],
            Self::SaveProjectAs => vec![ctrl_shift("s")],
            Self::ExportOrie => vec![ctrl("e")],
            Self::ImportImage => vec![ctrl("i")],
            Self::Undo => vec![ctrl("z")],
            Self::Redo => vec![ctrl_shift("z"), ctrl("y")],
            Self::DeleteSelected => vec![key("delete"), key("backspace")],
            Self::KeyboardShortcuts => vec![KeyStroke::new(
                Modifiers::new(true, false, true, false),
                "k",
            )],
            Self::ToolSelect => vec![key("1")],
            Self::ToolMesh => vec![key("2")],
            Self::ToolPinPaint => vec![key("3")],
            Self::TogglePreview => vec![key("tab")],
            Self::FitView => vec![key("f")],
            Self::ResetLayout => Vec::new(),
            Self::KeyPose => vec![key("k")],
            Self::TogglePlay => vec![key("space")],
        }
    }
}

/// The action registry of every [`OrieAction`].
pub fn orie_action_registry() -> ActionRegistry {
    ActionRegistry::new(
        OrieAction::ALL
            .into_iter()
            .map(|a| ActionDef::new(a.id(), a.label(), a.category(), a.default_bindings()))
            .collect(),
    )
    .expect("Orie action ids are unique")
}

/// Orie's keymap: the default bindings with the user's changes, persisted
/// as JSON.
#[derive(Clone, Debug)]
pub struct Keymap {
    inner: EngineKeymap,
}

impl Default for Keymap {
    fn default() -> Self {
        Self {
            inner: EngineKeymap::new(orie_action_registry()),
        }
    }
}

impl Keymap {
    /// Loads the user's keymap; actions it does not mention keep their
    /// defaults.
    pub fn load_from_file(path: &Path) -> Self {
        Self {
            inner: EngineKeymap::load_from_file(orie_action_registry(), path),
        }
    }

    pub fn save_to_file(&self, path: &Path) -> std::io::Result<()> {
        self.inner.save_to_file(path)
    }

    /// The underlying `origiri_shortcuts::Keymap`.
    pub fn engine(&self) -> &EngineKeymap {
        &self.inner
    }

    pub fn engine_mut(&mut self) -> &mut EngineKeymap {
        &mut self.inner
    }

    /// The display tokens of `action`'s first binding; empty when unbound.
    pub fn binding_tokens(&self, action: OrieAction) -> Vec<String> {
        self.inner
            .bindings_for(action.id())
            .first()
            .map(KeyStroke::to_tokens)
            .unwrap_or_default()
    }

    /// The action a key press runs, if any.
    pub fn match_key(&self, raw_key: &str, modifiers: Modifiers) -> Option<OrieAction> {
        let key = normalize_key_name(raw_key);
        if key.is_empty() {
            return None;
        }
        let stroke = KeyStroke::new(modifiers, &key);
        self.inner
            .resolve(&stroke, &[])
            .first()
            .and_then(|def| OrieAction::from_id(&def.id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_round_trips_through_its_id() {
        for action in OrieAction::ALL {
            assert_eq!(OrieAction::from_id(action.id()), Some(action));
        }
    }

    #[test]
    fn default_bindings_resolve_to_their_actions() {
        let keymap = Keymap::default();
        let ctrl = Modifiers::new(true, false, false, false);
        let ctrl_shift = Modifiers::new(true, true, false, false);
        let meta = Modifiers::new(false, false, false, true);
        assert_eq!(keymap.match_key("s", ctrl), Some(OrieAction::SaveProject));
        assert_eq!(keymap.match_key("z", ctrl_shift), Some(OrieAction::Redo));
        assert_eq!(
            keymap.match_key(" ", Modifiers::NONE),
            Some(OrieAction::TogglePlay)
        );
        assert_eq!(
            keymap.match_key("\u{7f}", Modifiers::NONE),
            Some(OrieAction::DeleteSelected)
        );
        assert_eq!(keymap.match_key("q", Modifiers::NONE), None);
        assert_eq!(keymap.match_key("k", meta), None, "Super+K is not K");
    }

    #[test]
    fn the_default_bindings_do_not_conflict() {
        let keymap = Keymap::default();
        for action in OrieAction::ALL {
            for stroke in action.default_bindings() {
                assert!(
                    keymap.inner.find_conflicts(action.id(), &stroke).is_empty(),
                    "{} {stroke}",
                    action.id()
                );
            }
        }
    }
}
