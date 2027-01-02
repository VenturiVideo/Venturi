//! Browser shared by the project's media pool and the user library: a tree of
//! folders and items with selection, rename, search, sort and drag and drop.
//! What renaming, moving or opening does is up to the caller, through the
//! returned [`PoolEvent`]s.

use super::*;
use media_pool::{
    ColumnSetup, FolderDrag, MIN_COLUMN_W, PoolColumn, PoolColumns, PoolId, PoolLayout, PoolRow,
    PoolState, Rename, RenameTarget, SortKey,
};

const MIN_NAME_COL_W: f32 = 80.0;
/// Room kept for the proxy badge at the end of the name column.
const PROXY_BADGE_W: f32 = 24.0;

/// Free background on the sides and below the items: always somewhere to
/// right click, even with the pool full.
const SIDE_PAD: i8 = 6;
const BOTTOM_PAD: f32 = 28.0;

/// Height of the pool header bar.
pub(crate) const HEADER_HEIGHT: f32 = 22.0;

/// Horizontal step per folder level.
const FOLDER_INDENT: f32 = 14.0;

const USAGE_BAR_HEIGHT: f32 = 3.0;
/// As thick as the active Properties tab's underline.
const DETAILS_USAGE_BAR_HEIGHT: f32 = 2.0;

const DETAILS_THUMB: egui::Vec2 = egui::vec2(64.0, 36.0);
/// Grid tiles grow from this width to fill the row.
const MIN_GRID_TILE_W: f32 = 80.0;
/// Margin of a grid tile around its content, where the selection shows.
const GRID_TILE_MARGIN: i8 = 4;

pub(crate) enum Thumb {
    Texture(egui::TextureHandle),
    Offline,
    Timeline,
    /// Not ready yet, or none: audio gets a speaker.
    None,
}

pub(crate) struct PoolEntry<I, F> {
    pub id: I,
    pub name: String,
    pub folder: Option<F>,
    pub meta: vv_core::MediaMeta,
    pub thumb: Thumb,
    pub proxy: Option<proxy_worker::ProxyState>,
    /// Ranges used in the active timeline, as `media_pool::displayed_usage`
    /// gives them; `None` shows no usage bar.
    pub usage: Option<Vec<(FrameIdx, FrameIdx)>>,
    /// For the uses columns; `None` leaves their cells empty.
    pub uses: Option<vv_core::MediaUses>,
    /// A slow double click on the name starts a rename.
    pub renamable: bool,
}

pub(crate) struct PoolFolder<F> {
    pub id: F,
    pub name: String,
    pub parent: Option<F>,
}

pub(crate) enum PoolEvent<I, F, A> {
    Rename(I, String),
    RenameFolder(F, String),
    NewFolder(Option<F>),
    DeleteFolder(F),
    MoveItems(Vec<I>, Option<F>),
    MoveFolder(F, Option<F>),
    /// Double click on an item.
    Open(I),
    /// The payload is an [`ItemsDrag`]: for the timeline the caller turns
    /// it into a `timeline_ui::MediaDragSet`.
    DragStarted(Vec<I>),
    Action(A),
}

/// Entries of the context menus that only one pool has.
pub(crate) trait PoolMenus<I, F> {
    type Action;
    /// `selected`: how many items the menu acts on.
    fn item_menu(
        &self,
        ui: &mut egui::Ui,
        entry: &PoolEntry<I, F>,
        selected: usize,
        out: &mut Vec<MenuChoice<I, Self::Action>>,
    );
    /// Between "Rename" and "Delete folder".
    fn folder_menu(&self, _ui: &mut egui::Ui, _folder: &F, _out: &mut Vec<Self::Action>) {}
    /// After "New folder".
    fn background_menu(&self, _ui: &mut egui::Ui, _out: &mut Vec<Self::Action>) {}
}

pub(crate) enum MenuChoice<I, A> {
    Rename(I, String),
    Action(A),
}

/// The "Rename" entry of an item menu.
pub(crate) fn rename_button<I: Clone, F, A>(
    ui: &mut egui::Ui,
    entry: &PoolEntry<I, F>,
    out: &mut Vec<MenuChoice<I, A>>,
) {
    if ui.button(t!("pool.rename")).clicked() {
        out.push(MenuChoice::Rename(entry.id.clone(), entry.name.clone()));
        ui.close();
    }
}

/// Drag payload of items of a pool, in panel order.
pub(crate) struct ItemsDrag<I>(pub Vec<I>);

pub(crate) struct PoolView<'a, I, F, M> {
    pub folders: Vec<PoolFolder<F>>,
    pub entries: Vec<PoolEntry<I, F>>,
    pub menus: &'a M,
    pub kinetic_scroll: bool,
    pub layout: &'a mut PoolLayout,
    /// The columns that make sense for this pool.
    pub available_columns: &'a [PoolColumn],
    pub columns: &'a mut PoolColumns,
    pub item_hint: std::borrow::Cow<'a, str>,
    /// Shown instead of the items when there are none.
    pub empty_hint: Option<std::borrow::Cow<'a, str>>,
}

pub(crate) fn show_pool<I: PoolId, F: PoolId, M: PoolMenus<I, F>>(
    ui: &mut egui::Ui,
    state: &mut PoolState<I, F>,
    view: PoolView<'_, I, F, M>,
) -> Vec<PoolEvent<I, F, M::Action>> {
    let mut events = Vec::new();
    if !egui::DragAndDrop::has_any_payload(ui.ctx()) {
        state.dragging.clear();
    }
    let PoolView {
        folders,
        mut entries,
        menus,
        kinetic_scroll,
        layout,
        available_columns,
        columns,
        item_hint,
        empty_hint,
    } = view;
    let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    let search_changed = ui
        .allocate_ui_with_layout(
            row,
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                for option in [PoolLayout::Grid, PoolLayout::List, PoolLayout::Details] {
                    layout_button(ui, layout, option);
                }
                search_field(ui, &mut state.search, std::any::type_name::<I>())
            },
        )
        .inner;
    let layout = *layout;
    let available: Vec<PoolColumn> = available_columns
        .iter()
        .copied()
        .filter(|c| layout == PoolLayout::List || !c.list_only())
        .collect();
    let mut shown: Vec<ColumnSetup> = columns
        .iter()
        .copied()
        .filter(|c| c.shown && available.contains(&c.column))
        .collect();
    fit_columns(&mut shown, ui.available_width());
    pool_header(ui, state, &available, &shown, columns);
    state.sort_by_shown_only(|c| available.contains(&c) && columns.shown(c));
    kinetic_pool_scroll(ui.ctx(), state, kinetic_scroll);
    let query = state.search.trim().to_string();
    if !query.is_empty() {
        entries.retain(|e| media_pool::matches_search(&e.name, &query));
    }
    // Hidden items must not stay selected: Del would delete them.
    if search_changed {
        state
            .selected
            .retain(|id| entries.iter().any(|e| e.id == *id));
    }
    media_pool::sort_items(
        &mut entries,
        state.sort,
        |e| e.name.as_str(),
        |e| e.meta.duration_frames as f64 / e.meta.fps.as_f64().max(1e-9),
        |e| e.uses.unwrap_or_default(),
    );
    let folder_list: Vec<(F, &str, Option<F>)> = folders
        .iter()
        .map(|f| (f.id.clone(), f.name.as_str(), f.parent.clone()))
        .collect();
    let grid = layout == PoolLayout::Grid;
    if state
        .grid_folder
        .as_ref()
        .is_some_and(|f| !folders.iter().any(|folder| folder.id == *f))
    {
        state.grid_folder = None;
    }
    if grid
        && let Some(reveal) = &state.reveal
        && let Some(entry) = entries.iter().find(|e| e.id == *reveal)
    {
        state.grid_folder = entry
            .folder
            .clone()
            .filter(|f| folders.iter().any(|folder| folder.id == *f));
    }
    // Where a drop on the background goes, and a new folder from its menu.
    let base = if grid && query.is_empty() {
        state.grid_folder.clone()
    } else {
        None
    };
    let items: Vec<(PoolEntry<I, F>, Option<F>)> = entries
        .into_iter()
        .map(|e| {
            let folder = e.folder.clone();
            (e, folder)
        })
        .collect();
    let empty = items.is_empty() && folders.is_empty();
    let rows = match (grid, query.is_empty()) {
        (true, true) => media_pool::grid_rows(&folder_list, items, base.as_ref()),
        (true, false) => media_pool::search_rows(&folder_list, items)
            .into_iter()
            .filter(|row| matches!(row, PoolRow::Item { .. }))
            .collect(),
        (false, true) => media_pool::tree_rows(&folder_list, items, &state.expanded),
        (false, false) => media_pool::search_rows(&folder_list, items),
    };
    if let Some(current) = &base {
        breadcrumb(ui, state, &folder_list, current, &mut events);
    }
    let order: Vec<I> = rows
        .iter()
        .filter_map(|row| match row {
            PoolRow::Item { item, .. } => Some(item.id.clone()),
            PoolRow::Folder { .. } => None,
        })
        .collect();
    let mut menu_choices: Vec<MenuChoice<I, M::Action>> = Vec::new();
    let mut folder_actions: Vec<M::Action> = Vec::new();
    // `auto_shrink` off: the panel must fill the assigned width,
    // otherwise its resize springs back.
    let output = egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if rows.is_empty() && !query.is_empty() {
                ui.weak(t!("pool.search_no_results"));
            } else if empty && let Some(hint) = &empty_hint {
                ui.weak(hint.as_ref());
            }
            // Interacted with before the items: in egui the last one wins, so a click
            // on an item does not start the selection rectangle. The clip rect
            // is the viewport: `available_rect_before_wrap` is viewport-sized
            // but scrolls away with the content.
            let bg = ui.interact(
                ui.clip_rect(),
                ui.id().with("media_pool_bg"),
                egui::Sense::click_and_drag(),
            );
            bg.context_menu(|ui| {
                if ui.button(t!("pool.new_folder")).clicked() {
                    events.push(PoolEvent::NewFolder(base.clone()));
                    ui.close();
                }
                menus.background_menu(ui, &mut folder_actions);
            });
            let mut item_rects: Vec<(I, egui::Rect)> = Vec::new();
            let mut file_drop_rows: Vec<(egui::Rect, Option<F>)> = Vec::new();
            // The items leave a strip of background on the sides (and
            // `BOTTOM_PAD` below): with a full pool there would be no
            // free spot left to right click on.
            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(SIDE_PAD, 0))
                .show(ui, |ui| {
                    if grid {
                        let gap = ui.spacing().item_spacing.x;
                        let width = ui.available_width();
                        let columns = (((width + gap) / (MIN_GRID_TILE_W + gap)) as usize).max(1);
                        let tile_w = (width - gap * (columns - 1) as f32) / columns as f32;
                        let thumb_w = (tile_w - 2.0 * f32::from(GRID_TILE_MARGIN)).max(1.0);
                        state.grid_thumb = egui::vec2(thumb_w, thumb_w * 9.0 / 16.0);
                        for chunk in rows.chunks(columns) {
                            ui.horizontal(|ui| {
                                for row in chunk {
                                    match row {
                                        PoolRow::Folder { id, .. } => {
                                            let Some(folder) = folders.iter().find(|f| f.id == *id)
                                            else {
                                                continue;
                                            };
                                            let rect = folder_tile(
                                                ui,
                                                state,
                                                folder,
                                                &folder_list,
                                                menus,
                                                &mut folder_actions,
                                                &mut events,
                                            );
                                            file_drop_rows.push((rect, Some(id.clone())));
                                        }
                                        PoolRow::Item { item: entry, .. } => {
                                            let rect = item_row(
                                                ui,
                                                state,
                                                entry,
                                                0,
                                                layout,
                                                &shown,
                                                &order,
                                                &folder_list,
                                                &item_hint,
                                                menus,
                                                &mut menu_choices,
                                                &mut events,
                                            );
                                            file_drop_rows.push((rect, entry.folder.clone()));
                                            item_rects.push((entry.id.clone(), rect));
                                        }
                                    }
                                }
                            });
                        }
                        return;
                    }
                    for row in rows {
                        match row {
                            PoolRow::Folder { id, depth } => {
                                let folder = folders.iter().find(|f| f.id == id);
                                if let Some(folder) = folder {
                                    let rect = indented(ui, depth, |ui| {
                                        folder_row(
                                            ui,
                                            state,
                                            folder,
                                            &folder_list,
                                            menus,
                                            &mut folder_actions,
                                            &mut events,
                                        )
                                    });
                                    file_drop_rows.push((rect, Some(id)));
                                }
                            }
                            PoolRow::Item { item: entry, depth } => {
                                let rect = item_row(
                                    ui,
                                    state,
                                    &entry,
                                    depth,
                                    layout,
                                    &shown,
                                    &order,
                                    &folder_list,
                                    &item_hint,
                                    menus,
                                    &mut menu_choices,
                                    &mut events,
                                );
                                file_drop_rows.push((rect, entry.folder.clone()));
                                item_rects.push((entry.id, rect));
                            }
                        }
                    }
                });
            ui.add_space(BOTTOM_PAD);
            state.file_drop_folder = file_drop_target(ui, &file_drop_rows, grid, base.clone());
            if let Some(folder) = &state.file_drop_folder
                && let Some((rect, _)) = file_drop_rows
                    .iter()
                    .find(|(_, f)| f.as_ref() == Some(folder))
            {
                ui.painter()
                    .rect_filled(*rect, 3.0, crate::theme::ACCENT_TRANSLUCENT);
            }
            accept_drop(&bg, state, base.as_ref(), &folder_list, &mut events);
            if let Some((id, name, clicked_at)) = state.rename_pending.clone() {
                let wait = ui.ctx().options(|o| o.input_options.max_double_click_delay);
                let elapsed = ui.input(|i| i.time) - clicked_at;
                if elapsed > wait {
                    state.start_rename(RenameTarget::Item(id), name);
                } else {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_secs_f64(wait - elapsed));
                }
            }
            marquee(ui, &bg, state, &item_rects);
        });
    state.scroll_area = Some(media_pool::PoolScrollArea {
        id: output.id,
        viewport: output.inner_rect,
        max_offset: (output.content_size.y - output.inner_rect.height()).max(0.0),
    });
    for choice in menu_choices {
        match choice {
            MenuChoice::Rename(id, name) => state.start_rename(RenameTarget::Item(id), name),
            MenuChoice::Action(action) => events.push(PoolEvent::Action(action)),
        }
    }
    events.extend(folder_actions.into_iter().map(PoolEvent::Action));
    events
}

fn marquee<I: PoolId, F: PoolId>(
    ui: &egui::Ui,
    bg: &egui::Response,
    state: &mut PoolState<I, F>,
    item_rects: &[(I, egui::Rect)],
) {
    if bg.drag_started() {
        if let Some(pos) = bg.interact_pointer_pos() {
            state.marquee = Some((pos, pos));
        }
    } else if bg.dragged() {
        if let (Some((_, end)), Some(pos)) = (&mut state.marquee, bg.interact_pointer_pos()) {
            *end = pos;
        }
    } else if bg.drag_stopped() {
        if let Some((start, end)) = state.marquee.take() {
            let rect = egui::Rect::from_two_pos(start, end);
            let hits = item_rects
                .iter()
                .filter(|(_, r)| r.intersects(rect))
                .map(|(id, _)| id.clone());
            state.select_only(hits);
        }
    } else if bg.clicked() {
        state.rename_pending = None;
        state.clear();
    }
    if let Some((start, end)) = state.marquee {
        let rect = egui::Rect::from_two_pos(start, end);
        ui.painter()
            .rect_filled(rect, 0.0, crate::theme::ACCENT_TRANSLUCENT);
        ui.painter().rect_stroke(
            rect,
            0.0,
            egui::Stroke::new(1.0, crate::theme::ACCENT),
            egui::StrokeKind::Inside,
        );
    }
}

/// Whether the payload being dragged holds items of this pool: as an
/// [`ItemsDrag`], or already turned into a `MediaDragSet`.
fn carries_own_items<I: PoolId, F>(ctx: &egui::Context, state: &PoolState<I, F>) -> bool {
    !state.dragging.is_empty()
        && (egui::DragAndDrop::has_payload_of_type::<ItemsDrag<I>>(ctx)
            || egui::DragAndDrop::has_payload_of_type::<timeline_ui::MediaDragSet>(ctx))
}

/// The folder of the row under the pointer while files are dragged in from
/// the file manager: a folder row, or an item in it. `rows` comes in panel
/// order, the folder's own row first.
fn file_drop_target<F: Clone>(
    ui: &egui::Ui,
    rows: &[(egui::Rect, Option<F>)],
    grid: bool,
    base: Option<F>,
) -> Option<F> {
    let pointer = ui.input(|i| {
        (!i.raw.hovered_files.is_empty())
            .then(|| i.pointer.latest_pos())
            .flatten()
    })?;
    if !ui.clip_rect().contains(pointer) {
        return None;
    }
    // The gaps between rows count as the row above, or the folder would
    // flicker off between its items.
    let gap = ui.spacing().item_spacing.y;
    match rows.iter().find(|(rect, _)| {
        let rect = rect.expand(gap / 2.0);
        if grid {
            rect.contains(pointer)
        } else {
            rect.y_range().contains(pointer.y)
        }
    }) {
        Some((_, folder)) => folder.clone(),
        None => base,
    }
}

/// Drops onto the pool: its own items or a folder dragged into `folder`.
/// The payload type is checked first: `dnd_release_payload` takes the
/// payload even when its type does not match.
fn accept_drop<I: PoolId, F: PoolId, A>(
    resp: &egui::Response,
    state: &mut PoolState<I, F>,
    folder: Option<&F>,
    folders: &[(F, &str, Option<F>)],
    events: &mut Vec<PoolEvent<I, F, A>>,
) {
    if !resp.contains_pointer() || !resp.ctx.input(|i| i.pointer.any_released()) {
        return;
    }
    if carries_own_items(&resp.ctx, state) {
        egui::DragAndDrop::clear_payload(&resp.ctx);
        let moved = std::mem::take(&mut state.dragging);
        // Opened and scrolled to, or the moved items would vanish into it.
        state.expanded.extend(folder.cloned());
        state.reveal = moved.first().cloned();
        events.push(PoolEvent::MoveItems(moved, folder.cloned()));
    } else if egui::DragAndDrop::has_payload_of_type::<FolderDrag<F>>(&resp.ctx)
        && let Some(dragged) = resp.dnd_release_payload::<FolderDrag<F>>()
        && media_pool::can_move_folder(folders, &dragged.0, folder)
        && folders
            .iter()
            .find(|(id, ..)| *id == dragged.0)
            .is_some_and(|(_, _, parent)| parent.as_ref() != folder)
    {
        events.push(PoolEvent::MoveFolder(dragged.0.clone(), folder.cloned()));
        state.expanded.extend(folder.cloned());
    }
}

/// Returns the rect of the row.
fn folder_row<I: PoolId, F: PoolId, M: PoolMenus<I, F>>(
    ui: &mut egui::Ui,
    state: &mut PoolState<I, F>,
    folder: &PoolFolder<F>,
    folders: &[(F, &str, Option<F>)],
    menus: &M,
    actions: &mut Vec<M::Action>,
    events: &mut Vec<PoolEvent<I, F, M::Action>>,
) -> egui::Rect {
    let id = &folder.id;
    let expanded = state.expanded.contains(id);
    let rect = ui
        .allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::hover())
        .0;
    let own_drag = carries_own_items(ui.ctx(), state);
    let target = RenameTarget::Folder(id.clone());
    let renaming = state.renaming.as_mut().filter(|r| r.target == target);
    let sense = if renaming.is_some() {
        egui::Sense::hover()
    } else {
        egui::Sense::click_and_drag()
    };
    let resp = ui.interact(rect, ui.id().with(("media_pool_folder", id)), sense);
    let drop_hover = (own_drag && resp.contains_pointer())
        || resp
            .dnd_hover_payload::<FolderDrag<F>>()
            .is_some_and(|d| d.0 != *id);
    let visuals = ui.visuals();
    if drop_hover {
        ui.painter()
            .rect_filled(rect, 3.0, crate::theme::ACCENT_TRANSLUCENT);
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, 3.0, visuals.widgets.hovered.weak_bg_fill);
    }
    let color = visuals.text_color();
    let arrow = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 8.0, rect.center().y),
        egui::vec2(8.0, 8.0),
    );
    let points = if expanded {
        vec![arrow.left_top(), arrow.right_top(), arrow.center_bottom()]
    } else {
        vec![arrow.left_top(), arrow.right_center(), arrow.left_bottom()]
    };
    ui.painter().add(egui::Shape::convex_polygon(
        points,
        color,
        egui::Stroke::NONE,
    ));
    paint_folder_icon(
        ui.painter(),
        egui::Rect::from_min_size(
            egui::pos2(rect.left() + 18.0, rect.center().y - 5.0),
            egui::vec2(15.0, 11.0),
        ),
        visuals.weak_text_color(),
    );
    let text_rect = rect.with_min_x(rect.left() + 38.0);
    match renaming {
        Some(rename) => {
            let done = ui
                .scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
                    rename_field(ui, rename)
                })
                .inner;
            if let Some(new_name) = done {
                state.renaming = None;
                if let Some(name) = new_name
                    && name != folder.name
                {
                    events.push(PoolEvent::RenameFolder(id.clone(), name));
                }
            }
        }
        None => {
            ui.painter()
                .with_clip_rect(text_rect.intersect(ui.clip_rect()))
                .text(
                    text_rect.left_center(),
                    egui::Align2::LEFT_CENTER,
                    &folder.name,
                    egui::FontId::proportional(14.0),
                    color,
                );
        }
    }
    if state.selected_folder.as_ref() == Some(id) {
        paint_selected(ui, rect, 3.0);
    }
    if resp.clicked() {
        // The arrow only opens and closes: what is selected stays selected.
        let on_arrow = resp
            .interact_pointer_pos()
            .is_some_and(|pos| pos.x < arrow.right() + 4.0);
        if !on_arrow {
            state.select_folder(id.clone());
        }
        state.rename_pending = None;
        if expanded {
            state.expanded.remove(id);
        } else {
            state.expanded.insert(id.clone());
        }
    }
    folder_drag_and_menu(ui, state, &resp, folder, folders, menus, actions, events);
    rect
}

/// What a folder row and a folder tile share: dragging it, dropping on it,
/// its context menu.
#[allow(clippy::too_many_arguments)]
fn folder_drag_and_menu<I: PoolId, F: PoolId, M: PoolMenus<I, F>>(
    ui: &egui::Ui,
    state: &mut PoolState<I, F>,
    resp: &egui::Response,
    folder: &PoolFolder<F>,
    folders: &[(F, &str, Option<F>)],
    menus: &M,
    actions: &mut Vec<M::Action>,
    events: &mut Vec<PoolEvent<I, F, M::Action>>,
) {
    let id = &folder.id;
    let target = RenameTarget::Folder(id.clone());
    resp.dnd_set_drag_payload(FolderDrag(id.clone()));
    if resp.dragged() {
        media_pool_ui::show_drag_ghost(ui, resp.id, &folder.name);
    }
    accept_drop(resp, state, Some(id), folders, events);
    resp.context_menu(|ui| {
        if ui.button(t!("pool.new_folder")).clicked() {
            events.push(PoolEvent::NewFolder(Some(id.clone())));
            ui.close();
        }
        if ui.button(t!("pool.rename")).clicked() {
            state.start_rename(target.clone(), folder.name.clone());
            ui.close();
        }
        menus.folder_menu(ui, id, actions);
        ui.separator();
        if ui
            .button(t!("pool.delete_folder"))
            .on_hover_text(t!("pool.delete_folder_hint"))
            .clicked()
        {
            events.push(PoolEvent::DeleteFolder(id.clone()));
            ui.close();
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn folder_tile<I: PoolId, F: PoolId, M: PoolMenus<I, F>>(
    ui: &mut egui::Ui,
    state: &mut PoolState<I, F>,
    folder: &PoolFolder<F>,
    folders: &[(F, &str, Option<F>)],
    menus: &M,
    actions: &mut Vec<M::Action>,
    events: &mut Vec<PoolEvent<I, F, M::Action>>,
) -> egui::Rect {
    let id = &folder.id;
    let target = RenameTarget::Folder(id.clone());
    let renaming = state.renaming.as_mut().filter(|r| r.target == target);
    let is_renaming = renaming.is_some();
    let mut rename_done = None;
    let thumb_size = state.grid_thumb;
    let rect = egui::Frame::NONE
        .inner_margin(GRID_TILE_MARGIN)
        .show(ui, |ui| {
            ui.set_width(thumb_size.x);
            ui.vertical(|ui| {
                let (thumb, _) = ui.allocate_exact_size(thumb_size, egui::Sense::hover());
                paint_folder_icon(
                    ui.painter(),
                    egui::Rect::from_center_size(
                        thumb.center() + egui::vec2(0.0, thumb.height() * 0.05),
                        egui::vec2(0.9, 0.64) * thumb.height(),
                    ),
                    ui.visuals().weak_text_color(),
                );
                match renaming {
                    Some(rename) => rename_done = rename_field(ui, rename),
                    None => {
                        ui.add(egui::Label::new(&folder.name).truncate());
                    }
                }
            });
        })
        .response
        .rect;
    if let Some(new_name) = rename_done {
        state.renaming = None;
        if let Some(name) = new_name
            && name != folder.name
        {
            events.push(PoolEvent::RenameFolder(id.clone(), name));
        }
    }
    let sense = if is_renaming {
        egui::Sense::hover()
    } else {
        egui::Sense::click_and_drag()
    };
    let resp = ui
        .interact(rect, ui.id().with(("media_pool_folder", id)), sense)
        .on_hover_text(t!("pool.folder_open_hint"));
    let drop_hover = (carries_own_items(ui.ctx(), state) && resp.contains_pointer())
        || resp
            .dnd_hover_payload::<FolderDrag<F>>()
            .is_some_and(|d| d.0 != *id);
    if drop_hover {
        ui.painter()
            .rect_filled(rect, 4.0, crate::theme::ACCENT_TRANSLUCENT);
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, 4.0, egui::Color32::from_white_alpha(8));
    }
    if state.selected_folder.as_ref() == Some(id) {
        paint_selected(ui, rect, 4.0);
    }
    if resp.double_clicked() {
        state.grid_folder = Some(id.clone());
        state.clear();
        state.rename_pending = None;
    } else if resp.clicked() {
        state.select_folder(id.clone());
        state.rename_pending = None;
    }
    folder_drag_and_menu(ui, state, &resp, folder, folders, menus, actions, events);
    rect
}

/// Path from the root to the folder the grid shows: a click goes back to a
/// level, and items or folders dropped on it move there.
fn breadcrumb<I: PoolId, F: PoolId, A>(
    ui: &mut egui::Ui,
    state: &mut PoolState<I, F>,
    folders: &[(F, &str, Option<F>)],
    current: &F,
    events: &mut Vec<PoolEvent<I, F, A>>,
) {
    let path = media_pool::folder_path(folders, current);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let levels = std::iter::once((None, t!("pool.grid_root").into_owned())).chain(
            path.iter().map(|f| {
                let name = folders
                    .iter()
                    .find(|(id, ..)| id == f)
                    .map_or_else(String::new, |(_, name, _)| name.to_string());
                (Some(f.clone()), name)
            }),
        );
        for (i, (folder, name)) in levels.enumerate() {
            if i > 0 {
                ui.weak("›");
            }
            let last = folder.as_ref() == Some(current);
            let text = if last {
                egui::RichText::new(name).strong()
            } else {
                egui::RichText::new(name)
            };
            let resp = ui.add(egui::Button::new(text).frame(false));
            if !last && resp.clicked() {
                state.grid_folder = folder.clone();
            }
            if !last
                && (carries_own_items(ui.ctx(), state)
                    || egui::DragAndDrop::has_payload_of_type::<FolderDrag<F>>(ui.ctx()))
                && resp.contains_pointer()
            {
                ui.painter()
                    .rect_filled(resp.rect, 3.0, crate::theme::ACCENT_TRANSLUCENT);
            }
            accept_drop(&resp, state, folder.as_ref(), folders, events);
        }
    });
}

fn paint_folder_icon(painter: &egui::Painter, body: egui::Rect, color: egui::Color32) {
    let tab = egui::vec2(body.width() * 0.4, body.height() * 0.27);
    painter.rect_filled(
        egui::Rect::from_min_size(body.left_top() - egui::vec2(0.0, tab.y * 0.67), tab),
        1.0,
        color,
    );
    painter.rect_filled(body, body.height() * 0.14, color);
}

/// Small glyph of what an item is, for the list that has no thumbnails.
fn paint_kind_icon<I, F>(ui: &mut egui::Ui, entry: &PoolEntry<I, F>) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 12.0), egui::Sense::hover());
    let visuals = ui.visuals();
    let color = visuals.weak_text_color();
    let painter = ui.painter();
    let meta = &entry.meta;
    match entry.thumb {
        Thumb::Offline => paint_offline_thumbnail(painter, rect),
        Thumb::Timeline => paint_film_icon(painter, rect, color, visuals.panel_fill),
        _ if !meta.has_video => {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "🔊",
                egui::FontId::proportional(11.0),
                color,
            );
        }
        _ if meta.is_image() => {
            let frame = rect.shrink2(egui::vec2(1.0, 1.0));
            painter.rect_stroke(
                frame,
                1.0,
                egui::Stroke::new(1.2, color),
                egui::StrokeKind::Inside,
            );
            painter.add(egui::Shape::convex_polygon(
                vec![
                    frame.left_bottom() + egui::vec2(2.0, -2.0),
                    egui::pos2(frame.left() + 6.0, frame.top() + 4.5),
                    egui::pos2(frame.left() + 10.0, frame.bottom() - 2.0),
                ],
                color,
                egui::Stroke::NONE,
            ));
            painter.circle_filled(
                egui::pos2(frame.right() - 3.5, frame.top() + 3.5),
                1.5,
                color,
            );
        }
        _ => {
            let frame = rect.shrink2(egui::vec2(1.0, 1.0));
            painter.rect_stroke(
                frame,
                2.0,
                egui::Stroke::new(1.2, color),
                egui::StrokeKind::Inside,
            );
            let c = frame.center();
            painter.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(c.x - 2.0, c.y - 3.0),
                    egui::pos2(c.x + 3.0, c.y),
                    egui::pos2(c.x - 2.0, c.y + 3.0),
                ],
                color,
                egui::Stroke::NONE,
            ));
        }
    }
}

/// Returns the rect of the row.
#[allow(clippy::too_many_arguments)]
fn item_row<I: PoolId, F: PoolId, M: PoolMenus<I, F>>(
    ui: &mut egui::Ui,
    state: &mut PoolState<I, F>,
    entry: &PoolEntry<I, F>,
    depth: usize,
    layout: PoolLayout,
    columns: &[ColumnSetup],
    order: &[I],
    folders: &[(F, &str, Option<F>)],
    hint: &str,
    menus: &M,
    menu_choices: &mut Vec<MenuChoice<I, M::Action>>,
    events: &mut Vec<PoolEvent<I, F, M::Action>>,
) -> egui::Rect {
    let id = &entry.id;
    let meta = &entry.meta;
    let columns_right = state.columns_right;
    let cells = columns;
    let name_right =
        |ui: &egui::Ui| columns_right.min(ui.max_rect().right()) - columns_width(cells);
    let grid_thumb = state.grid_thumb;
    let target = RenameTarget::Item(id.clone());
    let renaming = state.renaming.as_mut().filter(|r| r.target == target);
    let is_renaming = renaming.is_some();
    let mut rename_done = None;
    let mut label_rect = egui::Rect::NOTHING;
    let name = |ui: &mut egui::Ui| match renaming {
        Some(rename) => rename_done = rename_field(ui, rename),
        None => label_rect = ui.add(egui::Label::new(&entry.name).truncate()).rect,
    };
    let rect = match layout {
        PoolLayout::Details => indented(ui, depth, |ui| {
            ui.group(|ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    paint_thumb(ui, &entry.thumb, meta, DETAILS_THUMB);
                    let name_right = name_right(ui);
                    let name_w = name_width(ui, entry, name_right);
                    let details = ui.vertical(|ui| {
                        ui.set_width(name_w);
                        name(ui);
                        ui.add(
                            egui::Label::new(egui::RichText::new(meta_line(entry)).small())
                                .truncate(),
                        );
                        if entry.usage.is_some() {
                            ui.add_space(DETAILS_USAGE_BAR_HEIGHT);
                        }
                    });
                    column_cells(ui, entry, cells, name_right);
                    // Under the details, as long as the row: wider than the
                    // name column, so painted over the space kept for it.
                    let details = details.response.rect;
                    paint_usage_bar(
                        ui,
                        entry,
                        egui::Rect::from_x_y_ranges(
                            details.left()..=ui.min_rect().right(),
                            details.y_range(),
                        ),
                        DETAILS_USAGE_BAR_HEIGHT,
                    );
                });
            })
            .response
            .rect
        }),
        PoolLayout::List => indented(ui, depth, |ui| {
            let rect = egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(4, 1))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        paint_kind_icon(ui, entry);
                        let name_right = name_right(ui);
                        let name_w = name_width(ui, entry, name_right);
                        ui.allocate_ui_with_layout(
                            egui::vec2(name_w, ui.spacing().interact_size.y),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_width(name_w);
                                name(ui);
                            },
                        );
                        column_cells(ui, entry, cells, name_right);
                    });
                })
                .response
                .rect;
            // Thinner: a list row is short.
            paint_usage_bar(
                ui,
                entry,
                rect.shrink2(egui::vec2(4.0, 0.0)),
                USAGE_BAR_HEIGHT / 4.0,
            );
            rect
        }),
        PoolLayout::Grid => {
            egui::Frame::NONE
                .inner_margin(GRID_TILE_MARGIN)
                .show(ui, |ui| {
                    ui.set_width(grid_thumb.x);
                    ui.vertical(|ui| {
                        let thumb = paint_thumb(ui, &entry.thumb, meta, grid_thumb);
                        paint_usage_bar(ui, entry, thumb, USAGE_BAR_HEIGHT);
                        name(ui);
                    });
                })
                .response
                .rect
        }
    };
    if entry.proxy == Some(proxy_worker::ProxyState::Ready) {
        let rect = rect.shrink(1.0);
        ui.painter().rect_filled(
            egui::Rect::from_min_size(rect.left_top(), egui::vec2(2.0, rect.height())),
            1.0,
            timeline_ui::PROXY_COLOR,
        );
    }
    let interact_id = ui.id().with("media_pool_item").with(id);
    // While renaming, the item must not steal the clicks of the text field.
    let sense = if is_renaming {
        egui::Sense::hover()
    } else {
        egui::Sense::click_and_drag()
    };
    let resp = ui.interact(rect, interact_id, sense).on_hover_text(hint);
    if let Some(new_name) = rename_done {
        state.renaming = None;
        if let Some(name) = new_name
            && name != entry.name
        {
            events.push(PoolEvent::Rename(id.clone(), name));
        }
    }
    if state.reveal.as_ref() == Some(id) {
        state.reveal = None;
        ui.scroll_to_rect(rect, Some(egui::Align::Center));
    }
    if state.selected.contains(id) {
        paint_selected(ui, rect, 4.0);
    }
    if resp.clicked() {
        let modifiers = ui.input(|i| i.modifiers);
        let on_name = entry.renamable
            && modifiers.is_none()
            && state.single_selected() == Some(id)
            && resp
                .interact_pointer_pos()
                .is_some_and(|pos| label_rect.contains(pos));
        state.click(id.clone(), modifiers, order);
        state.rename_pending =
            on_name.then(|| (id.clone(), entry.name.clone(), ui.input(|i| i.time)));
    }
    // Right click or drag outside the selection replaces it (as on the
    // timeline, see `timeline_ui::drag_group_for`).
    if (resp.secondary_clicked() || resp.drag_started()) && !state.selected.contains(id) {
        state.click(id.clone(), egui::Modifiers::NONE, order);
    }
    resp.context_menu(|ui| {
        menus.item_menu(ui, entry, state.selected.len().max(1), menu_choices);
    });
    if resp.drag_started() {
        state.rename_pending = None;
        // The whole selection, in panel order: the timeline appends them
        // one after the other.
        let dragged: Vec<I> = order
            .iter()
            .filter(|i| state.selected.contains(i))
            .cloned()
            .collect();
        state.dragging = dragged.clone();
        egui::DragAndDrop::set_payload(ui.ctx(), ItemsDrag(dragged.clone()));
        events.push(PoolEvent::DragStarted(dragged));
    }
    accept_drop(&resp, state, entry.folder.as_ref(), folders, events);
    if resp.double_clicked() {
        state.rename_pending = None;
        events.push(PoolEvent::Open(id.clone()));
    }
    if resp.dragged() {
        let count = state.dragging.len();
        let ghost = if count > 1 {
            t!("pool.items", count = count).into_owned()
        } else {
            entry.name.clone()
        };
        media_pool_ui::show_drag_ghost(ui, interact_id, &ghost);
    }
    rect
}

/// Width left to the name before `name_right`, the proxy badge excluded.
fn name_width<I, F>(ui: &egui::Ui, entry: &PoolEntry<I, F>, name_right: f32) -> f32 {
    let badge = if entry.proxy.is_some() {
        PROXY_BADGE_W
    } else {
        0.0
    };
    (name_right - badge - ui.cursor().min.x - ui.spacing().item_spacing.x).max(0.0)
}

fn columns_width(columns: &[ColumnSetup]) -> f32 {
    columns.iter().map(|c| c.width).sum()
}

/// Narrows the columns until `MIN_NAME_COL_W` of `width` is left to the name,
/// none of them under `MIN_COLUMN_W`.
fn fit_columns(columns: &mut [ColumnSetup], width: f32) {
    let min = MIN_COLUMN_W * columns.len() as f32;
    let spare = columns_width(columns) - min;
    let room = (width - MIN_NAME_COL_W - min).max(0.0);
    if spare > room {
        for c in columns {
            // Divided first: a huge saved width would overflow.
            c.width = MIN_COLUMN_W + (c.width - MIN_COLUMN_W) / spare * room;
        }
    }
}

/// Moves the left edge of column `i` to `x`, from the left of the header:
/// what it gains, the column before it (the name for the first) loses.
fn move_divider(columns: &mut [ColumnSetup], width: f32, i: usize, x: f32) {
    let right = width - columns_width(&columns[i + 1..]);
    let left = right - columns[i].width;
    let min = match i {
        0 => MIN_NAME_COL_W,
        _ => left - columns[i - 1].width + MIN_COLUMN_W,
    };
    // `min` last: in a tiny panel the two limits may cross.
    let x = x.min(right - MIN_COLUMN_W).max(min.min(left));
    columns[i].width = right - x;
    if i > 0 {
        columns[i - 1].width += x - left;
    }
}

fn column_label(column: PoolColumn) -> std::borrow::Cow<'static, str> {
    match column {
        PoolColumn::AudioUses => t!("pool.audio_uses"),
        PoolColumn::VideoUses => t!("pool.video_uses"),
        PoolColumn::Duration => t!("pool.duration"),
    }
}

fn column_text<I, F>(entry: &PoolEntry<I, F>, column: PoolColumn) -> String {
    match column {
        PoolColumn::AudioUses => entry.uses.map(|u| u.audio.to_string()).unwrap_or_default(),
        PoolColumn::VideoUses => entry.uses.map(|u| u.video.to_string()).unwrap_or_default(),
        PoolColumn::Duration => duration_text(&entry.meta),
    }
}

/// The values under their header columns, the proxy badge before them.
fn column_cells<I, F>(
    ui: &mut egui::Ui,
    entry: &PoolEntry<I, F>,
    columns: &[ColumnSetup],
    name_right: f32,
) {
    let row = egui::vec2(
        (name_right + columns_width(columns) - ui.cursor().min.x).max(0.0),
        ui.spacing().interact_size.y,
    );
    ui.allocate_ui_with_layout(
        row,
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            let spacing = std::mem::take(&mut ui.spacing_mut().item_spacing.x);
            for c in columns.iter().rev() {
                let text = egui::RichText::new(column_text(entry, c.column)).monospace();
                ui.add_sized(
                    egui::vec2(c.width, ui.available_height()),
                    egui::Label::new(text).truncate(),
                );
            }
            ui.add_space(spacing);
            ui.spacing_mut().item_spacing.x = spacing;
            proxy_badge(ui, entry.proxy);
        },
    );
}

fn duration_text(meta: &vv_core::MediaMeta) -> String {
    // An image has no real duration.
    if meta.is_image() {
        "—".to_string()
    } else {
        format_duration(meta.duration_frames, meta.fps.as_f64())
    }
}

fn layout_button(ui: &mut egui::Ui, current: &mut PoolLayout, layout: PoolLayout) {
    let hint = match layout {
        PoolLayout::Details => t!("pool.layout_details"),
        PoolLayout::List => t!("pool.layout_list"),
        PoolLayout::Grid => t!("pool.layout_grid"),
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
    let resp = resp.on_hover_text(hint);
    if resp.clicked() {
        *current = layout;
    }
    let visuals = ui.visuals();
    let active = *current == layout;
    if active || resp.hovered() {
        let fill = if active {
            visuals.widgets.active.weak_bg_fill
        } else {
            visuals.widgets.hovered.weak_bg_fill
        };
        ui.painter().rect_filled(rect, 3.0, fill);
    }
    let color = if active {
        visuals.strong_text_color()
    } else {
        visuals.weak_text_color()
    };
    let painter = ui.painter();
    let c = rect.center();
    let bar = |x0: f32, x1: f32, y: f32, h: f32| {
        egui::Rect::from_min_max(
            egui::pos2(c.x + x0, c.y + y),
            egui::pos2(c.x + x1, c.y + y + h),
        )
    };
    match layout {
        PoolLayout::Details => {
            for y in [-6.0, 1.0] {
                painter.rect_filled(bar(-6.0, -1.0, y, 5.0), 1.0, color);
                painter.rect_filled(bar(1.0, 6.0, y + 1.5, 2.0), 0.0, color);
            }
        }
        PoolLayout::List => {
            for y in [-6.0, -2.5, 1.0, 4.5] {
                painter.rect_filled(bar(-6.0, 6.0, y, 1.5), 0.0, color);
            }
        }
        PoolLayout::Grid => {
            for (x, y) in [(-6.0, -6.0), (1.0, -6.0), (-6.0, 1.0), (1.0, 1.0)] {
                painter.rect_filled(bar(x, x + 5.0, y, 5.0), 1.0, color);
            }
        }
    }
}

fn paint_selected(ui: &egui::Ui, rect: egui::Rect, rounding: f32) {
    ui.painter().rect_stroke(
        rect,
        rounding,
        egui::Stroke::new(2.0, egui::Color32::WHITE),
        egui::StrokeKind::Inside,
    );
    ui.painter()
        .rect_filled(rect, rounding, egui::Color32::from_white_alpha(18));
}

/// Along the bottom of `rect`: the used ranges over a dark track. An unused
/// image shows nothing, as it cannot be used in part.
fn paint_usage_bar<I, F>(ui: &egui::Ui, entry: &PoolEntry<I, F>, rect: egui::Rect, height: f32) {
    let Some(used) = &entry.usage else {
        return;
    };
    let total = entry.meta.duration_frames;
    if total == 0 || (used.is_empty() && entry.meta.is_image()) {
        return;
    }
    let track = egui::Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - height), rect.max);
    let painter = ui.painter();
    painter.rect_filled(track, 0.0, egui::Color32::from_black_alpha(160));
    let x_of = |frame: FrameIdx| track.left() + track.width() * (frame as f32 / total as f32);
    for &(start, end) in used {
        let left = x_of(start);
        // At least a pixel wide, or a single frame of a long media vanishes.
        let right = x_of(end).max(left + 1.0);
        painter.rect_filled(
            egui::Rect::from_x_y_ranges(left..=right, track.y_range()),
            0.0,
            crate::theme::ACCENT,
        );
    }
}

fn paint_thumb(
    ui: &mut egui::Ui,
    thumb: &Thumb,
    meta: &vv_core::MediaMeta,
    thumb_size: egui::Vec2,
) -> egui::Rect {
    let (rect, _) = ui.allocate_exact_size(thumb_size, egui::Sense::hover());
    if let Thumb::Texture(texture) = thumb {
        let tex_size = texture.size_vec2();
        let scale = (thumb_size.x / tex_size.x).min(thumb_size.y / tex_size.y);
        ui.painter().rect_filled(rect, 2.0, egui::Color32::BLACK);
        egui::Image::new(texture)
            .fit_to_exact_size(tex_size * scale)
            .paint_at(
                ui,
                egui::Rect::from_center_size(rect.center(), tex_size * scale),
            );
        return rect;
    }
    ui.painter()
        .rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);
    match thumb {
        Thumb::Offline => paint_offline_thumbnail(ui.painter(), rect),
        Thumb::Timeline => paint_film_icon(
            ui.painter(),
            rect,
            ui.visuals().weak_text_color(),
            ui.visuals().extreme_bg_color,
        ),
        _ if !meta.has_video => {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "🔊",
                egui::FontId::proportional(thumb_size.y / 2.0),
                ui.visuals().weak_text_color(),
            );
        }
        _ => {}
    }
    rect
}

fn meta_line<I, F>(entry: &PoolEntry<I, F>) -> std::borrow::Cow<'static, str> {
    let meta = &entry.meta;
    if meta.is_image() {
        t!("pool.meta_image", width = meta.width, height = meta.height)
    } else if meta.has_video {
        format!(
            "{}x{} · {:.2}fps · {}",
            meta.width,
            meta.height,
            meta.fps.as_f64(),
            if meta.has_audio {
                t!("pool.audio")
            } else {
                t!("pool.muted")
            }
        )
        .into()
    } else {
        t!(
            "pool.meta_audio",
            rate = meta.sample_rate,
            channels = meta.channels
        )
    }
}

fn proxy_badge(ui: &mut egui::Ui, proxy: Option<proxy_worker::ProxyState>) {
    match proxy {
        Some(proxy_worker::ProxyState::Generating(f)) => {
            media_pool_ui::proxy_progress_ring(ui, Some(f)).on_hover_text(t!(
                "pool.proxy_progress",
                percent = format!("{:.0}", f * 100.0)
            ));
        }
        Some(proxy_worker::ProxyState::Queued) => {
            media_pool_ui::proxy_progress_ring(ui, None).on_hover_text(t!("pool.proxy_queued"));
        }
        Some(proxy_worker::ProxyState::Failed) => {
            ui.colored_label(egui::Color32::RED, "!")
                .on_hover_text(t!("pool.proxy_failed"));
        }
        _ => {}
    }
}

/// Column header: every cell is clickable in full (not just the text), as
/// in a file manager list.
/// A right click chooses which of the `available` columns are shown, a drag
/// moves a column, a drag of a divider resizes the two beside it.
fn pool_header<I: PoolId, F: PoolId>(
    ui: &mut egui::Ui,
    state: &mut PoolState<I, F>,
    available: &[PoolColumn],
    shown: &[ColumnSetup],
    columns: &mut PoolColumns,
) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, HEADER_HEIGHT), egui::Sense::hover());
    let columns_w = columns_width(shown);
    let name_w = (width - columns_w).max(0.0);
    let name_rect = egui::Rect::from_min_size(rect.left_top(), egui::vec2(name_w, HEADER_HEIGHT));
    ui.painter()
        .rect_filled(rect, 0.0, ui.visuals().widgets.inactive.weak_bg_fill);
    state.columns_right = name_rect.right() + columns_w;
    let mut cells: Vec<HeaderCell> = vec![(SortKey::Name, t!("pool.name"), None, name_rect)];
    let mut left = name_rect.right();
    for &ColumnSetup { column, width, .. } in shown {
        let right = (left + width).min(rect.right());
        let cell = rect.with_min_x(left).with_max_x(right);
        let hint = match column {
            PoolColumn::AudioUses => Some(t!("pool.audio_uses_hint")),
            PoolColumn::VideoUses => Some(t!("pool.video_uses_hint")),
            PoolColumn::Duration => None,
        };
        cells.push((SortKey::Column(column), column_label(column), hint, cell));
        left = right;
    }
    let mut menu_area = ui.interact(
        rect,
        ui.id().with("media_pool_header_menu"),
        egui::Sense::click(),
    );
    let sort = state.sort;
    let mut moved = None;
    for (key, label, hint, cell) in cells.iter().cloned() {
        let sense = match key {
            SortKey::Name => egui::Sense::click(),
            SortKey::Column(_) => egui::Sense::click_and_drag(),
        };
        let mut resp = ui.interact(cell, ui.id().with(("media_pool_header", key)), sense);
        let dragged = resp.dragged_by(egui::PointerButton::Primary);
        if dragged
            && let SortKey::Column(column) = key
            && let Some(pos) = resp.interact_pointer_pos()
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            moved = drop_place(&cells[1..], column, pos.x).map(|target| (column, target));
        }
        if let Some(hint) = hint {
            resp = resp.on_hover_text(hint);
        }
        let active = sort.key == key;
        let bg = if dragged {
            crate::theme::ACCENT_TRANSLUCENT
        } else if resp.hovered() {
            ui.visuals().widgets.hovered.weak_bg_fill
        } else if active {
            ui.visuals().widgets.active.weak_bg_fill
        } else {
            ui.visuals().widgets.inactive.weak_bg_fill
        };
        ui.painter().rect_filled(cell, 0.0, bg);
        let text_color = ui.visuals().strong_text_color();
        ui.painter()
            .with_clip_rect(cell.intersect(ui.clip_rect()))
            .text(
                cell.left_center() + egui::vec2(6.0, 0.0),
                egui::Align2::LEFT_CENTER,
                label,
                egui::FontId::proportional(13.0),
                text_color,
            );
        if active {
            // Small triangle drawn by hand instead of a character: the ones
            // in system fonts are tall and pointy, this one is squashed.
            let c = egui::pos2(cell.right() - 10.0, cell.center().y);
            let (w, h) = (4.5, 2.5);
            let points = if sort.ascending {
                vec![
                    egui::pos2(c.x - w, c.y + h),
                    egui::pos2(c.x + w, c.y + h),
                    egui::pos2(c.x, c.y - h),
                ]
            } else {
                vec![
                    egui::pos2(c.x - w, c.y - h),
                    egui::pos2(c.x + w, c.y - h),
                    egui::pos2(c.x, c.y + h),
                ]
            };
            ui.painter().add(egui::Shape::convex_polygon(
                points,
                text_color,
                egui::Stroke::NONE,
            ));
        }
        if resp.clicked() {
            state.toggle_sort(key);
        }
        menu_area |= resp;
    }
    if let Some((column, target)) = moved {
        columns.move_to(column, target);
        ui.ctx().request_repaint();
    }
    // After the cells: in egui the last one interacted with wins.
    for (i, (.., cell)) in cells[1..].iter().enumerate() {
        menu_area |= column_divider(ui, rect, cell.left(), i, shown, columns);
    }
    // Open until a click outside, to toggle more than one column at once.
    egui::Popup::context_menu(&menu_area)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            for &column in available {
                let on = &mut columns.get_mut(column).shown;
                ui.checkbox(on, column_label(column));
            }
        });
}

type HeaderCell = (
    SortKey,
    std::borrow::Cow<'static, str>,
    Option<std::borrow::Cow<'static, str>>,
    egui::Rect,
);

/// The column whose place `dragged` takes with the pointer at `x`: the
/// farthest one whose center it went past, or with columns of different
/// widths the two would keep swapping.
fn drop_place(cells: &[HeaderCell], dragged: PoolColumn, x: f32) -> Option<PoolColumn> {
    let from = cells
        .iter()
        .position(|(key, ..)| *key == SortKey::Column(dragged))?;
    let center = |i: usize| cells[i].3.center().x;
    let to = (0..from)
        .find(|&i| x < center(i))
        .or_else(|| (from + 1..cells.len()).rev().find(|&i| x > center(i)))?;
    match cells[to].0 {
        SortKey::Column(column) => Some(column),
        SortKey::Name => None,
    }
}

/// The divider at `x`, on the left of column `i` of `shown`.
fn column_divider(
    ui: &egui::Ui,
    header: egui::Rect,
    x: f32,
    i: usize,
    shown: &[ColumnSetup],
    columns: &mut PoolColumns,
) -> egui::Response {
    let divider = ui
        .interact(
            egui::Rect::from_center_size(
                egui::pos2(x, header.center().y),
                egui::vec2(6.0, HEADER_HEIGHT),
            ),
            ui.id().with(("media_pool_divider", shown[i].column)),
            egui::Sense::click_and_drag(),
        )
        .on_hover_and_drag_cursor(egui::CursorIcon::ResizeHorizontal);
    if divider.double_clicked() {
        columns.reset_widths();
    } else if divider.dragged_by(egui::PointerButton::Primary)
        && let Some(pos) = divider.interact_pointer_pos()
    {
        let mut resized = shown.to_vec();
        move_divider(&mut resized, header.width(), i, pos.x - header.left());
        // All of them: the widths shown may be narrower than the saved ones.
        for c in resized {
            columns.get_mut(c.column).width = c.width;
        }
        ui.ctx().request_repaint();
    }
    ui.painter().vline(
        x,
        header.y_range().shrink(4.0),
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
    divider
}

pub(crate) struct SideTab<'a, T> {
    pub tab: T,
    pub hint: std::borrow::Cow<'a, str>,
    pub icon: fn(&egui::Painter, egui::Pos2, egui::Color32),
}

/// Vertical strip of icon tabs on the left of `area`. Returns the rest of
/// `area` and the response of each tab, for the callers that take drops on
/// them.
pub(crate) fn side_tabs<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    area: egui::Rect,
    current: &mut T,
    tabs: &[SideTab<'_, T>],
) -> (egui::Rect, Vec<egui::Response>) {
    const STRIP_WIDTH: f32 = 30.0;
    let strip = area.with_max_x(area.left() + STRIP_WIDTH);
    ui.painter()
        .rect_filled(strip, 0.0, ui.visuals().extreme_bg_color);
    ui.painter().vline(
        strip.right(),
        strip.y_range(),
        egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
    );
    let mut responses = Vec::new();
    for (i, tab) in tabs.iter().enumerate() {
        let rect = egui::Rect::from_min_size(
            strip.left_top() + egui::vec2(0.0, 2.0 + i as f32 * STRIP_WIDTH),
            egui::vec2(STRIP_WIDTH, STRIP_WIDTH),
        );
        let resp = ui
            .interact(
                rect,
                ui.id().with(("side_tab", std::any::type_name::<T>(), i)),
                egui::Sense::click(),
            )
            .on_hover_text(tab.hint.as_ref());
        if resp.clicked() {
            *current = tab.tab;
        }
        let active = *current == tab.tab;
        let color = if active {
            ui.visuals().strong_text_color()
        } else if resp.hovered() {
            ui.visuals().text_color()
        } else {
            ui.visuals().weak_text_color()
        };
        if active {
            ui.painter().rect_filled(
                rect.with_max_x(rect.left() + 2.0),
                0.0,
                crate::theme::ACCENT,
            );
        }
        (tab.icon)(ui.painter(), rect.center(), color);
        responses.push(resp);
    }
    (area.with_min_x(strip.right() + 4.0), responses)
}

/// The content next to `side_tabs`, clipped to `rect`: a background that
/// senses clicks over its clip rect must not cover the tabs.
pub(crate) fn beside_tabs<R>(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.set_clip_rect(rect.intersect(ui.clip_rect()));
        add(ui)
    })
    .inner
}

/// Returns whether the query changed.
/// `salt` tells apart the search fields sharing a parent.
pub(crate) fn search_field(ui: &mut egui::Ui, search: &mut String, salt: &str) -> bool {
    let before = search.clone();
    // Right to left: the text field takes what the button leaves, margins
    // included, so it never pushes the panel wider.
    let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(
        row,
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            if !search.is_empty()
                && ui
                    .small_button("×")
                    .on_hover_text(t!("pool.search_clear"))
                    .clicked()
            {
                search.clear();
            }
            // Fixed id: the button showing up must not move its focus away.
            let resp = ui.add(
                egui::TextEdit::singleline(search)
                    .id_salt(("search_field", salt))
                    .hint_text(t!("pool.search"))
                    .desired_width(f32::INFINITY),
            );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                search.clear();
            }
        },
    );
    *search != before
}

/// Name text field of the item being renamed: `Some(Some(name))` to
/// confirm, `Some(None)` to cancel, `None` while still editing.
fn rename_field<I, F>(ui: &mut egui::Ui, rename: &mut Rename<I, F>) -> Option<Option<String>> {
    let edit_id = ui.id().with("media_pool_rename");
    let mut output = egui::TextEdit::singleline(&mut rename.text)
        .id(edit_id)
        .desired_width(ui.available_width())
        .show(ui);
    if rename.just_started {
        rename.just_started = false;
        output.response.request_focus();
        let end = egui::text::CCursor::new(rename.text.chars().count());
        output
            .state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                end,
            )));
        output.state.store(ui.ctx(), edit_id);
    }
    if !output.response.lost_focus() {
        return None;
    }
    let name = rename.text.trim();
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) || name.is_empty() {
        Some(None)
    } else {
        Some(Some(name.to_string()))
    }
}

fn indented<R>(ui: &mut egui::Ui, depth: usize, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    if depth == 0 {
        return add(ui);
    }
    ui.horizontal(|ui| {
        ui.add_space(depth as f32 * FOLDER_INDENT);
        ui.vertical(add).inner
    })
    .inner
}

/// Thumbnail of a timeline in the pool: a film strip.
fn paint_film_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    color: egui::Color32,
    hole_color: egui::Color32,
) {
    // Drawn for a 64x36 thumbnail, scaled to `rect`.
    let s = rect.height() / 36.0;
    let film = egui::Rect::from_center_size(rect.center(), egui::vec2(44.0, 28.0) * s);
    painter.rect_filled(film, 2.0 * s, color);
    let holes = if s < 0.5 { 4 } else { 6 };
    let step = film.width() / holes as f32;
    for i in 0..holes {
        let x = film.left() + step * (i as f32 + 0.5);
        for y in [film.top() + 3.5 * s, film.bottom() - 3.5 * s] {
            painter.rect_filled(
                egui::Rect::from_center_size(egui::pos2(x, y), egui::vec2(4.0, 3.0) * s),
                0.5,
                hole_color,
            );
        }
    }
    let frames = film.shrink2(egui::vec2(3.0, 8.0) * s);
    let gap = 3.0 * s;
    let frame_w = (frames.width() - gap) / 2.0;
    for i in 0..2 {
        let left = frames.left() + i as f32 * (frame_w + gap);
        painter.rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(left, frames.top()),
                egui::vec2(frame_w, frames.height()),
            ),
            1.0,
            hole_color,
        );
    }
}

/// Thumbnail of a media whose file is missing.
fn paint_offline_thumbnail(painter: &egui::Painter, rect: egui::Rect) {
    painter.rect_filled(rect, 2.0, egui::Color32::BLACK);
    // Drawn for a 64x36 thumbnail, scaled to `rect`.
    let s = rect.height() / 36.0;
    let c = rect.center();
    let (half_w, h) = (12.0 * s, 21.0 * s);
    let (top, bottom) = (c.y - h / 2.0, c.y + h / 2.0);
    painter.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(c.x, top),
            egui::pos2(c.x + half_w, bottom),
            egui::pos2(c.x - half_w, bottom),
        ],
        crate::theme::ERROR,
        egui::Stroke::NONE,
    ));
    painter.rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(c.x - 1.25 * s, top + 7.0 * s),
            egui::pos2(c.x + 1.25 * s, bottom - 6.0 * s),
        ),
        1.0,
        egui::Color32::BLACK,
    );
    painter.circle_filled(
        egui::pos2(c.x, bottom - 3.0 * s),
        1.4 * s,
        egui::Color32::BLACK,
    );
}

/// Touchpad swipe on the pool, applied before its ScrollArea's `show` like
/// the timeline's (`timeline_ui::sync_timeline_scroll`): the swipe's speed
/// becomes an inertia that keeps scrolling after release.
pub(crate) fn kinetic_pool_scroll<I, F>(
    ctx: &egui::Context,
    state: &mut PoolState<I, F>,
    enabled: bool,
) {
    if !enabled {
        state.scroll_vel = 0.0;
        return;
    }
    let Some(area) = state.scroll_area else {
        return;
    };
    let Some(mut scroll_state) = egui::containers::scroll_area::State::load(ctx, area.id) else {
        return;
    };
    let dt = ctx.input(|i| i.stable_dt).min(0.1);
    let wheel = if timeline_ui::pointer_over(ctx, area.viewport) {
        ctx.input(|i| i.smooth_scroll_delta.y)
    } else {
        0.0
    };
    if wheel != 0.0 {
        scroll_state.offset.y = (scroll_state.offset.y - wheel).clamp(0.0, area.max_offset);
        state.scroll_vel = if dt > 0.0 {
            -timeline_ui::KINETIC_VELOCITY_GAIN * wheel / dt
        } else {
            0.0
        };
        ctx.input_mut(|i| i.smooth_scroll_delta.y = 0.0);
        scroll_state.store(ctx, area.id);
    } else if timeline_ui::apply_kinetic_scroll(
        &mut scroll_state.offset.y,
        &mut state.scroll_vel,
        area.max_offset,
        dt,
    ) {
        scroll_state.store(ctx, area.id);
        ctx.request_repaint();
    }
}

#[cfg(test)]
#[path = "tests/pool_view.rs"]
mod tests;
