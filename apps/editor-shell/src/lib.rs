//! Slint UI shell component and bindings for Phane editor.

pub mod keyframes;
pub mod theme;

use phane_shell_state::{Keymap, PhaneAction};
use origiri_panes::registry::ViewRegistry;
use slint::{Model, ModelRc, SharedString, VecModel};

slint::include_modules!();
origiri_workspace::pane_window!(MainWindow, |window, view| window.global::<MenuIcons>().invoke_view(view.into()));

/// The views a pane's picker offers (switch to, or add as a tab).
pub fn picker_menu_entries(registry: &ViewRegistry, icons: &MenuIcons) -> Vec<MenuEntry> {
    registry
        .switchable_views()
        .map(|view| {
            let icon = icons.invoke_view(view.id.as_str().into());
            MenuEntry {
                id: view.id.as_str().into(),
                label: view.title.as_str().into(),
                has_icon: icon.size().width > 0,
                icon,
                enabled: true,
                ..MenuEntry::default()
            }
        })
        .collect()
}

/// The menu bar: every action under its category, with the first binding
/// it currently has as its shortcut badge. An entry's id is the action id.
/// Which of them are checked is told by `check_menus`.
pub fn main_menus(keymap: &Keymap, icons: &MenuIcons) -> Vec<MenuBarMenu> {
    let mut menus: Vec<(&'static str, Vec<MenuEntry>)> = Vec::new();
    for action in PhaneAction::ALL {
        let icon = icons.invoke_action(action.id().into());
        let entry = MenuEntry {
            has_icon: icon.size().width > 0,
            icon,
            id: action.id().into(),
            label: action.label().into(),
            enabled: true,
            kind: match action {
                PhaneAction::TogglePreview => MenuItemKind::Toggle,
                PhaneAction::UnlockLayout | PhaneAction::LockLayout | PhaneAction::LockLayoutAndSizes => {
                    MenuItemKind::Radio
                }
                _ => MenuItemKind::Action,
            },
            shortcut: ModelRc::new(VecModel::from(
                keymap
                    .binding_tokens(action)
                    .into_iter()
                    .map(SharedString::from)
                    .collect::<Vec<_>>(),
            )),
            ..MenuEntry::default()
        };
        match menus.iter_mut().find(|(category, _)| *category == action.category()) {
            Some((_, items)) => items.push(entry),
            None => menus.push((action.category(), vec![entry])),
        }
    }
    menus
        .into_iter()
        .map(|(category, items)| MenuBarMenu {
            id: category.to_lowercase().into(),
            label: category.into(),
            items: ModelRc::new(VecModel::from(items)),
            ..MenuBarMenu::default()
        })
        .collect()
}

/// Checks the entries of the menu bar that tell a state: the preview, and what
/// of the panes' layout is locked.
pub fn check_menus(app: &MainWindow) {
    let panes = app.get_pane_status();
    for menu in app.get_main_menus().iter() {
        for (row, entry) in menu.items.iter().enumerate() {
            let checked = match PhaneAction::from_id(&entry.id) {
                Some(PhaneAction::TogglePreview) => app.get_preview_mode(),
                Some(PhaneAction::UnlockLayout) => !panes.layout_locked,
                Some(PhaneAction::LockLayout) => panes.layout_locked && !panes.size_locked,
                Some(PhaneAction::LockLayoutAndSizes) => panes.size_locked,
                _ => continue,
            };
            if entry.checked != checked {
                menu.items.set_row_data(row, MenuEntry { checked, ..entry });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Platform, WindowAdapter};

    use super::*;

    struct Headless;

    impl Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
        }
    }

    #[test]
    fn the_preview_entry_follows_the_mode() {
        slint::platform::set_platform(Box::new(Headless)).unwrap();
        let app = MainWindow::new().unwrap();
        let menus = main_menus(&Keymap::default(), &app.global::<MenuIcons>());
        app.set_main_menus(ModelRc::new(VecModel::from(menus)));
        let checked = || {
            let menus = app.get_main_menus();
            menus.iter().flat_map(|m| m.items.iter().collect::<Vec<_>>()).filter(|e| e.checked).map(|e| e.label.to_string()).collect::<Vec<_>>()
        };
        for (mode, expected) in [("edit", vec!["Unlocked"]), ("preview", vec!["Preview", "Unlocked"]), ("edit", vec!["Unlocked"])] {
            app.set_mode(mode.into());
            check_menus(&app);
            assert_eq!(checked(), expected, "{mode}");
        }
    }
}
