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

fn try_lock(lock: &QueueLock) -> bool {
    let mut locked = lock.locked.lock().unwrap();
    !std::mem::replace(&mut *locked, true)
}

#[test]
fn lock_all_covers_queues_never_used_before() {
    let locks = QueueLocks::new(0, [2, 3, 3, 0]);
    let all = locks.lock_all();
    for family in [0, 2, 3] {
        assert!(!try_lock(locks.get(family)), "family {family} is free");
    }
    drop(all);
    for family in [0, 2, 3] {
        assert!(try_lock(locks.get(family)), "family {family} is held");
        locks.unlock(family);
    }
}

#[test]
fn lock_all_waits_for_a_submit_in_progress() {
    let locks = Arc::new(QueueLocks::new(0, [2]));
    locks.lock(2);
    let (tx, rx) = std::sync::mpsc::channel();
    let waiting = std::thread::spawn({
        let locks = locks.clone();
        move || {
            let _all = locks.lock_all();
            tx.send(()).unwrap();
        }
    });
    let short = std::time::Duration::from_millis(50);
    assert!(rx.recv_timeout(short).is_err());
    locks.unlock(2);
    waiting.join().unwrap();
    assert!(rx.try_recv().is_ok());
}

static HOOKED_QUEUES: std::sync::OnceLock<Arc<QueueLocks>> = std::sync::OnceLock::new();

unsafe extern "system" fn driver_wait_idle(_: vk::Device) -> vk::Result {
    let locks = HOOKED_QUEUES.get().unwrap();
    if try_lock(locks.get(5)) {
        locks.unlock(5);
        vk::Result::ERROR_UNKNOWN
    } else {
        vk::Result::SUCCESS
    }
}

#[test]
fn the_driver_waits_for_the_device_with_every_queue_held() {
    let locks = HOOKED_QUEUES.get_or_init(|| Arc::new(QueueLocks::new(0, [5])));
    let device = vk::Device::from_raw(0x5ee);
    hook_wait_idle(device, driver_wait_idle, None, locks);
    assert_eq!(unsafe { device_wait_idle(device) }, vk::Result::SUCCESS);
    assert!(try_lock(locks.get(5)), "released after the wait");
    locks.unlock(5);
}

#[cfg(not(target_os = "macos"))]
#[test]
fn opening_a_second_device_preserves_the_hook_for_retained_handles() {
    let Some(first) = open(None) else {
        return;
    };
    let raw = vk::Device::from_raw(first.handles.device);
    let device = first.device.clone();
    let queue = first.queue.clone();
    let locks = Arc::downgrade(&first.queue_locks);
    drop(first);
    // Check before opening another device. Losing this entry could abort
    // inside the Vulkan callback during teardown.
    assert!(locks.upgrade().is_some());
    let Some(second) = open(None) else {
        return;
    };
    let registered = WAIT_IDLE_HOOKS
        .lock()
        .unwrap()
        .iter()
        .any(|entry| entry.device == raw);
    assert!(registered);
    assert_eq!(unsafe { device_wait_idle(raw) }, vk::Result::SUCCESS);
    drop((device, queue));
    assert!(locks.upgrade().is_none());
    drop(second);
}
