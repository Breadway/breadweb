//! Turns the frames CEF shares into pictures that Slint can show, on the GPU.
//!
//! CEF draws into a few buffers in turn. Each is imported once and then kept,
//! and a frame is copied out of it in one go, into a picture that is used again.

use std::{
    cell::{Cell, RefCell},
    os::fd::{AsRawFd, BorrowedFd, IntoRawFd, OwnedFd},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use ash::vk;
use cef::{AcceleratedPaintInfo, sys::cef_color_type_t};
use slint::wgpu_30::wgpu;
use wgpu::hal::api::Vulkan;

/// More than CEF has in use at a time.
const MOST_BUFFERS: usize = 12;

/// How wgpu is told that a texture is in Vulkan's GENERAL layout.
const SHARED: wgpu::TextureUses = wgpu::TextureUses::COPY_SRC.union(wgpu::TextureUses::RESOURCE);

thread_local! {
    static SPENT: Cell<(Duration, Duration)> = const { Cell::new((Duration::ZERO, Duration::ZERO)) };
}

/// Time spent on frames since the last call, and how much of it was waiting.
pub fn spent() -> (Duration, Duration) {
    SPENT.take()
}

pub struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    blitter: wgpu::util::TextureBlitter,
    /// Who owns the buffers while CEF draws in them.
    outside: u32,
}

/// Tells buffers apart. The number of a file is not used again while it is open.
#[derive(Clone, Copy, PartialEq)]
struct Key {
    file: (u64, u64),
    size: (u32, u32),
    format: vk::Format,
    modifier: u64,
    offset: u64,
    stride: u32,
}

struct Buffer {
    key: Key,
    _open: OwnedFd,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    raw: vk::Image,
}

struct Picture {
    view: wgpu::TextureView,
    image: slint::Image,
}

/// What one page keeps between its frames.
#[derive(Default)]
pub struct Frames {
    /// The one used last is at the end.
    buffers: RefCell<Vec<Buffer>>,
    /// Slint shows one while the next frame goes into the other.
    pictures: RefCell<Vec<Picture>>,
}

impl Frames {
    pub fn clear(&self) {
        self.buffers.borrow_mut().clear();
        self.pictures.borrow_mut().clear();
    }
}

/// Destroys what was made if a later step fails.
struct Unfinished<'a> {
    device: &'a ash::Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
}

impl Drop for Unfinished<'_> {
    fn drop(&mut self) {
        // SAFETY: nothing else has been given these, and null is allowed.
        unsafe {
            self.device.destroy_image(self.image, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

impl Gpu {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let blitter = wgpu::util::TextureBlitter::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        // SAFETY: the device is only looked at.
        let foreign = unsafe { device.as_hal::<Vulkan>() }.is_some_and(|d| {
            d.enabled_device_extensions()
                .contains(&ash::ext::queue_family_foreign::NAME)
        });
        Self {
            device,
            queue,
            blitter,
            outside: if foreign {
                vk::QUEUE_FAMILY_FOREIGN_EXT
            } else {
                vk::QUEUE_FAMILY_EXTERNAL
            },
        }
    }

    /// # Safety
    ///
    /// Call this inside `on_accelerated_paint`, with the frame it was given.
    pub unsafe fn picture(
        &self,
        frames: &Frames,
        info: &AcceleratedPaintInfo,
    ) -> Result<slint::Image> {
        let started = Instant::now();
        let mut buffers = frames.buffers.borrow_mut();
        let key = key(info)?;
        match buffers.iter().position(|b| b.key == key) {
            Some(at) => {
                let buffer = buffers.remove(at);
                buffers.push(buffer);
            }
            None => {
                // After a new size, the old buffers do not come back.
                buffers.retain(|b| b.key.size == key.size);
                if buffers.len() >= MOST_BUFFERS {
                    buffers.remove(0);
                }
                // SAFETY: the caller promises that the frame is valid.
                buffers.push(unsafe { self.import(info, key) }?);
            }
        }
        let buffer = buffers.last().context("no buffer")?;

        let mut pictures = frames.pictures.borrow_mut();
        let size = buffer.texture.size();
        if pictures.first().is_some_and(|p| {
            let has = p.image.size();
            (has.width, has.height) != (size.width, size.height)
        }) {
            pictures.clear();
        }
        let picture = if pictures.len() < 2 {
            self.blank(size)?
        } else {
            pictures.remove(0)
        };

        let take = self.hand_over(buffer.raw, true)?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        // CEF draws BGRA, and Slint only takes RGBA.
        self.blitter
            .copy(&self.device, &mut encoder, &buffer.view, &picture.view);
        encoder.transition_resources(
            std::iter::empty(),
            std::iter::once(wgpu::TextureTransition {
                texture: &buffer.texture,
                selector: None,
                state: SHARED,
            }),
        );
        let give = self.hand_over(buffer.raw, false)?;
        let work = self.queue.submit([take, encoder.finish(), give]);

        // CEF may draw in the buffer again as soon as this returns.
        let waiting = Instant::now();
        while let Err(error) = self.device.poll(wgpu::PollType::Wait {
            submission_index: Some(work.clone()),
            timeout: None,
        }) {
            ensure!(matches!(error, wgpu::PollError::Timeout), "{error}");
        }
        let (all, waited) = SPENT.get();
        SPENT.set((all + started.elapsed(), waited + waiting.elapsed()));

        let image = picture.image.clone();
        pictures.push(picture);
        Ok(image)
    }

    fn blank(&self, size: wgpu::Extent3d) -> Result<Picture> {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("page"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        Ok(Picture {
            view: texture.create_view(&Default::default()),
            image: slint::Image::try_from(texture)?,
        })
    }

    /// Take the buffer from CEF, or give it back.
    fn hand_over(&self, image: vk::Image, take: bool) -> Result<wgpu::CommandBuffer> {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        // SAFETY: the image is alive, and stays in the GENERAL layout that wgpu
        // was told of.
        unsafe {
            let device = self.device.as_hal::<Vulkan>().context("not Vulkan")?;
            let ours = device.queue_family_index();
            let (from, to) = if take {
                (self.outside, ours)
            } else {
                (ours, self.outside)
            };
            let read = |yes: bool| {
                if yes {
                    vk::AccessFlags::MEMORY_READ
                } else {
                    vk::AccessFlags::empty()
                }
            };
            let barrier = vk::ImageMemoryBarrier::default()
                .image(image)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    level_count: 1,
                    layer_count: 1,
                    ..Default::default()
                })
                .src_queue_family_index(from)
                .dst_queue_family_index(to)
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::GENERAL)
                .src_access_mask(read(!take))
                .dst_access_mask(read(take));
            let all = vk::PipelineStageFlags::ALL_COMMANDS;
            let (before, after) = if take {
                (vk::PipelineStageFlags::TOP_OF_PIPE, all)
            } else {
                (all, vk::PipelineStageFlags::BOTTOM_OF_PIPE)
            };
            let raw = device.raw_device().clone();
            encoder.as_hal_mut::<Vulkan, _, _>(|encoder| {
                let encoder = encoder.context("not Vulkan")?;
                raw.cmd_pipeline_barrier(
                    encoder.raw_handle(),
                    before,
                    after,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[barrier],
                );
                anyhow::Ok(())
            })?;
        }
        Ok(encoder.finish())
    }

    /// # Safety
    ///
    /// The frame must be valid.
    unsafe fn import(&self, info: &AcceleratedPaintInfo, key: Key) -> Result<Buffer> {
        let most = self.device.limits().max_texture_dimension_2d;
        ensure!(key.size.0 <= most && key.size.1 <= most, "it is too big");
        let planes: Vec<_> = info.planes[..info.plane_count as usize]
            .iter()
            .map(|p| vk::SubresourceLayout {
                offset: p.offset,
                row_pitch: p.stride.into(),
                ..Default::default()
            })
            .collect();
        let format = if key.format == vk::Format::B8G8R8A8_UNORM {
            wgpu::TextureFormat::Bgra8Unorm
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        let size = wgpu::Extent3d {
            width: key.size.0,
            height: key.size.1,
            depth_or_array_layers: 1,
        };
        let dma_buf = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
        // SAFETY: the file is open during the callback, and the image is made
        // the way CEF says the buffer is.
        unsafe {
            let open = BorrowedFd::borrow_raw(info.planes[0].fd).try_clone_to_owned()?;
            let hal = self.device.as_hal::<Vulkan>().context("not Vulkan")?;
            let device = hal.raw_device();
            let instance = hal.shared_instance().raw_instance();

            let mut modifier = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
                .drm_format_modifier(key.modifier)
                .plane_layouts(&planes);
            let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(dma_buf);
            let image = vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(key.format)
                .extent(vk::Extent3D {
                    width: size.width,
                    height: size.height,
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                .usage(vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::SAMPLED)
                .push_next(&mut modifier)
                .push_next(&mut external);
            let mut made = Unfinished {
                device,
                image: device.create_image(&image, None)?,
                memory: vk::DeviceMemory::null(),
            };

            let needs = device.get_image_memory_requirements(made.image);
            let mut allowed = vk::MemoryFdPropertiesKHR::default();
            ash::khr::external_memory_fd::Device::new(instance, device).get_memory_fd_properties(
                dma_buf,
                open.as_raw_fd(),
                &mut allowed,
            )?;
            let kinds = needs.memory_type_bits & allowed.memory_type_bits;
            ensure!(kinds != 0, "no kind of memory fits");
            let given = open.try_clone()?;
            let mut import = vk::ImportMemoryFdInfoKHR::default()
                .handle_type(dma_buf)
                .fd(given.as_raw_fd());
            let mut only = vk::MemoryDedicatedAllocateInfo::default().image(made.image);
            let memory = vk::MemoryAllocateInfo::default()
                .allocation_size(needs.size)
                .memory_type_index(kinds.trailing_zeros())
                .push_next(&mut import)
                .push_next(&mut only);
            made.memory = device.allocate_memory(&memory, None)?;
            // Vulkan closes it from now on.
            let _ = given.into_raw_fd();
            device.bind_image_memory(made.image, made.memory, 0)?;

            let raw = made.image;
            let owned = hal.texture_from_raw(
                raw,
                &wgpu::hal::TextureDescriptor {
                    label: Some("CEF buffer"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: SHARED,
                    memory_flags: wgpu::hal::MemoryFlags::empty(),
                    view_formats: vec![],
                },
                None,
                wgpu::hal::vulkan::TextureMemory::Dedicated(made.memory),
            );
            std::mem::forget(made);
            drop(hal);
            let texture = self.device.create_texture_from_hal::<Vulkan>(
                owned,
                &wgpu::TextureDescriptor {
                    label: Some("CEF buffer"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                SHARED,
            );
            Ok(Buffer {
                key,
                _open: open,
                view: texture.create_view(&Default::default()),
                texture,
                raw,
            })
        }
    }
}

fn key(info: &AcceleratedPaintInfo) -> Result<Key> {
    let planes = info.planes.get(..info.plane_count as usize);
    let planes = planes.context("too many planes")?;
    let first = planes.first().context("no planes")?;
    let file = |fd| -> Result<(u64, u64)> {
        // SAFETY: CEF keeps its files open during the callback.
        let open = std::fs::File::from(unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()?);
        let about = open.metadata()?;
        use std::os::unix::fs::MetadataExt;
        Ok((about.dev(), about.ino()))
    };
    ensure!(planes.iter().all(|p| p.fd >= 0), "a plane has no file");
    let id = file(first.fd)?;
    for plane in &planes[1..] {
        ensure!(file(plane.fd)? == id, "its planes are in different buffers");
    }
    let size = &info.extra.coded_size;
    ensure!(size.width > 0 && size.height > 0, "it is empty");
    Ok(Key {
        file: id,
        size: (size.width as u32, size.height as u32),
        format: match *info.format.as_ref() {
            cef_color_type_t::CEF_COLOR_TYPE_BGRA_8888 => vk::Format::B8G8R8A8_UNORM,
            cef_color_type_t::CEF_COLOR_TYPE_RGBA_8888 => vk::Format::R8G8B8A8_UNORM,
            other => anyhow::bail!("unknown format {other:?}"),
        },
        modifier: info.modifier,
        offset: first.offset,
        stride: first.stride,
    })
}
