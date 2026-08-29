//! A single Vulkan-backed 2D texture (`VkImage`/`VkImageView`/`VkSampler`),
//! built with raw `ash` calls for the same reason the rest of this crate
//! avoids wgpu's own high-level API: it needs to be sampled from a
//! `VkPipeline` that's recorded directly into Qt's in-flight command
//! buffer (see `mesh_render.rs`'s module doc), which wgpu has no concept
//! of. Unlike vertex/index buffers, uploading pixel data into a
//! `DEVICE_LOCAL`-tiled image needs its own one-time command buffer
//! (staging buffer -> layout transition -> copy -> layout transition),
//! since there's no "currently recording" command buffer available at
//! texture-creation time (this runs once, from `MeshRenderer::new()`,
//! before any frame has been recorded).

use anyhow::{Context, Result};
use ash::vk;
use origami_vulkan_bridge::vk_buffer::{GpuBuffer, find_memory_type_index, write_into_buffer};

pub struct Texture {
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
    sampler: vk::Sampler,
}

impl Texture {
    pub fn view(&self) -> vk::ImageView {
        self.view
    }

    pub fn sampler(&self) -> vk::Sampler {
        self.sampler
    }

    /// # Safety
    /// `ash_device` must be a valid `VkDevice`, `memory_properties` its
    /// physical device's memory properties, and `queue` a valid `VkQueue`
    /// from the family `queue_family_index` on that same device. `rgba`
    /// must contain exactly `width * height * 4` bytes (tightly packed,
    /// row-major, no padding).
    pub unsafe fn from_rgba8(
        ash_device: &ash::Device,
        memory_properties: &vk::PhysicalDeviceMemoryProperties,
        queue: vk::Queue,
        queue_family_index: u32,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<Self> {
        assert_eq!(rgba.len(), (width * height * 4) as usize);

        let staging = unsafe { create_staging_buffer(ash_device, memory_properties, rgba) }?;

        let image_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk::Format::R8G8B8A8_SRGB)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let image = unsafe { ash_device.create_image(&image_info, None) }
            .context("vkCreateImage failed")?;

        let requirements = unsafe { ash_device.get_image_memory_requirements(image) };
        let memory_type_index = find_memory_type_index(
            memory_properties,
            requirements.memory_type_bits,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        )?;
        let memory = unsafe {
            ash_device.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(requirements.size)
                    .memory_type_index(memory_type_index),
                None,
            )
        }
        .context("vkAllocateMemory failed")?;
        unsafe { ash_device.bind_image_memory(image, memory, 0) }
            .context("vkBindImageMemory failed")?;

        unsafe {
            upload_and_transition(
                ash_device,
                queue,
                queue_family_index,
                staging.buffer,
                image,
                width,
                height,
            )
        }?;
        unsafe { origami_vulkan_bridge::vk_buffer::destroy_gpu_buffer(ash_device, staging) };

        let view_info = vk::ImageViewCreateInfo::default()
            .image(image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(vk::Format::R8G8B8A8_SRGB)
            .subresource_range(color_subresource_range());
        let view = unsafe { ash_device.create_image_view(&view_info, None) }
            .context("vkCreateImageView failed")?;

        let sampler_info = vk::SamplerCreateInfo::default()
            .mag_filter(vk::Filter::LINEAR)
            .min_filter(vk::Filter::LINEAR)
            .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
            .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .anisotropy_enable(false)
            .compare_enable(false)
            .compare_op(vk::CompareOp::ALWAYS)
            .border_color(vk::BorderColor::INT_OPAQUE_BLACK)
            .unnormalized_coordinates(false);
        let sampler = unsafe { ash_device.create_sampler(&sampler_info, None) }
            .context("vkCreateSampler failed")?;

        Ok(Self {
            image,
            memory,
            view,
            sampler,
        })
    }

    /// # Safety
    /// `ash_device` must be the same `VkDevice` this texture was created
    /// with, and the texture must not still be in use by any pending GPU
    /// work.
    pub unsafe fn destroy(&self, ash_device: &ash::Device) {
        unsafe {
            ash_device.destroy_sampler(self.sampler, None);
            ash_device.destroy_image_view(self.view, None);
            ash_device.destroy_image(self.image, None);
            ash_device.free_memory(self.memory, None);
        }
    }
}

fn color_subresource_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    }
}

unsafe fn create_staging_buffer(
    ash_device: &ash::Device,
    memory_properties: &vk::PhysicalDeviceMemoryProperties,
    data: &[u8],
) -> Result<GpuBuffer> {
    let buffer_info = vk::BufferCreateInfo::default()
        .size(data.len() as vk::DeviceSize)
        .usage(vk::BufferUsageFlags::TRANSFER_SRC)
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let buffer =
        unsafe { ash_device.create_buffer(&buffer_info, None) }.context("vkCreateBuffer failed")?;

    let requirements = unsafe { ash_device.get_buffer_memory_requirements(buffer) };
    let memory_type_index = find_memory_type_index(
        memory_properties,
        requirements.memory_type_bits,
        vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
    )?;
    let memory = unsafe {
        ash_device.allocate_memory(
            &vk::MemoryAllocateInfo::default()
                .allocation_size(requirements.size)
                .memory_type_index(memory_type_index),
            None,
        )
    }
    .context("vkAllocateMemory failed")?;
    unsafe { ash_device.bind_buffer_memory(buffer, memory, 0) }
        .context("vkBindBufferMemory failed")?;

    let staging = GpuBuffer { buffer, memory };
    unsafe { write_into_buffer(ash_device, &staging, data) };
    Ok(staging)
}

/// Records and submits a one-time command buffer that transitions `image`
/// `UNDEFINED -> TRANSFER_DST_OPTIMAL`, copies `staging_buffer` into it,
/// then transitions it to `SHADER_READ_ONLY_OPTIMAL`. Blocks (via
/// `vkQueueWaitIdle`) until done -- this only runs once at startup, so
/// simplicity wins over not stalling the queue.
unsafe fn upload_and_transition(
    ash_device: &ash::Device,
    queue: vk::Queue,
    queue_family_index: u32,
    staging_buffer: vk::Buffer,
    image: vk::Image,
    width: u32,
    height: u32,
) -> Result<()> {
    let pool_info = vk::CommandPoolCreateInfo::default()
        .queue_family_index(queue_family_index)
        .flags(vk::CommandPoolCreateFlags::TRANSIENT);
    let pool = unsafe { ash_device.create_command_pool(&pool_info, None) }
        .context("vkCreateCommandPool failed")?;

    let alloc_info = vk::CommandBufferAllocateInfo::default()
        .command_pool(pool)
        .level(vk::CommandBufferLevel::PRIMARY)
        .command_buffer_count(1);
    let cmd = unsafe { ash_device.allocate_command_buffers(&alloc_info) }
        .context("vkAllocateCommandBuffers failed")?[0];

    unsafe {
        ash_device.begin_command_buffer(
            cmd,
            &vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
        )
    }
    .context("vkBeginCommandBuffer failed")?;

    let subresource_range = color_subresource_range();
    let to_transfer_dst = vk::ImageMemoryBarrier::default()
        .old_layout(vk::ImageLayout::UNDEFINED)
        .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(subresource_range)
        .src_access_mask(vk::AccessFlags::empty())
        .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE);
    unsafe {
        ash_device.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::TOP_OF_PIPE,
            vk::PipelineStageFlags::TRANSFER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[to_transfer_dst],
        );
    }

    let region = vk::BufferImageCopy::default()
        .buffer_offset(0)
        .buffer_row_length(0)
        .buffer_image_height(0)
        .image_subresource(vk::ImageSubresourceLayers {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            mip_level: 0,
            base_array_layer: 0,
            layer_count: 1,
        })
        .image_offset(vk::Offset3D { x: 0, y: 0, z: 0 })
        .image_extent(vk::Extent3D {
            width,
            height,
            depth: 1,
        });
    unsafe {
        ash_device.cmd_copy_buffer_to_image(
            cmd,
            staging_buffer,
            image,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &[region],
        );
    }

    let to_shader_read = vk::ImageMemoryBarrier::default()
        .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
        .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(subresource_range)
        .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
        .dst_access_mask(vk::AccessFlags::SHADER_READ);
    unsafe {
        ash_device.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[to_shader_read],
        );
    }

    unsafe { ash_device.end_command_buffer(cmd) }.context("vkEndCommandBuffer failed")?;

    let submit_info = vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&cmd));
    unsafe { ash_device.queue_submit(queue, &[submit_info], vk::Fence::null()) }
        .context("vkQueueSubmit failed")?;
    unsafe { ash_device.queue_wait_idle(queue) }.context("vkQueueWaitIdle failed")?;

    unsafe {
        ash_device.free_command_buffers(pool, &[cmd]);
        ash_device.destroy_command_pool(pool, None);
    }

    Ok(())
}
