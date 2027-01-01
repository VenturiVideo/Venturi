use super::*;
use tokio::sync::oneshot::{Receiver, error::TryRecvError};
use vv_mcp::{ImportMediaArgs, McpHandle, SetClipPropertiesArgs, TimelineArgs};

/// An editor serving MCP without a socket; the UI has the session.
fn attached() -> (VenturiApp, McpHandle, egui::Context) {
    let mut app = VenturiApp::default();
    let ctx = egui::Context::default();
    let (handle, inbox) = vv_mcp::channel(|| {});
    app.mcp = Some(McpHost::for_test(inbox, &mut app.session, &ctx));
    app.seen_epoch = app.session.epoch();
    (app, handle, ctx)
}

fn wait(reply: &mut Receiver<ToolResult>, within: Duration) -> Option<ToolResult> {
    let deadline = Instant::now() + within;
    loop {
        match reply.try_recv() {
            Ok(result) => return Some(result),
            Err(TryRecvError::Closed) => panic!("the host dropped the call"),
            Err(TryRecvError::Empty) if Instant::now() > deadline => return None,
            Err(TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// With the window not drawn at all: no frame runs until the answer.
fn call_hidden(
    app: &mut VenturiApp,
    handle: &McpHandle,
    ctx: &egui::Context,
    call: ToolCall,
) -> ToolResult {
    app.mcp_checkin(ctx);
    let mut reply = handle.submit(call);
    let result = wait(&mut reply, Duration::from_secs(30)).expect("answered without frames");
    app.mcp_checkout();
    result
}

fn timeline_id_string(id: TimelineId) -> String {
    use vv_core::Id;
    id.raw().to_string()
}

fn opacity(timeline_id: TimelineId, clip: ClipId, value: f32) -> ToolCall {
    ToolCall::SetClipProperties(SetClipPropertiesArgs {
        timeline_id: timeline_id_string(timeline_id),
        if_revision: None,
        clip_ids: vec![clip.0.to_string()],
        opacity: Some(value),
        position: None,
        scale: None,
        rotation: None,
        gain_db: None,
        disabled: None,
        fade_in: None,
        fade_out: None,
        fill_color: None,
        matte: None,
    })
}

fn solid_clip(app: &mut VenturiApp) -> (TimelineId, ClipId) {
    let timeline = app.ensure_timeline();
    let clip = vv_core::edit::insert_generator(
        &mut app.session.project,
        &mut app.session.history,
        timeline,
        vv_core::edit::Generator::SolidColor,
        0,
        0,
        Some(50),
    );
    (timeline, clip)
}

fn clip_opacity(app: &VenturiApp, timeline: TimelineId, clip: ClipId) -> f32 {
    app.session.project.timelines[timeline]
        .clip(0, clip)
        .unwrap()
        .effects
        .transform
        .track(vv_core::TransformParam::Opacity)
        .default
}

#[test]
fn calls_are_answered_while_the_window_is_not_drawn() {
    let (mut app, handle, ctx) = attached();
    let (timeline, clip) = solid_clip(&mut app);

    assert!(call_hidden(&mut app, &handle, &ctx, opacity(timeline, clip, 40.0)).is_ok());

    assert_eq!(
        clip_opacity(&app, timeline, clip),
        40.0,
        "the UI sees the edit"
    );
}

#[test]
fn events_about_a_replaced_project_do_not_reach_the_ui() {
    let (mut app, _handle, ctx) = attached();
    app.mcp_checkin(&ctx);
    let shared = app.mcp.as_ref().unwrap().shared.clone();
    let epoch = app.seen_epoch;
    let failed = |error: &str| SessionEvent::OtioFailed {
        job: 1,
        error: error.into(),
    };
    shared.ui().events_for_ui = vec![(epoch, failed("current")), (epoch + 1, failed("other"))];

    app.mcp_checkout();

    assert!(app.project_error.unwrap().contains("current"));
}

#[test]
fn get_state_reports_what_the_user_saw_last() {
    let (mut app, handle, ctx) = attached();
    let (timeline, clip) = solid_clip(&mut app);
    app.timeline_state.playhead = 12;
    app.timeline_state
        .set_selection(BTreeSet::from([(0, clip)]), Some((0, clip)));

    let state = call_hidden(&mut app, &handle, &ctx, ToolCall::GetState)
        .unwrap()
        .value;

    assert_eq!(state["active_timeline"]["id"], timeline_id_string(timeline));
    assert_eq!(state["playhead"], 12);
    assert_eq!(
        state["selected_clips"],
        serde_json::json!([clip.0.to_string()])
    );
}

#[test]
fn edits_wait_for_the_users_gesture_and_stay_a_separate_undo_step() {
    let (mut app, handle, ctx) = attached();
    let (timeline, clip) = solid_clip(&mut app);
    // The user is dragging a slider: their edits so far form one group.
    app.edit_drag_group = Some(app.session.history.begin_group());
    let before = app.session.history.position();
    app.mcp_checkin(&ctx);

    let mut edit = handle.submit(opacity(timeline, clip, 40.0));
    assert!(
        wait(&mut edit, Duration::from_millis(300)).is_none(),
        "held"
    );
    let mut read = handle.submit(ToolCall::GetProject);
    assert!(
        wait(&mut read, Duration::from_secs(5)).is_some(),
        "reading is not held"
    );

    app.mcp_checkout();
    let mark = app.edit_drag_group.take().unwrap();
    app.session.history.end_group(mark);
    app.mcp_checkin(&ctx);
    assert!(wait(&mut edit, Duration::from_secs(5)).unwrap().is_ok());
    app.mcp_checkout();

    assert_eq!(app.session.history.position(), before + 1);
    assert_eq!(clip_opacity(&app, timeline, clip), 40.0);
}

#[test]
fn edits_are_refused_while_a_dialog_waits_for_the_user() {
    let (mut app, handle, ctx) = attached();
    let (timeline, clip) = solid_clip(&mut app);
    app.pending_project_switch = Some(ProjectSwitch::Quit);

    let refused = call_hidden(&mut app, &handle, &ctx, opacity(timeline, clip, 40.0)).unwrap_err();
    assert!(refused.0.contains("dialog open"), "{refused}");
    assert!(call_hidden(&mut app, &handle, &ctx, ToolCall::GetProject).is_ok());
}

#[test]
fn a_project_replaced_by_the_agent_resets_the_editor() {
    let (mut app, handle, ctx) = attached();
    solid_clip(&mut app);

    let refused = call_hidden(&mut app, &handle, &ctx, ToolCall::NewProject).unwrap_err();
    assert!(refused.0.contains("unsaved changes"), "{refused}");
    assert!(app.timeline_id.is_some());

    app.session.mark_saved();
    assert!(call_hidden(&mut app, &handle, &ctx, ToolCall::NewProject).is_ok());
    assert_eq!(app.timeline_id, None, "the editor follows the new project");
}

#[test]
fn projects_the_agent_opens_and_saves_in_the_window_are_locked() {
    let dir = vv_media::test_support::TempDir::new("vv-app-mcp-lock");
    let path_arg = |path: &Path| path.display().to_string();
    let open = |path: &Path| {
        ToolCall::OpenProject(vv_mcp::OpenProjectArgs {
            path: path_arg(path),
        })
    };
    let save = |path: &Path| {
        ToolCall::SaveProject(vv_mcp::SaveProjectArgs {
            path: Some(path_arg(path)),
        })
    };
    let (taken, free) = (dir.join("taken.vvproj"), dir.join("free.vvproj"));
    let mut elsewhere = Session::default();
    elsewhere.save_to(&taken).unwrap();
    let (mut app, handle, ctx) = attached();

    for call in [open(&taken), save(&taken)] {
        let refused = call_hidden(&mut app, &handle, &ctx, call).unwrap_err();
        assert!(refused.0.contains("already open"), "{refused}");
    }
    assert!(call_hidden(&mut app, &handle, &ctx, save(&free)).is_ok());
    assert!(elsewhere.open(&free).is_err());
    assert!(call_hidden(&mut app, &handle, &ctx, open(&free)).is_ok());
    assert!(elsewhere.open(&free).is_err());
}

#[cfg(unix)]
#[test]
fn a_slow_open_does_not_replace_a_project_opened_meanwhile() {
    let dir = vv_media::test_support::TempDir::new("vv-app-mcp-slow-open");
    let (saved, slow) = (dir.join("saved.vvproj"), dir.join("slow.vvproj"));
    Session::default().save_to(&saved).unwrap();
    let made = std::process::Command::new("mkfifo").arg(&slow).status();
    assert!(made.unwrap().success());
    let (mut app, handle, ctx) = attached();
    app.mcp_checkin(&ctx);
    let mut reply = handle.submit(ToolCall::OpenProject(vv_mcp::OpenProjectArgs {
        path: slow.display().to_string(),
    }));
    // Returns once the host is reading the pipe.
    let mut pipe = std::fs::OpenOptions::new().write(true).open(&slow).unwrap();

    app.mcp_checkout();
    app.session.new_project();
    let epoch = app.session.epoch();
    app.mcp_checkin(&ctx);
    std::io::Write::write_all(&mut pipe, &std::fs::read(&saved).unwrap()).unwrap();
    drop(pipe);

    let refused = wait(&mut reply, Duration::from_secs(30)).unwrap();
    assert!(refused.unwrap_err().0.contains("another project"));
    app.mcp_checkout();
    assert_eq!(app.session.epoch(), epoch);
}

fn video_file(name: &str) -> (vv_media::test_support::TempDir, PathBuf) {
    let dir = vv_media::test_support::TempDir::new("vv-app-mcp-host");
    let path = dir.join(name);
    vv_media::test_support::ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=64x48:rate=25:duration=1",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ],
        &path,
    );
    (dir, path)
}

fn import(path: &Path) -> ToolCall {
    ToolCall::ImportMedia(ImportMediaArgs {
        paths: vec![path.display().to_string()],
    })
}

#[test]
fn an_agent_import_does_not_move_the_users_view() {
    let (_dir_path, path) = video_file("hidden.mp4");
    let (mut app, handle, ctx) = attached();
    app.import_warnings = vec!["the user's".into()];

    let result = call_hidden(&mut app, &handle, &ctx, import(&path)).unwrap();

    assert_eq!(result.value["media"][0]["name"], "hidden.mp4");
    assert_eq!(app.timeline_id, None, "no timeline created for the agent");
    assert_eq!(app.browsing, None);
    assert!(app.media_pool_state.selected.is_empty());
    assert_eq!(app.import_warnings, ["the user's"]);
}

#[test]
fn an_agent_import_is_answered_while_the_window_keeps_drawing() {
    let (_dir_path, path) = video_file("drawn.mp4");
    let (mut app, handle, ctx) = attached();
    let mut reply = handle.submit(import(&path));
    let deadline = Instant::now() + Duration::from_secs(30);
    // Frames go on: the UI ticks the session too, and its events must reach
    // the waiting call.
    let result = loop {
        app.poll_session(&ctx);
        app.mcp_checkin(&ctx);
        let answer = wait(&mut reply, Duration::from_millis(10));
        app.mcp_checkout();
        if let Some(result) = answer {
            break result;
        }
        assert!(Instant::now() < deadline, "never answered");
    };
    assert_eq!(result.unwrap().value["media"][0]["name"], "drawn.mp4");
}

#[test]
fn set_active_timeline_applies_at_the_next_frame() {
    let (mut app, handle, ctx) = attached();
    let first = app.ensure_timeline();
    let second = app.create_timeline("Second".into(), vv_core::Rational::new(25, 1), (64, 48));
    assert_eq!(app.timeline_id, Some(first));

    let args = TimelineArgs {
        timeline_id: timeline_id_string(second),
    };
    call_hidden(&mut app, &handle, &ctx, ToolCall::SetActiveTimeline(args)).unwrap();

    assert_eq!(app.timeline_id, Some(second));
}

#[test]
fn screenshot_answers_with_the_next_drawn_frame() {
    let (mut app, handle, ctx) = attached();
    app.mcp_checkin(&ctx);
    let mut reply = handle.submit(ToolCall::ScreenshotUi);
    assert!(wait(&mut reply, Duration::from_millis(200)).is_none());
    app.mcp_checkout();

    let image = egui::ColorImage::new([4, 2], vec![egui::Color32::RED; 8]);
    app.mcp_screenshot(&image);

    let output = reply.try_recv().unwrap().unwrap();
    assert_eq!(output.value["width"], 4);
    assert!(output.image_png.is_some());
}

#[test]
fn an_agent_export_shows_in_the_progress_window() {
    let dir = vv_media::test_support::TempDir::new("vv-app-mcp-export");
    let (mut app, handle, ctx) = attached();
    let (timeline, _) = solid_clip(&mut app);

    let started = call_hidden(
        &mut app,
        &handle,
        &ctx,
        ToolCall::Export(vv_mcp::ExportArgs {
            timeline_id: timeline_id_string(timeline),
            path: dir.join("out.mp4").display().to_string(),
            range: Some([0, 5]),
            scale_percent: Some(10),
            audio: false,
        }),
    )
    .unwrap();

    let job: vv_session::JobId = started.value["job_id"].as_str().unwrap().parse().unwrap();
    assert_eq!(app.export.as_ref().map(|e| e.job), Some(job));

    let deadline = Instant::now() + Duration::from_secs(60);
    while app.session.has_running_jobs() {
        assert!(Instant::now() < deadline, "export never finished");
        app.poll_session(&ctx);
        std::thread::sleep(Duration::from_millis(10));
    }
    app.poll_session(&ctx);
    let progress = app.export.as_ref().unwrap().progress.lock().unwrap();
    assert!(progress.done);
    assert!(progress.error.is_none(), "{:?}", progress.error);
}

#[test]
fn turning_mcp_off_gives_the_session_back_to_the_editor() {
    let (mut app, _handle, ctx) = attached();
    let (timeline, _) = solid_clip(&mut app);
    app.mcp_checkin(&ctx);
    app.mcp_checkout();
    app.settings.mcp_enabled = false;

    app.apply_mcp_setting(&ctx);

    assert!(app.mcp.is_none());
    assert!(app.session.project.timelines.contains_key(timeline));
}

/// MCP on with a project installed (epoch above zero), the session in the slot between frames.
fn attached_with_gesture() -> (VenturiApp, vv_core::TimelineId, egui::Context) {
    let (mut app, id) = crate::tests::app_with_pending_gesture();
    let ctx = egui::Context::default();
    let (_handle, inbox) = vv_mcp::channel(|| {});
    let project = std::mem::take(&mut app.session.project);
    app.session.install_project(project, None);
    app.mcp = Some(McpHost::for_test(inbox, &mut app.session, &ctx));
    app.seen_epoch = app.session.epoch();
    assert!(app.seen_epoch > 0);
    app.mcp_checkin(&ctx);
    (app, id, ctx)
}

#[test]
fn editors_are_pumped_by_logic_with_mcp_on_between_frames() {
    let (mut app, _, ctx) = attached_with_gesture();
    eframe::App::logic(&mut app, &ctx, &mut eframe::Frame::_new_kittest());
    let slot = app.mcp.as_ref().unwrap().shared.slot.lock().unwrap();
    assert!(!slot.in_ui, "the session went back to the slot");
    assert_eq!(slot.session.history.labels().count(), 1);
}

#[test]
fn editors_are_not_pumped_after_the_agent_replaced_the_project() {
    let (mut app, _, ctx) = attached_with_gesture();
    app.seen_epoch -= 1;
    eframe::App::logic(&mut app, &ctx, &mut eframe::Frame::_new_kittest());
    let slot = app.mcp.as_ref().unwrap().shared.slot.lock().unwrap();
    assert!(!slot.in_ui);
    assert_eq!(slot.session.history.labels().count(), 0);
}

#[test]
fn an_agent_undoing_the_open_timeline_closes_it() {
    let (mut app, handle, ctx) = attached();
    let first = app.create_timeline("A".into(), vv_core::Rational::new(25, 1), (64, 48));
    app.open_timeline(first);

    call_hidden(&mut app, &handle, &ctx, ToolCall::Undo).unwrap();

    assert_eq!(app.timeline_id, None);
    app.transport_state();
}

#[test]
fn an_agent_undoing_the_open_timeline_stops_playback_and_clears_the_viewer() {
    let (mut app, handle, ctx) = attached();
    let first = app.create_timeline("A".into(), vv_core::Rational::new(25, 1), (64, 48));
    app.open_timeline(first);
    app.timeline_audio().play();
    app.playback_speed = 2.0;
    app.last_viewer_frame_kind = Some(ViewerFrameKind::Video);

    call_hidden(&mut app, &handle, &ctx, ToolCall::Undo).unwrap();

    assert!(!app.is_timeline_playing());
    assert_eq!(app.playback_speed, 1.0);
    assert!(app.last_viewer_frame_kind.is_none());
}

fn queue_for_ui(app: &VenturiApp, epoch: u64, events: impl IntoIterator<Item = SessionEvent>) {
    let mut ui = app.mcp.as_ref().unwrap().shared.ui();
    ui.events_for_ui
        .extend(events.into_iter().map(|event| (epoch, event)));
}

#[test]
fn queued_events_of_a_replaced_project_do_not_move_the_view() {
    let (_dir_path, path) = video_file("replacement.mp4");
    let (mut app, _handle, ctx) = attached();
    app.session.import_media(vec![path]);
    app.wait_for_import();
    let media_id = app.session.project.media_pool.keys().next().unwrap();
    let active = app.timeline_id.unwrap();
    let unrelated = app.create_timeline("B".into(), vv_core::Rational::new(25, 1), (64, 48));
    let mut replacement = app.session.project.clone();
    replacement.view.active_timeline = Some(active);
    let old_epoch = app.session.epoch();
    app.proxy_paused_for_export = true;

    app.mcp_checkin(&ctx);
    queue_for_ui(
        &app,
        old_epoch,
        [
            SessionEvent::ImportFinished {
                job: 100,
                imported: vec![media_id],
                errors: Vec::new(),
            },
            SessionEvent::OtioImported {
                job: 101,
                result: vv_session::OtioMerged {
                    timelines: vec![unrelated],
                    added_media: Vec::new(),
                    folder: None,
                    warnings: Vec::new(),
                },
            },
            SessionEvent::ExportFinished {
                job: 102,
                result: Ok(()),
            },
        ],
    );
    let shared = app.mcp.as_ref().unwrap().shared.clone();
    let mut slot = shared.take_slot().unwrap();
    slot.session.install_project(replacement, None);
    drop(slot);
    app.mcp_checkout();

    assert_eq!(app.timeline_id, Some(active));
    assert_eq!(app.browsing, None);
    assert!(!app.proxy_paused_for_export);
}

#[test]
fn a_timeline_the_agent_activated_is_not_opened_in_a_replacement_project() {
    let (mut app, handle, ctx) = attached();
    let first = app.create_timeline("A".into(), vv_core::Rational::new(25, 1), (64, 48));
    let second = app.create_timeline("B".into(), vv_core::Rational::new(25, 1), (64, 48));
    let mut replacement = app.session.project.clone();
    replacement.view.active_timeline = Some(first);
    app.open_timeline(first);
    let activate = || {
        ToolCall::SetActiveTimeline(TimelineArgs {
            timeline_id: timeline_id_string(second),
        })
    };

    app.mcp_checkin(&ctx);
    let mut reply = handle.submit(activate());
    wait(&mut reply, Duration::from_secs(30)).unwrap().unwrap();
    let shared = app.mcp.as_ref().unwrap().shared.clone();
    let mut slot = shared.take_slot().unwrap();
    slot.session.install_project(replacement, None);
    drop(slot);
    app.mcp_checkout();
    assert_eq!(app.timeline_id, Some(first));

    call_hidden(&mut app, &handle, &ctx, activate()).unwrap();
    assert_eq!(app.timeline_id, Some(second));
}

#[test]
fn queued_events_of_an_import_undone_meanwhile_are_skipped() {
    let (_dir_path, path) = video_file("undone.mp4");
    let (mut app, handle, ctx) = attached();
    let job = app.session.import_media(vec![path]);
    app.wait_for_import();
    let media_id = app.session.project.media_pool.keys().next().unwrap();
    let timeline_id = app.timeline_id.unwrap();
    let events = [
        SessionEvent::MediaAdded { job, media_id },
        SessionEvent::ImportFinished {
            job,
            imported: vec![media_id],
            errors: Vec::new(),
        },
        SessionEvent::OtioImported {
            job,
            result: vv_session::OtioMerged {
                timelines: vec![timeline_id],
                added_media: vec![media_id],
                folder: None,
                warnings: Vec::new(),
            },
        },
    ];
    queue_for_ui(&app, app.session.epoch(), events);

    call_hidden(&mut app, &handle, &ctx, ToolCall::Undo).unwrap();

    assert!(app.session.project.media_pool.is_empty());
    assert_eq!(app.timeline_id, None);
    assert_eq!(app.browsing, None);
    assert!(app.media_pool_state.selected.is_empty());
}

/// The answer to an agent's OTIO import that ended in the window's frame,
/// with `then` run on the session before the host could answer.
#[cfg(unix)]
fn otio_import_answered_after(then: impl FnOnce(&mut Session)) -> ToolResult {
    let dir = vv_media::test_support::TempDir::new("vv-app-mcp-otio");
    let (mut app, handle, ctx) = attached();
    let mut source = Session::default();
    let timeline = source.create_timeline(vv_core::Timeline {
        name: "A".into(),
        fps: vv_core::Rational::new(25, 1),
        resolution: (64, 48),
        tracks: vec![vv_core::Track::new(vv_core::TrackKind::Video)],
        markers: Vec::new(),
        master: Default::default(),
    });
    let otio = dir.join("edit.otio");
    vv_core::export_otio(&source.project, timeline, &otio, None).unwrap();
    // The import waits for a writer: it cannot end before the window has
    // the session.
    let pipe = dir.join("pipe.otio");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());

    app.mcp_checkin(&ctx);
    let mut reply = handle.submit(ToolCall::ImportOtio(vv_mcp::ImportOtioArgs {
        path: pipe.to_str().unwrap().into(),
        reuse_existing_media: false,
    }));
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.mcp.as_ref().unwrap().shared.ui().agent_jobs.is_empty() {
        assert!(Instant::now() < deadline, "the import never started");
        std::thread::sleep(Duration::from_millis(5));
    }
    app.mcp_checkout();
    std::fs::write(&pipe, std::fs::read(&otio).unwrap()).unwrap();
    while app.session.has_running_jobs() {
        assert!(Instant::now() < deadline, "the import never ended");
        app.poll_session(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.session.project.timelines.len(), 1);
    then(&mut app.session);
    app.mcp_checkin(&ctx);
    wait(&mut reply, Duration::from_secs(30)).expect("answered")
}

#[cfg(unix)]
#[test]
fn an_agent_otio_import_into_a_replaced_project_is_answered_as_cancelled() {
    let result = otio_import_answered_after(|session| {
        // Reuses the id of the imported timeline.
        let replacement = session.project.clone();
        session.install_project(replacement, None);
    });
    assert!(result.unwrap_err().0.contains("cancelled"));
}

#[cfg(unix)]
#[test]
fn an_agent_otio_import_undone_before_the_answer_reports_nothing_left() {
    let result = otio_import_answered_after(|session| {
        session.history.undo(&mut session.project);
    });
    let value = result.unwrap().value;
    assert_eq!(value["timelines"], serde_json::json!([]));
    assert_eq!(value["added_media"], serde_json::json!([]));
    assert_eq!(value["folder"], serde_json::Value::Null);
}
