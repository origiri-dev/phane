//! The timeline panel: what it shows of the session, and its input.

use std::cell::RefCell;
use std::rc::Rc;

use phane_editor_shell::{InputRow, MainWindow, keyframes::keyframe_data};
use origiri_keyframes::{Button, HandleMode, Interpolation, Mode, Modifiers, Request};
use origiri_timeline::format_time;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::session::{EditTool, EditorSession};
use crate::{EditorAppState, int_to_loop, loop_to_int, sync_ui};

/// Shows the whole panel.
pub fn show(app: &MainWindow, session: &EditorSession) {
    let timeline = session.timeline_snapshot();
    let names: Vec<SharedString> = std::iter::once("Setup Pose")
        .chain(timeline.animations.iter().map(|a| a.name.as_str()))
        .map(SharedString::from)
        .collect();
    app.set_timeline_animations(ModelRc::new(VecModel::from(names)));
    app.set_timeline_active_animation(timeline.active_index.map_or(-1, |i| i as i32));
    if let Some(active) = timeline.active_index.map(|i| &timeline.animations[i]) {
        app.set_timeline_duration(active.duration);
        app.set_timeline_loop_mode(loop_to_int(active.loop_mode));
        app.set_timeline_fps(active.fps);
    }
    app.set_timeline_auto_key(timeline.auto_key);
    app.set_timeline_deform_mode(timeline.deform_mode);

    let editor = session.keyframes();
    let selected = editor.selected();
    app.set_timeline_mode_id(match editor.mode() {
        Mode::Sheet => "sheet".into(),
        Mode::Curves => "curves".into(),
    });
    app.set_timeline_has_selection(selected.is_some());
    app.set_timeline_interpolation_id(
        match selected.as_ref().and_then(|s| s.interpolation) {
            Some(Interpolation::Hold) => "hold",
            Some(Interpolation::Linear) => "linear",
            Some(Interpolation::Bezier) => "bezier",
            None => "",
        }
        .into(),
    );
    app.set_timeline_handles_id(
        match selected.as_ref().and_then(|s| s.handles) {
            Some(HandleMode::Auto) => "auto",
            Some(HandleMode::Aligned) => "aligned",
            Some(HandleMode::Free) => "free",
            None => "",
        }
        .into(),
    );
    app.set_timeline_has_number(selected.as_ref().is_some_and(|s| s.any_number));
    let value = selected.and_then(|s| s.value);
    app.set_timeline_has_value(value.is_some());
    if let Some(value) = value {
        app.set_timeline_value(value as f32);
    }
    app.set_timeline_keyframes(keyframe_data(editor.view()));
    show_transport(app, session);
}

/// Shows a new playhead while playing, without rebuilding the keys unless
/// the timeline scrolled to follow it.
pub fn show_playback(app: &MainWindow, session: &EditorSession) {
    let view = session.keyframes().view();
    let mut shown = app.get_timeline_keyframes();
    if (view.start as f32 - shown.content_start).abs() < 0.01 {
        shown.playhead = view.playhead.unwrap_or_default() as f32;
        app.set_timeline_keyframes(shown);
    } else {
        app.set_timeline_keyframes(keyframe_data(view));
    }
    show_transport(app, session);
}

fn show_transport(app: &MainWindow, session: &EditorSession) {
    let timeline = session.timeline_snapshot();
    app.set_timeline_playing(timeline.playing);
    if let Some(active) = timeline.active_index.map(|i| &timeline.animations[i]) {
        let fps = f64::from(active.fps);
        app.set_timeline_time_text(
            format!(
                "{} / {}",
                format_time(timeline.playhead.into(), fps),
                format_time(active.duration.into(), fps)
            )
            .into(),
        );
    }
}

/// Connects the panel's callbacks.
pub fn attach(
    app: &MainWindow,
    state: &Rc<RefCell<EditorAppState>>,
    inputs: &Rc<VecModel<InputRow>>,
) {
    /// Connects a callback to a change of the application's state. The change
    /// says whether the project is different now, so the character is rebuilt.
    macro_rules! on {
        ($callback:ident, |$st:ident $(, $arg:ident)*| $body:expr) => {{
            let (state, weak, inputs) = (state.clone(), app.as_weak(), inputs.clone());
            app.$callback(move |$($arg),*| {
                let mut state = state.borrow_mut();
                let changed: bool = {
                    let $st = &mut *state;
                    $body
                };
                if changed {
                    state.rebuild_runtime();
                }
                if let Some(app) = weak.upgrade() {
                    sync_ui(&app, &state, &inputs, false);
                    app.window().request_redraw();
                }
            });
        }};
    }
    /// Input for the keys, which makes the timeline what Delete acts on.
    macro_rules! on_keys {
        ($callback:ident, |$editor:ident $(, $arg:ident)*| $body:expr) => {
            on!($callback, |st $(, $arg)*| {
                st.timeline_active = true;
                let request: Option<Request> = {
                    let $editor = st.session.keyframes_mut();
                    $body
                };
                st.session.apply_key_request(request)
            })
        };
    }
    /// Changes of what part of the timeline is shown.
    macro_rules! on_view {
        ($callback:ident, |$editor:ident $(, $arg:ident)*| $body:expr) => {{
            let (state, weak) = (state.clone(), app.as_weak());
            app.$callback(move |$($arg),*| {
                let mut state = state.borrow_mut();
                {
                    let $editor = state.session.keyframes_mut();
                    $body;
                }
                if let Some(app) = weak.upgrade() {
                    app.set_timeline_keyframes(keyframe_data(state.session.keyframes().view()));
                }
            });
        }};
    }
    let held = |shift, ctrl, alt| Modifiers { shift, ctrl, alt };

    on!(on_timeline_select_animation, |st, index| {
        st.session.select_animation(usize::try_from(index).ok());
        false
    });
    on!(on_timeline_create_animation, |st| {
        st.session.create_animation();
        true
    });
    on!(on_timeline_toggle_play, |st| {
        st.session.toggle_timeline_playing();
        false
    });
    on!(
        on_timeline_anim_props_changed,
        |st, duration, loop_mode, fps| {
            st.session
                .set_active_animation_props(duration, int_to_loop(loop_mode), fps)
        }
    );
    on!(on_timeline_set_auto_key, |st, on| {
        st.session.set_auto_key(on);
        false
    });
    on!(on_timeline_set_deform_mode, |st, on| {
        st.session.set_deform_mode(on);
        if on {
            st.session.set_tool(EditTool::Reshape);
        }
        false
    });
    on!(on_timeline_key_transform, |st| st
        .session
        .key_selected_transform());
    on!(on_timeline_key_deform, |st| st
        .session
        .key_selected_deform());
    on!(on_timeline_reset_deform, |st| st
        .session
        .reset_selected_deform());

    on!(on_timeline_interpolation_picked, |st, id| {
        st.session.set_key_interpolation(match id.as_str() {
            "hold" => Interpolation::Hold,
            "bezier" => Interpolation::Bezier,
            _ => Interpolation::Linear,
        })
    });
    on!(on_timeline_handles_picked, |st, id| {
        st.session.set_key_handles(match id.as_str() {
            "aligned" => HandleMode::Aligned,
            "free" => HandleMode::Free,
            _ => HandleMode::Auto,
        })
    });
    on!(on_timeline_value_edited, |st, value| st
        .session
        .set_key_value(value.into()));

    on_keys!(
        on_timeline_keys_pressed,
        |editor, x, y, middle, shift, ctrl, alt| {
            let button = if middle {
                Button::Middle
            } else {
                Button::Primary
            };
            editor.press(x.into(), y.into(), button, held(shift, ctrl, alt));
            None
        }
    );
    on_keys!(
        on_timeline_keys_dragged,
        |editor, x, y, shift, ctrl, alt| {
            editor.drag(x.into(), y.into(), held(shift, ctrl, alt))
        }
    );
    on_keys!(on_timeline_keys_released, |editor| editor.release());
    on_keys!(on_timeline_keys_double_clicked, |editor, x, y| {
        editor.double_click(x.into(), y.into())
    });
    on_keys!(on_timeline_ruler_pressed, |editor, x, shift, ctrl, alt| {
        editor.press_ruler(x.into(), held(shift, ctrl, alt))
    });
    on_keys!(on_timeline_row_clicked, |editor, row, shift, ctrl| {
        editor.click_row(row.max(0) as usize, held(shift, ctrl, false));
        None
    });
    on_keys!(on_timeline_mode_picked, |editor, id| {
        editor.set_mode(if id == "curves" {
            Mode::Curves
        } else {
            Mode::Sheet
        });
        None
    });

    on_view!(on_timeline_row_toggled, |editor, row| editor
        .toggle_row(row.max(0) as usize));
    on_view!(on_timeline_fit, |editor| editor.fit());
    on_view!(on_timeline_keys_resized, |editor, w, h, row| {
        editor.set_size(w.into(), h.into(), row.into())
    });
    on_view!(on_timeline_rows_scrolled, |editor, dy| editor
        .scroll_rows(dy.into()));
    on_view!(on_timeline_range_changed, |editor, start, end| {
        editor.set_range_bar(start.into(), end.into())
    });
    on_view!(
        on_timeline_keys_wheel,
        |editor, x, y, dx, dy, shift, ctrl, alt| {
            editor.wheel(
                x.into(),
                y.into(),
                dx.into(),
                dy.into(),
                held(shift, ctrl, alt),
            )
        }
    );
}

#[cfg(test)]
mod tests {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
    use slint::{LogicalPosition, Model, PhysicalSize, PlatformError, Rgb8Pixel};

    use super::*;

    struct Headless(Rc<MinimalSoftwareWindow>);

    impl Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            Ok(self.0.clone())
        }
    }

    const SIZE: (u32, u32) = (1280, 800);

    fn settle(window: &MinimalSoftwareWindow) {
        let mut pixels = vec![Rgb8Pixel::new(0, 0, 0); (SIZE.0 * SIZE.1) as usize];
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
            window.request_redraw();
            window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, SIZE.0 as usize);
            });
        }
    }

    #[test]
    fn dragging_a_key_in_the_window_changes_the_character() {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();

        let app = MainWindow::new().unwrap();
        // Not before: the panes are told of the size when it changes.
        window.set_size(PhysicalSize::new(SIZE.0, SIZE.1));
        let _workspace = origiri_workspace::Workspace::new(&app, phane_shell_state::default_panes(), None, |_| ());
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/characters/face");
        let session = EditorSession::open(root.as_ref()).unwrap();
        let state = Rc::new(RefCell::new(EditorAppState::new(session)));
        let inputs = Rc::new(VecModel::<InputRow>::default());
        attach(&app, &state, &inputs);
        sync_ui(&app, &state.borrow(), &inputs, true);
        app.show().unwrap();
        settle(&window);

        // Pick `jump` as the dropdown does.
        let jump = app
            .get_timeline_animations()
            .iter()
            .position(|n| n == "jump")
            .unwrap();
        app.invoke_timeline_select_animation(jump as i32 - 1);
        settle(&window);

        // The middle key of the torso's Y track.
        let keys = app.get_timeline_keyframes().keys;
        let before = keys.iter().filter(|k| k.color == 2).nth(1).unwrap();
        assert!(before.x > 100.0, "the lanes have a size: {before:?}");
        // The lanes start right of the headers, under the window's menu and the
        // panel's two bars and ruler.
        let pane = app
            .get_pane_cells()
            .iter()
            .find(|c| c.kind == "content" && c.view_type == "timeline")
            .unwrap();
        let left = pane.x + 180.0;
        let y = 28.0 + pane.y + 2.0 * 36.0 + 28.0 + before.y;

        let revision = state.borrow().session.revision();
        let played = state.borrow().runtime.as_ref().unwrap().file.clone();
        let at = |x: f32| LogicalPosition::new(left + x, y);
        let button = PointerEventButton::Left;
        for event in [
            WindowEvent::PointerMoved {
                position: at(before.x),
            },
            WindowEvent::PointerPressed {
                position: at(before.x),
                button,
            },
            WindowEvent::PointerMoved {
                position: at(before.x + 40.0),
            },
            WindowEvent::PointerMoved {
                position: at(before.x + 90.0),
            },
            WindowEvent::PointerReleased {
                position: at(before.x + 90.0),
                button,
            },
        ] {
            window.window().dispatch_event(event);
        }
        settle(&window);
        let keys = app.get_timeline_keyframes().keys;
        let after = keys.iter().find(|k| k.selected && k.color == 2).unwrap();
        assert!(
            (after.x - before.x - 90.0).abs() < 12.0,
            "{before:?} -> {after:?}"
        );

        // The curves, at the right end of the pane's header.
        let header = app
            .get_pane_cells()
            .iter()
            .find(|c| c.kind == "header" && c.view_type == "timeline")
            .unwrap();
        let position = LogicalPosition::new(
            header.x + header.width - 18.0,
            28.0 + header.y + header.height / 2.0,
        );
        assert_eq!(app.get_timeline_mode_id(), "sheet");
        for event in [
            WindowEvent::PointerMoved { position },
            WindowEvent::PointerPressed { position, button },
            WindowEvent::PointerReleased { position, button },
        ] {
            window.window().dispatch_event(event);
        }
        settle(&window);
        assert_eq!(app.get_timeline_mode_id(), "curves");
        assert_eq!(state.borrow().session.keyframes().mode(), Mode::Curves);

        let mut state = state.borrow_mut();
        assert!(state.timeline_active);
        assert!(state.session.revision() > revision);
        let playing = &state.runtime.as_ref().unwrap().file;
        assert!(
            !std::sync::Arc::ptr_eq(&played, playing),
            "the edited character plays"
        );
        assert!(state.session.undo());
        assert!(!state.session.undo(), "the drag is one undo step");
    }
}
