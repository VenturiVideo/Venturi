use super::*;

#[test]
fn uri_list_yields_decoded_local_paths() {
    let list = b"# comment\r\nfile:///home/me/a%20b.mp4\r\nfile://localhost/tmp/%C3%A8.wav\r\nhttps://x/y\r\n";
    assert_eq!(
        parse_uri_list(list),
        vec![
            PathBuf::from("/home/me/a b.mp4"),
            PathBuf::from("/tmp/è.wav")
        ]
    );
}

fn surface(surface: u32, point: egui::Pos2) -> SurfacePoint {
    SurfacePoint { surface, point }
}

fn raw(viewport: egui::ViewportId, events: Vec<egui::Event>) -> egui::RawInput {
    let mut input = egui::RawInput {
        viewport_id: viewport,
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(300.0, 300.0),
        )),
        events,
        ..Default::default()
    };
    for id in [
        egui::ViewportId::ROOT,
        egui::ViewportId::from_hash_of("source"),
        egui::ViewportId::from_hash_of("target"),
    ] {
        input.viewports.insert(
            id,
            egui::ViewportInfo {
                parent: (id != egui::ViewportId::ROOT).then_some(egui::ViewportId::ROOT),
                ..Default::default()
            },
        );
    }
    input
}

fn button(point: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos: point,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    }
}

fn frame(ctx: &egui::Context, raw: egui::RawInput, mut show: impl FnMut(&mut egui::Ui)) {
    let mut output = ctx.run_ui(raw, |ui| show(ui));
    output.textures_delta.clear();
}

fn drop(ui: &mut egui::Ui) -> Option<Arc<crate::timeline_ui::Generator>> {
    ui.interact(ui.max_rect(), ui.id().with("drop"), egui::Sense::hover())
        .dnd_release_payload()
}

fn gesture(
    source: egui::ViewportId,
    target: egui::ViewportId,
    zoom: f32,
) -> (egui::Context, Arc<Mutex<PointerState>>) {
    let ctx = egui::Context::default();
    ctx.set_zoom_factor(zoom);
    let state = Arc::new(Mutex::new(PointerState::default()));
    state
        .lock()
        .unwrap()
        .press(7, surface(10, egui::pos2(10.0, 10.0)));
    let bind_state = state.clone();
    let pointer = PointerBridge {
        state: state.clone(),
        bind: Arc::new(move |token, generation| bind_state.lock().unwrap().bind(token, generation)),
        token: Arc::new(AtomicU64::new(1)),
    };
    ctx.add_plugin(crate::panel_drag::NativeDrag::with_wayland(pointer));
    frame(&ctx, raw(target, vec![]), |ui| {
        drop(ui);
    });
    let point = egui::pos2(10.0, 10.0);
    frame(
        &ctx,
        raw(
            source,
            vec![egui::Event::PointerMoved(point), button(point, true)],
        ),
        |ui| {
            egui::DragAndDrop::set_payload(ui.ctx(), crate::timeline_ui::Generator::SolidColor);
        },
    );
    (ctx, state)
}

fn release(state: &Mutex<PointerState>, target: Option<u32>) {
    let mut state = state.lock().unwrap();
    let generation = state.release(7).unwrap();
    state.leave(7, 10);
    if let Some(target) = target {
        state.enter(7, surface(target, egui::pos2(80.0, 120.0)));
    }
    state.finish_release(generation);
}

#[test]
fn wayland_drop_delivers_once_without_desktop_coordinates_in_each_viewport_direction() {
    let source = egui::ViewportId::from_hash_of("source");
    let target = egui::ViewportId::from_hash_of("target");
    for (source, target) in [
        (source, egui::ViewportId::ROOT),
        (egui::ViewportId::ROOT, target),
        (source, target),
    ] {
        for zoom in [1.0, 2.0] {
            let (ctx, state) = gesture(source, target, zoom);
            release(&state, Some(20));
            frame(
                &ctx,
                raw(
                    source,
                    vec![
                        button(egui::pos2(900.0, 100.0), false),
                        egui::Event::PointerGone,
                    ],
                ),
                |_| {},
            );
            let point = egui::pos2(80.0, 120.0) / zoom;
            frame(&ctx, raw(target, vec![]), |ui| {
                drop(ui);
            });
            frame(
                &ctx,
                raw(target, vec![egui::Event::PointerMoved(point)]),
                |ui| {
                    assert_eq!(ui.input(|i| i.pointer.interact_pos()), Some(point));
                    assert_eq!(
                        drop(ui).as_deref(),
                        Some(&crate::timeline_ui::Generator::SolidColor),
                        "source={source:?}, target={target:?}, zoom={zoom}, released={}, payload={}",
                        ui.input(|i| i.pointer.any_released()),
                        egui::DragAndDrop::has_any_payload(ui.ctx())
                    );
                },
            );
            frame(&ctx, raw(target, vec![]), |ui| {
                assert!(!ui.input(|i| i.pointer.any_released()));
                assert!(drop(ui).is_none());
            });
        }
    }
}

#[test]
fn wayland_drop_waits_for_the_native_release_barrier_after_destination_input() {
    let source = egui::ViewportId::from_hash_of("source");
    let target = egui::ViewportId::ROOT;
    let (ctx, state) = gesture(source, target, 1.0);
    let generation = {
        let mut state = state.lock().unwrap();
        let generation = state.release(7).unwrap();
        state.leave(7, 10);
        state.enter(7, surface(20, egui::pos2(80.0, 120.0)));
        generation
    };
    frame(
        &ctx,
        raw(
            target,
            vec![egui::Event::PointerMoved(egui::pos2(80.0, 120.0))],
        ),
        |ui| {
            assert!(!ui.input(|i| i.pointer.any_released()));
            drop(ui);
        },
    );
    frame(
        &ctx,
        raw(source, vec![button(egui::pos2(900.0, 100.0), false)]),
        |_| {},
    );
    state.lock().unwrap().finish_release(generation);
    frame(&ctx, raw(target, vec![]), |ui| {
        assert_eq!(
            drop(ui).as_deref(),
            Some(&crate::timeline_ui::Generator::SolidColor)
        );
    });
}

#[test]
fn wayland_parent_drop_survives_an_immediate_child_processing_the_source_release() {
    let source = egui::ViewportId::from_hash_of("source");
    let target = egui::ViewportId::ROOT;
    let (ctx, state) = gesture(source, target, 1.0);
    release(&state, Some(20));
    frame(
        &ctx,
        raw(
            target,
            vec![egui::Event::PointerMoved(egui::pos2(80.0, 120.0))],
        ),
        |ui| {
            frame(
                &ctx,
                raw(source, vec![button(egui::pos2(900.0, 100.0), false)]),
                |_| {},
            );
            assert_eq!(
                drop(ui).as_deref(),
                Some(&crate::timeline_ui::Generator::SolidColor)
            );
        },
    );
}

#[test]
fn wayland_outside_release_and_leaving_the_drop_surface_cannot_deliver_later() {
    for outside in [true, false] {
        let source = egui::ViewportId::from_hash_of("source");
        let target = egui::ViewportId::ROOT;
        let (ctx, state) = gesture(source, target, 1.0);
        release(&state, (!outside).then_some(20));
        if !outside {
            state.lock().unwrap().leave(7, 20);
        }
        frame(
            &ctx,
            raw(source, vec![button(egui::pos2(900.0, 100.0), false)]),
            |_| {},
        );
        state
            .lock()
            .unwrap()
            .enter(7, surface(20, egui::pos2(80.0, 120.0)));
        frame(
            &ctx,
            raw(
                target,
                vec![egui::Event::PointerMoved(egui::pos2(80.0, 120.0))],
            ),
            |ui| {
                assert!(!ui.input(|i| i.pointer.any_released()));
                assert!(drop(ui).is_none());
            },
        );
    }
}

#[test]
fn wayland_same_surface_release_keeps_the_normal_egui_drop() {
    let source = egui::ViewportId::from_hash_of("source");
    let (ctx, state) = gesture(source, egui::ViewportId::ROOT, 1.0);
    frame(&ctx, raw(source, vec![]), |ui| {
        drop(ui);
    });
    let mut pointer = state.lock().unwrap();
    let generation = pointer.release(7).unwrap();
    pointer.finish_release(generation);
    std::mem::drop(pointer);
    let point = egui::pos2(10.0, 10.0);
    frame(&ctx, raw(source, vec![button(point, false)]), |ui| {
        assert_eq!(
            drop(ui).as_deref(),
            Some(&crate::timeline_ui::Generator::SolidColor)
        );
    });
}

#[test]
fn wayland_stale_pointer_input_and_a_closed_source_do_not_choose_a_destination() {
    let source = egui::ViewportId::from_hash_of("source");
    let target = egui::ViewportId::ROOT;
    for closed in [true, false] {
        let (ctx, state) = gesture(source, target, 1.0);
        release(&state, Some(20));
        frame(
            &ctx,
            raw(source, vec![button(egui::pos2(900.0, 100.0), false)]),
            |_| {},
        );
        let mut input = raw(
            target,
            vec![
                egui::Event::PointerMoved(egui::pos2(80.0, 120.0)),
                egui::Event::PointerGone,
            ],
        );
        if closed {
            input.viewports.remove(&source);
        }
        frame(&ctx, input, |ui| {
            assert!(!ui.input(|i| i.pointer.any_released()));
            assert!(drop(ui).is_none());
        });
    }
}

#[test]
fn wayland_pointer_binding_handles_late_binding_new_gestures_and_other_seats() {
    let mut state = PointerState::default();
    state.press(7, surface(10, egui::pos2(1.0, 2.0)));
    assert!(state.release(8).is_none());
    state.enter(8, surface(99, egui::Pos2::ZERO));
    assert_eq!(state.focus.unwrap().surface, 10);
    let first = state.release(7).unwrap();
    state.leave(7, 10);
    let point = egui::pos2(80.0, 120.0);
    state.enter(7, surface(20, point));
    state.finish_release(first);
    state.bind(1, first);
    assert_eq!(state.drop_position(1), PointerDrop::Dropped(point));
    state.press(7, surface(10, egui::Pos2::ZERO));
    assert_eq!(state.drop_position(1), PointerDrop::Cancelled);
    state.bind(2, state.generation);
    state.finish_release(first);
    assert_eq!(state.drop_position(2), PointerDrop::Pending);
    state.cancel();
    assert_eq!(state.drop_position(2), PointerDrop::Cancelled);
}

#[test]
fn dropped_uris_are_delivered_once_at_eof() {
    use std::io::Write;
    use std::os::fd::OwnedFd;
    use std::time::Duration;

    let mut events = EventLoop::try_new().unwrap();
    let (reader, mut writer) = std::io::pipe().unwrap();
    let mut received = Vec::<Vec<u8>>::new();
    read_drop(
        &events.handle(),
        ReadPipe::from(OwnedFd::from(reader)),
        |files: &mut Vec<Vec<u8>>, bytes| {
            files.push(bytes.to_vec());
        },
    )
    .unwrap();
    let timeout = Duration::from_secs(1);
    writer.write_all(b"file:///tmp/one").unwrap();
    events.dispatch(timeout, &mut received).unwrap();
    assert!(received.is_empty());
    writer.write_all(b".mp4\r\n").unwrap();
    std::mem::drop(writer);
    for _ in 0..2 {
        events.dispatch(timeout, &mut received).unwrap();
    }
    assert_eq!(received, [b"file:///tmp/one.mp4\r\n".to_vec()]);
}

#[test]
fn shutdown_does_not_wait_for_a_drag_source_to_close_its_pipe() {
    use std::io::Write;
    use std::os::fd::OwnedFd;
    use std::time::Duration;

    let mut events = EventLoop::try_new().unwrap();
    let (reader, mut writer) = std::io::pipe().unwrap();
    let (stop, shutdown) = ping::make_ping().unwrap();
    events
        .handle()
        .insert_source(shutdown, |_, _, done: &mut bool| *done = true)
        .unwrap();
    read_drop(
        &events.handle(),
        ReadPipe::from(OwnedFd::from(reader)),
        |_, _| {
            panic!("incomplete transfer delivered");
        },
    )
    .unwrap();
    let timeout = Duration::from_secs(1);
    writer.write_all(b"file:///partial").unwrap();
    let mut done = false;
    events.dispatch(timeout, &mut done).unwrap();
    stop.ping();
    events.dispatch(timeout, &mut done).unwrap();
    assert!(done);
    std::mem::drop(events);
    assert!(writer.write_all(b"more").is_err());
}

#[test]
fn delayed_bind_does_not_adopt_a_new_gesture() {
    let (bridge, queued) = delayed_bridge();
    bridge
        .state
        .lock()
        .unwrap()
        .press(1, surface(10, egui::Pos2::ZERO));
    bridge.observe_press();
    let token = bridge.begin_drag();
    let mut state = bridge.state.lock().unwrap();
    state.cancel();
    state.press(1, surface(10, egui::Pos2::ZERO));
    let (bound, generation) = queued.recv().unwrap();
    state.bind(bound, generation);
    let second = state.release(1).unwrap();
    state.enter(1, surface(11, egui::pos2(5.0, 7.0)));
    state.finish_release(second);
    assert_eq!(state.drop_position(token), PointerDrop::Cancelled);
}

fn delayed_bridge() -> (PointerBridge, std::sync::mpsc::Receiver<(u64, u64)>) {
    let (tx, rx) = std::sync::mpsc::channel();
    (
        PointerBridge {
            state: Default::default(),
            bind: Arc::new(move |token, generation| tx.send((token, generation)).unwrap()),
            token: Arc::new(AtomicU64::new(1)),
        },
        rx,
    )
}

#[test]
fn the_ui_can_begin_the_drag_before_the_pointer_queue_dispatches_the_press() {
    let (bridge, queued) = delayed_bridge();
    bridge.observe_press();
    let token = bridge.begin_drag();
    let mut state = bridge.state.lock().unwrap();
    state.press(1, surface(10, egui::Pos2::ZERO));
    let (bound, generation) = queued.recv().unwrap();
    state.bind(bound, generation);
    let release = state.release(1).unwrap();
    state.leave(1, 10);
    let point = egui::pos2(5.0, 7.0);
    state.enter(1, surface(11, point));
    state.finish_release(release);
    assert_eq!(state.drop_position(token), PointerDrop::Dropped(point));
}

#[test]
fn motion_after_release_does_not_change_the_drop_point() {
    let mut state = PointerState::default();
    state.press(1, surface(10, egui::Pos2::ZERO));
    state.bind(1, state.generation);
    let release = state.release(1).unwrap();
    state.leave(1, 10);
    let point = egui::pos2(5.0, 7.0);
    state.enter(1, surface(11, point));
    state.enter(1, surface(11, egui::pos2(15.0, 17.0)));
    state.finish_release(release);
    assert_eq!(state.drop_position(1), PointerDrop::Dropped(point));
}

#[test]
fn a_missing_press_at_the_sync_barrier_cannot_bind_a_future_gesture() {
    let (bridge, queued) = delayed_bridge();
    bridge.observe_press();
    let token = bridge.begin_drag();
    let (bound, generation) = queued.recv().unwrap();
    let mut state = bridge.state.lock().unwrap();
    state.bind(bound, generation);
    state.press(1, surface(10, egui::Pos2::ZERO));
    assert_eq!(state.drop_position(token), PointerDrop::Cancelled);
}

#[test]
fn a_release_already_seen_by_the_worker_cannot_bind_the_next_press() {
    let (bridge, queued) = delayed_bridge();
    {
        let mut state = bridge.state.lock().unwrap();
        state.press(1, surface(10, egui::Pos2::ZERO));
        state.release(1).unwrap();
    }
    bridge.observe_press();
    let token = bridge.begin_drag();
    let (bound, generation) = queued.recv().unwrap();
    let mut state = bridge.state.lock().unwrap();
    state.press(1, surface(10, egui::Pos2::ZERO));
    state.bind(bound, generation);
    assert_eq!(state.drop_position(token), PointerDrop::Cancelled);
}

#[test]
fn a_missed_press_cancels_only_its_own_drag() {
    let (bridge, queued) = delayed_bridge();
    bridge.observe_press();
    let missed = bridge.begin_drag();
    let (bound, generation) = queued.recv().unwrap();
    bridge.state.lock().unwrap().bind(bound, generation);
    assert_eq!(bridge.drop_position(missed), PointerDrop::Cancelled);
    bridge
        .state
        .lock()
        .unwrap()
        .press(7, surface(10, egui::Pos2::ZERO));
    bridge.observe_press();
    let token = bridge.begin_drag();
    let (bound, generation) = queued.recv().unwrap();
    bridge.state.lock().unwrap().bind(bound, generation);
    release(&bridge.state, Some(20));
    assert_eq!(
        bridge.drop_position(token),
        PointerDrop::Dropped(egui::pos2(80.0, 120.0))
    );
}
