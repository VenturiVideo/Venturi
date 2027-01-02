//! A wgpu device FFmpeg's Vulkan decoders can share, so that their frames
//! reach the compositor without a round trip through system memory (#124).
//! The decoded image is copied on the GPU into two plane textures the
//! compositor samples like uploaded ones.
//!
//! wgpu has no Vulkan backend on macOS: there `open` finds no device, and
//! everything that needs one is unreachable.
#![cfg_attr(target_os = "macos", allow(dead_code, unused_imports))]

use ash::vk;
use ash::vk::Handle;
use std::collections::BTreeMap;
use std::ffi::{CStr, c_void};
use std::sync::{Arc, Mutex};
#[cfg(not(target_os = "macos"))]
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
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    /// `FrameImporter::import` stages semaphores for its next submit: with
    /// it, submit only through vv-render, whose submits take the same lock.
    /// Other submitters need `import_now`.
    pub queue: wgpu::Queue,
    pub handles: VulkanHandles,
    /// Also held by the device's `vkDeviceWaitIdle`.
    pub queue_locks: Arc<QueueLocks>,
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
    /// wgpu's, with its single queue.
    pub graphics_family: u32,
    /// For FFmpeg's compute and transfers, which it submits even just to
    /// allocate a frame: eframe submits and presents on wgpu's queue without
    /// `lock_queue`. `graphics_family` where the GPU has no other.
    pub compute_family: u32,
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
    maintenance1: vk::PhysicalDeviceVideoMaintenance1FeaturesKHR<'static>,
}

// SAFETY: its pointers only point into the box itself.
unsafe impl Send for FeatureChain {}

impl FeatureChain {
    fn new(maintenance1: bool) -> Box<Self> {
        let mut chain = Box::new(Self {
            features: vk::PhysicalDeviceFeatures2::default(),
            v11: vk::PhysicalDeviceVulkan11Features::default(),
            v12: vk::PhysicalDeviceVulkan12Features::default().timeline_semaphore(true),
            v13: vk::PhysicalDeviceVulkan13Features::default().synchronization2(true),
            maintenance1: vk::PhysicalDeviceVideoMaintenance1FeaturesKHR::default()
                .video_maintenance1(true),
        });
        if maintenance1 {
            chain.v13.p_next = &mut chain.maintenance1 as *mut _ as *mut c_void;
        }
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

/// The lock of each queue of a `VideoDevice`, one per family: wgpu's is
/// `WGPU_QUEUE`.
pub struct QueueLocks {
    wgpu_family: u32,
    others: BTreeMap<u32, QueueLock>,
}

impl QueueLocks {
    fn new(wgpu_family: u32, families: impl IntoIterator<Item = u32>) -> Self {
        Self {
            wgpu_family,
            others: families
                .into_iter()
                .filter(|&f| f != wgpu_family)
                .map(|f| (f, QueueLock::new()))
                .collect(),
        }
    }

    fn get(&self, family: u32) -> &QueueLock {
        if family == self.wgpu_family {
            &WGPU_QUEUE
        } else {
            &self.others[&family]
        }
    }

    pub fn lock(&self, family: u32) {
        self.get(family).lock();
    }

    pub fn unlock(&self, family: u32) {
        self.get(family).unlock();
    }

    /// Keeps every queue of the device idle, even one never used yet, for
    /// what waits on the whole device (`vkDeviceWaitIdle`).
    pub fn lock_all(&self) -> AllQueues<'_> {
        WGPU_QUEUE.lock();
        self.others.values().for_each(QueueLock::lock);
        AllQueues(self)
    }
}

/// Every queue of a device, locked until dropped.
pub struct AllQueues<'a>(&'a QueueLocks);

impl Drop for AllQueues<'_> {
    fn drop(&mut self) {
        self.0.others.values().for_each(QueueLock::unlock);
        WGPU_QUEUE.unlock();
    }
}

/// wgpu waits for the whole device before it reconfigures or drops a
/// window's surface. Vulkan forbids any submit meanwhile, and FFmpeg's hung
/// NVIDIA's driver (#247): wgpu's `vkDeviceWaitIdle` holds every queue. So
/// does its `vkCreateSwapchainKHR`, where that driver hangs too.
struct WaitIdleHook {
    device: vk::Device,
    wait_idle: vk::PFN_vkDeviceWaitIdle,
    create_swapchain: Option<vk::PFN_vkCreateSwapchainKHR>,
    queues: std::sync::Weak<QueueLocks>,
}

static WAIT_IDLE_HOOKS: Mutex<Vec<WaitIdleHook>> = Mutex::new(Vec::new());

fn hook_wait_idle(
    device: vk::Device,
    wait_idle: vk::PFN_vkDeviceWaitIdle,
    create_swapchain: Option<vk::PFN_vkCreateSwapchainKHR>,
    queues: &Arc<QueueLocks>,
) {
    let mut hooks = WAIT_IDLE_HOOKS.lock().unwrap();
    hooks.retain(|h| h.queues.strong_count() > 0);
    hooks.push(WaitIdleHook {
        device,
        wait_idle,
        create_swapchain,
        queues: Arc::downgrade(queues),
    });
}

unsafe extern "system" fn device_wait_idle(device: vk::Device) -> vk::Result {
    let (wait_idle, queues) = {
        let hooks = WAIT_IDLE_HOOKS.lock().unwrap();
        // The latest: a destroyed device's handle can be reused.
        let hook = hooks
            .iter()
            .rev()
            .find(|h| h.device == device)
            .expect("only devices of `open` load this");
        (hook.wait_idle, hook.queues.upgrade())
    };
    let _idle = queues.as_deref().map(QueueLocks::lock_all);
    // SAFETY: the driver's function, for the device it was loaded for.
    unsafe { wait_idle(device) }
}

#[cfg(not(target_os = "macos"))]
unsafe extern "system" fn create_swapchain(
    device: vk::Device,
    info: *const vk::SwapchainCreateInfoKHR<'_>,
    allocator: *const vk::AllocationCallbacks<'_>,
    swapchain: *mut vk::SwapchainKHR,
) -> vk::Result {
    let (create, queues) = {
        let hooks = WAIT_IDLE_HOOKS.lock().unwrap();
        let hook = hooks.iter().rev().find(|h| h.device == device);
        let hook = hook.expect("only hooked devices load this");
        (hook.create_swapchain.unwrap(), hook.queues.upgrade())
    };
    let _idle = queues.as_deref().map(QueueLocks::lock_all);
    // SAFETY: the driver's function, with its caller's arguments.
    unsafe { create(device, info, allocator, swapchain) }
}

#[cfg(not(target_os = "macos"))]
static GET_DEVICE_PROC_ADDR: std::sync::OnceLock<vk::PFN_vkGetDeviceProcAddr> =
    std::sync::OnceLock::new();

#[cfg(not(target_os = "macos"))]
unsafe extern "system" fn get_device_proc_addr(
    device: vk::Device,
    name: *const std::ffi::c_char,
) -> vk::PFN_vkVoidFunction {
    // SAFETY: the loader's function, with its caller's arguments.
    let found = unsafe { GET_DEVICE_PROC_ADDR.get().unwrap()(device, name) };
    // SAFETY: a C string, as Vulkan asks.
    if unsafe { CStr::from_ptr(name) } != c"vkCreateSwapchainKHR" {
        return found;
    }
    let hooks = WAIT_IDLE_HOOKS.lock().unwrap();
    if !hooks
        .iter()
        .any(|h| h.device == device && h.create_swapchain.is_some())
    {
        return found;
    }
    // SAFETY: what Vulkan does with every function pointer.
    Some(unsafe {
        std::mem::transmute::<vk::PFN_vkCreateSwapchainKHR, unsafe extern "system" fn()>(
            create_swapchain,
        )
    })
}

/// `instance`, with a `vkGetDeviceProcAddr` that lets `create_swapchain`
/// in: wgpu loads the swapchain's functions through the instance.
#[cfg(not(target_os = "macos"))]
fn hook_instance(instance: wgpu::Instance) -> Option<wgpu::Instance> {
    // SAFETY: only read, and kept alive by the drop callback below.
    let hal = unsafe { instance.as_hal::<Vulkan>() }?;
    let shared = hal.shared_instance();
    let entry = shared.entry().clone();
    let handle = shared.raw_instance().handle();
    let original = shared.raw_instance().fp_v1_0().get_device_proc_addr;
    GET_DEVICE_PROC_ADDR.get_or_init(|| original);
    // SAFETY: every other pointer is the loader's, by its name.
    let raw = unsafe {
        ash::Instance::load_with(
            |name| {
                if name == c"vkGetDeviceProcAddr" {
                    get_device_proc_addr as vk::PFN_vkGetDeviceProcAddr as *const c_void
                } else {
                    (entry.static_fn().get_instance_proc_addr)(handle, name.as_ptr())
                        .map_or(std::ptr::null(), |f| f as *const c_void)
                }
            },
            handle,
        )
    };
    // SAFETY: only enumerates.
    let optimus = unsafe { entry.enumerate_instance_layer_properties() }
        .unwrap_or_default()
        .iter()
        .any(|l| l.layer_name_as_c_str() == Ok(c"VK_LAYER_NV_optimus"));
    let version = shared.instance_api_version();
    let extensions = shared.extensions().to_vec();
    // SAFETY: wgpu's own instance, alive until the callback drops it.
    let hooked = unsafe {
        wgpu::hal::vulkan::Instance::from_raw(
            entry,
            raw,
            version,
            0,
            None,
            extensions,
            wgpu::InstanceFlags::default(),
            Default::default(),
            optimus,
            Some(Box::new(move || drop(instance))),
        )
    }
    .ok()?;
    // SAFETY: a valid instance of this backend.
    Some(unsafe { wgpu::Instance::from_hal::<Vulkan>(hooked) })
}

/// `device`'s functions, with `vkDeviceWaitIdle` holding `queues`.
///
/// # Safety
/// `device` must be a live device of `instance`.
#[cfg(not(target_os = "macos"))]
unsafe fn load_device(
    instance: &ash::Instance,
    device: vk::Device,
    queues: &Arc<QueueLocks>,
) -> ash::Device {
    let get_device_proc_addr = instance.fp_v1_0().get_device_proc_addr;
    let load = |name: &CStr| {
        // SAFETY: a live device of this instance.
        unsafe { get_device_proc_addr(device, name.as_ptr()) }
            .map_or(std::ptr::null(), |f| f as *const c_void)
    };
    let wait_idle = load(c"vkDeviceWaitIdle");
    assert!(!wait_idle.is_null(), "a core function");
    // SAFETY: the driver's `vkDeviceWaitIdle`.
    let wait_idle =
        unsafe { std::mem::transmute::<*const c_void, vk::PFN_vkDeviceWaitIdle>(wait_idle) };
    let swapchain = load(c"vkCreateSwapchainKHR");
    // SAFETY: the driver's `vkCreateSwapchainKHR`, or null without the extension.
    let swapchain = unsafe {
        std::mem::transmute::<*const c_void, Option<vk::PFN_vkCreateSwapchainKHR>>(swapchain)
    };
    hook_wait_idle(device, wait_idle, swapchain, queues);
    let hooked = device_wait_idle as vk::PFN_vkDeviceWaitIdle as *const c_void;
    // SAFETY: every other pointer is the driver's, by its name.
    unsafe {
        ash::Device::load_with(
            |name| {
                if name == c"vkDeviceWaitIdle" {
                    hooked
                } else {
                    load(name)
                }
            },
            device,
        )
    }
}

fn separate_compute_family(families: &[vk::QueueFamilyProperties], graphics_family: u32) -> u32 {
    let others = || {
        (0..families.len() as u32).filter(|&i| {
            i != graphics_family
                && families[i as usize]
                    .queue_flags
                    .contains(vk::QueueFlags::COMPUTE)
        })
    };
    others()
        .find(|&i| {
            !families[i as usize]
                .queue_flags
                .contains(vk::QueueFlags::GRAPHICS)
        })
        .or_else(|| others().next())
        .unwrap_or(graphics_family)
}

/// Opens the adapter whose name contains `adapter_name` (else the default
/// one) with Vulkan video decode. `None`, saying why on stderr, where it
/// has none.
#[cfg(not(target_os = "macos"))]
pub fn open(adapter_name: Option<&str>) -> Option<VideoDevice> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let instance = hook_instance(instance)?;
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
    let compute_family = separate_compute_family(&families, graphics_family);

    // FFmpeg uses the extension's image flags when the extension is there,
    // which are invalid without the feature.
    let maintenance1 = supports(ash::khr::video_maintenance1::NAME) && {
        let mut feature = vk::PhysicalDeviceVideoMaintenance1FeaturesKHR::default();
        let mut features = vk::PhysicalDeviceFeatures2::default().push_next(&mut feature);
        // SAFETY: a physical device of this instance.
        unsafe { raw_instance.get_physical_device_features2(physical, &mut features) };
        feature.video_maintenance1 == vk::TRUE
    };
    let extra: Vec<&'static CStr> = VIDEO_EXTENSIONS
        .into_iter()
        .filter(|e| supports(e))
        .filter(|&e| maintenance1 || e != ash::khr::video_maintenance1::NAME)
        .collect();
    let extra_families: Vec<u32> = [Some(compute_family), Some(decode_family), encode_family]
        .into_iter()
        .flatten()
        .collect();

    // What `open_with_callback` does, but for `load_device`.
    let features = adapter.features() & wgpu::Features::TEXTURE_FORMAT_NV12;
    let mut enabled = hal_adapter.required_device_extensions(features);
    for ext in extra {
        if !enabled.contains(&ext) {
            enabled.push(ext);
        }
    }
    let mut device_features = hal_adapter.physical_device_features(&enabled, features);
    let mut queue_infos = vec![
        vk::DeviceQueueCreateInfo::default()
            .queue_family_index(graphics_family)
            .queue_priorities(&PRIORITY),
    ];
    for &family in &extra_families {
        if queue_infos.iter().all(|q| q.queue_family_index != family) {
            queue_infos.push(
                vk::DeviceQueueCreateInfo::default()
                    .queue_family_index(family)
                    .queue_priorities(&PRIORITY),
            );
        }
    }
    let extension_names: Vec<_> = enabled.iter().map(|e| e.as_ptr()).collect();
    let mut sync2 = vk::PhysicalDeviceSynchronization2Features::default().synchronization2(true);
    let mut maintenance1_feature =
        vk::PhysicalDeviceVideoMaintenance1FeaturesKHR::default().video_maintenance1(true);
    let mut info = vk::DeviceCreateInfo::default()
        .queue_create_infos(&queue_infos)
        .enabled_extension_names(&extension_names)
        .push_next(&mut sync2);
    if maintenance1 {
        info = info.push_next(&mut maintenance1_feature);
    }
    let info = device_features.add_to_device_create(info);
    // SAFETY: only extensions, queues and features the adapter reported.
    let Ok(created) = (unsafe { raw_instance.create_device(physical, &info, None) }) else {
        return unavailable("device creation failed");
    };
    let queue_locks = Arc::new(QueueLocks::new(graphics_family, extra_families));
    // SAFETY: just created on this instance.
    let raw_device = unsafe { load_device(raw_instance, created.handle(), &queue_locks) };
    let limits = crate::device_limits(&adapter);
    // The device and queue can outlive VideoDevice. A second open must not
    // prune their hooks while wgpu still uses the first raw device.
    struct DeviceOwner {
        raw: ash::Device,
        _instance: wgpu::Instance,
        _queues: Arc<QueueLocks>,
    }

    impl Drop for DeviceOwner {
        fn drop(&mut self) {
            // SAFETY: the HAL callback transfers destruction to us and runs
            // after the last user. This also covers a failed HAL import.
            unsafe { self.raw.destroy_device(None) };
        }
    }

    let owner = DeviceOwner {
        raw: created,
        _instance: instance.clone(),
        _queues: queue_locks.clone(),
    };
    // SAFETY: the same enabled extensions and features, with the original
    // device and its parent held until the HAL releases them.
    let open = unsafe {
        hal_adapter.device_from_raw(
            raw_device,
            Some(Box::new(move || drop(owner))),
            &enabled,
            features,
            &limits,
            &wgpu::MemoryHints::Performance,
            graphics_family,
            0,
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
    // SAFETY: `open` comes from this adapter, with the features asked here.
    let (device, queue) = unsafe {
        adapter.create_device_from_hal::<Vulkan>(
            open,
            &wgpu::DeviceDescriptor {
                label: Some("vv-render video device"),
                required_features: adapter.features() & wgpu::Features::TEXTURE_FORMAT_NV12,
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
        instance,
        adapter,
        device,
        queue,
        queue_locks,
        handles: VulkanHandles {
            get_instance_proc_addr,
            instance: instance_handle,
            physical_device: physical.as_raw(),
            device: device_handle,
            instance_extensions,
            device_extensions: enabled,
            features: FeatureChain::new(maintenance1),
            graphics_family,
            compute_family,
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

/// Plane pairs kept for reuse: the preview's cache returns them by the
/// dozen, possibly at a size no longer asked for.
const POOLED_PLANES: usize = 8;

impl Drop for GpuYuvFrame {
    fn drop(&mut self) {
        if let Some(planes) = self.planes.take() {
            let mut pool = self.pool.lock().unwrap();
            if pool.len() < POOLED_PLANES {
                pool.push(planes);
            }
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
    /// When set, the export holds it around the decoder calls (FFmpeg's
    /// decode submits) and around each composition, which then never overlap.
    pub decode_exclusion: Option<Arc<Mutex<()>>>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    raw: ash::Device,
    family: u32,
    pool: Arc<Mutex<Vec<(wgpu::Texture, wgpu::Texture)>>>,
    scaler: std::sync::OnceLock<Scaler>,
    completer: std::sync::OnceLock<Mutex<std::sync::mpsc::Sender<Completion>>>,
}

/// An `import_now` whose semaphore value the host signals once the
/// submission is done: FFmpeg waits for it before touching the image again.
struct Completion {
    index: wgpu::SubmissionIndex,
    semaphore: vk::Semaphore,
    value: u64,
    _keepalive: Box<dyn Send>,
}

/// Box filter from the planes of an NV12 image into smaller ones.
struct Scaler {
    layout: wgpu::BindGroupLayout,
    y: wgpu::RenderPipeline,
    uv: wgpu::RenderPipeline,
}

const SCALER_WGSL: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
// Source pixels per target pixel; the source size.
@group(0) @binding(1) var<uniform> params: vec4f;

@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(p * 2.0 - 1.0, 0.0, 1.0);
}

// Mean of the source pixels whose centers fall in the target pixel.
@fragment fn fs(@builtin(position) p: vec4f) -> @location(0) vec4f {
    let scale = params.xy;
    let size = vec2i(params.zw);
    let lo = vec2i(ceil(floor(p.xy) * scale - 0.5));
    let hi = max(vec2i(ceil((floor(p.xy) + 1.0) * scale - 0.5)), lo + 1);
    var sum = vec4f(0.0);
    for (var y = lo.y; y < min(hi.y, lo.y + 8); y++) {
        for (var x = lo.x; x < min(hi.x, lo.x + 8); x++) {
            sum += textureLoad(src, clamp(vec2i(x, y), vec2i(0), size - 1), 0);
        }
    }
    let n = f32((min(hi.x, lo.x + 8) - lo.x) * (min(hi.y, lo.y + 8) - lo.y));
    return sum / n;
}
"#;

impl Scaler {
    fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("vv-render plane scaler"),
            source: wgpu::ShaderSource::Wgsl(SCALER_WGSL.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("vv-render plane scaler"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("vv-render plane scaler"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("vv-render plane scaler"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into())],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            y: pipeline(wgpu::TextureFormat::R8Unorm),
            uv: pipeline(wgpu::TextureFormat::Rg8Unorm),
            layout,
        }
    }
}

impl FrameImporter {
    #[cfg(not(target_os = "macos"))]
    pub fn new(video: &VideoDevice) -> Self {
        // SAFETY: only reading handles.
        let hal_device = unsafe { video.device.as_hal::<Vulkan>() }.unwrap();
        let family = hal_device.queue_family_index();
        Self {
            queue_locks: video.queue_locks.clone(),
            decode_exclusion: None,
            device: video.device.clone(),
            queue: video.queue.clone(),
            raw: hal_device.raw_device().clone(),
            family,
            pool: Default::default(),
            scaler: Default::default(),
            completer: Default::default(),
        }
    }

    fn complete(&self, completion: Completion) {
        let sender = self.completer.get_or_init(|| {
            let (tx, rx) = std::sync::mpsc::channel::<Completion>();
            let (device, raw) = (self.device.clone(), self.raw.clone());
            std::thread::Builder::new()
                .name("vv-render import completer".into())
                .spawn(move || {
                    for c in rx {
                        let _ = device.poll(wgpu::PollType::Wait {
                            submission_index: Some(c.index),
                            timeout: None,
                        });
                        // SAFETY: FFmpeg's timeline semaphore, below `value` until now.
                        let _ = unsafe {
                            raw.signal_semaphore(
                                &vk::SemaphoreSignalInfo::default()
                                    .semaphore(c.semaphore)
                                    .value(c.value),
                            )
                        };
                    }
                })
                .expect("spawning the import completer");
            Mutex::new(tx)
        });
        let _ = sender.lock().unwrap().send(completion);
    }

    /// Like `import`, scaled down to `target` (at most the frame's size),
    /// without staging semaphores on the queue, whose other users (the
    /// UI's) may submit meanwhile: it waits for the decode on the CPU, and
    /// the host signals the semaphore value it leaves once the copy is done,
    /// keeping `keepalive` until then.
    ///
    /// # Safety
    /// As `import`.
    #[cfg(not(target_os = "macos"))]
    pub unsafe fn import_now(
        &self,
        image: ExternalImage,
        size: (u32, u32),
        target: (u32, u32),
        matrix: vv_core::ColorMatrix,
        full_range: bool,
        keepalive: Box<dyn Send>,
    ) -> Result<GpuYuvFrame, vk::Result> {
        let semaphore = vk::Semaphore::from_raw(image.semaphore);
        let values = [*image.semaphore_value];
        // SAFETY: FFmpeg's timeline semaphore, of this device.
        unsafe {
            self.raw.wait_semaphores(
                &vk::SemaphoreWaitInfo::default()
                    .semaphores(std::slice::from_ref(&semaphore))
                    .values(&values),
                u64::MAX,
            )
        }?;
        let scaler = self.scaler.get_or_init(|| Scaler::new(&self.device));
        let (width, height) = size;
        let (tw, th) = (target.0.clamp(1, width), target.1.clamp(1, height));
        let (y, uv) = self.planes(tw, th);
        let wrapped_size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        // SAFETY: the caller's image, alive and untouched by FFmpeg until
        // this returns; wgpu never destroys it (drop callback, external
        // memory) and believes it in RESOURCE, where the barrier below puts it.
        let source = unsafe {
            let hal_texture = self.device.as_hal::<Vulkan>().unwrap().texture_from_raw(
                vk::Image::from_raw(image.image),
                &wgpu::hal::TextureDescriptor {
                    label: Some("vv-render decoded image"),
                    size: wrapped_size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::NV12,
                    usage: wgpu::TextureUses::RESOURCE,
                    memory_flags: wgpu::hal::MemoryFlags::empty(),
                    view_formats: vec![],
                },
                Some(Box::new(|| {})),
                wgpu::hal::vulkan::TextureMemory::External,
            );
            self.device.create_texture_from_hal::<Vulkan>(
                hal_texture,
                &wgpu::TextureDescriptor {
                    label: Some("vv-render decoded image"),
                    size: wrapped_size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::NV12,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::TextureUses::RESOURCE,
            )
        };

        let owner = *image.queue_family;
        let (src_family, dst_family) = if owner == vk::QUEUE_FAMILY_IGNORED {
            (vk::QUEUE_FAMILY_IGNORED, vk::QUEUE_FAMILY_IGNORED)
        } else {
            (owner, self.family)
        };
        let read_layout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        let barrier = vk::ImageMemoryBarrier::default()
            .image(vk::Image::from_raw(image.image))
            .old_layout(vk::ImageLayout::from_raw(*image.layout))
            .new_layout(read_layout)
            .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
            .dst_access_mask(vk::AccessFlags::SHADER_READ)
            .src_queue_family_index(src_family)
            .dst_queue_family_index(dst_family)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1),
            );
        let mut transition = self.device.create_command_encoder(&Default::default());
        // SAFETY: a barrier on the caller's image, in its own command buffer
        // (raw commands may not share an encoder with wgpu's).
        unsafe {
            transition.as_hal_mut::<Vulkan, _, _>(|encoder| {
                self.raw.cmd_pipeline_barrier(
                    encoder.unwrap().raw_handle(),
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::PipelineStageFlags::FRAGMENT_SHADER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[barrier],
                );
            });
        }
        let mut passes = self.device.create_command_encoder(&Default::default());
        let planes = [
            (
                &y,
                &scaler.y,
                wgpu::TextureAspect::Plane0,
                wgpu::TextureFormat::R8Unorm,
                (width, height),
            ),
            (
                &uv,
                &scaler.uv,
                wgpu::TextureAspect::Plane1,
                wgpu::TextureFormat::Rg8Unorm,
                (width.div_ceil(2), height.div_ceil(2)),
            ),
        ];
        for (target, pipeline, aspect, format, (sw, sh)) in planes {
            let view = source.create_view(&wgpu::TextureViewDescriptor {
                format: Some(format),
                aspect,
                ..Default::default()
            });
            let params = [
                sw as f32 / target.width() as f32,
                sh as f32 / target.height() as f32,
                sw as f32,
                sh as f32,
            ];
            let buffer = wgpu::util::DeviceExt::create_buffer_init(
                &self.device,
                &wgpu::util::BufferInitDescriptor {
                    label: Some("vv-render plane scaler"),
                    contents: &params.map(f32::to_ne_bytes).concat(),
                    usage: wgpu::BufferUsages::UNIFORM,
                },
            );
            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("vv-render plane scaler"),
                layout: &scaler.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: buffer.as_entire_binding(),
                    },
                ],
            });
            let target_view = target.create_view(&Default::default());
            let mut pass = passes.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("vv-render plane scaler"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        let index = crate::submit(&self.queue, [transition.finish(), passes.finish()]);
        drop(source);
        *image.semaphore_value += 1;
        self.complete(Completion {
            index,
            semaphore,
            value: *image.semaphore_value,
            _keepalive: keepalive,
        });
        *image.layout = read_layout.as_raw();
        let mut image = image;
        (image.set_access)(vk::AccessFlags::SHADER_READ.as_raw().into());
        if dst_family != vk::QUEUE_FAMILY_IGNORED {
            *image.queue_family = dst_family;
        }
        Ok(GpuYuvFrame {
            planes: Some((y, uv)),
            pool: self.pool.clone(),
            matrix,
            full_range,
        })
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
                usage: wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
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
    /// `image` must be such an image of this device, shared by its queue
    /// families or owned by this one (no release is done), its state as
    /// given, and stay alive until the copy is done (its semaphore says when).
    #[cfg(not(target_os = "macos"))]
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
    #[cfg(not(target_os = "macos"))]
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

#[cfg(target_os = "macos")]
pub fn open(_adapter_name: Option<&str>) -> Option<VideoDevice> {
    None
}

#[cfg(target_os = "macos")]
impl FrameImporter {
    pub fn new(_video: &VideoDevice) -> Self {
        unreachable!("no VideoDevice on macOS")
    }

    /// # Safety
    /// Never called: there is no `FrameImporter` on macOS.
    pub unsafe fn import_now(
        &self,
        _image: ExternalImage,
        _size: (u32, u32),
        _target: (u32, u32),
        _matrix: vv_core::ColorMatrix,
        _full_range: bool,
        _keepalive: Box<dyn Send>,
    ) -> Result<GpuYuvFrame, vk::Result> {
        unreachable!("no FrameImporter on macOS")
    }

    /// # Safety
    /// Never called: there is no `FrameImporter` on macOS.
    pub unsafe fn import(
        &self,
        _image: ExternalImage,
        _width: u32,
        _height: u32,
        _matrix: vv_core::ColorMatrix,
        _full_range: bool,
    ) -> GpuYuvFrame {
        unreachable!("no FrameImporter on macOS")
    }
}

#[cfg(target_os = "macos")]
impl Nv12Writer {
    /// # Safety
    /// Never called: there is no `FrameImporter` on macOS.
    pub unsafe fn write(
        &self,
        _nv12: &wgpu::Buffer,
        _image: ExternalImage,
        _width: u32,
        _height: u32,
    ) {
        unreachable!("no FrameImporter on macOS")
    }
}

#[cfg(test)]
#[path = "tests/video_interop.rs"]
mod tests;
