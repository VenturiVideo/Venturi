//! Hardware decoding through FFmpeg's hwaccels: one path for every backend,
//! the frames downloaded to system memory unless they stay on a device
//! shared with the compositor (`VulkanShared`). See plans/HW_DECODE.md.

use ffmpeg::ffi;
use ffmpeg_next as ffmpeg;
use std::collections::{HashMap, HashSet};
use std::ffi::CStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum HwDevice {
    VideoToolbox,
    Cuda,
    /// `None`: the driver's first device; else the GPU whose name contains
    /// the string (FFmpeg matches it against `deviceName`).
    Vulkan(Option<String>),
    /// The compositor's own device: its frames can stay on the GPU (see
    /// `Decoder::set_keep_on_gpu`).
    VulkanShared(SharedVulkanDevice),
}

impl HwDevice {
    fn device_type(&self) -> ffi::AVHWDeviceType {
        match self {
            Self::VideoToolbox => ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VIDEOTOOLBOX,
            Self::Cuda => ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA,
            Self::Vulkan(_) | Self::VulkanShared(_) => ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VULKAN,
        }
    }
}

struct DeviceRef(*mut ffi::AVBufferRef);

// SAFETY: a device context is refcounted and meant to be shared by decoders
// on any thread; this reference is never freed nor written.
unsafe impl Send for DeviceRef {}

/// One device per `HwDevice` per process; `None` if it could not be created.
static DEVICES: LazyLock<Mutex<HashMap<HwDevice, Option<DeviceRef>>>> =
    LazyLock::new(Default::default);

/// Bytes of HW surfaces all decoders may hold together (see `Lease`).
static BUDGET: AtomicUsize = AtomicUsize::new(usize::MAX);
static USED: AtomicUsize = AtomicUsize::new(0);

pub fn set_budget_bytes(bytes: usize) {
    BUDGET.store(bytes, Ordering::Relaxed);
}

/// How much of the budget a decoder may take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HwPriority {
    Normal,
    /// Only up to half of the budget, so it cannot crowd out the `Normal`
    /// ones opened later (the window behind the playhead, proxies).
    Low,
}

/// A decoder's share of `BUDGET`, given back on drop.
pub(crate) struct Lease(usize);

impl Lease {
    pub(crate) fn take(bytes: usize, priority: HwPriority) -> Option<Self> {
        let budget = BUDGET.load(Ordering::Relaxed);
        let limit = match priority {
            HwPriority::Normal => budget,
            HwPriority::Low => budget / 2,
        };
        USED.try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
            (used.saturating_add(bytes) <= limit).then_some(used + bytes)
        })
        .ok()
        .map(|_| Self(bytes))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        USED.fetch_sub(self.0, Ordering::AcqRel);
    }
}

/// Surfaces a decoder of this stream allocates: the largest DPB (16, HEVC
/// and H.264), `extra_hw_frames` and the one being decoded.
pub(crate) fn surfaces_bytes(width: u32, height: u32, format: ffi::AVPixelFormat) -> usize {
    // SAFETY: a static table, null for an unknown format.
    let deep = unsafe {
        let desc = ffi::av_pix_fmt_desc_get(format);
        !desc.is_null() && (*desc).comp[0].depth > 8
    };
    let frame = crate::decode::yuv420_frame_bytes(width, height) * if deep { 2 } else { 1 };
    frame * (16 + EXTRA_HW_FRAMES as usize + 1)
}

const EXTRA_HW_FRAMES: i32 = 2;

/// Media whose HW decode failed: they open in software from then on.
static FAILED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

/// A new reference to the device, created on first use.
fn device_ref(device: &HwDevice) -> Option<*mut ffi::AVBufferRef> {
    if let HwDevice::VulkanShared(shared) = device {
        // SAFETY: `shared` holds a reference until it is dropped.
        return Some(unsafe { ffi::av_buffer_ref(shared.0.device) });
    }
    crate::probe::ensure_init();
    let mut devices = DEVICES.lock().unwrap();
    let created = devices.entry(device.clone()).or_insert_with(|| {
        let name = match device {
            HwDevice::Vulkan(Some(name)) => std::ffi::CString::new(name.as_str()).ok(),
            _ => None,
        };
        let mut buf = std::ptr::null_mut();
        // SAFETY: `buf` receives a new reference on success only.
        let ret = unsafe {
            ffi::av_hwdevice_ctx_create(
                &mut buf,
                device.device_type(),
                name.as_ref().map_or(std::ptr::null(), |n| n.as_ptr()),
                std::ptr::null_mut(),
                0,
            )
        };
        if ret < 0 {
            return None;
        }
        // SAFETY: a device just created, of `device`'s type.
        if !unsafe { can_decode(buf) } {
            unsafe { ffi::av_buffer_unref(&mut buf) };
            return None;
        }
        Some(DeviceRef(buf))
    });
    // SAFETY: the stored reference stays valid for the whole process.
    created.as_ref().map(|d| unsafe { ffi::av_buffer_ref(d.0) })
}

/// A Vulkan device opens without video decode queues too (Asahi's
/// Honeykrisp): each stream would then fail and fall back one by one.
///
/// # Safety
/// `buf` must reference a valid `AVHWDeviceContext`.
unsafe fn can_decode(buf: *mut ffi::AVBufferRef) -> bool {
    let ctx = unsafe { &*((*buf).data as *const ffi::AVHWDeviceContext) };
    if ctx.type_ != ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VULKAN {
        return true;
    }
    let vk = unsafe { &*(ctx.hwctx as *const ffi::AVVulkanDeviceContext) };
    (0..vk.nb_enabled_dev_extensions as usize).any(|i| {
        let name = unsafe { std::ffi::CStr::from_ptr(*vk.enabled_dev_extensions.add(i)) };
        name == c"VK_KHR_video_decode_queue"
    })
}

/// Whether opening `device` was tried and failed, without waiting for a
/// creation in progress.
pub fn known_unavailable(device: &HwDevice) -> bool {
    DEVICES
        .try_lock()
        .is_ok_and(|devices| matches!(devices.get(device), Some(None)))
}

/// Whether `device` can be opened. Creating a CUDA device costs
/// 100–300 ms: worth calling from a background thread at startup.
pub fn available(device: &HwDevice) -> bool {
    device_ref(device).is_some_and(|mut buf| {
        // SAFETY: the reference just taken.
        unsafe { ffi::av_buffer_unref(&mut buf) };
        true
    })
}

pub(crate) fn has_failed(path: &Path) -> bool {
    FAILED.lock().unwrap().contains(path)
}

pub(crate) fn mark_failed(path: &Path) {
    FAILED.lock().unwrap().insert(path.to_path_buf());
}

/// A codec context set up for a hwaccel, before `avcodec_open2`.
#[derive(Clone, Debug)]
pub(crate) struct HwState {
    /// The format of the frames while the hwaccel works: any other means
    /// FFmpeg fell back to software on its own.
    pub pix_fmt: ffi::AVPixelFormat,
    pub device: HwDevice,
}

/// Sets up `ctx` for the first of `devices` that the codec supports and
/// that opens. FFmpeg's default `get_format` picks the HW format of the
/// device in `hw_device_ctx`, and a software one if the hwaccel refuses.
/// `ten_bit`: whether the decoder can leave P010 frames on a shared device.
///
/// # Safety
/// `ctx` must be a valid decoder context not opened yet.
pub(crate) unsafe fn attach(
    ctx: *mut ffi::AVCodecContext,
    devices: &[HwDevice],
    ten_bit: bool,
) -> Option<HwState> {
    let codec = unsafe { ffi::avcodec_find_decoder((*ctx).codec_id) };
    if codec.is_null() {
        return None;
    }
    // SAFETY: a plain field, filled from the stream parameters.
    let stream_format = unsafe { (*ctx).pix_fmt };
    for device in devices {
        // Anything else would be downloaded, on the queue the sharer submits
        // to without FFmpeg's lock (the UI's).
        let stays_on_gpu = match stream_format {
            ffi::AVPixelFormat::AV_PIX_FMT_YUV420P
            | ffi::AVPixelFormat::AV_PIX_FMT_YUVJ420P
            | ffi::AVPixelFormat::AV_PIX_FMT_NV12 => true,
            ffi::AVPixelFormat::AV_PIX_FMT_YUV420P10LE | ffi::AVPixelFormat::AV_PIX_FMT_P010LE => {
                ten_bit
            }
            _ => false,
        };
        if matches!(device, HwDevice::VulkanShared(_)) && !stays_on_gpu {
            continue;
        }
        let Some(pix_fmt) = hw_pix_fmt(codec, device.device_type()) else {
            continue;
        };
        let Some(buf) = device_ref(device) else {
            continue;
        };
        unsafe {
            (*ctx).hw_device_ctx = buf;
            // The decoder holds a frame (`Decoder::pending`) while it decodes on.
            (*ctx).extra_hw_frames = EXTRA_HW_FRAMES;
        }
        return Some(HwState {
            pix_fmt,
            device: device.clone(),
        });
    }
    None
}

fn hw_pix_fmt(
    codec: *const ffi::AVCodec,
    device_type: ffi::AVHWDeviceType,
) -> Option<ffi::AVPixelFormat> {
    for i in 0.. {
        // SAFETY: the configs end with a null.
        let config = unsafe { ffi::avcodec_get_hw_config(codec, i) };
        if config.is_null() {
            return None;
        }
        let config = unsafe { &*config };
        if config.methods & ffi::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX as i32 != 0
            && config.device_type == device_type
        {
            return Some(config.pix_fmt);
        }
    }
    None
}

/// The software format of a Vulkan frame in a single image, what
/// `HwFrame::lock_vulkan` hands out; `None` for any other frame.
pub(crate) fn single_vulkan_format(frame: &ffmpeg::frame::Video) -> Option<ffi::AVPixelFormat> {
    // SAFETY: plain field reads of a valid frame and of its frames context.
    unsafe {
        let raw = frame.as_ptr();
        if (*raw).format != ffi::AVPixelFormat::AV_PIX_FMT_VULKAN as i32 {
            return None;
        }
        let frames = &*((*(*raw).hw_frames_ctx).data as *const ffi::AVHWFramesContext);
        let vkf = (*raw).data[0] as *const ffi::AVVkFrame;
        ((*vkf).img[1] == 0).then_some(frames.sw_format)
    }
}

pub(crate) fn is_hw_frame(frame: &ffmpeg::frame::Video) -> bool {
    // SAFETY: plain field read.
    unsafe { !(*frame.as_ptr()).hw_frames_ctx.is_null() }
}

/// `frame` in system memory. VideoToolbox maps it (unified memory, no copy
/// beyond the one `pack_plane` does anyway); CUDA cannot, and on Vulkan
/// mapping measured slower than a transfer.
pub(crate) fn download(
    frame: &ffmpeg::frame::Video,
    spent: &mut Duration,
) -> Result<ffmpeg::frame::Video, crate::MediaError> {
    let start = Instant::now();
    let mut sw = ffmpeg::frame::Video::empty();
    // SAFETY: `sw` is blank, as both calls want it; on failure they leave
    // it blank.
    unsafe {
        let src = frame.as_ptr();
        let dst = sw.as_mut_ptr();
        let mappable = (*src).format == ffi::AVPixelFormat::AV_PIX_FMT_VIDEOTOOLBOX as i32;
        if !mappable || ffi::av_hwframe_map(dst, src, ffi::AV_HWFRAME_MAP_READ as i32) < 0 {
            let ret = ffi::av_hwframe_transfer_data(dst, src, 0);
            if ret < 0 {
                return Err(ffmpeg::Error::from(ret).into());
            }
            let ret = ffi::av_frame_copy_props(dst, src);
            if ret < 0 {
                return Err(ffmpeg::Error::from(ret).into());
            }
        }
    }
    *spent += start.elapsed();
    Ok(sw)
}

/// FFmpeg's device context over a VkDevice created by someone else.
#[derive(Clone)]
pub struct SharedVulkanDevice(Arc<OwnedDeviceRef>);

struct OwnedDeviceRef {
    device: *mut ffi::AVBufferRef,
    encodes_h264: bool,
}

impl SharedVulkanDevice {
    pub fn encodes_h264(&self) -> bool {
        self.0.encodes_h264
    }

    /// A new reference to the device for an H.264 encoder, if it has a
    /// queue for one.
    pub(crate) fn h264_encode_ref(&self) -> Option<*mut ffi::AVBufferRef> {
        // SAFETY: `self` holds a reference until it is dropped.
        self.0
            .encodes_h264
            .then(|| unsafe { ffi::av_buffer_ref(self.0.device) })
    }
}

// SAFETY: as `DeviceRef`; this one is freed only by its own drop.
unsafe impl Send for OwnedDeviceRef {}
unsafe impl Sync for OwnedDeviceRef {}

impl Drop for OwnedDeviceRef {
    fn drop(&mut self) {
        // SAFETY: the reference `wrap_vulkan_device` created.
        unsafe { ffi::av_buffer_unref(&mut self.device) };
    }
}

impl PartialEq for SharedVulkanDevice {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for SharedVulkanDevice {}

impl std::hash::Hash for SharedVulkanDevice {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

impl std::fmt::Debug for SharedVulkanDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SharedVulkanDevice")
    }
}

/// What FFmpeg needs to use a VkDevice it did not create. Handles are the
/// raw values of the Vulkan objects.
pub struct ExternalVulkanDevice {
    pub get_instance_proc_addr: *const std::ffi::c_void,
    pub instance: u64,
    pub physical_device: u64,
    pub device: u64,
    pub instance_extensions: Vec<&'static CStr>,
    pub device_extensions: Vec<&'static CStr>,
    /// A `VkPhysicalDeviceFeatures2` chain of what the device enabled: at
    /// least timeline semaphores and synchronization2.
    pub features: *const std::ffi::c_void,
    pub graphics_family: u32,
    /// Also used for transfers; may be `graphics_family`.
    pub compute_family: u32,
    pub decode_family: u32,
    pub encode_family: Option<u32>,
    /// `VkVideoCodecOperationFlagsKHR` of the decode and encode families.
    pub decode_video_caps: u32,
    pub encode_video_caps: u32,
    /// `(family, index)`: FFmpeg takes it around each submit, so whoever
    /// else submits to the same queue can hold it too.
    pub lock_queue: Box<dyn Fn(u32, u32) + Send + Sync>,
    pub unlock_queue: Box<dyn Fn(u32, u32) + Send + Sync>,
    /// What `features` points into: FFmpeg reads it until its device
    /// context is freed, possibly after the last decoder.
    pub keepalive: Box<dyn std::any::Any + Send>,
}

struct Keepalive {
    _instance_extensions: Vec<*const std::ffi::c_char>,
    _device_extensions: Vec<*const std::ffi::c_char>,
    _owner: Box<dyn std::any::Any + Send>,
    lock_queue: Box<dyn Fn(u32, u32) + Send + Sync>,
    unlock_queue: Box<dyn Fn(u32, u32) + Send + Sync>,
}

/// # Safety
/// `ctx` must be a context of `wrap_vulkan_device`, not freed yet.
unsafe fn keepalive<'a>(ctx: *mut ffi::AVHWDeviceContext) -> &'a Keepalive {
    unsafe { &*((*ctx).user_opaque as *const Keepalive) }
}

unsafe extern "C" fn free_keepalive(ctx: *mut ffi::AVHWDeviceContext) {
    // SAFETY: set by `wrap_vulkan_device`, freed once with the context.
    unsafe { drop(Box::from_raw((*ctx).user_opaque as *mut Keepalive)) };
}

unsafe extern "C" fn lock_queue(ctx: *mut ffi::AVHWDeviceContext, family: u32, index: u32) {
    // SAFETY: FFmpeg calls it on a live context.
    unsafe { (keepalive(ctx).lock_queue)(family, index) };
}

unsafe extern "C" fn unlock_queue(ctx: *mut ffi::AVHWDeviceContext, family: u32, index: u32) {
    unsafe { (keepalive(ctx).unlock_queue)(family, index) };
}

/// # Safety
/// The handles must be valid, of one instance, and outlive the returned
/// device and every decoder opened on it. Whoever else submits to its
/// queues must hold `lock_queue` meanwhile.
pub unsafe fn wrap_vulkan_device(
    device: ExternalVulkanDevice,
) -> Result<HwDevice, crate::MediaError> {
    crate::probe::ensure_init();
    unsafe {
        let mut buf = ffi::av_hwdevice_ctx_alloc(ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VULKAN);
        if buf.is_null() {
            return Err(ffmpeg::Error::Other {
                errno: ffmpeg::error::ENOMEM,
            }
            .into());
        }
        let ctx = &mut *((*buf).data as *mut ffi::AVHWDeviceContext);
        let vk = &mut *(ctx.hwctx as *mut ffi::AVVulkanDeviceContext);
        vk.get_proc_addr = std::mem::transmute::<
            *const std::ffi::c_void,
            ffi::PFN_vkGetInstanceProcAddr,
        >(device.get_instance_proc_addr);
        vk.inst = device.instance as usize as _;
        vk.phys_dev = device.physical_device as usize as _;
        vk.act_dev = device.device as usize as _;
        vk.device_features =
            std::ptr::read(device.features as *const ffi::VkPhysicalDeviceFeatures2);
        let pointers =
            |names: &[&'static CStr]| names.iter().map(|n| n.as_ptr()).collect::<Vec<_>>();
        let keepalive = Box::new(Keepalive {
            _instance_extensions: pointers(&device.instance_extensions),
            _device_extensions: pointers(&device.device_extensions),
            _owner: device.keepalive,
            lock_queue: device.lock_queue,
            unlock_queue: device.unlock_queue,
        });
        vk.enabled_inst_extensions = keepalive._instance_extensions.as_ptr();
        vk.nb_enabled_inst_extensions = keepalive._instance_extensions.len() as i32;
        vk.enabled_dev_extensions = keepalive._device_extensions.as_ptr();
        vk.nb_enabled_dev_extensions = keepalive._device_extensions.len() as i32;
        const GRAPHICS: u32 = 0x1;
        const COMPUTE_TRANSFER: u32 = 0x2 | 0x4;
        const VIDEO_DECODE: u32 = 0x20;
        const VIDEO_ENCODE: u32 = 0x40;
        // VK_VIDEO_CODEC_OPERATION_ENCODE_H264_BIT_KHR
        const ENCODE_H264: u32 = 0x10000;
        let encodes_h264 =
            device.encode_family.is_some() && device.encode_video_caps & ENCODE_H264 != 0;
        let families = [
            Some((device.graphics_family, GRAPHICS, 0)),
            Some((device.compute_family, COMPUTE_TRANSFER, 0)),
            Some((device.decode_family, VIDEO_DECODE, device.decode_video_caps)),
            device
                .encode_family
                .map(|f| (f, VIDEO_ENCODE, device.encode_video_caps)),
        ];
        for (index, flags, video_caps) in families.into_iter().flatten() {
            let used = &mut vk.qf[..vk.nb_qf as usize];
            let qf = match used.iter_mut().position(|qf| qf.idx == index as i32) {
                Some(i) => &mut used[i],
                None => {
                    vk.nb_qf += 1;
                    let qf = &mut vk.qf[vk.nb_qf as usize - 1];
                    qf.idx = index as i32;
                    qf.num = 1;
                    qf
                }
            };
            qf.flags = (qf.flags as u32 | flags) as _;
            qf.video_caps = (qf.video_caps as u32 | video_caps) as _;
        }
        ctx.user_opaque = Box::into_raw(keepalive) as *mut _;
        ctx.free = Some(free_keepalive);
        vk.lock_queue = Some(lock_queue);
        vk.unlock_queue = Some(unlock_queue);
        let ret = ffi::av_hwdevice_ctx_init(buf);
        if ret < 0 {
            ffi::av_buffer_unref(&mut buf);
            return Err(ffmpeg::Error::from(ret).into());
        }
        Ok(HwDevice::VulkanShared(SharedVulkanDevice(Arc::new(
            OwnedDeviceRef {
                device: buf,
                encodes_h264,
            },
        ))))
    }
}

/// A decoded frame left on the GPU (`Decoder::set_keep_on_gpu`): FFmpeg
/// will not reuse its surface while this exists.
pub struct HwFrame {
    frame: ffmpeg::frame::Video,
    pub width: u32,
    pub height: u32,
    /// The size `Decoder::set_max_size` asks for: scaling it is up to the
    /// consumer.
    pub target: (u32, u32),
    pub matrix: vv_core::ColorMatrix,
    pub full_range: bool,
}

// SAFETY: a refcounted AVFrame never written again; the Vulkan image's
// state is only touched under `lock_vulkan`.
unsafe impl Send for HwFrame {}
unsafe impl Sync for HwFrame {}

impl HwFrame {
    pub(crate) fn new(
        frame: &ffmpeg::frame::Video,
        target: (u32, u32),
        matrix: vv_core::ColorMatrix,
        full_range: bool,
    ) -> Self {
        Self {
            width: frame.width(),
            height: frame.height(),
            target,
            frame: reference(frame),
            matrix,
            full_range,
        }
    }

    /// P010 instead of NV12.
    pub fn ten_bit(&self) -> bool {
        single_vulkan_format(&self.frame) == Some(ffi::AVPixelFormat::AV_PIX_FMT_P010LE)
    }

    /// A new reference to the frame: `Video::clone` would allocate a
    /// software frame of the HW format.
    pub(crate) fn reference(&self) -> ffmpeg::frame::Video {
        reference(&self.frame)
    }

    /// The frame's single Vulkan image, locked against FFmpeg's threads
    /// until dropped. `None` if it is not a Vulkan frame of one image.
    pub fn lock_vulkan(&self) -> Option<VulkanImageLock<'_>> {
        // SAFETY: a valid frame; `data[0]` is an `AVVkFrame` for this format.
        unsafe {
            let raw = self.frame.as_ptr();
            if (*raw).format != ffi::AVPixelFormat::AV_PIX_FMT_VULKAN as i32 {
                return None;
            }
            let frames = (*(*raw).hw_frames_ctx).data as *mut ffi::AVHWFramesContext;
            let vkf = (*raw).data[0] as *mut ffi::AVVkFrame;
            if (*vkf).img[1] != 0 {
                return None;
            }
            let fc = &*((*frames).hwctx as *const ffi::AVVulkanFramesContext);
            (fc.lock_frame?)(frames, vkf);
            Some(VulkanImageLock {
                frames,
                vkf,
                _frame: std::marker::PhantomData,
            })
        }
    }
}

fn reference(frame: &ffmpeg::frame::Video) -> ffmpeg::frame::Video {
    let mut reference = ffmpeg::frame::Video::empty();
    // SAFETY: `reference` is blank, as `av_frame_ref` wants it.
    let ret = unsafe { ffi::av_frame_ref(reference.as_mut_ptr(), frame.as_ptr()) };
    assert!(ret >= 0, "av_frame_ref failed");
    reference
}

/// The state FFmpeg keeps of a frame's Vulkan image. Whoever submits work
/// on the image must wait for `semaphore` at `semaphore_value`, signal it
/// at the incremented value, and record the layout, access and queue
/// family it leaves the image in.
pub struct VulkanImageLock<'a> {
    frames: *mut ffi::AVHWFramesContext,
    vkf: *mut ffi::AVVkFrame,
    _frame: std::marker::PhantomData<&'a HwFrame>,
}

impl VulkanImageLock<'_> {
    pub fn state(&mut self) -> VulkanImageState<'_> {
        // SAFETY: locked, and borrowed for as long as the lock.
        let vkf = unsafe { &mut *self.vkf };
        VulkanImageState {
            image: vkf.img[0],
            layout: &mut vkf.layout[0],
            set_access: {
                let access = &mut vkf.access[0];
                // `VkAccessFlags` before FFmpeg 9, `VkAccessFlags2` since.
                Box::new(move |flags| *access = flags as _)
            },
            queue_family: &mut vkf.queue_family[0],
            semaphore: vkf.sem[0],
            semaphore_value: &mut vkf.sem_value[0],
        }
    }
}

/// See `VulkanImageLock`.
pub struct VulkanImageState<'a> {
    pub image: u64,
    /// `VkImageLayout`.
    pub layout: &'a mut i32,
    /// Records the `VkAccessFlags` the image is left with.
    pub set_access: Box<dyn FnMut(u64) + 'a>,
    /// `VK_QUEUE_FAMILY_IGNORED` for an image shared by all families.
    pub queue_family: &'a mut u32,
    pub semaphore: u64,
    pub semaphore_value: &'a mut u64,
}

impl Drop for VulkanImageLock<'_> {
    fn drop(&mut self) {
        // SAFETY: locked by `lock_vulkan` with the same context.
        unsafe {
            let fc = &*((*self.frames).hwctx as *const ffi::AVVulkanFramesContext);
            if let Some(unlock) = fc.unlock_frame {
                unlock(self.frames, self.vkf);
            }
        }
    }
}
