//! `orie-viewer`: plays an orie character in a window.
//!
//! `orie-viewer <character directory | file.orie>` shows the character drawn
//! by `orie-render-wgpu`, a control for each of its inputs (built from the
//! file's contract), the events it reports, and lets the character be dragged
//! around so its soft bodies feel the motion.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use glam::{Affine2, Vec2};
use orie_render_wgpu::{CharacterGpu, FileGpu, Renderer};
use orie_runtime::{File, InputKind, orie_format};
use origiri_viewport::ViewportBridge;
use slint::{ComponentHandle, Model, SharedString, VecModel};

slint::include_modules!();

origiri_appearance::bind_tokens!(Theme = Tokens);

/// The platform's own look, following the system's mode and accent.
fn native_theme() -> origiri_theme::ThemeSettings {
    origiri_theme::ThemeSettings {
        look: origiri_theme::Look::Native,
        mode: origiri_theme::Mode::System,
        accent: origiri_theme::Accent::System,
        ..origiri_theme::ThemeSettings::default()
    }
}

/// Character pixels per texture pixel of the image shown, for a sharp picture.
const SUPERSAMPLE: f32 = 2.0;
/// The image's share of the stage (matches `viewer.slint`).
const IMAGE_SHARE: f32 = 0.85;
const EVENT_LOG: usize = 12;

struct Gpu {
    renderer: Renderer,
    file: FileGpu,
    character: CharacterGpu,
    bridge: ViewportBridge,
}

fn load(path: &Path) -> Result<Arc<File>> {
    if path.is_dir() {
        let document = orie_format::dir::load(path)?;
        Ok(File::from_document(document)?)
    } else {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        Ok(File::load(&bytes)?)
    }
}

fn main() -> Result<()> {
    let path = std::env::args()
        .nth(1)
        .context("usage: orie-viewer <character directory | file.orie>")?;
    let file = load(Path::new(&path)).with_context(|| format!("loading {path}"))?;

    slint::BackendSelector::new()
        .require_wgpu_30(slint::wgpu_30::WGPUConfiguration::Automatic(
            ViewportBridge::recommended_wgpu_settings(),
        ))
        .with_winit_window_attributes_hook(origiri_appearance::window_attributes)
        .select()
        .context("selecting Slint's wgpu renderer")?;
    let ui = ViewerWindow::new()?;
    let appearance = origiri_appearance::Appearance::<Theme>::new(native_theme());
    appearance.attach(&ui);
    ui.set_character_name(file.meta().name.as_str().into());

    let character = Rc::new(RefCell::new(file.instantiate()));
    let rows = Rc::new(VecModel::from(
        file.inputs()
            .map(|(name, kind)| {
                let (kind, value, minimum, maximum) = match kind {
                    InputKind::Bool { default } => ("bool", f32::from(u8::from(default)), 0.0, 1.0),
                    InputKind::Trigger => ("trigger", 0.0, 0.0, 1.0),
                    InputKind::Number { default, min, max } => {
                        ("number", default, min.max(-1000.0), max.min(1000.0))
                    }
                };
                InputRow {
                    name: name.into(),
                    kind: kind.into(),
                    value,
                    minimum,
                    maximum,
                }
            })
            .collect::<Vec<_>>(),
    ));
    ui.set_inputs(rows.clone().into());
    let events = Rc::new(VecModel::<SharedString>::default());
    ui.set_events(events.clone().into());

    let set_row = {
        let rows = rows.clone();
        move |name: &str, value: f32| {
            if let Some(i) = rows.iter().position(|r| r.name == name) {
                let mut row = rows.row_data(i).expect("row exists");
                row.value = value;
                rows.set_row_data(i, row);
            }
        }
    };
    ui.on_set_bool({
        let character = character.clone();
        let set_row = set_row.clone();
        move |name, on| {
            let _ = character.borrow_mut().set_bool(&name, on);
            set_row(&name, f32::from(u8::from(on)));
        }
    });
    ui.on_fire({
        let character = character.clone();
        move |name| {
            let _ = character.borrow_mut().fire(&name);
        }
    });
    ui.on_set_number({
        let character = character.clone();
        move |name, value| {
            let _ = character.borrow_mut().set_number(&name, value);
            set_row(&name, value);
        }
    });
    // Stage coordinates to character pixels: the image is centered (plus the
    // drag offset) at IMAGE_SHARE of the stage, the canvas fitted inside it.
    let to_character = {
        let canvas = file.canvas();
        let weak = ui.as_weak();
        move |x: f32, y: f32, w: f32, h: f32| {
            let ui = weak.upgrade()?;
            let element = Vec2::new(w, h) * IMAGE_SHARE;
            let scale = (element / canvas).min_element();
            let drawn = canvas * scale;
            let origin = (Vec2::new(w, h) - element) / 2.0
                + (element - drawn) / 2.0
                + Vec2::new(ui.get_offset_x(), ui.get_offset_y());
            Some((Vec2::new(x, y) - origin) / scale)
        }
    };
    ui.on_pointer_down({
        let character = character.clone();
        let to_character = to_character.clone();
        move |x, y, w, h| {
            let Some(at) = to_character(x, y, w, h) else {
                return false;
            };
            let mut character = character.borrow_mut();
            if character.hit_test(at).is_none() {
                return false;
            }
            character.pointer_down(at);
            true
        }
    });
    ui.on_pointer_up({
        let character = character.clone();
        let to_character = to_character.clone();
        move |x, y, w, h| {
            if let Some(at) = to_character(x, y, w, h) {
                character.borrow_mut().pointer_up(at);
            }
        }
    });
    ui.on_pointer_move({
        let character = character.clone();
        move |x, y, w, h| {
            if let Some(at) = to_character(x, y, w, h) {
                character.borrow_mut().pointer_move(at);
            }
        }
    });
    ui.on_pointer_exit({
        let character = character.clone();
        move || character.borrow_mut().pointer_exit()
    });
    ui.on_dragged({
        let character = character.clone();
        move |x, y| character.borrow_mut().set_host_position(Vec2::new(x, y))
    });

    let gpu: Rc<RefCell<Option<Gpu>>> = Rc::default();
    let mut last = Instant::now();
    let weak = ui.as_weak();
    let file_for_render = file.clone();
    ui.window().set_rendering_notifier(move |state, api| {
        let slint::GraphicsAPI::WGPU30 { device, queue, .. } = api else {
            return;
        };
        let Some(ui) = weak.upgrade() else {
            return;
        };
        match state {
            slint::RenderingState::RenderingSetup => {
                let renderer =
                    Renderer::new(device, slint::wgpu_30::wgpu::TextureFormat::Rgba8Unorm);
                let file_gpu = FileGpu::new(&renderer, device, queue, &file_for_render);
                let character_gpu = CharacterGpu::new(&renderer, device, &file_gpu);
                let canvas = file_for_render.canvas() * SUPERSAMPLE;
                *gpu.borrow_mut() = Some(Gpu {
                    renderer,
                    file: file_gpu,
                    character: character_gpu,
                    bridge: ViewportBridge::new(canvas.x as u32, canvas.y as u32),
                });
            }
            slint::RenderingState::BeforeRendering => {
                let mut guard = gpu.borrow_mut();
                let Some(g) = guard.as_mut() else {
                    return;
                };
                let dt = last.elapsed().as_secs_f32();
                last = Instant::now();
                let mut character = character.borrow_mut();
                character.advance(dt);
                for event in character.drain_events() {
                    events.insert(0, format!("{} {}", event.name, event.payload).trim().into());
                    while events.row_count() > EVENT_LOG {
                        events.remove(events.row_count() - 1);
                    }
                }

                let size = (g.bridge.width(), g.bridge.height());
                let frame = g.bridge.begin_frame(device);
                let view = frame.view();
                let mut encoder = device.create_command_encoder(&Default::default());
                g.character.render(
                    &g.renderer,
                    &g.file,
                    device,
                    queue,
                    &mut encoder,
                    &view,
                    size,
                    Affine2::from_scale(Vec2::splat(SUPERSAMPLE)),
                    &character.draw_list(),
                    true,
                );
                if let Ok(Some(image)) = frame.submit(encoder, queue) {
                    ui.set_character(image);
                }
                // Inside the rendering notifier the new pixels land in this
                // frame; ask for the next one to keep the character moving.
                ui.window().request_redraw();
            }
            _ => {}
        }
    })?;

    ui.run()?;
    Ok(())
}
