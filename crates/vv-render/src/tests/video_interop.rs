use super::*;

fn compute_family_of(flags: &[vk::QueueFlags]) -> u32 {
    let families: Vec<_> = flags
        .iter()
        .map(|&f| vk::QueueFamilyProperties::default().queue_flags(f))
        .collect();
    separate_compute_family(&families, 0)
}

const UNIVERSAL: vk::QueueFlags =
    vk::QueueFlags::from_raw(vk::QueueFlags::GRAPHICS.as_raw() | vk::QueueFlags::COMPUTE.as_raw());

#[test]
fn a_compute_only_family_is_preferred() {
    let families = [UNIVERSAL, UNIVERSAL, vk::QueueFlags::COMPUTE];
    assert_eq!(compute_family_of(&families), 2);
}

#[test]
fn another_graphics_family_still_keeps_compute_off_the_ui_queue() {
    let families = [UNIVERSAL, vk::QueueFlags::TRANSFER, UNIVERSAL];
    assert_eq!(compute_family_of(&families), 2);
}

#[test]
fn the_graphics_family_is_the_last_resort() {
    let families = [UNIVERSAL, vk::QueueFlags::TRANSFER];
    assert_eq!(compute_family_of(&families), 0);
}
