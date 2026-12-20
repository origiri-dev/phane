//! Slint UI shell component and bindings for Orie editor.

pub mod theme;

use std::cell::RefCell;
use std::rc::Rc;

use orie_shell_state::{CellInfo, PaneState};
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
        // Every pane shows a fixed view and none can be switched.
        locked: false,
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
