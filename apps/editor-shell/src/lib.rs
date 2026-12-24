//! Slint UI shell component and bindings for Orie editor.

pub mod keyframes;
pub mod theme;

use std::cell::RefCell;
use std::rc::Rc;

use orie_shell_state::{CellInfo, Keymap, OrieAction, PaneState};
use origiri_panes::registry::ViewRegistry;
use slint::{Model, ModelRc, SharedString, VecModel};

slint::include_modules!();

pub fn menus_for(_view_type: &str) -> Vec<MenuBarMenu> {
    // Orie has no per-pane menus yet; return empty list.
    Vec::new()
}

pub fn to_pane_cell(info: &CellInfo) -> PaneCell {
    PaneCell {
        x: info.x,
        y: info.y,
        width: info.width,
        height: info.height,
        z: info.z,
        kind: SharedString::from(info.kind),
        id: info.id,
        child_id: info.child_id,
        index: info.index,
        extra: info.extra,
        view_type: SharedString::from(info.view_type.as_str()),
        title: SharedString::from(info.title.as_str()),
        active: info.active,
        locked: info.locked,
        menus: ModelRc::new(VecModel::from(menus_for(info.view_type.as_str()))),
    }
}

pub fn relayout_panes(state: &Rc<RefCell<PaneState>>, app: &MainWindow) {
    let st = state.borrow();
    let cells_info = st.compute_cells();
    let max_leaf_id = st.maximized_leaf_id.unwrap_or(-1);
    drop(st);

    let cells: Vec<PaneCell> = cells_info.iter().map(to_pane_cell).collect();
    app.set_maximized_leaf_id(max_leaf_id);

    // Update model
    let model = app.get_pane_cells();
    let Some(vec_model) = model.as_any().downcast_ref::<VecModel<PaneCell>>() else {
        app.set_pane_cells(ModelRc::new(VecModel::from(cells)));
        return;
    };

    let new_len = cells.len();
    for (i, cell) in cells.into_iter().enumerate() {
        if i < vec_model.row_count() {
            vec_model.set_row_data(i, cell);
        } else {
            vec_model.push(cell);
        }
    }
    while vec_model.row_count() > new_len {
        vec_model.remove(vec_model.row_count() - 1);
    }
}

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
/// Whether the preview is on is told by `check_preview`.
pub fn main_menus(keymap: &Keymap, icons: &MenuIcons) -> Vec<MenuBarMenu> {
    let mut menus: Vec<(&'static str, Vec<MenuEntry>)> = Vec::new();
    for action in OrieAction::ALL {
        let icon = icons.invoke_action(action.id().into());
        let entry = MenuEntry {
            has_icon: icon.size().width > 0,
            icon,
            id: action.id().into(),
            label: action.label().into(),
            enabled: true,
            kind: if action == OrieAction::TogglePreview { MenuItemKind::Toggle } else { MenuItemKind::Action },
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

/// Checks the menu bar's preview entry while the editor shows the preview.
pub fn check_preview(app: &MainWindow) {
    let on = app.get_preview_mode();
    for menu in app.get_main_menus().iter() {
        for (row, entry) in menu.items.iter().enumerate() {
            if entry.id == OrieAction::TogglePreview.id() && entry.checked != on {
                menu.items.set_row_data(row, MenuEntry { checked: on, ..entry });
            }
        }
    }
}

#[cfg(test)]
mod tests {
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
        for (mode, expected) in [("edit", vec![]), ("preview", vec!["Preview"]), ("edit", vec![])] {
            app.set_mode(mode.into());
            check_preview(&app);
            assert_eq!(checked(), expected, "{mode}");
        }
    }
}
