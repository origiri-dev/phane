//! Phane's commands and their rebindable keyboard shortcuts.
//!
//! Every command the editor offers is an [`PhaneAction`]: the keymap binds
//! keys to them, and the menu bar lists them. A key press and a menu click
//! run the same action.

use std::path::Path;

use origiri_shortcuts::{
    ActionDef, ActionRegistry, KeyStroke, Keymap as EngineKeymap, Modifiers, normalize_key_name,
};

/// A command of the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PhaneAction {
    NewProject,
    OpenProject,
    SaveProject,
    SaveProjectAs,
    ExportPhane,
    ImportImage,
    Undo,
    Redo,
    DeleteSelected,
    CopyKeys,
    PasteKeys,
    DuplicateKeys,
    SelectAllKeys,
    Settings,
    KeyboardShortcuts,
    ToolSelect,
    ToolReshape,
    ToolPinPaint,
    ToolPen,
    ToolRectangle,
    ToolEllipse,
    TogglePreview,
    FitView,
    ResetLayout,
    UnlockLayout,
    LockLayout,
    LockLayoutAndSizes,
    KeyPose,
    TogglePlay,
    PreviousFrame,
    NextFrame,
    NudgeKeysLeft,
    NudgeKeysRight,
}

impl PhaneAction {
    pub const ALL: [Self; 33] = [
        Self::NewProject,
        Self::OpenProject,
        Self::SaveProject,
        Self::SaveProjectAs,
        Self::ExportPhane,
        Self::ImportImage,
        Self::Undo,
        Self::Redo,
        Self::DeleteSelected,
        Self::CopyKeys,
        Self::PasteKeys,
        Self::DuplicateKeys,
        Self::SelectAllKeys,
        Self::Settings,
        Self::KeyboardShortcuts,
        Self::ToolSelect,
        Self::ToolReshape,
        Self::ToolPinPaint,
        Self::ToolPen,
        Self::ToolRectangle,
        Self::ToolEllipse,
        Self::TogglePreview,
        Self::FitView,
        Self::ResetLayout,
        Self::UnlockLayout,
        Self::LockLayout,
        Self::LockLayoutAndSizes,
        Self::KeyPose,
        Self::TogglePlay,
        Self::PreviousFrame,
        Self::NextFrame,
        Self::NudgeKeysLeft,
        Self::NudgeKeysRight,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::NewProject => "new_project",
            Self::OpenProject => "open_project",
            Self::SaveProject => "save_project",
            Self::SaveProjectAs => "save_project_as",
            Self::ExportPhane => "export_phane",
            Self::ImportImage => "import_image",
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::DeleteSelected => "delete_selected",
            Self::Settings => "settings",
            Self::KeyboardShortcuts => "keyboard_shortcuts",
            Self::ToolSelect => "tool_select",
            Self::ToolReshape => "tool_reshape",
            Self::ToolPinPaint => "tool_pin_paint",
            Self::ToolPen => "tool_pen",
            Self::ToolRectangle => "tool_rectangle",
            Self::ToolEllipse => "tool_ellipse",
            Self::TogglePreview => "toggle_preview",
            Self::FitView => "fit_view",
            Self::ResetLayout => "reset_layout",
            Self::UnlockLayout => "unlock_layout",
            Self::LockLayout => "lock_layout",
            Self::LockLayoutAndSizes => "lock_layout_and_sizes",
            Self::KeyPose => "key_pose",
            Self::TogglePlay => "toggle_play",
            Self::CopyKeys => "copy_keys",
            Self::PasteKeys => "paste_keys",
            Self::DuplicateKeys => "duplicate_keys",
            Self::SelectAllKeys => "select_all_keys",
            Self::PreviousFrame => "previous_frame",
            Self::NextFrame => "next_frame",
            Self::NudgeKeysLeft => "nudge_keys_left",
            Self::NudgeKeysRight => "nudge_keys_right",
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
            Self::ExportPhane => "Export .phane...",
            Self::ImportImage => "Import Image...",
            Self::Undo => "Undo",
            Self::Redo => "Redo",
            Self::DeleteSelected => "Delete",
            Self::Settings => "Settings...",
            Self::KeyboardShortcuts => "Keyboard Shortcuts...",
            Self::ToolSelect => "Select Tool",
            Self::ToolReshape => "Reshape Tool",
            Self::ToolPinPaint => "Pin Paint Tool",
            Self::ToolPen => "Pen Tool",
            Self::ToolRectangle => "Rectangle Tool",
            Self::ToolEllipse => "Ellipse Tool",
            Self::TogglePreview => "Preview",
            Self::FitView => "Fit View",
            Self::ResetLayout => "Reset Layout",
            Self::UnlockLayout => "Unlocked",
            Self::LockLayout => "Lock Layout",
            Self::LockLayoutAndSizes => "Lock Layout and Sizes",
            Self::KeyPose => "Key Pose",
            Self::TogglePlay => "Play / Pause",
            Self::CopyKeys => "Copy Keys",
            Self::PasteKeys => "Paste Keys",
            Self::DuplicateKeys => "Duplicate Keys",
            Self::SelectAllKeys => "Select All Keys",
            Self::PreviousFrame => "Previous Frame",
            Self::NextFrame => "Next Frame",
            Self::NudgeKeysLeft => "Move Keys Back a Frame",
            Self::NudgeKeysRight => "Move Keys On a Frame",
        }
    }

    /// The menu this action appears in, which is also its shortcut category.
    pub fn category(self) -> &'static str {
        match self {
            Self::NewProject
            | Self::OpenProject
            | Self::SaveProject
            | Self::SaveProjectAs
            | Self::ExportPhane
            | Self::ImportImage => "File",
            Self::Undo
            | Self::Redo
            | Self::DeleteSelected
            | Self::CopyKeys
            | Self::PasteKeys
            | Self::DuplicateKeys
            | Self::SelectAllKeys
            | Self::Settings
            | Self::KeyboardShortcuts => "Edit",
            Self::ToolSelect
            | Self::ToolReshape
            | Self::ToolPinPaint
            | Self::ToolPen
            | Self::ToolRectangle
            | Self::ToolEllipse => "Tools",
            Self::TogglePreview
            | Self::FitView
            | Self::ResetLayout
            | Self::UnlockLayout
            | Self::LockLayout
            | Self::LockLayoutAndSizes => "View",
            Self::KeyPose
            | Self::TogglePlay
            | Self::PreviousFrame
            | Self::NextFrame
            | Self::NudgeKeysLeft
            | Self::NudgeKeysRight => "Animation",
        }
    }

    /// Whether the action edits the character, so it applies in Edit mode
    /// only (not while previewing).
    pub fn edits(self) -> bool {
        matches!(
            self,
            Self::DeleteSelected
                | Self::ToolSelect
                | Self::ToolReshape
                | Self::ToolPinPaint
                | Self::ToolPen
                | Self::ToolRectangle
                | Self::ToolEllipse
                | Self::KeyPose
                | Self::TogglePlay
                | Self::CopyKeys
                | Self::PasteKeys
                | Self::DuplicateKeys
                | Self::SelectAllKeys
                | Self::PreviousFrame
                | Self::NextFrame
                | Self::NudgeKeysLeft
                | Self::NudgeKeysRight
        )
    }

    pub fn default_bindings(self) -> Vec<KeyStroke> {
        let key = |k: &str| KeyStroke::new(Modifiers::NONE, k);
        let ctrl = |k: &str| KeyStroke::new(Modifiers::new(true, false, false, false), k);
        let alt = |k: &str| KeyStroke::new(Modifiers::new(false, false, true, false), k);
        let ctrl_shift = |k: &str| KeyStroke::new(Modifiers::new(true, true, false, false), k);
        match self {
            Self::NewProject => vec![ctrl("n")],
            Self::OpenProject => vec![ctrl("o")],
            Self::SaveProject => vec![ctrl("s")],
            Self::SaveProjectAs => vec![ctrl_shift("s")],
            Self::ExportPhane => vec![ctrl("e")],
            Self::ImportImage => vec![ctrl("i")],
            Self::Undo => vec![ctrl("z")],
            Self::Redo => vec![ctrl_shift("z"), ctrl("y")],
            Self::DeleteSelected => vec![key("delete"), key("backspace")],
            Self::Settings => vec![ctrl(",")],
            Self::KeyboardShortcuts => vec![KeyStroke::new(
                Modifiers::new(true, false, true, false),
                "k",
            )],
            Self::ToolSelect => vec![key("1")],
            Self::ToolReshape => vec![key("2")],
            Self::ToolPinPaint => vec![key("3")],
            Self::ToolPen => vec![key("4")],
            Self::ToolRectangle => vec![key("5")],
            Self::ToolEllipse => vec![key("6")],
            Self::TogglePreview => vec![key("tab")],
            Self::FitView => vec![key("f")],
            Self::ResetLayout | Self::UnlockLayout | Self::LockLayout | Self::LockLayoutAndSizes => Vec::new(),
            Self::KeyPose => vec![key("k")],
            Self::TogglePlay => vec![key("space")],
            Self::CopyKeys => vec![ctrl("c")],
            Self::PasteKeys => vec![ctrl("v")],
            Self::DuplicateKeys => vec![ctrl("d")],
            Self::SelectAllKeys => vec![ctrl("a")],
            Self::PreviousFrame => vec![key("left")],
            Self::NextFrame => vec![key("right")],
            Self::NudgeKeysLeft => vec![alt("left")],
            Self::NudgeKeysRight => vec![alt("right")],
        }
    }
}

/// The action registry of every [`PhaneAction`].
pub fn phane_action_registry() -> ActionRegistry {
    ActionRegistry::new(
        PhaneAction::ALL
            .into_iter()
            .map(|a| ActionDef::new(a.id(), a.label(), a.category(), a.default_bindings()))
            .collect(),
    )
    .expect("Phane action ids are unique")
}

/// Phane's keymap: the default bindings with the user's changes, persisted
/// as JSON.
#[derive(Clone, Debug)]
pub struct Keymap {
    inner: EngineKeymap,
}

impl Default for Keymap {
    fn default() -> Self {
        Self {
            inner: EngineKeymap::new(phane_action_registry()),
        }
    }
}

impl Keymap {
    /// Loads the user's keymap; actions it does not mention keep their
    /// defaults.
    pub fn load_from_file(path: &Path) -> Self {
        Self {
            inner: EngineKeymap::load_from_file(phane_action_registry(), path),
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
    pub fn binding_tokens(&self, action: PhaneAction) -> Vec<String> {
        self.inner
            .bindings_for(action.id())
            .first()
            .map(KeyStroke::to_tokens)
            .unwrap_or_default()
    }

    /// The action a key press runs, if any.
    pub fn match_key(&self, raw_key: &str, modifiers: Modifiers) -> Option<PhaneAction> {
        let key = normalize_key_name(raw_key);
        if key.is_empty() {
            return None;
        }
        let stroke = KeyStroke::new(modifiers, &key);
        self.inner
            .resolve(&stroke, &[])
            .first()
            .and_then(|def| PhaneAction::from_id(&def.id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_round_trips_through_its_id() {
        for action in PhaneAction::ALL {
            assert_eq!(PhaneAction::from_id(action.id()), Some(action));
        }
    }

    #[test]
    fn default_bindings_resolve_to_their_actions() {
        let keymap = Keymap::default();
        let ctrl = Modifiers::new(true, false, false, false);
        let ctrl_shift = Modifiers::new(true, true, false, false);
        let meta = Modifiers::new(false, false, false, true);
        assert_eq!(keymap.match_key("s", ctrl), Some(PhaneAction::SaveProject));
        assert_eq!(keymap.match_key("z", ctrl_shift), Some(PhaneAction::Redo));
        assert_eq!(
            keymap.match_key(" ", Modifiers::NONE),
            Some(PhaneAction::TogglePlay)
        );
        assert_eq!(
            keymap.match_key("\u{7f}", Modifiers::NONE),
            Some(PhaneAction::DeleteSelected)
        );
        assert_eq!(keymap.match_key("q", Modifiers::NONE), None);
        assert_eq!(keymap.match_key("k", meta), None, "Super+K is not K");
    }

    #[test]
    fn the_default_bindings_do_not_conflict() {
        let keymap = Keymap::default();
        for action in PhaneAction::ALL {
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
