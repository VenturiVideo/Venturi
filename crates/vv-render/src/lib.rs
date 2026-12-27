//! GPU compositor (wgpu) and title rasterization, see
//! ARCHITECTURE.md § GPU compositing.

pub mod compositor;
pub mod scopes;
mod smooth_cut;
pub mod text;
pub mod video_interop;

pub use compositor::{
    Compositor, Layer, LayerContent, OutputFrame, PooledTexture, YuvChroma, YuvFrame,
    device_limits, fit_output_size, take_copy_time,
};
pub use scopes::{ScopeKind, Scopes};
pub use video_interop::GpuYuvFrame;
/// Re-exported: whoever owns a texture for `LayerContent::Texture` must use the
/// same wgpu version as the compositor.
pub use wgpu;

/// `WGPU_BACKEND` wins; otherwise DX12 on Windows, where some Intel
/// Vulkan drivers crash natively in `request_device`.
pub fn backends() -> wgpu::Backends {
    wgpu::Backends::from_env().unwrap_or(if cfg!(windows) {
        wgpu::Backends::DX12 | wgpu::Backends::GL
    } else {
        wgpu::Backends::PRIMARY | wgpu::Backends::GL
    })
}

/// Holds `video_interop::WGPU_QUEUE`: FFmpeg may submit to the same queue
/// from its threads, and `video_interop` stages semaphores for the
/// queue's next submit, which must be its own.
pub(crate) struct Submitting;

impl Submitting {
    pub(crate) fn new() -> Self {
        video_interop::WGPU_QUEUE.lock();
        Self
    }
}

impl Drop for Submitting {
    fn drop(&mut self) {
        video_interop::WGPU_QUEUE.unlock();
    }
}

/// Every submit of this crate goes through here.
pub(crate) fn submit(
    queue: &wgpu::Queue,
    buffers: impl IntoIterator<Item = wgpu::CommandBuffer>,
) -> wgpu::SubmissionIndex {
    let _submitting = Submitting::new();
    queue.submit(buffers)
}

/// The Vulkan adapters of the machine, without opening them.
pub fn vulkan_adapters() -> Vec<wgpu::AdapterInfo> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
        .iter()
        .map(|adapter| adapter.get_info())
        .collect()
}
