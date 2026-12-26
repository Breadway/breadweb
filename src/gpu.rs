//! Turns the frames CEF shares into pictures that Slint can show, on the GPU.

use cef::{AcceleratedPaintInfo, osr_texture_import::SharedTextureHandle};
use slint::wgpu_30::wgpu;

pub struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    blitter: wgpu::util::TextureBlitter,
}

impl Gpu {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let blitter = wgpu::util::TextureBlitter::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        Self {
            device,
            queue,
            blitter,
        }
    }

    /// # Safety
    ///
    /// Call this inside `on_accelerated_paint`, with the frame it was given.
    pub unsafe fn picture(&self, info: &AcceleratedPaintInfo) -> anyhow::Result<slint::Image> {
        let frame =
            unsafe { SharedTextureHandle::new(info).import_texture(&self.device, &self.queue) }?;
        // CEF draws BGRA, and Slint only takes RGBA that can be drawn to.
        let picture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("page"),
            size: frame.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.blitter.copy(
            &self.device,
            &mut encoder,
            &frame.create_view(&Default::default()),
            &picture.create_view(&Default::default()),
        );
        self.queue.submit([encoder.finish()]);
        Ok(slint::Image::try_from(picture)?)
    }
}
