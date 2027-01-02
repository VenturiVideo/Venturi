use super::*;
use crate::pool_view::kinetic_pool_scroll;

fn timeline_item(app: &VenturiApp, timeline_id: vv_core::TimelineId) -> MediaId {
    app.session
        .project
        .media_pool
        .iter()
        .find(|(_, item)| item.compound == Some(timeline_id))
        .map(|(id, _)| id)
        .expect("every timeline has a pool item")
}

fn delete_from_context_menu(app: &mut VenturiApp, target: MediaId, selected: Vec<MediaId>) {
    let text = match selected.len() {
        2.. if selected.contains(&target) => t!("pool.delete_many", count = selected.len()),
        _ => t!("menu.delete"),
    };
    let label = app.settings.keymap.menu_label(&text, Action::Delete);
    click_in_context_menu(app, target, selected, &label);
}

fn click_in_context_menu(
    app: &mut VenturiApp,
    target: MediaId,
    selected: Vec<MediaId>,
    label: &str,
) {
    app.media_pool_state.select_only(selected);
    let ctx = egui::Context::default();
    let mut time = 0.0;
    let mut frame = |app: &mut VenturiApp, events| {
        let mut input = column_input(events);
        input.time = Some(time);
        time += 1.0 / 60.0;
        let mut output = ctx.run_ui(input, |ui| app.show_project_pool(ui, &mut None));
        output.textures_delta.clear();
        output
    };
    let center_of = |output: &egui::FullOutput, label: &str| {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.pos + text.galley.size() / 2.0)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{label:?} is not visible"))
    };
    let name = file_label(&app.session.project.media_pool[target].path);
    let output = frame(app, vec![]);
    let mut click = |app: &mut VenturiApp, pos, button| {
        let event = |pressed| egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(app, vec![egui::Event::PointerMoved(pos)]);
        frame(app, vec![event(true)]);
        frame(app, vec![event(false)]);
        frame(app, vec![])
    };
    let output = click(
        app,
        center_of(&output, &name),
        egui::PointerButton::Secondary,
    );
    click(app, center_of(&output, label), egui::PointerButton::Primary);
    assert!(!egui::Popup::is_any_open(&ctx));
}

#[test]
fn context_menu_deletes_what_it_was_opened_on_and_undo_restores_it() {
    let mut app = VenturiApp::default();
    let timeline = app.ensure_timeline();
    let timeline_media = timeline_item(&app, timeline);
    let mut item = app.session.project.media_pool[timeline_media].clone();
    item.path = "footage.mp4".into();
    item.compound = None;
    let media = app.session.project.media_pool.insert(item);
    app.session.mark_saved();
    let pool = |app: &VenturiApp| app.session.project.media_pool.len();

    // Outside the selection only the clicked item goes.
    delete_from_context_menu(&mut app, media, vec![timeline_media]);
    assert!(!app.session.project.media_pool.contains_key(media));
    assert!(app.media_pool_state.selected.is_empty());
    assert!(app.session.has_unsaved_changes());
    app.undo();
    assert_eq!(pool(&app), 2);

    delete_from_context_menu(&mut app, timeline_media, vec![]);
    assert!(!app.session.project.timelines.contains_key(timeline));
    app.undo();

    delete_from_context_menu(&mut app, media, vec![media, timeline_media]);
    assert_eq!(pool(&app), 0);
    app.undo();
    assert_eq!(pool(&app), 2);
    assert!(app.session.project.timelines.contains_key(timeline));
}

#[test]
fn duplicating_a_timeline_twice_numbers_the_copies() {
    let mut app = VenturiApp::default();
    let timeline_id = app.ensure_timeline();
    let source = timeline_item(&app, timeline_id);
    let base = format!(
        "{} {}",
        file_label(&app.session.project.media_pool[source].path),
        t!("pool.copy_suffix")
    );

    app.duplicate_timeline(source);
    app.duplicate_timeline(source);

    let mut names: Vec<String> = app
        .session
        .project
        .media_pool
        .values()
        .filter(|item| item.compound.is_some())
        .map(|item| file_label(&item.path))
        .collect();
    names.sort();
    assert_eq!(names[1..], [base.clone(), format!("{base} 2")]);
    assert_eq!(app.session.project.timelines.len(), 3);
    assert!(app.has_unsaved_changes());
}

#[test]
fn renaming_to_the_same_name_changes_nothing() {
    let mut app = VenturiApp::default();
    let timeline_id = app.ensure_timeline();
    let item = timeline_item(&app, timeline_id);
    app.session.mark_saved();
    let name = file_label(&app.session.project.media_pool[item].path);
    app.rename_timeline(item, name);
    assert!(!app.session.has_unsaved_changes());
    app.rename_timeline(item, "Edit".into());
    assert_eq!(app.session.project.timelines[timeline_id].name, "Edit");
    assert!(app.session.has_unsaved_changes());
}

fn column_input(events: Vec<egui::Event>) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(300.0, 600.0),
        )),
        events,
        ..Default::default()
    }
}

#[test]
fn left_column_split_follows_the_drag_and_keeps_both_panes_visible() {
    let ctx = egui::Context::default();
    let mut fraction = 0.5;
    let split = |events, fraction: &mut f32| {
        let mut rects = None;
        ctx.run_ui(column_input(events), |ui| {
            rects = Some(split_left_column(ui, fraction));
        })
        .textures_delta
        .clear();
        rects.unwrap()
    };
    let (pool, effects) = split(vec![], &mut fraction);
    assert!((pool.height() - effects.height()).abs() < 1.0);

    let grab = egui::pos2(150.0, pool.bottom() + COLUMN_SPLITTER_HEIGHT / 2.0);
    let button = |pressed| egui::Event::PointerButton {
        pos: grab,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    split(vec![egui::Event::PointerMoved(grab)], &mut fraction);
    split(vec![button(true)], &mut fraction);
    split(
        vec![egui::Event::PointerMoved(grab + egui::vec2(0.0, 100.0))],
        &mut fraction,
    );
    let (dragged_pool, _) = split(vec![], &mut fraction);
    assert!(
        (dragged_pool.height() - pool.height() - 100.0).abs() < 1.0,
        "{} -> {}",
        pool.height(),
        dragged_pool.height()
    );

    let mut fraction = 1.0;
    let (_, effects) = split(vec![], &mut fraction);
    assert!(effects.height() >= MIN_COLUMN_PANE_HEIGHT - 0.5);
}

#[test]
fn pool_swipe_keeps_scrolling_after_release_only_when_enabled() {
    for enabled in [true, false] {
        let ctx = egui::Context::default();
        let mut state = media_pool::MediaPoolState::default();
        let mut offset = 0.0;
        let mut frame = |events| {
            ctx.run_ui(column_input(events), |ui| {
                kinetic_pool_scroll(ui.ctx(), &mut state, enabled);
                let output = egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| ui.allocate_space(egui::vec2(100.0, 5000.0)));
                offset = output.state.offset.y;
                state.scroll_area = Some(media_pool::PoolScrollArea {
                    id: output.id,
                    viewport: output.inner_rect,
                    max_offset: output.content_size.y - output.inner_rect.height(),
                });
            })
            .textures_delta
            .clear();
            offset
        };
        let wheel = |phase| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -20.0),
            phase,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(egui::pos2(100.0, 100.0))]);
        frame(vec![wheel(egui::TouchPhase::Start)]);
        for _ in 0..3 {
            frame(vec![wheel(egui::TouchPhase::Move)]);
        }
        let released = frame(vec![wheel(egui::TouchPhase::End)]);
        assert!(released > 0.0, "the swipe scrolls down");
        let coasted = frame(vec![]) - released;
        if enabled {
            assert!(coasted > 0.0, "inertia keeps scrolling");
        } else {
            assert_eq!(coasted, 0.0, "no inertia when disabled");
        }
    }
}

#[test]
fn f2_renames_a_single_selected_timeline_or_folder() {
    let mut app = VenturiApp::default();
    let timeline_id = app.ensure_timeline();
    let item = timeline_item(&app, timeline_id);

    app.media_pool_state.select_only([item]);
    app.rename_selected_pool_item();
    assert_eq!(
        app.media_pool_state
            .renaming
            .as_ref()
            .map(|r| r.target.clone()),
        Some(media_pool::RenameTarget::Item(item))
    );

    app.media_pool_state.renaming = None;
    app.duplicate_timeline(item);
    let copy = *app.media_pool_state.selected.first().unwrap();
    app.media_pool_state.select_only([item, copy]);
    app.rename_selected_pool_item();
    assert!(app.media_pool_state.renaming.is_none());

    let folder = app.session.project.folders.insert(vv_core::MediaFolder {
        name: "footage".into(),
        parent: None,
    });
    app.media_pool_state.select_folder(folder);
    assert!(app.media_pool_state.selected.is_empty());
    app.rename_selected_pool_item();
    assert_eq!(
        app.media_pool_state
            .renaming
            .as_ref()
            .map(|r| r.target.clone()),
        Some(media_pool::RenameTarget::Folder(folder))
    );
}

#[test]
fn showing_a_media_in_the_timeline_steps_through_its_clips_and_the_compounds_with_it() {
    let mut app = VenturiApp::default();
    let timeline = app.ensure_timeline();
    let mut item = app.session.project.media_pool[timeline_item(&app, timeline)].clone();
    item.path = "footage.mp4".into();
    item.compound = None;
    let media = app.session.project.media_pool.insert(item.clone());
    let other = app.session.project.media_pool.insert(item.clone());
    let mut nested = app.session.project.timelines[timeline].clone();
    nested.tracks.iter_mut().for_each(|t| t.clips.clear());
    let nested = app.session.project.timelines.insert(nested);
    item.compound = Some(nested);
    let compound = app.session.project.media_pool.insert(item);
    let mut place = |timeline, source, start| {
        let clip = vv_core::Clip::from_source_range(
            app.session.project.alloc_clip_id(),
            vv_core::ClipSource::Media(source),
            0,
            10,
            start,
            vv_core::Rational::one(),
        );
        app.session.project.timelines[timeline].tracks[0].insert_sorted(clip);
    };
    // The two halves of a split clip, then a clip of another media.
    place(timeline, media, 10);
    place(timeline, media, 20);
    place(timeline, other, 30);
    place(timeline, compound, 40);
    place(nested, media, 0);

    let mut playheads = Vec::new();
    for _ in 0..4 {
        app.show_in_timeline(vec![media]);
        playheads.push(app.timeline_state.playhead);
    }
    assert_eq!(playheads, [10, 20, 40, 10], "the last one wraps around");
    assert_eq!(app.timeline_state.highlight, [media]);
    app.enter_compound_timeline(nested, 0, None);
    assert_eq!(app.timeline_state.highlight, [media]);
    app.exit_to_timeline_stack_index(0);
    assert_eq!(app.timeline_state.highlight, [media]);
    app.open_timeline(nested);
    assert_eq!(app.timeline_state.highlight, [media]);
    app.open_timeline(timeline);
    app.timeline_state.playhead = 10;

    let unused = app
        .session
        .project
        .media_pool
        .insert(app.session.project.media_pool[media].clone());
    app.show_in_timeline(vec![unused]);
    assert_eq!(app.timeline_state.playhead, 10, "nothing to go to");
    assert!(media_starts(&app.session.project, timeline, &[unused]).is_empty());

    let unused_too = app
        .session
        .project
        .media_pool
        .insert(app.session.project.media_pool[media].clone());
    for id in [unused, unused_too] {
        app.session.project.media_pool[id].path = format!("{id:?}.mp4").into();
    }
    app.timeline_state.highlight.clear();
    let label = t!("pool.show_in_timeline_many", count = 2);
    click_in_context_menu(&mut app, unused, vec![unused, unused_too], &label);
    assert!(app.timeline_state.highlight.is_empty());
    click_in_context_menu(&mut app, unused, vec![unused, media], &label);
    assert_eq!(app.timeline_state.highlight, [media, unused]);
}

#[test]
fn revealing_a_media_opens_its_folders_and_drops_a_hiding_search() {
    let mut app = VenturiApp::default();
    let timeline_id = app.ensure_timeline();
    let item = timeline_item(&app, timeline_id);
    let outer = app.session.project.folders.insert(vv_core::MediaFolder {
        name: "outer".into(),
        parent: None,
    });
    let inner = app.session.project.folders.insert(vv_core::MediaFolder {
        name: "inner".into(),
        parent: Some(outer),
    });
    app.session.project.media_pool[item].folder = Some(inner);
    app.media_pool_state.expanded.insert(inner);
    app.media_pool_state.search = "no such name".into();
    app.settings.panels.media_pool_open = false;

    app.reveal_in_media_pool(item);

    assert!(app.settings.panels.media_pool_open);
    assert!(app.media_pool_state.search.is_empty());
    assert!(app.media_pool_state.expanded.contains(&outer));
    assert!(app.media_pool_state.expanded.contains(&inner));
    assert_eq!(
        app.media_pool_state.selected,
        std::collections::BTreeSet::from([item])
    );
    assert_eq!(app.media_pool_state.reveal, Some(item));
}
