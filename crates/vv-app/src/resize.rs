//! egui takes a window's new size even when wgpu could not give it to the
//! surface (`vv_render::surface`), and the next frame would then not fit:
//! such a resize is sent again before anything is painted.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, OnceLock, Weak};
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowId};

const MAX_RETRIES: usize = 20;

#[derive(Default)]
pub struct LostRace {
    pub window: OnceLock<Weak<Window>>,
    /// Set by each configuration that lost the race.
    pub raced: AtomicBool,
}

pub struct RetryResize<'a> {
    pub app: eframe::EframeWinitApplication<'a>,
    pub lost: Arc<LostRace>,
}

impl ApplicationHandler<eframe::UserEvent> for RetryResize<'_> {
    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        self.app.window_event(event_loop, id, event);
        // Not only after `Resized`: on Wayland eframe also resizes the surface
        // after a paint, for a size the app itself asked for.
        for _ in 0..MAX_RETRIES {
            if !self.lost.raced.swap(false, Relaxed) {
                break;
            }
            let Some(window) = self.lost.window.get().and_then(Weak::upgrade) else {
                break;
            };
            let resized = WindowEvent::Resized(window.inner_size());
            self.app.window_event(event_loop, window.id(), resized);
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.app.resumed(event_loop);
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        self.app.new_events(event_loop, cause);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: eframe::UserEvent) {
        self.app.user_event(event_loop, event);
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        self.app.device_event(event_loop, id, event);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.app.about_to_wait(event_loop);
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.app.suspended(event_loop);
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        self.app.exiting(event_loop);
    }

    fn memory_warning(&mut self, event_loop: &ActiveEventLoop) {
        self.app.memory_warning(event_loop);
    }
}
