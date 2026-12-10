//! A wgpu device FFmpeg's Vulkan decoders can share, so that their frames
//! reach the compositor without a round trip through system memory (#124).
//! The decoded image is copied on the GPU into two plane textures the
//! compositor samples like uploaded ones.

use ash::vk;
use ash::vk::Handle;
use std::ffi::{CStr, c_void};
use std::sync::{Arc, Mutex};
use wgpu::hal::api::Vulkan;

const VIDEO_EXTENSIONS: [&CStr; 8] = [
    ash::khr::video_queue::NAME,
    ash::khr::video_decode_queue::NAME,
    ash::khr::video_decode_h264::NAME,
    ash::khr::video_decode_h265::NAME,
    ash::khr::video_encode_queue::NAME,
    ash::khr::video_encode_h264::NAME,
    ash::khr::video_maintenance1::NAME,
    ash::khr::synchronization2::NAME,
];

static PRIORITY: [f32; 1] = [1.0];

/// The device, and what FFmpeg needs to use it too.
pub struct VideoDevice {
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub handles: VulkanHandles,
}

/// Raw Vulkan values of `VideoDevice`, for `vv_media::wrap_vulkan_device`.
pub struct VulkanHandles {
    pub get_instance_proc_addr: *const c_void,
    pub instance: u64,
    pub physical_device: u64,
    pub device: u64,
    pub instance_extensions: Vec<&'static CStr>,
    pub device_extensions: Vec<&'static CStr>,
    pub features: Box<FeatureChain>,
    /// wgpu's, with its single queue: FFmpeg's graphics, compute and
    /// transfer work goes there too, under `lock_queue`.
    pub graphics_family: u32,
    pub decode_family: u32,
    pub encode_family: Option<u32>,
    /// `VkVideoCodecOperationFlagsKHR` of the decode and encode families.
    pub decode_video_caps: u32,
    pub encode_video_caps: u32,
}

// SAFETY: plain handles and a function pointer, valid on any thread.
unsafe impl Send for VulkanHandles {}

/// The `VkPhysicalDeviceFeatures2` chain FFmpeg reads the enabled features
/// from. Boxed: the chain points into itself.
pub struct FeatureChain {
    features: vk::PhysicalDeviceFeatures2<'static>,
    v11: vk::PhysicalDeviceVulkan11Features<'static>,
    v12: vk::PhysicalDeviceVulkan12Features<'static>,
    v13: vk::PhysicalDeviceVulkan13Features<'static>,
}

// SAFETY: its pointers only point into the box itself.
unsafe impl Send for FeatureChain {}

impl FeatureChain {
    fn new() -> Box<Self> {
        let mut chain = Box::new(Self {
            features: vk::PhysicalDeviceFeatures2::default(),
            v11: vk::PhysicalDeviceVulkan11Features::default(),
            v12: vk::PhysicalDeviceVulkan12Features::default().timeline_semaphore(true),
            v13: vk::PhysicalDeviceVulkan13Features::default().synchronization2(true),
        });
        chain.v12.p_next = &mut chain.v13 as *mut _ as *mut c_void;
        chain.v11.p_next = &mut chain.v12 as *mut _ as *mut c_void;
        chain.features.p_next = &mut chain.v11 as *mut _ as *mut c_void;
        chain
    }

    /// The `VkPhysicalDeviceFeatures2` at the head of the chain.
    pub fn as_ptr(&self) -> *const c_void {
        &self.features as *const _ as *const c_void
    }
}

/// Taken around every submit to a queue of a `VideoDevice`: wgpu's by
/// this crate's submits, all of them by FFmpeg's (its `lock_queue`).
/// Released by a separate call, as FFmpeg's callbacks do.
pub struct QueueLock {
    locked: Mutex<bool>,
    released: std::sync::Condvar,
}

impl QueueLock {
    const fn new() -> Self {
        Self {
            locked: Mutex::new(false),
            released: std::sync::Condvar::new(),
        }
    }

    pub fn lock(&self) {
        let mut locked = self.locked.lock().unwrap();
        while *locked {
            locked = self.released.wait(locked).unwrap();
        }
        *locked = true;
    }

    pub fn unlock(&self) {
        *self.locked.lock().unwrap() = false;
        self.released.notify_one();
    }
}

/// One for every device: the preview's submits may wait for the export's,
/// never for long.
pub(crate) static WGPU_QUEUE: QueueLock = QueueLock::new();

/// The lock of each queue of a `VideoDevice`: wgpu's is `WGPU_QUEUE`.
pub struct QueueLocks {
    wgpu_family: u32,
    others: Mutex<std::collections::HashMap<(u32, u32), Arc<QueueLock>>>,
}

impl QueueLocks {
    fn get(&self, family: u32, index: u32) -> Arc<QueueLock> {
        let mut others = self.others.lock().unwrap();
        others
            .entry((family, index))
            .or_insert_with(|| Arc::new(QueueLock::new()))
            .clone()
    }

    pub fn lock(&self, family: u32, index: u32) {
        if (family, index) == (self.wgpu_family, 0) {
            WGPU_QUEUE.lock();
        } else {
            self.get(family, index).lock();
        }
    }

    pub fn unlock(&self, family: u32, index: u32) {
        if (family, index) == (self.wgpu_family, 0) {
            WGPU_QUEUE.unlock();
        } else {
            self.get(family, index).unlock();
        }
    }
}

/// Opens the adapter whose name contains `adapter_name` (else the default
/// one) with Vulkan video decode. `None`, saying why on stderr, where it
/// has none.
pub fn open(adapter_name: Option<&str>) -> Option<VideoDevice> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = match adapter_name {
        Some(name) => pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
            .into_iter()
            .find(|a| a.get_info().name.contains(name))?,
        None => pollster::block_on(instance.request_adapter(&Default::default())).ok()?,
    };
    let unavailable = |why: &str| {
        eprintln!(
            "zero-copy decode unavailable on {}: {why}",
            adapter.get_info().name
        );
        None
    };

    // SAFETY: the guard is dropped before the adapter is used again.
    let hal_adapter = unsafe { adapter.as_hal::<Vulkan>() }?;
    let shared_instance = hal_adapter.shared_instance();
    let raw_instance = shared_instance.raw_instance();
    let physical = hal_adapter.raw_physical_device();
    // SAFETY: a physical device of this instance.
    let families = unsafe { raw_instance.get_physical_device_queue_family_properties(physical) };
    let supported: Vec<String> =
        unsafe { raw_instance.enumerate_device_extension_properties(physical) }
            .unwrap_or_default()
            .iter()
            .filter_map(|e| e.extension_name_as_c_str().ok())
            .map(|name| name.to_string_lossy().into_owned())
            .collect();
    let supports = |name: &CStr| supported.iter().any(|s| s.as_bytes() == name.to_bytes());

    let family_with = |flags: vk::QueueFlags| {
        (0..families.len() as u32).find(|&i| families[i as usize].queue_flags.contains(flags))
    };
    let Some(decode_family) = family_with(vk::QueueFlags::VIDEO_DECODE_KHR) else {
        return unavailable("no video decode queue");
    };
    if !supports(ash::khr::video_decode_queue::NAME) {
        return unavailable("no VK_KHR_video_decode_queue");
    }
    let encode_family = family_with(vk::QueueFlags::VIDEO_ENCODE_KHR);
    let video_caps = video_caps(raw_instance, physical, families.len());
    let caps_of = |family: Option<u32>| family.map_or(0, |f| video_caps[f as usize]);
    let decode_video_caps = caps_of(Some(decode_family));
    let encode_video_caps = caps_of(encode_family);
    // wgpu always creates its queue on family 0.
    let graphics_family = 0;

    let extra: Vec<&'static CStr> = VIDEO_EXTENSIONS
        .into_iter()
        .filter(|e| supports(e))
        .collect();
    let extra_families: Vec<u32> = [Some(decode_family), encode_family]
        .into_iter()
        .flatten()
        .collect();

    let mut sync2 = vk::PhysicalDeviceSynchronization2Features::default().synchronization2(true);
    let mut enabled: Vec<&'static CStr> = Vec::new();
    let callback: Box<wgpu::hal::vulkan::CreateDeviceCallback> = Box::new(|args| {
        for ext in &extra {
            if !args.extensions.contains(ext) {
                args.extensions.push(ext);
            }
        }
        for &family in &extra_families {
            if args
                .queue_create_infos
                .iter()
                .all(|q| q.queue_family_index != family)
            {
                args.queue_create_infos.push(
                    vk::DeviceQueueCreateInfo::default()
                        .queue_family_index(family)
                        .queue_priorities(&PRIORITY),
                );
            }
        }
        sync2.p_next = args.create_info.p_next as *mut c_void;
        args.create_info.p_next = &sync2 as *const _ as *const c_void;
        enabled = args.extensions.clone();
    });
    let limits = crate::device_limits(&adapter);
    // SAFETY: the callback only adds extensions, queues and features the
    // adapter reported.
    let open = unsafe {
        hal_adapter.open_with_callback(
            wgpu::Features::empty(),
            &limits,
            &wgpu::MemoryHints::Performance,
            Some(callback),
        )
    };
    let get_instance_proc_addr =
        shared_instance.entry().static_fn().get_instance_proc_addr as *const c_void;
    let instance_handle = raw_instance.handle().as_raw();
    let instance_extensions = shared_instance.extensions().to_vec();
    drop(hal_adapter);
    let Ok(open) = open else {
        return unavailable("device creation failed");
    };
    // SAFETY: `open` comes from this adapter, with no features.
    let (device, queue) = unsafe {
        adapter.create_device_from_hal::<Vulkan>(
            open,
            &wgpu::DeviceDescriptor {
                label: Some("vv-render video device"),
                required_limits: limits,
                ..Default::default()
            },
        )
    }
    .ok()?;
    // SAFETY: only reading handles.
    let device_handle = unsafe { device.as_hal::<Vulkan>() }?
        .raw_device()
        .handle()
        .as_raw();
    Some(VideoDevice {
        adapter,
        device,
        queue,
        handles: VulkanHandles {
            get_instance_proc_addr,
            instance: instance_handle,
            physical_device: physical.as_raw(),
            device: device_handle,
            instance_extensions,
            device_extensions: enabled,
            features: FeatureChain::new(),
            graphics_family,
            decode_family,
            encode_family,
            decode_video_caps,
            encode_video_caps,
        },
    })
}

/// The video codec operations of each queue family.
fn video_caps(instance: &ash::Instance, physical: vk::PhysicalDevice, count: usize) -> Vec<u32> {
    let mut video = vec![vk::QueueFamilyVideoPropertiesKHR::default(); count];
    let mut props: Vec<vk::QueueFamilyProperties2> = video
        .iter_mut()
        .map(|v| vk::QueueFamilyProperties2::default().push_next(v))
        .collect();
    // SAFETY: a physical device of this instance, `props` sized to its families.
    unsafe { instance.get_physical_device_queue_family_properties2(physical, &mut props) };
    drop(props);
    video
        .iter()
        .map(|v| v.video_codec_operations.as_raw())
        .collect()
}

/// The 8-bit NV12 planes of a decoded frame, on the GPU: Y in `R8Unorm`,
/// interleaved chroma in `Rg8Unorm`. The textures go back to their
/// importer's pool on drop.
pub struct GpuYuvFrame {
    planes: Option<(wgpu::Texture, wgpu::Texture)>,
    pool: Arc<Mutex<Vec<(wgpu::Texture, wgpu::Texture)>>>,
    pub matrix: vv_core::ColorMatrix,
    pub full_range: bool,
}

impl GpuYuvFrame {
    pub fn y(&self) -> &wgpu::Texture {
        &self.planes.as_ref().unwrap().0
    }

    pub fn uv(&self) -> &wgpu::Texture {
        &self.planes.as_ref().unwrap().1
    }

    pub fn width(&self) -> u32 {
        self.y().width()
    }

    pub fn height(&self) -> u32 {
        self.y().height()
    }
}

impl Drop for GpuYuvFrame {
    fn drop(&mut self) {
        if let Some(planes) = self.planes.take() {
            self.pool.lock().unwrap().push(planes);
        }
    }
}

/// A Vulkan image owned by someone else (FFmpeg), with the state they keep
/// of it: `import` reads and updates it.
pub struct ExternalImage<'a> {
    pub image: u64,
    /// `VkImageLayout`.
    pub layout: &'a mut i32,
    /// Records the `VkAccessFlags` the image is left with.
    pub set_access: Box<dyn FnMut(u64) + 'a>,
    pub queue_family: &'a mut u32,
    /// Timeline semaphore: wait for `semaphore_value`, then signal it + 1.
    pub semaphore: u64,
    pub semaphore_value: &'a mut u64,
}

/// Copies decoded images into `GpuYuvFrame`s on the device of a
/// `VideoDevice`.
pub struct FrameImporter {
    pub queue_locks: Arc<QueueLocks>,
    /// When set, held around the decoder calls (FFmpeg's decode submits)
    /// and around each composition, which then never overlap.
    pub decode_exclusion: Option<Arc<Mutex<()>>>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    raw: ash::Device,
    family: u32,
    pool: Arc<Mutex<Vec<(wgpu::Texture, wgpu::Texture)>>>,
}

impl FrameImporter {
    pub fn new(video: &VideoDevice) -> Self {
        // SAFETY: only reading handles.
        let hal_device = unsafe { video.device.as_hal::<Vulkan>() }.unwrap();
        let family = hal_device.queue_family_index();
        Self {
            queue_locks: Arc::new(QueueLocks {
                wgpu_family: family,
                others: Default::default(),
            }),
            decode_exclusion: None,
            device: video.device.clone(),
            queue: video.queue.clone(),
            raw: hal_device.raw_device().clone(),
            family,
            pool: Default::default(),
        }
    }

    /// For the other direction, on the same device.
    pub fn nv12_writer(&self) -> Nv12Writer {
        Nv12Writer {
            device: self.device.clone(),
            queue: self.queue.clone(),
            raw: self.raw.clone(),
            family: self.family,
        }
    }

    fn planes(&self, width: u32, height: u32) -> (wgpu::Texture, wgpu::Texture) {
        let mut pool = self.pool.lock().unwrap();
        if let Some(i) = pool
            .iter()
            .position(|(y, _)| y.width() == width && y.height() == height)
        {
            return pool.swap_remove(i);
        }
        drop(pool);
        let plane = |width, height, format| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("vv-render imported plane"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let planes = (
            plane(width, height, wgpu::TextureFormat::R8Unorm),
            plane(
                width.div_ceil(2),
                height.div_ceil(2),
                wgpu::TextureFormat::Rg8Unorm,
            ),
        );
        // Written once by wgpu: else it sees them uninitialized and clears
        // them on first use, over the copy it does not know about.
        for (texture, bytes_per_texel) in [(&planes.0, 1), (&planes.1, 2)] {
            let size = texture.size();
            self.queue.write_texture(
                texture.as_image_copy(),
                &vec![0; (size.width * size.height * bytes_per_texel) as usize],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size.width * bytes_per_texel),
                    rows_per_image: Some(size.height),
                },
                size,
            );
        }
        planes
    }

    /// `image`: an 8-bit NV12 image of one memory plane, at least
    /// `width` x `height`. Returns at once: the copy runs on the queue,
    /// before whatever is submitted after it.
    ///
    /// # Safety
    /// `image` must be such an image of this device, its state as given, and
    /// stay alive until the copy is done (its semaphore says when).
    pub unsafe fn import(
        &self,
        mut image: ExternalImage,
        width: u32,
        height: u32,
        matrix: vv_core::ColorMatrix,
        full_range: bool,
    ) -> GpuYuvFrame {
        let (y, uv) = self.planes(width, height);
        let mut transition = self.device.create_command_encoder(&Default::default());
        transition.transition_resources(
            std::iter::empty(),
            [&y, &uv]
                .into_iter()
                .map(|texture| wgpu::TextureTransition {
                    texture,
                    selector: None,
                    state: wgpu::TextureUses::COPY_DST,
                }),
        );

        let src = vk::Image::from_raw(image.image);
        let owner = *image.queue_family;
        let (src_family, dst_family) = if owner == vk::QUEUE_FAMILY_IGNORED {
            (vk::QUEUE_FAMILY_IGNORED, vk::QUEUE_FAMILY_IGNORED)
        } else {
            (owner, self.family)
        };
        let src_layout = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        let barrier = vk::ImageMemoryBarrier::default()
            .image(src)
            .old_layout(vk::ImageLayout::from_raw(*image.layout))
            .new_layout(src_layout)
            .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
            .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
            .src_queue_family_index(src_family)
            .dst_queue_family_index(dst_family)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1),
            );
        // Raw commands may not share an encoder with wgpu's.
        let mut copy = self.device.create_command_encoder(&Default::default());
        // SAFETY: wgpu tracks `y` and `uv` as COPY_DST, the layout the copy
        // writes them in; the source image is the caller's.
        unsafe {
            let dst_y = y.as_hal::<Vulkan>().unwrap().raw_handle();
            let dst_uv = uv.as_hal::<Vulkan>().unwrap().raw_handle();
            copy.as_hal_mut::<Vulkan, _, _>(|encoder| {
                let cb = encoder.unwrap().raw_handle();
                self.raw.cmd_pipeline_barrier(
                    cb,
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[barrier],
                );
                let dst_layout = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
                let (cw, ch) = (width.div_ceil(2), height.div_ceil(2));
                for (plane, dst, w, h) in [
                    (vk::ImageAspectFlags::PLANE_0, dst_y, width, height),
                    (vk::ImageAspectFlags::PLANE_1, dst_uv, cw, ch),
                ] {
                    let region = vk::ImageCopy::default()
                        .src_subresource(
                            vk::ImageSubresourceLayers::default()
                                .aspect_mask(plane)
                                .layer_count(1),
                        )
                        .dst_subresource(
                            vk::ImageSubresourceLayers::default()
                                .aspect_mask(vk::ImageAspectFlags::COLOR)
                                .layer_count(1),
                        )
                        .extent(vk::Extent3D {
                            width: w,
                            height: h,
                            depth: 1,
                        });
                    self.raw
                        .cmd_copy_image(cb, src, src_layout, dst, dst_layout, &[region]);
                }
            });
        }
        *image.layout = src_layout.as_raw();
        (image.set_access)(vk::AccessFlags::TRANSFER_READ.as_raw().into());
        if dst_family != vk::QUEUE_FAMILY_IGNORED {
            *image.queue_family = dst_family;
        }
        let buffers = [transition.finish(), copy.finish()];
        let semaphore = vk::Semaphore::from_raw(image.semaphore);
        let _submitting = crate::Submitting::new();
        {
            // SAFETY: the semaphore is the image's, its values FFmpeg's.
            let hal_queue = unsafe { self.queue.as_hal::<Vulkan>() }.unwrap();
            hal_queue.add_wait_semaphore(
                semaphore,
                Some(*image.semaphore_value),
                vk::PipelineStageFlags::ALL_COMMANDS,
            );
            *image.semaphore_value += 1;
            hal_queue.add_signal_semaphore(semaphore, Some(*image.semaphore_value));
        }
        self.queue.submit(buffers);
        GpuYuvFrame {
            planes: Some((y, uv)),
            pool: self.pool.clone(),
            matrix,
            full_range,
        }
    }
}

/// Copies composed frames into images owned by someone else (FFmpeg's
/// encoder) on the device of a `FrameImporter`.
pub struct Nv12Writer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    raw: ash::Device,
    family: u32,
}

impl Nv12Writer {
    /// `nv12`: a dense `width` x `height` NV12 frame, as
    /// `Compositor::render_layers_nv12_with` hands it. Returns at once: the
    /// copy runs on the queue, and the image's semaphore says when it is
    /// done.
    ///
    /// # Safety
    /// `image` must be an 8-bit NV12 image of one memory plane of this
    /// device, `width` x `height` with even sizes, its state as given, and
    /// stay alive until the copy is done.
    pub unsafe fn write(
        &self,
        nv12: &wgpu::Buffer,
        mut image: ExternalImage,
        width: u32,
        height: u32,
    ) {
        let mut transition = self.device.create_command_encoder(&Default::default());
        transition.transition_resources(
            std::iter::once(wgpu::BufferTransition {
                buffer: nv12,
                state: wgpu::BufferUses::COPY_SRC,
            }),
            std::iter::empty(),
        );

        let dst = vk::Image::from_raw(image.image);
        let owner = *image.queue_family;
        let (src_family, dst_family) = if owner == vk::QUEUE_FAMILY_IGNORED {
            (vk::QUEUE_FAMILY_IGNORED, vk::QUEUE_FAMILY_IGNORED)
        } else {
            (owner, self.family)
        };
        let dst_layout = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
        // From UNDEFINED: the whole image is overwritten.
        let barrier = vk::ImageMemoryBarrier::default()
            .image(dst)
            .old_layout(vk::ImageLayout::UNDEFINED)
            .new_layout(dst_layout)
            .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .src_queue_family_index(src_family)
            .dst_queue_family_index(dst_family)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1),
            );
        let (cw, ch) = (width / 2, height / 2);
        let regions = [
            (vk::ImageAspectFlags::PLANE_0, 0, width, height),
            (
                vk::ImageAspectFlags::PLANE_1,
                u64::from(width) * u64::from(height),
                cw,
                ch,
            ),
        ]
        .map(|(plane, offset, w, h)| {
            vk::BufferImageCopy::default()
                .buffer_offset(offset)
                .buffer_row_length(w)
                .buffer_image_height(h)
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(plane)
                        .layer_count(1),
                )
                .image_extent(vk::Extent3D {
                    width: w,
                    height: h,
                    depth: 1,
                })
        });
        // Raw commands may not share an encoder with wgpu's.
        let mut copy = self.device.create_command_encoder(&Default::default());
        // SAFETY: wgpu tracks `nv12` as COPY_SRC; the image is the caller's.
        unsafe {
            let src = nv12.as_hal::<Vulkan>().unwrap().raw_handle();
            copy.as_hal_mut::<Vulkan, _, _>(|encoder| {
                let cb = encoder.unwrap().raw_handle();
                self.raw.cmd_pipeline_barrier(
                    cb,
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[barrier],
                );
                self.raw
                    .cmd_copy_buffer_to_image(cb, src, dst, dst_layout, &regions);
            });
        }
        *image.layout = dst_layout.as_raw();
        (image.set_access)(vk::AccessFlags::TRANSFER_WRITE.as_raw().into());
        if dst_family != vk::QUEUE_FAMILY_IGNORED {
            *image.queue_family = dst_family;
        }
        let buffers = [transition.finish(), copy.finish()];
        let semaphore = vk::Semaphore::from_raw(image.semaphore);
        let _submitting = crate::Submitting::new();
        {
            // SAFETY: the semaphore is the image's, its values FFmpeg's.
            let hal_queue = unsafe { self.queue.as_hal::<Vulkan>() }.unwrap();
            hal_queue.add_wait_semaphore(
                semaphore,
                Some(*image.semaphore_value),
                vk::PipelineStageFlags::ALL_COMMANDS,
            );
            *image.semaphore_value += 1;
            hal_queue.add_signal_semaphore(semaphore, Some(*image.semaphore_value));
        }
        self.queue.submit(buffers);
    }
}
