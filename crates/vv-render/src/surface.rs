//! wgpu fails a surface's reconfiguration if another thread submits while
//! it waits for the queue, and by default panics on that (#247). egui has
//! no hook to hold the preview's submits meanwhile.

const CONFIGURE_RACE: &str = "Failed to wait for GPU to come idle before reconfiguring the Surface";

/// Whether `error` is that failure: the surface then keeps its previous
/// configuration, and egui configures it again when it is out of date.
pub fn is_configure_race(error: &wgpu::Error) -> bool {
    let wgpu::Error::Validation { source, .. } = error else {
        return false;
    };
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(source.as_ref());
    while let Some(e) = cause {
        if e.to_string() == CONFIGURE_RACE {
            return true;
        }
        cause = e.source();
    }
    false
}

/// Errors of `device` panic as by default, except `is_configure_race`, after
/// which `retry` runs.
pub fn tolerate_configure_races(device: &wgpu::Device, retry: impl Fn() + Send + Sync + 'static) {
    device.on_uncaptured_error(std::sync::Arc::new(move |error| {
        if is_configure_race(&error) {
            eprintln!("surface reconfiguration raced a submit: retrying");
            retry();
        } else {
            panic!("wgpu error: {error}\n");
        }
    }));
}

#[cfg(test)]
#[path = "tests/surface.rs"]
mod tests;
