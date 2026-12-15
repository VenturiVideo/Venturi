//! Free video memory, from Vulkan's memory budget: WebGPU runs on Vulkan,
//! and the budget counts every process, unlike the ONNX Runtime backends.

use ash::vk;

/// Bytes free on the GPU the models run on, if Vulkan tells. Prefers a
/// discrete GPU, as the WebGPU adapter does.
pub fn free_bytes() -> Option<u64> {
    // SAFETY: loading the system's Vulkan loader, as wgpu does.
    let entry = unsafe { ash::Entry::load() }.ok()?;
    let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_1);
    let info = vk::InstanceCreateInfo::default().application_info(&app);
    // SAFETY: a plain instance with no layers or extensions.
    let instance = unsafe { entry.create_instance(&info, None) }.ok()?;
    let free = free_on_best_device(&instance);
    // SAFETY: nothing made from the instance outlives this call.
    unsafe { instance.destroy_instance(None) };
    free
}

fn free_on_best_device(instance: &ash::Instance) -> Option<u64> {
    // SAFETY: queries on a live instance.
    let devices = unsafe { instance.enumerate_physical_devices() }.ok()?;
    devices
        .into_iter()
        .filter(|&device| has_memory_budget(instance, device))
        .max_by_key(|&device| {
            // SAFETY: as above.
            let kind = unsafe { instance.get_physical_device_properties(device) }.device_type;
            match kind {
                vk::PhysicalDeviceType::DISCRETE_GPU => 2,
                vk::PhysicalDeviceType::INTEGRATED_GPU => 1,
                _ => 0,
            }
        })
        .map(|device| {
            let mut budget = vk::PhysicalDeviceMemoryBudgetPropertiesEXT::default();
            let mut properties =
                vk::PhysicalDeviceMemoryProperties2::default().push_next(&mut budget);
            // SAFETY: as above; the extension is supported.
            unsafe { instance.get_physical_device_memory_properties2(device, &mut properties) };
            let memory = properties.memory_properties;
            (0..memory.memory_heap_count as usize)
                .filter(|&i| {
                    memory.memory_heaps[i]
                        .flags
                        .contains(vk::MemoryHeapFlags::DEVICE_LOCAL)
                })
                .map(|i| budget.heap_budget[i].saturating_sub(budget.heap_usage[i]))
                .max()
                .unwrap_or(0)
        })
}

fn has_memory_budget(instance: &ash::Instance, device: vk::PhysicalDevice) -> bool {
    // SAFETY: as above.
    unsafe { instance.enumerate_device_extension_properties(device) }
        .unwrap_or_default()
        .iter()
        .any(|e| e.extension_name_as_c_str() == Ok(ash::ext::memory_budget::NAME))
}
