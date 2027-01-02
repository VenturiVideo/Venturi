//! Commands on the project's entities: media, timelines and folders. New
//! entities get their ids when the command is built, so a redo puts them
//! back under the ids later steps refer to.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use crate::edit::merge_ranges;
use crate::{
    Clip, ClipId, ClipSource, Command, CommandLabel, FolderId, FrameIdx, MAX_COMPOUND_DEPTH,
    MediaFolder, MediaId, MediaItem, Project, Timeline, TimelineId, Track, TrackKind,
    TransitionKind,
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
/// compound clips placed on it included. Muted tracks and disabled
/// clips show nothing.
pub fn used_source_ranges(
    project: &Project,
    timeline: TimelineId,
    media: MediaId,
) -> Vec<(FrameIdx, FrameIdx)> {
    UsageWalk::run(project, timeline)
        .remove(&media)
        .map(|usage| usage.ranges)
        .unwrap_or_default()
}

/// [`used_source_ranges`] of every media in use, in a single pass.
pub fn used_source_ranges_by_media(
    project: &Project,
    timeline: TimelineId,
) -> HashMap<MediaId, Vec<(FrameIdx, FrameIdx)>> {
    UsageWalk::run(project, timeline)
        .into_iter()
        .map(|(media, usage)| (media, usage.ranges))
        .collect()
}

/// Clips of a media on the audio and on the video tracks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MediaUses {
    pub audio: usize,
    pub video: usize,
}

impl MediaUses {
    /// Saturating: nested placements multiply at every level.
    fn add(&mut self, other: Self) {
        self.audio = self.audio.saturating_add(other.audio);
        self.video = self.video.saturating_add(other.video);
    }
}

/// [`MediaUses`] of every media in use, over the clips
/// [`used_source_ranges`] covers: those in a compound clip count once for
/// each time it is placed.
pub fn media_uses(project: &Project, timeline: TimelineId) -> HashMap<MediaId, MediaUses> {
    UsageWalk::run(project, timeline)
        .into_iter()
        .map(|(media, usage)| (media, usage.uses))
        .collect()
}

#[derive(Debug, Default)]
struct MediaUsage {
    /// Source frames, sorted and merged once the timeline is walked.
    ranges: Vec<(FrameIdx, FrameIdx)>,
    uses: MediaUses,
}

type TimelineUsage = HashMap<MediaId, MediaUsage>;

/// The part of a timeline that is on screen or heard.
#[derive(PartialEq, Eq)]
struct Seen {
    /// Without the gaps between the frames a sped-up compound clip skips:
    /// they would show as holes in the usage bars.
    spans: Vec<(FrameIdx, FrameIdx)>,
    /// The frames really shown, sorted and merged.
    frames: Vec<(FrameIdx, FrameIdx)>,
}

impl Hash for Seen {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.spans.hash(state);
        // Too many to hash them all on every repaint.
        self.frames.len().hash(state);
    }
}

impl Seen {
    fn new(spans: Vec<(FrameIdx, FrameIdx)>, frames: Vec<(FrameIdx, FrameIdx)>) -> Self {
        Self {
            spans: merge_ranges(spans),
            frames: merge_ranges(frames),
        }
    }

    fn frames_in(&self, part: Range<FrameIdx>) -> impl Iterator<Item = Range<FrameIdx>> {
        let first = self.frames.partition_point(|&(_, end)| end <= part.start);
        self.frames[first..]
            .iter()
            .take_while(move |&&(start, _)| start < part.end)
            .map(move |&(start, end)| start.max(part.start)..end.min(part.end))
    }

    fn shows(&self, part: Range<FrameIdx>) -> bool {
        self.frames_in(part).next().is_some()
    }

    /// The source frames `clip` shows over `part`, mapped by `source_at`.
    fn pictures(
        &self,
        clip: &Clip,
        part: Range<FrameIdx>,
        source_at: impl Fn(FrameIdx) -> FrameIdx,
    ) -> Vec<(FrameIdx, FrameIdx)> {
        let skips = clip.freeze.is_none() && clip.rate().num < clip.rate().den;
        let mut pictures = Vec::new();
        for shown in self.frames_in(part) {
            if skips {
                pictures.extend(shown.map(&source_at).map(|source| (source, source + 1)));
            } else {
                pictures.push((source_at(shown.start), source_at(shown.end - 1) + 1));
            }
        }
        pictures
    }
}

/// What the usage of a timeline depends on.
#[derive(PartialEq, Eq, Hash)]
struct UsageKey {
    timeline: TimelineId,
    kind: TrackKind,
    seen: Rc<Seen>,
    depth: usize,
    /// The timelines being walked that it leads back to, where a cycle is cut.
    cuts: Vec<TimelineId>,
}

struct UsageWalk<'a> {
    project: &'a Project,
    /// The timelines being walked, against cycles.
    path: Vec<TimelineId>,
    /// Without it, nested compounds placed more than once would be walked a
    /// number of times exponential in the depth.
    cache: HashMap<UsageKey, Rc<TimelineUsage>>,
    /// See [`cycle_groups`].
    groups: HashMap<TimelineId, usize>,
}

impl<'a> UsageWalk<'a> {
    fn run(project: &'a Project, timeline: TimelineId) -> TimelineUsage {
        let mut walk = Self {
            project,
            path: Vec::new(),
            cache: HashMap::new(),
            groups: cycle_groups(project, timeline),
        };
        let all = vec![(FrameIdx::MIN, FrameIdx::MAX)];
        walk.timeline(timeline, None, &Seen::new(all.clone(), all))
    }

    fn nested(&mut self, timeline: TimelineId, kind: TrackKind, seen: Seen) -> Rc<TimelineUsage> {
        let seen = Rc::new(seen);
        let key = UsageKey {
            timeline,
            kind,
            seen: seen.clone(),
            depth: self.path.len(),
            cuts: self.cuts(timeline),
        };
        if let Some(usage) = self.cache.get(&key) {
            return usage.clone();
        }
        let usage = Rc::new(self.timeline(timeline, Some(kind), &seen));
        self.cache.insert(key, usage.clone());
        usage
    }

    fn cuts(&self, timeline: TimelineId) -> Vec<TimelineId> {
        // Every timeline of the path leads to `timeline`: those it leads back
        // to are the ones in its group.
        let group = self.groups.get(&timeline);
        let mut cuts: Vec<_> = self
            .path
            .iter()
            .copied()
            .filter(|t| self.groups.get(t) == group)
            .collect();
        cuts.sort_unstable();
        cuts
    }

    /// The media `timeline` shows where it is `seen`, on the tracks of
    /// `kind` (`None`: all).
    fn timeline(
        &mut self,
        timeline: TimelineId,
        kind: Option<TrackKind>,
        seen: &Seen,
    ) -> TimelineUsage {
        let mut total = TimelineUsage::new();
        if self.path.contains(&timeline) || self.path.len() > MAX_COMPOUND_DEPTH as usize {
            return total;
        }
        let project = self.project;
        let Some(current) = project.timelines.get(timeline) else {
            return total;
        };
        self.path.push(timeline);
        let video = current
            .tracks_of_kind(TrackKind::Video)
            .filter(|(_, track)| !track.muted);
        let shown = video
            .chain(current.audible_tracks())
            .filter(|(_, t)| kind.is_none_or(|k| k == t.kind));
        for (_, track) in shown {
            let mut crossed = crossing_usage(project, track, seen);
            for clip in track
                .clips
                .iter()
                .filter(|c| !c.disabled && (track.kind != TrackKind::Audio || c.freeze.is_none()))
            {
                let ClipSource::Media(media) = clip.source else {
                    continue;
                };
                let nested = project.media_pool.get(media).and_then(|m| m.compound);
                let CrossingUsage {
                    mut ranges,
                    mut pictures,
                    held,
                } = crossed.remove(&clip.id).unwrap_or_default();
                for &(from, to) in &seen.spans {
                    let shown = clip.timeline_start.max(from)..clip.timeline_end().min(to);
                    for part in subtract_ranges(shown, &held) {
                        if !seen.shows(part.clone()) {
                            continue;
                        }
                        if track.kind == TrackKind::Audio {
                            let heard = clip.audio_frames_over(part);
                            ranges.push((heard.start, heard.end));
                            continue;
                        }
                        ranges.push((
                            clip.picture_frame_at(part.start),
                            clip.picture_frame_at(part.end - 1) + 1,
                        ));
                        if nested.is_some() {
                            pictures
                                .extend(seen.pictures(clip, part, |at| clip.picture_frame_at(at)));
                        }
                    }
                }
                if ranges.is_empty() {
                    continue;
                }
                if let Some(nested) = nested {
                    // The audio skips nothing, whatever its speed.
                    let frames = match track.kind {
                        TrackKind::Audio => ranges.clone(),
                        TrackKind::Video => pictures,
                    };
                    let inside = Seen::new(ranges.clone(), frames);
                    // A compound clip plays only the nested tracks of its own kind.
                    for (&media, inner) in self.nested(nested, track.kind, inside).iter() {
                        let usage = total.entry(media).or_default();
                        usage.ranges.extend(&inner.ranges);
                        usage.uses.add(inner.uses);
                    }
                }
                let usage = total.entry(media).or_default();
                usage.ranges.extend(ranges);
                usage.uses.add(match track.kind {
                    TrackKind::Audio => MediaUses { audio: 1, video: 0 },
                    TrackKind::Video => MediaUses { audio: 0, video: 1 },
                });
            }
        }
        self.path.pop();
        for usage in total.values_mut() {
            usage.ranges = merge_ranges(std::mem::take(&mut usage.ranges));
        }
        total
    }
}

/// `start` and the timelines nested in it at any depth, each with the number of
/// its group: two timelines share one when each leads back to the other.
fn cycle_groups(project: &Project, start: TimelineId) -> HashMap<TimelineId, usize> {
    // Kosaraju's algorithm, without recursion: the nesting may be of any depth.
    let mut parents: HashMap<TimelineId, Vec<TimelineId>> = HashMap::new();
    let mut visited = HashSet::new();
    let mut finished = Vec::new();
    let mut pending = vec![(start, false)];
    while let Some((current, nested_done)) = pending.pop() {
        if nested_done {
            finished.push(current);
            continue;
        }
        if !visited.insert(current) {
            continue;
        }
        pending.push((current, true));
        for nested in nested_timelines(project, current) {
            parents.entry(nested).or_default().push(current);
            pending.push((nested, false));
        }
    }

    let mut groups = HashMap::new();
    for (group, &first) in finished.iter().rev().enumerate() {
        let mut pending = vec![first];
        while let Some(current) = pending.pop() {
            if groups.contains_key(&current) {
                continue;
            }
            groups.insert(current, group);
            pending.extend(parents.get(&current).into_iter().flatten());
        }
    }
    groups
}

/// The timelines placed directly on `timeline`.
fn nested_timelines(project: &Project, timeline: TimelineId) -> HashSet<TimelineId> {
    let tracks = project.timelines.get(timeline).map(|t| &t.tracks);
    tracks
        .into_iter()
        .flatten()
        .flat_map(|t| &t.clips)
        .filter_map(|clip| match clip.source {
            ClipSource::Media(media) => project.media_pool.get(media)?.compound,
            _ => None,
        })
        .collect()
}

#[derive(Default)]
struct CrossingUsage {
    /// Source frames shown past the trim, or held by a Smooth Cut.
    ranges: Vec<(FrameIdx, FrameIdx)>,
    /// Those of `ranges` really shown, see [`Seen`].
    pictures: Vec<(FrameIdx, FrameIdx)>,
    /// Timeline frames where a Smooth Cut holds a frame instead of playing.
    held: Vec<Range<FrameIdx>>,
}

/// What the crossing transitions of `track` show of their clips, where it is
/// `seen`, held on the edges of the media.
fn crossing_usage(project: &Project, track: &Track, seen: &Seen) -> HashMap<ClipId, CrossingUsage> {
    let mut usage: HashMap<ClipId, CrossingUsage> = HashMap::new();
    let mut windows = Vec::new();
    // The audio mix ignores the crossings.
    if track.kind != TrackKind::Video {
        return usage;
    }
    for crossing in &track.crossings {
        let Some((left, right)) = track.crossing_clips(crossing) else {
            continue;
        };
        let window = crossing.window(left, right);
        // Where windows overlap `Track::crossing_at` shows the first crossing.
        let hidden = windows.len();
        windows.push(window.clone());
        let cut = right.timeline_start;
        // Beyond the pair other clips are on screen.
        let mut start = window.start.max(left.timeline_start);
        let mut end = window.end.min(right.timeline_end());
        // Nothing is drawn over a disabled clip, not even the other half.
        if left.disabled {
            start = cut;
        }
        if right.disabled {
            end = cut;
        }
        if crossing.transition.kind == TransitionKind::SmoothCut {
            let held = subtract_ranges(start..end, &windows[..hidden]);
            let shown = held.iter().any(|h| seen.shows(h.clone()));
            for (clip, frame) in [(left, window.start), (right, window.end - 1)] {
                let clip_usage = usage.entry(clip.id).or_default();
                clip_usage.held.extend(held.iter().cloned());
                if shown {
                    let last = media_duration(project, clip).max(1) - 1;
                    let source = clip.picture_frame_at(frame).clamp(0, last);
                    clip_usage.ranges.push((source, source + 1));
                    clip_usage.pictures.push((source, source + 1));
                }
            }
            continue;
        }
        for (clip, borrowed) in [(left, cut..end), (right, start..cut)] {
            let duration = media_duration(project, clip);
            if duration <= 0 {
                continue;
            }
            let source_at = |frame| clip.picture_frame_at(frame).clamp(0, duration - 1);
            for part in subtract_ranges(borrowed, &windows[..hidden]) {
                for &(from, to) in &seen.spans {
                    let (start, end) = (part.start.max(from), part.end.min(to));
                    if start >= end || !seen.shows(start..end) {
                        continue;
                    }
                    // At the cut, one frame inside the trim: at speeds over 1x a
                    // gap would show there.
                    let first = (start - FrameIdx::from(start == cut)).max(from);
                    let last = (end - FrameIdx::from(end != cut)).min(to - 1);
                    let clip_usage = usage.entry(clip.id).or_default();
                    clip_usage
                        .ranges
                        .push((source_at(first), source_at(last) + 1));
                    clip_usage
                        .pictures
                        .extend(seen.pictures(clip, start..end, source_at));
                }
            }
        }
    }
    usage
}

/// 0 for a generator, or a media no longer in the pool.
fn media_duration(project: &Project, clip: &Clip) -> FrameIdx {
    let ClipSource::Media(media) = clip.source else {
        return 0;
    };
    project
        .media_pool
        .get(media)
        .map_or(0, |item| item.meta.duration_frames)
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
