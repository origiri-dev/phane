//! The keyboard shortcut editor: connects origiri's `ShortcutsView`, shown
//! by the settings pane, to Phane's keymap.
//!
//! [`UiState`] is the one source of what the view shows. Every callback
//! changes it (or the keymap) and then [`ShortcutEditor::refresh`] writes
//! the whole view from it.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;

use phane_editor_shell::{
    KeyboardKey, MainWindow, MenuIcons, ShortcutActionItem, ShortcutBindingItem, ShortcutCategoryGroup,
    ShortcutCategoryOption, ShortcutConflictInfo, ShortcutKeyGroupItem, Shortcuts, check_menus, main_menus,
};
use phane_shell_state::Keymap;
use origiri_shortcuts::{
    ActionDef, Conflict, InputSource, KeyStroke, Keymap as EngineKeymap, Modifiers, SearchFilter,
    SearchQuery, TriggerMode, display_key_label, is_modifier_only, normalize_key_name,
};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel, Weak};

/// The keyboard the visual mode draws.
const KEYBOARD_PRESET: &str = "us_ansi";

/// A binding being recorded.
struct Capture {
    action_id: String,
    /// The binding it replaces; `None` adds a new one.
    index: Option<usize>,
    modifiers: Modifiers,
}

/// A recorded binding other actions already use, waiting for a decision.
struct PendingConflict {
    action_id: String,
    index: Option<usize>,
    stroke: KeyStroke,
}

#[derive(Default)]
struct UiState {
    search_text: String,
    search_stroke: Option<KeyStroke>,
    selected_categories: Vec<String>,
    filter_modified: bool,
    filter_conflicts: bool,
    filter_unbound: bool,
    collapsed_categories: BTreeSet<String>,
    selected_action_id: String,
    /// The modifiers chosen in the keyboard mode.
    keyboard_modifiers: Modifiers,
    capture: Option<Capture>,
    pending_conflict: Option<PendingConflict>,
}

impl UiState {
    fn query(&self) -> SearchQuery {
        let filters = [
            (self.filter_modified, SearchFilter::Modified),
            (self.filter_conflicts, SearchFilter::Conflicts),
            (self.filter_unbound, SearchFilter::Unbound),
        ];
        SearchQuery {
            text: self.search_text.clone(),
            stroke: self.search_stroke.clone(),
            categories: self.selected_categories.clone(),
            filters: filters
                .into_iter()
                .filter_map(|(on, filter)| on.then_some(filter))
                .collect(),
        }
    }
}

/// Connects the shortcut editor of `app` to `keymap`, saving changes to
/// `keymap_path` when there is one.
pub fn attach(app: &MainWindow, keymap: Rc<RefCell<Keymap>>, keymap_path: Option<PathBuf>) {
    let editor = Rc::new(ShortcutEditor {
        app: app.as_weak(),
        keymap,
        keymap_path,
        ui: RefCell::default(),
    });
    editor.refresh();
    editor.connect(app);
}

struct ShortcutEditor {
    app: Weak<MainWindow>,
    keymap: Rc<RefCell<Keymap>>,
    keymap_path: Option<PathBuf>,
    ui: RefCell<UiState>,
}

impl ShortcutEditor {
    fn connect(self: &Rc<Self>, app: &MainWindow) {
        // Search and filters
        let this = self.clone();
        app.global::<Shortcuts>().on_search_text_changed(move |text| {
            this.update(|ui| ui.search_text = text.into());
        });
        let this = self.clone();
        app.global::<Shortcuts>().on_search_key_recorded(move |key, ctrl, shift, alt, meta| {
            let key = normalize_key_name(&key);
            if !key.is_empty() && !is_modifier_only(&key) {
                let stroke = KeyStroke::new(Modifiers::new(ctrl, shift, alt, meta), &key);
                this.update(|ui| ui.search_stroke = Some(stroke));
            }
        });
        let this = self.clone();
        app.global::<Shortcuts>().on_search_key_cleared(move || this.update(|ui| ui.search_stroke = None));
        let this = self.clone();
        app.global::<Shortcuts>().on_category_toggled(move |category| {
            this.update(
                |ui| match ui.selected_categories.iter().position(|c| category == *c) {
                    Some(at) => drop(ui.selected_categories.remove(at)),
                    None => ui.selected_categories.push(category.into()),
                },
            );
        });
        let this = self.clone();
        app.global::<Shortcuts>().on_status_filters_changed(move |modified, conflicts, unbound| {
            this.update(|ui| {
                ui.filter_modified = modified;
                ui.filter_conflicts = conflicts;
                ui.filter_unbound = unbound;
            });
        });
        let this = self.clone();
        app.global::<Shortcuts>().on_clear_filters(move || {
            this.update(|ui| {
                ui.selected_categories.clear();
                ui.filter_modified = false;
                ui.filter_conflicts = false;
                ui.filter_unbound = false;
            });
        });
        let this = self.clone();
        app.global::<Shortcuts>().on_toggle_category_section(move |category| {
            this.update(|ui| {
                if !ui.collapsed_categories.remove(category.as_str()) {
                    ui.collapsed_categories.insert(category.into());
                }
            });
        });

        // Keyboard mode
        let this = self.clone();
        app.global::<Shortcuts>().on_keyboard_modifiers_changed(move |ctrl, shift, alt| {
            this.update(|ui| ui.keyboard_modifiers = Modifiers::new(ctrl, shift, alt, false));
        });
        let this = self.clone();
        app.global::<Shortcuts>().on_keyboard_key_clicked(move |id| {
            this.update(|ui| click_keyboard_key(ui, &id));
        });

        // Selecting an action and recording a binding
        let this = self.clone();
        app.global::<Shortcuts>().on_select_action(move |id| {
            this.update(|ui| {
                if ui.selected_action_id == id.as_str() {
                    ui.selected_action_id.clear();
                } else {
                    ui.selected_action_id = id.into();
                }
            });
        });
        let this = self.clone();
        app.global::<Shortcuts>().on_capture_started(move |id| {
            this.start_capture(id.into(), None, Modifiers::NONE);
        });
        let this = self.clone();
        app.global::<Shortcuts>().on_edit_binding(move |id, index| {
            let Ok(index) = usize::try_from(index) else {
                return;
            };
            let stroke = this.binding(&id, index);
            if let Some(stroke) = stroke {
                this.start_capture(id.into(), Some(index), stroke.modifiers);
            }
        });
        let this = self.clone();
        app.global::<Shortcuts>().on_capture_modifiers_changed(move |ctrl, shift, alt, meta| {
            this.update(|ui| {
                if let Some(capture) = &mut ui.capture {
                    capture.modifiers = Modifiers::new(ctrl, shift, alt, meta);
                }
            });
        });
        let this = self.clone();
        app.global::<Shortcuts>().on_capture_cancelled(move || this.update(|ui| ui.capture = None));
        let this = self.clone();
        app.global::<Shortcuts>().on_key_captured(move |id, index, key, ctrl, shift, alt, meta, mode| {
            let source = InputSource::from_token_id(&key);
            if source.is_empty() || source.key_id().is_some_and(is_modifier_only) {
                return;
            }
            let stroke = KeyStroke::with_source(
                Modifiers::new(ctrl, shift, alt, meta),
                source,
                TriggerMode::from_str_id(&mode),
            );
            this.bind(&id, usize::try_from(index).ok(), stroke);
        });
        let this = self.clone();
        app.global::<Shortcuts>().on_update_binding_trigger(move |id, index, mode| {
            let Ok(index) = usize::try_from(index) else {
                return;
            };
            let stroke = this.binding(&id, index);
            if let Some(mut stroke) = stroke {
                stroke.mode = TriggerMode::from_str_id(&mode);
                this.bind(&id, Some(index), stroke);
            }
        });
        let this = self.clone();
        app.global::<Shortcuts>().on_resolve_conflict(move |choice| this.resolve_conflict(&choice));

        // Changing the keymap
        let this = self.clone();
        app.global::<Shortcuts>().on_remove_binding(move |id, index| {
            if let Ok(index) = usize::try_from(index) {
                this.change("Shortcut removed", |keymap| {
                    keymap.remove_binding(&id, index)
                });
            }
        });
        let this = self.clone();
        app.global::<Shortcuts>().on_reset_action(move |id| {
            this.change("Action shortcut reset", |keymap| keymap.reset_action(&id));
        });
        let this = self.clone();
        app.global::<Shortcuts>().on_reset_defaults(move || {
            this.change("Shortcuts reset to defaults", EngineKeymap::reset_all);
        });
        let this = self.clone();
        app.global::<Shortcuts>().on_preset_selected(move |index| {
            let preset = usize::try_from(index).ok().and_then(|index| {
                let keymap = this.keymap.borrow();
                let presets = keymap.engine().presets();
                presets.get(index).map(|p| (p.id.clone(), p.name.clone()))
            });
            if let Some((id, name)) = preset {
                this.change(&format!("Keymap preset: {name}"), |keymap| {
                    keymap.select_preset(&id);
                });
            }
        });
        let this = self.clone();
        app.global::<Shortcuts>().on_create_preset(move |name| {
            this.change(&format!("Created preset: {name}"), |keymap| {
                keymap.create_preset_from_current(&name);
            });
        });
        let this = self.clone();
        app.global::<Shortcuts>().on_delete_preset(move || {
            let active = this
                .keymap
                .borrow()
                .engine()
                .active_preset_id()
                .map(str::to_string);
            if let Some(id) = active {
                this.change("Custom preset deleted", |keymap| {
                    keymap.delete_preset(&id);
                });
            }
        });
    }

    /// Changes what the view shows.
    fn update(&self, change: impl FnOnce(&mut UiState)) {
        change(&mut self.ui.borrow_mut());
        self.refresh();
    }

    /// Changes the keymap, saves it, and shows it in the menu bar too. A
    /// recording or conflict in progress was about the old bindings, so it
    /// ends.
    fn change(&self, message: &str, change: impl FnOnce(&mut EngineKeymap)) {
        change(self.keymap.borrow_mut().engine_mut());
        self.update(|ui| {
            ui.capture = None;
            ui.pending_conflict = None;
        });
        if let Some(app) = self.app.upgrade() {
            app.set_main_menus(model(main_menus(&self.keymap.borrow(), &app.global::<MenuIcons>())));
            check_menus(&app);
        }
        let saved = match &self.keymap_path {
            Some(path) => self.keymap.borrow().save_to_file(path),
            None => Ok(()),
        };
        match saved {
            Ok(()) => self.report(message, "normal"),
            Err(err) => self.report(&format!("Cannot save the keymap: {err}"), "error"),
        }
    }

    fn report(&self, message: &str, status_type: &str) {
        if let Some(app) = self.app.upgrade() {
            app.set_status_text(message.into());
            app.set_status_type(status_type.into());
        }
    }

    fn binding(&self, action_id: &str, index: usize) -> Option<KeyStroke> {
        self.keymap
            .borrow()
            .engine()
            .bindings_for(action_id)
            .get(index)
            .cloned()
    }

    fn start_capture(&self, action_id: String, index: Option<usize>, modifiers: Modifiers) {
        self.update(|ui| {
            ui.selected_action_id.clone_from(&action_id);
            ui.capture = Some(Capture {
                action_id,
                index,
                modifiers,
            });
        });
    }

    /// Binds `stroke` to `action_id`, or asks first when others use it.
    fn bind(&self, action_id: &str, index: Option<usize>, stroke: KeyStroke) {
        if !runs_a_command(&stroke) {
            self.refresh();
            self.report("Phane's commands run on a key press only", "error");
            return;
        }
        let free = self
            .keymap
            .borrow()
            .engine()
            .find_conflicts(action_id, &stroke)
            .is_empty();
        if free {
            self.change("Shortcut updated", |keymap| {
                put_binding(keymap, action_id, index, stroke);
            });
        } else {
            self.update(|ui| {
                ui.capture = None;
                ui.pending_conflict = Some(PendingConflict {
                    action_id: action_id.to_string(),
                    index,
                    stroke,
                });
            });
        }
    }

    fn resolve_conflict(&self, choice: &str) {
        let pending = self.ui.borrow_mut().pending_conflict.take();
        let Some(PendingConflict {
            action_id,
            index,
            stroke,
        }) = pending
        else {
            return;
        };
        match choice {
            "overwrite" => self.change("Shortcut reassigned", |keymap| {
                put_binding(keymap, &action_id, index, stroke.clone());
                keymap.assign_and_unbind_conflicts(&action_id, stroke);
            }),
            "keep-both" => self.change("Shortcut added (shared)", |keymap| {
                put_binding(keymap, &action_id, index, stroke);
            }),
            _ => self.refresh(),
        }
    }

    /// Writes the whole view from the keymap and [`UiState`].
    fn refresh(&self) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let keymap = self.keymap.borrow();
        let engine = keymap.engine();
        let ui = self.ui.borrow();
        let query = ui.query();

        // Filters
        let categories = engine.registry().categories();
        app.global::<Shortcuts>().set_category_options(model(
            categories
                .iter()
                .map(|&category| ShortcutCategoryOption {
                    label: category.into(),
                    selected: ui.selected_categories.iter().any(|c| c == category),
                })
                .collect(),
        ));
        app.global::<Shortcuts>().set_active_filter_count(
            (ui.selected_categories.len() + query.filters.len()) as i32,
        );
        app.global::<Shortcuts>().set_filter_modified(ui.filter_modified);
        app.global::<Shortcuts>().set_filter_conflicts(ui.filter_conflicts);
        app.global::<Shortcuts>().set_filter_unbound(ui.filter_unbound);
        app.global::<Shortcuts>().set_search_key_tokens(
            ui.search_stroke.as_ref().map(tokens).unwrap_or_default(),
        );

        // Actions, flat and by category; a search opens every section
        let actions: Vec<ShortcutActionItem> = engine
            .search(&query)
            .iter()
            .map(|entry| action_item(engine, &entry.action, &entry.conflicts))
            .collect();
        let searching = !ui.search_text.trim().is_empty() || ui.search_stroke.is_some();
        app.global::<Shortcuts>().set_category_groups(model(
            categories
                .iter()
                .filter_map(|&category| {
                    let items: Vec<_> = actions
                        .iter()
                        .filter(|a| a.category == category)
                        .cloned()
                        .collect();
                    (!items.is_empty()).then(|| ShortcutCategoryGroup {
                        category: category.into(),
                        expanded: searching || !ui.collapsed_categories.contains(category),
                        count: items.len() as i32,
                        items: model(items),
                    })
                })
                .collect(),
        ));
        app.global::<Shortcuts>().set_action_items(model(actions));

        // Shortcuts
        app.global::<Shortcuts>().set_key_groups(model(
            engine
                .by_shortcut(&query)
                .iter()
                .map(|row| ShortcutKeyGroupItem {
                    stroke_label: row.stroke.to_string().into(),
                    tokens: tokens(&row.stroke),
                    action_labels: join(row.actions.iter().map(|a| a.label.as_str())),
                    has_conflict: row.has_conflict,
                })
                .collect(),
        ));

        // The selected action, also when the search hides it
        app.global::<Shortcuts>().set_selected_action_id(ui.selected_action_id.as_str().into());
        if let Some(action) = engine.registry().get(&ui.selected_action_id) {
            let conflicts: Vec<Conflict> = engine
                .bindings_for(&action.id)
                .iter()
                .flat_map(|stroke| engine.find_conflicts(&action.id, stroke))
                .collect();
            app.global::<Shortcuts>().set_selected_action(action_item(engine, action, &conflicts));
        }

        // Recording and conflicts
        let label_of = |id: &str| -> SharedString {
            engine
                .registry()
                .get(id)
                .map_or(id, |action| action.label.as_str())
                .into()
        };
        let capture = ui.capture.as_ref();
        app.global::<Shortcuts>().set_capturing_action_id(capture.map_or("", |c| c.action_id.as_str()).into());
        app.global::<Shortcuts>().set_capturing_action_label(capture.map(|c| label_of(&c.action_id)).unwrap_or_default());
        app.global::<Shortcuts>().set_editing_binding_index(
            capture
                .and_then(|c| c.index)
                .map_or(-1, |index| index as i32),
        );
        app.global::<Shortcuts>().set_capture_trigger_mode(TriggerMode::Press.as_str().into());
        app.global::<Shortcuts>().set_pending_conflict(
            ui.pending_conflict
                .as_ref()
                .map(|pending| {
                    let conflicts = engine.find_conflicts(&pending.action_id, &pending.stroke);
                    ShortcutConflictInfo {
                        active: true,
                        action_id: pending.action_id.as_str().into(),
                        action_label: label_of(&pending.action_id),
                        stroke_label: pending.stroke.to_string().into(),
                        tokens: tokens(&pending.stroke),
                        conflicting_labels: join(conflicts.iter().map(|c| c.action_label.as_str())),
                    }
                })
                .unwrap_or_default(),
        );

        // Keyboard
        app.global::<Shortcuts>().set_mod_ctrl(ui.keyboard_modifiers.ctrl);
        app.global::<Shortcuts>().set_mod_shift(ui.keyboard_modifiers.shift);
        app.global::<Shortcuts>().set_mod_alt(ui.keyboard_modifiers.alt);
        if let Some((keys, width_u, height_u)) = keyboard_keys(engine, &ui) {
            app.global::<Shortcuts>().set_keyboard_width_u(width_u);
            app.global::<Shortcuts>().set_keyboard_height_u(height_u);
            // Updated in place, so the keycaps under the pointer survive.
            let current = app.global::<Shortcuts>().get_keyboard_keys();
            match current.as_any().downcast_ref::<VecModel<KeyboardKey>>() {
                Some(current) if current.row_count() == keys.len() => {
                    for (row, key) in keys.into_iter().enumerate() {
                        current.set_row_data(row, key);
                    }
                }
                _ => app.global::<Shortcuts>().set_keyboard_keys(model(keys)),
            }
        }

        // Presets
        app.global::<Shortcuts>().set_preset_names(model(
            engine
                .presets()
                .iter()
                .map(|p| p.name.as_str().into())
                .collect(),
        ));
        app.global::<Shortcuts>().set_active_preset_name(
            engine.active_preset_name().unwrap_or("Default").into(),
        );
        app.global::<Shortcuts>().set_active_preset_is_custom(engine.active_preset_is_custom());
    }
}

/// Whether Phane can run a command bound to `stroke`: the window routes key
/// presses to the keymap, and nothing else.
fn runs_a_command(stroke: &KeyStroke) -> bool {
    stroke.mode == TriggerMode::Press && stroke.key_id().is_some()
}

/// Replaces binding `index` of `action_id` with `stroke`, or adds it.
fn put_binding(
    keymap: &mut EngineKeymap,
    action_id: &str,
    index: Option<usize>,
    stroke: KeyStroke,
) {
    match index {
        Some(index) => keymap.replace_binding(action_id, index, stroke),
        None => keymap.add_binding(action_id, stroke),
    }
}

/// A key clicked in the keyboard mode: a modifier toggles, any other key
/// becomes the searched shortcut (or stops being it).
fn click_keyboard_key(ui: &mut UiState, id: &str) {
    let modifiers = &mut ui.keyboard_modifiers;
    match id {
        "mod:ctrl" => modifiers.ctrl = !modifiers.ctrl,
        "mod:shift" => modifiers.shift = !modifiers.shift,
        "mod:alt" => modifiers.alt = !modifiers.alt,
        // The view has no Super toggle in this mode.
        "" | "mod:meta" => {}
        key => {
            let stroke = Some(KeyStroke::new(*modifiers, key));
            ui.search_stroke = if ui.search_stroke == stroke {
                None
            } else {
                stroke
            };
        }
    }
}

fn action_item(
    engine: &EngineKeymap,
    action: &ActionDef,
    conflicts: &[Conflict],
) -> ShortcutActionItem {
    let bindings = engine
        .bindings_for(&action.id)
        .iter()
        .map(|stroke| ShortcutBindingItem {
            tokens: tokens(stroke),
            label: stroke.to_string().into(),
            conflict: conflicts.iter().any(|c| c.stroke == *stroke),
        })
        .collect();
    ShortcutActionItem {
        id: action.id.as_str().into(),
        label: action.label.as_str().into(),
        category: action.category.as_str().into(),
        description: action.description.as_str().into(),
        context: action.context.as_str().into(),
        default_label: join(action.default_bindings.iter().map(KeyStroke::to_string)),
        bindings: model(bindings),
        is_modified: engine.is_modified(&action.id),
        has_conflict: !conflicts.is_empty(),
    }
}

/// The keyboard with the keys bound under the current modifiers lit, and
/// its size in key units.
fn keyboard_keys(engine: &EngineKeymap, ui: &UiState) -> Option<(Vec<KeyboardKey>, f32, f32)> {
    let preset = origiri_keyboard::find_builtin_preset(KEYBOARD_PRESET)?;
    let layout = preset.parse_layouts().ok()?.into_iter().next()?;
    let keycodes = preset.parse_keymap().ok()?.base_layer()?.to_vec();

    let modifiers = ui
        .capture
        .as_ref()
        .map_or(ui.keyboard_modifiers, |c| c.modifiers);
    let bound = engine.keys_for_modifiers(modifiers);
    let searched = match ui.capture {
        Some(_) => None,
        None => ui.search_stroke.as_ref().and_then(KeyStroke::key_id),
    };
    let keys = layout
        .keys
        .iter()
        .zip(&keycodes)
        .map(|(key, keycode)| {
            let (id, label) = keycap(keycode);
            let (selected, highlighted, is_modifier) = match id.as_str() {
                "mod:ctrl" => (modifiers.ctrl, false, true),
                "mod:shift" => (modifiers.shift, false, true),
                "mod:alt" => (modifiers.alt, false, true),
                "mod:meta" => (modifiers.meta, false, true),
                key => (searched == Some(key), bound.contains_key(key), false),
            };
            KeyboardKey {
                id: id.into(),
                label: label.into(),
                sub_label: SharedString::default(),
                x: key.x,
                y: key.y,
                w: key.w,
                h: key.h,
                selected,
                highlighted,
                muted: !selected && !highlighted && !is_modifier,
            }
        })
        .collect();
    Some((keys, layout.width_u, layout.height_u))
}

/// The id and label of the key a QMK keycode names. A key's id is the one
/// keystrokes use, so clicks and highlights match the keymap; a modifier's
/// is the `mod:` id `ShortcutsView` knows.
fn keycap(keycode: &str) -> (String, String) {
    let named = |id: &str, label: &str| (id.to_string(), label.to_string());
    match keycode {
        "KC_LCTL" | "KC_RCTL" => named("mod:ctrl", "Ctrl"),
        "KC_LSFT" | "KC_RSFT" => named("mod:shift", "Shift"),
        "KC_LALT" | "KC_RALT" => named("mod:alt", "Alt"),
        "KC_LGUI" | "KC_RGUI" => named("mod:meta", "Super"),
        // Caps Lock is a state, not a key a shortcut can use.
        "KC_CAPS" => named("", "Caps"),
        _ => {
            let id = match keycode {
                "KC_RGHT" => "right".to_string(),
                _ => normalize_key_name(keycode),
            };
            let label = display_key_label(&id);
            (id, label)
        }
    }
}

fn tokens(stroke: &KeyStroke) -> ModelRc<SharedString> {
    model(
        stroke
            .to_tokens()
            .into_iter()
            .map(SharedString::from)
            .collect(),
    )
}

fn join(labels: impl Iterator<Item = impl Into<String>>) -> SharedString {
    labels
        .map(Into::into)
        .collect::<Vec<String>>()
        .join(", ")
        .into()
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

#[cfg(test)]
mod tests {
    use super::*;
    use phane_shell_state::PhaneAction;

    #[test]
    fn every_keycap_has_a_label_and_an_id_keystrokes_use() {
        let keyboard = origiri_keyboard::find_builtin_preset(KEYBOARD_PRESET).unwrap();
        for keycode in keyboard.parse_keymap().unwrap().base_layer().unwrap() {
            let (id, label) = keycap(keycode);
            assert!(!label.is_empty(), "{keycode}");
            if !id.is_empty() && !id.starts_with("mod:") {
                assert_eq!(normalize_key_name(&id), id, "{keycode}");
            }
        }
    }

    #[test]
    fn the_keyboard_lights_the_keys_bound_under_its_modifiers() {
        let keymap = Keymap::default();
        let lit = |ui: &UiState| -> Vec<String> {
            let (keys, ..) = keyboard_keys(keymap.engine(), ui).unwrap();
            keys.iter()
                .filter(|k| k.highlighted)
                .map(|k| k.id.to_string())
                .collect()
        };
        let mut ui = UiState::default();
        for key in ["space", "delete", "backspace", "tab", "f"] {
            assert!(lit(&ui).iter().any(|id| id == key), "{key}");
        }
        click_keyboard_key(&mut ui, "mod:ctrl");
        assert!(lit(&ui).iter().any(|id| id == "s"));
        assert!(!lit(&ui).iter().any(|id| id == "space"));
    }

    #[test]
    fn clicking_a_key_twice_clears_the_search() {
        let mut ui = UiState::default();
        click_keyboard_key(&mut ui, "k");
        assert_eq!(ui.search_stroke, Some(KeyStroke::plain("k")));
        click_keyboard_key(&mut ui, "k");
        assert_eq!(ui.search_stroke, None);
    }

    #[test]
    fn only_key_presses_run_commands() {
        assert!(runs_a_command(&KeyStroke::ctrl("s")));
        assert!(!runs_a_command(&KeyStroke::hold_key(Modifiers::NONE, "s")));
        let click = InputSource::from_token_id("mouse:back");
        assert!(!runs_a_command(&KeyStroke::with_source(
            Modifiers::NONE,
            click,
            TriggerMode::Press
        )));
    }

    #[test]
    fn replacing_a_binding_keeps_the_others() {
        let mut keymap = Keymap::default();
        let redo = PhaneAction::Redo.id();
        put_binding(keymap.engine_mut(), redo, Some(0), KeyStroke::ctrl("r"));
        assert_eq!(
            keymap.engine().bindings_for(redo),
            [KeyStroke::ctrl("r"), KeyStroke::ctrl("y")]
        );
    }
}
