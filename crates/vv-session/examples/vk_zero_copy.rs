//! Spike for issue #124, not product code: Vulkan decode -> wgpu -> Vulkan
//! encode on one VkDevice shared by wgpu and FFmpeg, once through system
//! memory as the export does today and once with GPU-side copies only.
//!
//! `cargo run --release -p vv-session --example vk_zero_copy -- <clip> [frames] [out_dir]`
//! (with `out_dir`, the encoded H.264 of each mode is written there).
//! (on Intel: `ANV_DEBUG=video-decode,video-encode`).

use ash::vk;
use ash::vk::Handle;
use ffmpeg::ffi;
use ffmpeg_next as ffmpeg;
use std::ffi::{CStr, c_char};
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};
use vv_render::wgpu;
use wgpu::hal::api::Vulkan;

const WANTED_EXTENSIONS: [&CStr; 8] = [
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

fn leak<T>(value: T) -> &'static mut T {
    Box::leak(Box::new(value))
}

struct Shared {
    device: wgpu::Device,
    queue: wgpu::Queue,
    raw: ash::Device,
    graphics_family: u32,
    hw_device: *mut ffi::AVBufferRef,
}

/// The wgpu device, opened with the video extensions and queues, and an
/// FFmpeg Vulkan device context wrapping the same VkDevice.
fn open_shared() -> Shared {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("no Vulkan adapter");
    println!("adapter: {}", adapter.get_info().name);

    let hal_adapter = unsafe { adapter.as_hal::<Vulkan>() }.expect("not a Vulkan adapter");
    let shared_instance = hal_adapter.shared_instance();
    let vk_instance = shared_instance.raw_instance().clone();
    let entry = shared_instance.entry().clone();
    let instance_extensions: Vec<*const c_char> = shared_instance
        .extensions()
        .iter()
        .map(|e| e.as_ptr())
        .collect();
    let physical = hal_adapter.raw_physical_device();

    let families = unsafe { vk_instance.get_physical_device_queue_family_properties(physical) };
    let family_with = |flag| {
        families
            .iter()
            .position(|f| f.queue_flags.contains(flag))
            .map(|i| i as u32)
    };
    let decode_family = family_with(vk::QueueFlags::VIDEO_DECODE_KHR).expect("no decode queue");
    let encode_family = family_with(vk::QueueFlags::VIDEO_ENCODE_KHR);
    for (i, f) in families.iter().enumerate() {
        println!("queue family {i}: {} queues, {:?}", f.queue_count, f.queue_flags);
    }
    println!("queue families: decode {decode_family}, encode {encode_family:?}");

    let supported: Vec<String> =
        unsafe { vk_instance.enumerate_device_extension_properties(physical) }
            .unwrap()
            .iter()
            .filter_map(|e| e.extension_name_as_c_str().ok())
            .map(|n| n.to_string_lossy().into_owned())
            .collect();
    for ext in [
        "VK_KHR_internally_synchronized_queues",
        "VK_EXT_memory_budget",
    ] {
        println!("{ext}: {}", supported.iter().any(|s| s == ext));
    }
    let extra: Vec<&'static CStr> = WANTED_EXTENSIONS
        .into_iter()
        .filter(|e| supported.iter().any(|s| s.as_str() == e.to_str().unwrap()))
        .collect();

    let mut enabled: Vec<&'static CStr> = Vec::new();
    let sync2 = leak(vk::PhysicalDeviceSynchronization2Features::default().synchronization2(true));
    let callback: Box<wgpu::hal::vulkan::CreateDeviceCallback> = Box::new(|args| {
        for ext in &extra {
            if !args.extensions.contains(ext) {
                args.extensions.push(ext);
            }
        }
        for family in [Some(decode_family), encode_family].into_iter().flatten() {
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
        let info = std::mem::take(args.create_info);
        *args.create_info = info.push_next(sync2);
        enabled = args.extensions.clone();
    });
    let open = unsafe {
        hal_adapter.open_with_callback(
            wgpu::Features::empty(),
            &adapter.limits(),
            &wgpu::MemoryHints::Performance,
            Some(callback),
        )
    }
    .expect("device creation failed");
    drop(hal_adapter);
    let (device, queue) = unsafe {
        adapter.create_device_from_hal::<Vulkan>(
            open,
            &wgpu::DeviceDescriptor {
                required_limits: adapter.limits(),
                ..Default::default()
            },
        )
    }
    .expect("wgpu device from hal failed");

    let (raw, graphics_family) = {
        let hal_device = unsafe { device.as_hal::<Vulkan>() }.unwrap();
        (hal_device.raw_device().clone(), hal_device.queue_family_index())
    };

    let device_extensions: Vec<*const c_char> = enabled.iter().map(|e| e.as_ptr()).collect();
    let v11 = leak(vk::PhysicalDeviceVulkan11Features::default());
    let v12 = leak(vk::PhysicalDeviceVulkan12Features::default().timeline_semaphore(true));
    let v13 = leak(vk::PhysicalDeviceVulkan13Features::default().synchronization2(true));
    let features = vk::PhysicalDeviceFeatures2::default()
        .push_next(v13)
        .push_next(v12)
        .push_next(v11);

    let hw_device = unsafe {
        let buf = ffi::av_hwdevice_ctx_alloc(ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VULKAN);
        let ctx = &mut *((*buf).data as *mut ffi::AVHWDeviceContext);
        let vkctx = &mut *(ctx.hwctx as *mut ffi::AVVulkanDeviceContext);
        vkctx.get_proc_addr = std::mem::transmute(entry.static_fn().get_instance_proc_addr);
        vkctx.inst = vk_instance.handle().as_raw() as usize as _;
        vkctx.phys_dev = physical.as_raw() as usize as _;
        vkctx.act_dev = raw.handle().as_raw() as usize as _;
        vkctx.device_features = std::mem::transmute_copy(&features);
        let inst_ext = leak(instance_extensions);
        vkctx.enabled_inst_extensions = inst_ext.as_ptr();
        vkctx.nb_enabled_inst_extensions = inst_ext.len() as i32;
        let dev_ext = leak(device_extensions);
        vkctx.enabled_dev_extensions = dev_ext.as_ptr();
        vkctx.nb_enabled_dev_extensions = dev_ext.len() as i32;
        // wgpu has one queue on its family: FFmpeg shares it. Safe here
        // only because everything runs on this one thread.
        let g = graphics_family as i32;
        vkctx.queue_family_index = g;
        vkctx.nb_graphics_queues = 1;
        vkctx.queue_family_comp_index = g;
        vkctx.nb_comp_queues = 1;
        vkctx.queue_family_tx_index = g;
        vkctx.nb_tx_queues = 1;
        vkctx.queue_family_decode_index = decode_family as i32;
        vkctx.nb_decode_queues = 1;
        vkctx.queue_family_encode_index = encode_family.map_or(-1, |f| f as i32);
        vkctx.nb_encode_queues = encode_family.map_or(0, |_| 1);
        let ret = ffi::av_hwdevice_ctx_init(buf);
        assert!(ret >= 0, "av_hwdevice_ctx_init: {}", ffmpeg::Error::from(ret));
        buf
    };
    Shared {
        device,
        queue,
        raw,
        graphics_family,
        hw_device,
    }
}

struct Planes {
    y: wgpu::Texture,
    uv: wgpu::Texture,
    width: u32,
    height: u32,
}

impl Planes {
    fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let plane = |w, h, format| {
            device.create_texture(&wgpu::TextureDescriptor {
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
                usage: wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        Self {
            y: plane(width, height, wgpu::TextureFormat::R8Unorm),
            uv: plane(width / 2, height / 2, wgpu::TextureFormat::Rg8Unorm),
            width,
            height,
        }
    }

    fn transition(&self, device: &wgpu::Device, state: wgpu::TextureUses) -> wgpu::CommandBuffer {
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.transition_resources(
            std::iter::empty(),
            [&self.y, &self.uv].into_iter().map(|texture| wgpu::TextureTransition {
                texture,
                selector: None,
                state,
            }),
        );
        encoder.finish()
    }

    fn raw_images(&self) -> [vk::Image; 2] {
        [&self.y, &self.uv].map(|t| unsafe { t.as_hal::<Vulkan>().unwrap().raw_handle() })
    }
}

/// A Vulkan frame of FFmpeg's, locked while we record and submit work on it.
struct LockedFrame {
    frames: *mut ffi::AVHWFramesContext,
    vkf: *mut ffi::AVVkFrame,
}

impl LockedFrame {
    unsafe fn lock(frame: *const ffi::AVFrame) -> Self {
        unsafe {
            let frames = (*(*frame).hw_frames_ctx).data as *mut ffi::AVHWFramesContext;
            let vkf = (*frame).data[0] as *mut ffi::AVVkFrame;
            let fc = &*((*frames).hwctx as *const ffi::AVVulkanFramesContext);
            (fc.lock_frame.unwrap())(frames, vkf);
            Self { frames, vkf }
        }
    }

    fn image(&self) -> vk::Image {
        unsafe {
            assert_eq!((*self.vkf).img[1], 0, "spike handles single-image frames only");
            vk::Image::from_raw((*self.vkf).img[0])
        }
    }

    /// Moves the image to `layout` for the next access, and makes the next
    /// submission wait for FFmpeg's work on it and signal ours.
    fn barrier(
        &self,
        raw: &ash::Device,
        cb: vk::CommandBuffer,
        layout: vk::ImageLayout,
        access: vk::AccessFlags,
        our_family: u32,
    ) {
        let vkf = unsafe { &mut *self.vkf };
        let owner = vkf.queue_family[0];
        let (src_family, dst_family) = if owner == vk::QUEUE_FAMILY_IGNORED {
            (vk::QUEUE_FAMILY_IGNORED, vk::QUEUE_FAMILY_IGNORED)
        } else {
            (owner, our_family)
        };
        let barrier = vk::ImageMemoryBarrier::default()
            .image(self.image())
            .old_layout(vk::ImageLayout::from_raw(vkf.layout[0]))
            .new_layout(layout)
            .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
            .dst_access_mask(access)
            .src_queue_family_index(src_family)
            .dst_queue_family_index(dst_family)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1),
            );
        unsafe {
            raw.cmd_pipeline_barrier(
                cb,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier],
            );
        }
        vkf.layout[0] = layout.as_raw();
        vkf.access[0] = access.as_raw() as i32;
        if dst_family != vk::QUEUE_FAMILY_IGNORED {
            vkf.queue_family[0] = dst_family;
        }
    }

    fn sync_next_submit(&self, queue: &wgpu::Queue) {
        let vkf = unsafe { &mut *self.vkf };
        let sem = vk::Semaphore::from_raw(vkf.sem[0]);
        let hal_queue = unsafe { queue.as_hal::<Vulkan>() }.unwrap();
        hal_queue.add_wait_semaphore(
            sem,
            Some(vkf.sem_value[0]),
            vk::PipelineStageFlags::ALL_COMMANDS,
        );
        vkf.sem_value[0] += 1;
        hal_queue.add_signal_semaphore(sem, Some(vkf.sem_value[0]));
    }
}

impl Drop for LockedFrame {
    fn drop(&mut self) {
        unsafe {
            let fc = &*((*self.frames).hwctx as *const ffi::AVVulkanFramesContext);
            (fc.unlock_frame.unwrap())(self.frames, self.vkf);
        }
    }
}

fn plane_copy(aspect: vk::ImageAspectFlags, width: u32, height: u32, to_plane: bool) -> vk::ImageCopy {
    let plane = vk::ImageSubresourceLayers::default()
        .aspect_mask(aspect)
        .layer_count(1);
    let whole = vk::ImageSubresourceLayers::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .layer_count(1);
    let (src, dst) = if to_plane { (whole, plane) } else { (plane, whole) };
    vk::ImageCopy::default()
        .src_subresource(src)
        .dst_subresource(dst)
        .extent(vk::Extent3D {
            width,
            height,
            depth: 1,
        })
}

fn raw_command_buffer(
    device: &wgpu::Device,
    record: impl FnOnce(vk::CommandBuffer),
) -> wgpu::CommandBuffer {
    let mut encoder = device.create_command_encoder(&Default::default());
    unsafe {
        encoder.as_hal_mut::<Vulkan, _, _>(|e| record(e.unwrap().raw_handle()));
    }
    encoder.finish()
}

/// GPU only: decoded image -> wgpu planes -> encoder image.
fn zero_copy(shared: &Shared, planes: &Planes, decoded: &ffmpeg::frame::Video, target: &ffmpeg::frame::Video) {
    let (raw, family) = (&shared.raw, shared.graphics_family);
    let src = unsafe { LockedFrame::lock(decoded.as_ptr()) };
    let dst = unsafe { LockedFrame::lock(target.as_ptr()) };
    let [y, uv] = planes.raw_images();
    let (w, h) = (planes.width, planes.height);

    let to_dst = planes.transition(&shared.device, wgpu::TextureUses::COPY_DST);
    let copy_in = raw_command_buffer(&shared.device, |cb| unsafe {
        src.barrier(raw, cb, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, vk::AccessFlags::TRANSFER_READ, family);
        let layout = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        let dst_layout = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
        raw.cmd_copy_image(cb, src.image(), layout, y, dst_layout, &[plane_copy(vk::ImageAspectFlags::PLANE_0, w, h, false)]);
        raw.cmd_copy_image(cb, src.image(), layout, uv, dst_layout, &[plane_copy(vk::ImageAspectFlags::PLANE_1, w / 2, h / 2, false)]);
    });
    let to_src = planes.transition(&shared.device, wgpu::TextureUses::COPY_SRC);
    let copy_out = raw_command_buffer(&shared.device, |cb| unsafe {
        dst.barrier(raw, cb, vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::AccessFlags::TRANSFER_WRITE, family);
        let layout = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        let dst_layout = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
        raw.cmd_copy_image(cb, y, layout, dst.image(), dst_layout, &[plane_copy(vk::ImageAspectFlags::PLANE_0, w, h, true)]);
        raw.cmd_copy_image(cb, uv, layout, dst.image(), dst_layout, &[plane_copy(vk::ImageAspectFlags::PLANE_1, w / 2, h / 2, true)]);
    });
    src.sync_next_submit(&shared.queue);
    dst.sync_next_submit(&shared.queue);
    shared.queue.submit([to_dst, copy_in, to_src, copy_out]);
}

/// As the export does today: download, upload to wgpu, read back, upload
/// to the encoder.
fn round_trip(
    shared: &Shared,
    planes: &Planes,
    readback: &wgpu::Buffer,
    decoded: &ffmpeg::frame::Video,
    staging: &mut ffmpeg::frame::Video,
    target: &mut ffmpeg::frame::Video,
) {
    let (w, h) = (planes.width, planes.height);
    let mut sw = ffmpeg::frame::Video::empty();
    unsafe {
        let ret = ffi::av_hwframe_transfer_data(sw.as_mut_ptr(), decoded.as_ptr(), 0);
        assert!(ret >= 0, "download: {}", ffmpeg::Error::from(ret));
    }
    let write = |texture: &wgpu::Texture, plane: usize, rows: u32| {
        shared.queue.write_texture(
            texture.as_image_copy(),
            sw.data(plane),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(sw.stride(plane) as u32),
                rows_per_image: Some(rows),
            },
            texture.size(),
        );
    };
    write(&planes.y, 0, h);
    write(&planes.uv, 1, h / 2);

    let row = w.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = readback;
    let mut encoder = shared.device.create_command_encoder(&Default::default());
    for (texture, offset, rows) in [(&planes.y, 0, h), (&planes.uv, row * h, h / 2)] {
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: offset as u64,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(rows),
                },
            },
            texture.size(),
        );
    }
    shared.queue.submit([encoder.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.unwrap());
    shared.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    {
        let data = slice.get_mapped_range().unwrap();
        for (plane, offset, rows) in [(0, 0, h), (1, row * h, h / 2)] {
            let stride = staging.stride(plane);
            let dst = staging.data_mut(plane);
            for r in 0..rows as usize {
                let from = offset as usize + r * row as usize;
                dst[r * stride..r * stride + w as usize]
                    .copy_from_slice(&data[from..from + w as usize]);
            }
        }
    }
    buffer.unmap();
    unsafe {
        let ret = ffi::av_hwframe_transfer_data(target.as_mut_ptr(), staging.as_ptr(), 0);
        assert!(ret >= 0, "upload: {}", ffmpeg::Error::from(ret));
    }
}

fn open_encoder(shared: &Shared, width: u32, height: u32) -> ffmpeg::encoder::Video {
    let codec = ffmpeg::encoder::find_by_name("h264_vulkan").expect("no h264_vulkan");
    let mut ctx = ffmpeg::codec::context::Context::new_with_codec(codec)
        .encoder()
        .video()
        .unwrap();
    ctx.set_width(width);
    ctx.set_height(height);
    ctx.set_time_base(ffmpeg::Rational::new(1, 30));
    ctx.set_frame_rate(Some(ffmpeg::Rational::new(30, 1)));
    unsafe {
        let frames = ffi::av_hwframe_ctx_alloc(shared.hw_device);
        let fc = &mut *((*frames).data as *mut ffi::AVHWFramesContext);
        fc.format = ffi::AVPixelFormat::AV_PIX_FMT_VULKAN;
        fc.sw_format = ffi::AVPixelFormat::AV_PIX_FMT_NV12;
        fc.width = width as i32;
        fc.height = height as i32;
        let ret = ffi::av_hwframe_ctx_init(frames);
        assert!(ret >= 0, "encoder frames: {}", ffmpeg::Error::from(ret));
        let raw = ctx.as_mut_ptr();
        (*raw).hw_frames_ctx = frames;
        (*raw).pix_fmt = ffi::AVPixelFormat::AV_PIX_FMT_VULKAN;
    }
    let mut opts = ffmpeg::Dictionary::new();
    opts.set("rc_mode", "cqp");
    opts.set("qp", "23");
    ctx.open_with(opts).expect("h264_vulkan open failed")
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    DecodeOnly,
    RoundTrip,
    ZeroCopy,
}

struct Run {
    frames: usize,
    elapsed: Duration,
    output_hash: u64,
}

fn run(
    shared: &Shared,
    path: &str,
    max_frames: usize,
    mode: Mode,
    mut out: Option<std::fs::File>,
) -> Run {
    let mut input = ffmpeg::format::input(path).unwrap();
    let stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
    let index = stream.index();
    let mut ctx = ffmpeg::codec::context::Context::from_parameters(stream.parameters()).unwrap();
    unsafe {
        let raw = ctx.as_mut_ptr();
        (*raw).hw_device_ctx = ffi::av_buffer_ref(shared.hw_device);
        (*raw).extra_hw_frames = 4;
    }
    let mut decoder = ctx.decoder().video().unwrap();
    let (w, h) = (decoder.width(), decoder.height());
    let planes = Planes::new(&shared.device, w, h);
    let row = w.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let readback = shared.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (row * h + row * (h / 2)) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = (mode != Mode::DecodeOnly).then(|| open_encoder(shared, w, h));
    let mut staging = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, w, h);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut frames = 0;

    let mut drain = |encoder: &mut ffmpeg::encoder::Video,
                     hasher: &mut std::collections::hash_map::DefaultHasher| {
        let mut packet = ffmpeg::Packet::empty();
        while encoder.receive_packet(&mut packet).is_ok() {
            let data = packet.data().unwrap_or_default();
            data.hash(hasher);
            if let Some(out) = &mut out {
                std::io::Write::write_all(out, data).unwrap();
            }
        }
    };
    let mut handle = |decoded: &ffmpeg::frame::Video, frames: &mut usize| {
        assert_eq!(
            decoded.format(),
            ffmpeg::format::Pixel::VULKAN,
            "the decoder fell back to software"
        );
        if let Some(encoder) = &mut encoder {
            let mut target = ffmpeg::frame::Video::empty();
            unsafe {
                let frames_ctx = (*encoder.as_ptr()).hw_frames_ctx;
                let ret = ffi::av_hwframe_get_buffer(frames_ctx, target.as_mut_ptr(), 0);
                assert!(ret >= 0, "encoder frame: {}", ffmpeg::Error::from(ret));
            }
            match mode {
                Mode::RoundTrip => {
                    round_trip(shared, &planes, &readback, decoded, &mut staging, &mut target)
                },
                Mode::ZeroCopy => zero_copy(shared, &planes, decoded, &target),
                Mode::DecodeOnly => unreachable!(),
            }
            target.set_pts(Some(*frames as i64));
            encoder.send_frame(&target).unwrap();
            drain(encoder, &mut hasher);
        }
        *frames += 1;
    };

    let start = Instant::now();
    let mut decoded = ffmpeg::frame::Video::empty();
    for (stream, packet) in input.packets() {
        if stream.index() != index {
            continue;
        }
        decoder.send_packet(&packet).unwrap();
        while frames < max_frames && decoder.receive_frame(&mut decoded).is_ok() {
            handle(&decoded, &mut frames);
        }
        if frames >= max_frames {
            break;
        }
    }
    if frames < max_frames {
        decoder.send_eof().unwrap();
        while frames < max_frames && decoder.receive_frame(&mut decoded).is_ok() {
            handle(&decoded, &mut frames);
        }
    }
    if let Some(encoder) = &mut encoder {
        encoder.send_eof().unwrap();
        drain(encoder, &mut hasher);
    }
    shared.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    Run {
        frames,
        elapsed: start.elapsed(),
        output_hash: hasher.finish(),
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: vk_zero_copy <clip> [frames]");
    let max_frames: usize = args.next().map_or(300, |n| n.parse().unwrap());
    let out_dir = args.next().map(std::path::PathBuf::from);
    ffmpeg::init().unwrap();
    let shared = open_shared();

    // The first run pays for the pools and the driver's warm-up.
    run(&shared, &path, 30, Mode::ZeroCopy, None);
    for (name, mode) in [
        ("decode only", Mode::DecodeOnly),
        ("round trip", Mode::RoundTrip),
        ("zero copy", Mode::ZeroCopy),
    ] {
        let out = out_dir
            .as_ref()
            .filter(|_| mode != Mode::DecodeOnly)
            .map(|dir| std::fs::File::create(dir.join(format!("{}.h264", name.replace(' ', "-")))).unwrap());
        let r = run(&shared, &path, max_frames, mode, out);
        println!(
            "{name:12} {} frames in {:.2} s: {:.0} fps, output {:016x}",
            r.frames,
            r.elapsed.as_secs_f64(),
            r.frames as f64 / r.elapsed.as_secs_f64(),
            r.output_hash,
        );
    }
}
