//! Commands on the project's entities: media, timelines and folders. New
//! entities get their ids when the command is built, so a redo puts them
//! back under the ids later steps refer to.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;

use crate::edit::merge_ranges;
use crate::{
    ClipId, ClipSource, Command, CommandLabel, FolderId, FrameIdx, MAX_COMPOUND_DEPTH, MediaFolder,
    MediaId, MediaItem, Project, Timeline, TimelineId, Track, TrackKind, TransitionKind,
};

/// Folders, timelines and media added to the project.
#[derive(Debug)]
pub struct AddEntities {
    label: CommandLabel,
    folders: Vec<(FolderId, MediaFolder)>,
    timelines: Vec<(TimelineId, Timeline)>,
    media: Vec<(MediaId, MediaItem)>,
}

impl AddEntities {
    pub fn new(label: CommandLabel) -> Self {
        Self {
            label,
            folders: Vec::new(),
            timelines: Vec::new(),
            media: Vec::new(),
        }
    }

    pub fn folder(&mut self, project: &mut Project, folder: MediaFolder) -> FolderId {
        let id = project.folders.alloc();
        self.folders.push((id, folder));
        id
    }

    pub fn media(&mut self, project: &mut Project, item: MediaItem) -> MediaId {
        let id = project.media_pool.alloc();
        self.media.push((id, item));
        id
    }

    /// A timeline and the pool item that uses it as a clip.
    pub fn timeline(
        &mut self,
        project: &mut Project,
        timeline: Timeline,
        folder: Option<FolderId>,
    ) -> (TimelineId, MediaId) {
        let timeline_id = project.timelines.alloc();
        let item = project.timeline_item(timeline_id, &timeline, folder);
        self.timelines.push((timeline_id, timeline));
        (timeline_id, self.media(project, item))
    }

    /// A timeline whose pool item the caller adds with `media`.
    pub fn bare_timeline(&mut self, project: &mut Project, timeline: Timeline) -> TimelineId {
        let id = project.timelines.alloc();
        self.timelines.push((id, timeline));
        id
    }

    pub fn media_ids(&self) -> impl Iterator<Item = MediaId> + '_ {
        self.media.iter().map(|(id, _)| *id)
    }

    pub fn is_empty(&self) -> bool {
        self.folders.is_empty() && self.timelines.is_empty() && self.media.is_empty()
    }
}

impl Command for AddEntities {
    fn label(&self) -> CommandLabel {
        self.label
    }

    fn apply(&mut self, project: &mut Project) {
        for (id, folder) in &self.folders {
            project.folders.insert_at(*id, folder.clone());
        }
        for (id, timeline) in &self.timelines {
            project.timelines.insert_at(*id, timeline.clone());
        }
        for (id, item) in &self.media {
            project.media_pool.insert_at(*id, item.clone());
        }
    }

    fn undo(&self, project: &mut Project) {
        for (id, _) in &self.media {
            project.media_pool.remove(*id);
        }
        for (id, _) in &self.timelines {
            project.timelines.remove(*id);
        }
        for (id, _) in &self.folders {
            project.folders.remove(*id);
        }
    }
}

/// Adds the media and timelines of `other` to `add`, its pool items in
/// `folder` (the folders of `other` are not carried over). A media of
/// `other` found in `reuse` is replaced by the one of `project` it maps to.
/// A timeline without a pool item gets one at the root. Returns the new
/// timelines, in `other`'s order, and where each media of `other` went.
pub fn absorb(
    project: &mut Project,
    add: &mut AddEntities,
    other: Project,
    reuse: &HashMap<MediaId, MediaId>,
    folder: Option<FolderId>,
) -> (Vec<TimelineId>, HashMap<MediaId, MediaId>) {
    let timeline_ids: HashMap<TimelineId, TimelineId> = other
        .timelines
        .keys()
        .map(|id| (id, project.timelines.alloc()))
        .collect();
    let mut media_ids = reuse.clone();
    let mut items = Vec::new();
    for (id, mut item) in other.media_pool {
        if media_ids.contains_key(&id) {
            continue;
        }
        item.folder = folder;
        item.compound = item.compound.and_then(|t| timeline_ids.get(&t).copied());
        let new_id = project.media_pool.alloc();
        media_ids.insert(id, new_id);
        items.push((new_id, item));
    }
    let mut timelines = Vec::new();
    for (id, mut timeline) in other.timelines {
        project.reallocate_clip_ids(&mut timeline);
        for clip in timeline.tracks.iter_mut().flat_map(|t| &mut t.clips) {
            if let ClipSource::Media(media) = &mut clip.source
                && let Some(&new_media) = media_ids.get(media)
            {
                *media = new_media;
            }
        }
        let new_id = timeline_ids[&id];
        match items
            .iter_mut()
            .find(|(_, item)| item.compound == Some(new_id))
        {
            Some((_, item)) => {
                item.meta = timeline.compound_meta();
                item.content_hash = project.alloc_compound_generation();
            }
            None => {
                let item = project.timeline_item(new_id, &timeline, None);
                items.push((project.media_pool.alloc(), item));
            }
        }
        add.timelines.push((new_id, timeline));
        timelines.push(new_id);
    }
    add.media.extend(items);
    (timelines, media_ids)
}

/// A copy of the timeline of `source` (a compound pool item) as a new
/// pool item called `name`, in the same folder.
pub fn duplicate_timeline(
    project: &mut Project,
    source: MediaId,
    name: String,
) -> Option<(MediaId, AddEntities)> {
    let item = project.media_pool.get(source)?;
    let folder = item.folder;
    let mut timeline = project.timelines.get(item.compound?)?.clone();
    timeline.name = name;
    project.reallocate_clip_ids(&mut timeline);
    let mut add = AddEntities::new(CommandLabel::DuplicateTimeline);
    let (_, media_id) = add.timeline(project, timeline, folder);
    Some((media_id, add))
}

/// The source frame ranges (`in..out`, sorted, merged) of `media` that
/// `timeline` shows, crossing transitions and the visible part of the
/// compound clips placed on it included.
pub fn used_source_ranges(
    project: &Project,
    timeline: TimelineId,
    media: MediaId,
) -> Vec<(FrameIdx, FrameIdx)> {
    merge_ranges(
        shown_clips(project, timeline)
            .into_iter()
            .filter(|c| c.media == media)
            .flat_map(|c| c.ranges),
    )
}

/// [`used_source_ranges`] of every media in use, in a single pass.
pub fn used_source_ranges_by_media(
    project: &Project,
    timeline: TimelineId,
) -> HashMap<MediaId, Vec<(FrameIdx, FrameIdx)>> {
    let mut by_media: HashMap<MediaId, Vec<(FrameIdx, FrameIdx)>> = HashMap::new();
    for clip in shown_clips(project, timeline) {
        by_media.entry(clip.media).or_default().extend(clip.ranges);
    }
    by_media
        .into_iter()
        .map(|(media, ranges)| (media, merge_ranges(ranges)))
        .collect()
}

/// Clips of a media on the audio and on the video tracks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MediaUses {
    pub audio: usize,
    pub video: usize,
}

/// [`MediaUses`] of every media in use, over the clips
/// [`used_source_ranges`] covers: those in a compound clip count once for
/// each time it is placed.
pub fn media_uses(project: &Project, timeline: TimelineId) -> HashMap<MediaId, MediaUses> {
    let mut uses: HashMap<MediaId, MediaUses> = HashMap::new();
    for clip in shown_clips(project, timeline) {
        let count = uses.entry(clip.media).or_default();
        match clip.kind {
            TrackKind::Audio => count.audio += 1,
            TrackKind::Video => count.video += 1,
        }
    }
    uses
}

struct ShownClip {
    media: MediaId,
    kind: TrackKind,
    /// Source frames, never empty.
    ranges: Vec<(FrameIdx, FrameIdx)>,
}

fn shown_clips(project: &Project, timeline: TimelineId) -> Vec<ShownClip> {
    let mut shown = Vec::new();
    let everything = [(FrameIdx::MIN, FrameIdx::MAX)];
    collect_shown_clips(
        project,
        timeline,
        None,
        &everything,
        &mut Vec::new(),
        &mut shown,
    );
    shown
}

/// The clips of `timeline` within its frames `seen`, on the tracks of `kind`
/// (`None`: all). `path`: the timelines being walked, against cycles.
fn collect_shown_clips(
    project: &Project,
    timeline: TimelineId,
    kind: Option<TrackKind>,
    seen: &[(FrameIdx, FrameIdx)],
    path: &mut Vec<TimelineId>,
    shown: &mut Vec<ShownClip>,
) {
    if path.contains(&timeline) || path.len() >= MAX_COMPOUND_DEPTH as usize {
        return;
    }
    let Some(tracks) = project.timelines.get(timeline).map(|t| &t.tracks) else {
        return;
    };
    path.push(timeline);
    for track in tracks.iter().filter(|t| kind.is_none_or(|k| k == t.kind)) {
        let mut borrowed = borrowed_ranges(project, track, seen);
        for clip in &track.clips {
            let ClipSource::Media(media) = clip.source else {
                continue;
            };
            let mut ranges = borrowed.remove(&clip.id).unwrap_or_default();
            ranges.extend(seen.iter().filter_map(|&(from, to)| {
                let start = clip.timeline_start.max(from);
                let end = clip.timeline_end().min(to);
                (start < end).then(|| {
                    (
                        clip.picture_frame_at(start),
                        clip.picture_frame_at(end - 1) + 1,
                    )
                })
            }));
            if ranges.is_empty() {
                continue;
            }
            if let Some(nested) = project.media_pool.get(media).and_then(|m| m.compound) {
                ranges = merge_ranges(ranges);
                // A compound clip plays only the nested tracks of its own kind.
                collect_shown_clips(project, nested, Some(track.kind), &ranges, path, shown);
            }
            shown.push(ShownClip {
                media,
                kind: track.kind,
                ranges,
            });
        }
    }
    path.pop();
}

/// What the crossing transitions of `track` show, within its frames `seen`,
/// past the trim of their clips, held on the edges of the media.
fn borrowed_ranges(
    project: &Project,
    track: &Track,
    seen: &[(FrameIdx, FrameIdx)],
) -> HashMap<ClipId, Vec<(FrameIdx, FrameIdx)>> {
    let mut ranges: HashMap<ClipId, Vec<(FrameIdx, FrameIdx)>> = HashMap::new();
    let mut windows = Vec::new();
    // The audio mix ignores the crossings.
    if track.kind != TrackKind::Video {
        return ranges;
    }
    for crossing in &track.crossings {
        let Some((left, right)) = track.crossing_clips(crossing) else {
            continue;
        };
        let window = crossing.window(left, right);
        // Where windows overlap `Track::crossing_at` shows the first crossing.
        let hidden = windows.len();
        windows.push(window.clone());
        // A Smooth Cut only holds frames inside the trims.
        if crossing.transition.kind == TransitionKind::SmoothCut {
            continue;
        }
        let cut = right.timeline_start;
        // Beyond the pair other clips are on screen.
        let start = window.start.max(left.timeline_start);
        let end = window.end.min(right.timeline_end());
        for (clip, borrowed) in [(left, cut..end), (right, start..cut)] {
            let ClipSource::Media(media) = clip.source else {
                continue;
            };
            let duration = project
                .media_pool
                .get(media)
                .map_or(0, |item| item.meta.duration_frames);
            if duration <= 0 {
                continue;
            }
            let source_at = |frame| clip.picture_frame_at(frame).clamp(0, duration - 1);
            for part in subtract_ranges(borrowed, &windows[..hidden]) {
                for &(from, to) in seen {
                    let (start, end) = (part.start.max(from), part.end.min(to));
                    if start >= end {
                        continue;
                    }
                    // At the cut, one frame inside the trim: at speeds over 1x a
                    // gap would show there.
                    let first = (start - FrameIdx::from(start == cut)).max(from);
                    let last = (end - FrameIdx::from(end != cut)).min(to - 1);
                    ranges
                        .entry(clip.id)
                        .or_default()
                        .push((source_at(first), source_at(last) + 1));
                }
            }
        }
    }
    ranges
}

fn subtract_ranges(range: Range<FrameIdx>, hidden: &[Range<FrameIdx>]) -> Vec<Range<FrameIdx>> {
    let mut parts = vec![range];
    parts.retain(|p| !p.is_empty());
    for h in hidden {
        if parts.iter().all(|p| h.end <= p.start || h.start >= p.end) {
            continue;
        }
        parts = parts
            .into_iter()
            .flat_map(|p| [p.start..p.end.min(h.start), p.start.max(h.end)..p.end])
            .filter(|p| !p.is_empty())
            .collect();
    }
    parts
}

/// Renames a compound pool item together with its timeline.
#[derive(Debug)]
pub struct RenameTimeline {
    media: MediaId,
    name: String,
    old: RefCell<Option<(PathBuf, String)>>,
}

impl RenameTimeline {
    pub fn new(media: MediaId, name: String) -> Self {
        Self {
            media,
            name,
            old: RefCell::new(None),
        }
    }
}

impl Command for RenameTimeline {
    fn label(&self) -> CommandLabel {
        CommandLabel::RenameTimeline
    }

    fn apply(&mut self, project: &mut Project) {
        let Some(item) = project.media_pool.get_mut(self.media) else {
            return;
        };
        let Some(timeline) = item.compound.and_then(|id| project.timelines.get_mut(id)) else {
            return;
        };
        let old_path = std::mem::replace(&mut item.path, self.name.clone().into());
        let old_name = std::mem::replace(&mut timeline.name, self.name.clone());
        *self.old.borrow_mut() = Some((old_path, old_name));
    }

    fn undo(&self, project: &mut Project) {
        let Some((path, name)) = self.old.borrow_mut().take() else {
            return;
        };
        let item = &mut project.media_pool[self.media];
        item.path = path;
        if let Some(timeline) = item.compound.and_then(|id| project.timelines.get_mut(id)) {
            timeline.name = name;
        }
    }
}

#[derive(Debug)]
pub struct RenameFolder {
    folder: FolderId,
    name: String,
    old: RefCell<Option<String>>,
}

impl RenameFolder {
    pub fn new(folder: FolderId, name: String) -> Self {
        Self {
            folder,
            name,
            old: RefCell::new(None),
        }
    }
}

impl Command for RenameFolder {
    fn label(&self) -> CommandLabel {
        CommandLabel::RenameFolder
    }

    fn apply(&mut self, project: &mut Project) {
        if let Some(folder) = project.folders.get_mut(self.folder) {
            *self.old.borrow_mut() = Some(std::mem::replace(&mut folder.name, self.name.clone()));
        }
    }

    fn undo(&self, project: &mut Project) {
        if let Some(name) = self.old.borrow_mut().take() {
            project.folders[self.folder].name = name;
        }
    }
}

/// Puts media in `folder` (`None`: the pool root).
#[derive(Debug)]
pub struct SetMediaFolder {
    media: Vec<MediaId>,
    folder: Option<FolderId>,
    old: RefCell<Vec<(MediaId, Option<FolderId>)>>,
}

impl SetMediaFolder {
    pub fn new(media: Vec<MediaId>, folder: Option<FolderId>) -> Self {
        Self {
            media,
            folder,
            old: RefCell::new(Vec::new()),
        }
    }
}

impl Command for SetMediaFolder {
    fn label(&self) -> CommandLabel {
        CommandLabel::MoveToFolder
    }

    fn apply(&mut self, project: &mut Project) {
        let mut old = self.old.borrow_mut();
        old.clear();
        for &id in &self.media {
            if let Some(item) = project.media_pool.get_mut(id) {
                old.push((id, std::mem::replace(&mut item.folder, self.folder)));
            }
        }
    }

    fn undo(&self, project: &mut Project) {
        for (id, folder) in self.old.borrow_mut().drain(..) {
            project.media_pool[id].folder = folder;
        }
    }
}

/// Moves `folder` into `parent`: check `Project::can_move_folder` first.
#[derive(Debug)]
pub struct MoveFolder {
    folder: FolderId,
    parent: Option<FolderId>,
    old: RefCell<Option<Option<FolderId>>>,
}

impl MoveFolder {
    pub fn new(folder: FolderId, parent: Option<FolderId>) -> Self {
        Self {
            folder,
            parent,
            old: RefCell::new(None),
        }
    }
}

impl Command for MoveFolder {
    fn label(&self) -> CommandLabel {
        CommandLabel::MoveToFolder
    }

    fn apply(&mut self, project: &mut Project) {
        if let Some(folder) = project.folders.get_mut(self.folder) {
            *self.old.borrow_mut() = Some(std::mem::replace(&mut folder.parent, self.parent));
        }
    }

    fn undo(&self, project: &mut Project) {
        if let Some(parent) = self.old.borrow_mut().take() {
            project.folders[self.folder].parent = parent;
        }
    }
}

/// Removes `folder`, moving its media and subfolders to its parent.
#[derive(Debug)]
pub struct DeleteFolder {
    folder: FolderId,
    removed: RefCell<Option<RemovedFolder>>,
}

#[derive(Debug)]
struct RemovedFolder {
    folder: MediaFolder,
    media: Vec<MediaId>,
    children: Vec<FolderId>,
}

impl DeleteFolder {
    pub fn new(folder: FolderId) -> Self {
        Self {
            folder,
            removed: RefCell::new(None),
        }
    }
}

impl Command for DeleteFolder {
    fn label(&self) -> CommandLabel {
        CommandLabel::DeleteFolder
    }

    fn apply(&mut self, project: &mut Project) {
        let Some(removed) = project.folders.remove(self.folder) else {
            return;
        };
        let mut media = Vec::new();
        for (id, item) in project.media_pool.iter_mut() {
            if item.folder == Some(self.folder) {
                item.folder = removed.parent;
                media.push(id);
            }
        }
        let mut children = Vec::new();
        for (id, child) in project.folders.iter_mut() {
            if child.parent == Some(self.folder) {
                child.parent = removed.parent;
                children.push(id);
            }
        }
        *self.removed.borrow_mut() = Some(RemovedFolder {
            folder: removed,
            media,
            children,
        });
    }

    fn undo(&self, project: &mut Project) {
        let Some(RemovedFolder {
            folder,
            media,
            children,
        }) = self.removed.borrow_mut().take()
        else {
            return;
        };
        project.folders.insert_at(self.folder, folder);
        for id in media {
            project.media_pool[id].folder = Some(self.folder);
        }
        for id in children {
            project.folders[id].parent = Some(self.folder);
        }
    }
}

#[cfg(test)]
#[path = "tests/pool.rs"]
mod tests;
