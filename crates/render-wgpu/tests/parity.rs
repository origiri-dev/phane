//! The GPU and CPU renderers draw the same picture: the sample robot, and the
//! test face looking hard right (its pupils clipped by the eye whites).
//! Skipped when no GPU adapter is available.

use std::path::Path;
use std::sync::Arc;

use glam::{Affine2, Vec2};
use orie_render_wgpu::{CharacterGpu, FileGpu, Renderer};
use orie_runtime::{Character, File, orie_format};

fn load(name: &str) -> Arc<File> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/characters")
        .join(name);
    let document = orie_format::dir::load(&root).unwrap();
    File::load(&orie_format::orie_file::write(&document).unwrap()).unwrap()
}

fn gpu_render(device: &wgpu::Device, queue: &wgpu::Queue, character: &Character) -> Vec<u8> {
    let file = character.file();
    let (w, h) = (file.canvas().x as u32, file.canvas().y as u32);
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let renderer = Renderer::new(device, format);
    let file_gpu = FileGpu::new(&renderer, device, queue, file);
    let mut character_gpu = CharacterGpu::new(&renderer, device, &file_gpu);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(row * h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    character_gpu.render(
        &renderer,
        &file_gpu,
        device,
        queue,
        &mut encoder,
        &view,
        (w, h),
        Affine2::IDENTITY,
        &character.draw_list(),
        true,
    );
    encoder.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let mapped = readback.slice(..).get_mapped_range().unwrap();
    mapped
        .chunks(row as usize)
        .flat_map(|r| &r[..(w * 4) as usize])
        .copied()
        .collect()
}

fn cpu_render(character: &Character) -> Vec<u8> {
    let file = character.file();
    let (w, h) = (file.canvas().x as u32, file.canvas().y as u32);
    let mut cpu = vec![0u8; (w * h * 4) as usize];
    orie_render_cpu::render(
        &character.draw_list(),
        Affine2::IDENTITY,
        &mut orie_render_cpu::Target {
            pixels: &mut cpu,
            width: w,
            height: h,
        },
    );
    cpu
}

fn assert_same(name: &str, gpu: &[u8], cpu: &[u8]) {
    let differing = gpu
        .as_chunks::<4>()
        .0
        .iter()
        .zip(cpu.as_chunks::<4>().0)
        .filter(|(g, c)| g.iter().zip(c.iter()).any(|(a, b)| a.abs_diff(*b) > 8))
        .count();
    let covered = cpu.as_chunks::<4>().0.iter().filter(|px| px[3] > 0).count();
    assert!(covered > 5000, "{name}: drawn");
    assert!(
        differing * 100 < covered,
        "{name}: {differing} of {covered} covered pixels differ"
    );
    eprintln!("{name}: {differing} of {covered} covered pixels differ by more than 8/255");
}

#[test]
fn gpu_matches_cpu() {
    let instance = wgpu::Instance::default();
    let Ok(adapter) =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
    else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();

    let mut robot = load("robot").instantiate();
    robot.advance(0.0);
    assert_same(
        "robot",
        &gpu_render(&device, &queue, &robot),
        &cpu_render(&robot),
    );

    let mut face = load("face").instantiate();
    face.advance(0.0);
    face.pointer_move(Vec2::new(510.0, 170.0));
    for _ in 0..60 {
        face.advance(1.0 / 60.0);
    }
    assert_same(
        "face, clipped pupils",
        &gpu_render(&device, &queue, &face),
        &cpu_render(&face),
    );
}
