//! What the agent reads: projects, timelines and clips as JSON. Frames are
//! integers of the timeline (or, for `source_*`, of the media).

use serde_json::{Value, json};
use vv_core::{
    Clip, ClipColor, ClipSource, EffectStack, Marker, MaskParam, MediaId, MediaItem, Project,
    Rational, TimelineId, TrackKind, Transform, TransformParam,
};
use vv_session::Session;

use crate::ids::key_to_string;

/// What the user has in front of them in the editor.
#[derive(Debug, Clone, Default)]
pub struct GuiState {
    pub active_timeline: Option<TimelineId>,
    /// From the root timeline down to the compound clip being edited.
    pub timeline_stack: Vec<TimelineId>,
    pub playhead: vv_core::FrameIdx,
    pub selected_clips: Vec<vv_core::ClipId>,
    pub selected_media: Vec<MediaId>,
    /// Media previewed from the media pool instead of the timeline.
    pub previewed_media: Option<MediaId>,
}

pub fn state_json(session: &Session, state: &GuiState) -> Value {
    // The state may come from the last drawn frame: its timeline may be gone.
    let active = state
        .active_timeline
        .filter(|&id| session.project.timelines.contains_key(id));
    json!({
        "active_timeline": active.map(|id| timeline_json(session, id)),
        "timeline_stack": state.timeline_stack.iter().map(|&id| key_to_string(id)).collect::<Vec<_>>(),
        "playhead": state.playhead,
        "selected_clips": state.selected_clips.iter().map(|id| id.0.to_string()).collect::<Vec<_>>(),
        "selected_media": state.selected_media.iter().map(|&id| key_to_string(id)).collect::<Vec<_>>(),
        "previewed_media": state.previewed_media.map(key_to_string),
        "project_path": session.path(),
        "unsaved": session.has_unsaved_changes(),
    })
}

pub(crate) fn color_name(color: ClipColor) -> &'static str {
    match color {
        ClipColor::Red => "red",
        ClipColor::Orange => "orange",
        ClipColor::Yellow => "yellow",
        ClipColor::Green => "green",
        ClipColor::Cyan => "cyan",
        ClipColor::Blue => "blue",
        ClipColor::Indigo => "indigo",
        ClipColor::Purple => "purple",
        ClipColor::Magenta => "magenta",
        ClipColor::Rose => "rose",
        ClipColor::Slate => "slate",
        ClipColor::Gray => "gray",
    }
}

pub(crate) fn marker_json(marker: &Marker) -> Value {
    json!({
        "id": marker.id.0.to_string(),
        "start": marker.start,
        "duration": marker.duration,
        "note": marker.note,
        "color": color_name(marker.color),
    })
}

pub(crate) fn fps_json(fps: Rational) -> Value {
    json!({ "num": fps.num, "den": fps.den, "value": fps.as_f64() })
}

pub fn project_json(session: &Session) -> Value {
    let project = &session.project;
    json!({
        "path": session.path(),
        "unsaved": session.has_unsaved_changes(),
        "media": project.media_pool.keys().map(|id| media_json(project, id)).collect::<Vec<_>>(),
        "timelines": project.timelines.keys().map(|id| timeline_json(session, id)).collect::<Vec<_>>(),
        "folders": project.folders.iter().map(|(id, folder)| json!({
            "id": key_to_string(id),
            "name": folder.name,
            "parent": folder.parent.map(key_to_string),
        })).collect::<Vec<_>>(),
    })
}

fn media_kind(item: &MediaItem) -> &'static str {
    if item.compound.is_some() {
        "timeline"
    } else if item.meta.is_image() {
        "image"
    } else if item.meta.has_video {
        "video"
    } else {
        "audio"
    }
}

pub(crate) fn media_json(project: &Project, id: MediaId) -> Value {
    let item = &project.media_pool[id];
    let meta = &item.meta;
    let mut value = json!({
        "id": key_to_string(id),
        "name": vv_session::file_label(&item.path),
        "kind": media_kind(item),
        "fps": fps_json(meta.fps),
        "duration_frames": meta.duration_frames,
        "duration_secs": meta.duration_frames as f64 / meta.fps.as_f64().max(1e-9),
        "audio_streams": if meta.has_audio { meta.audio_stream_count() } else { 0 },
        "folder": item.folder.map(key_to_string),
    });
    match item.compound {
        Some(timeline) => value["timeline_id"] = json!(key_to_string(timeline)),
        None => {
            value["path"] = json!(item.path);
            value["offline"] = json!(!item.path.exists());
        }
    }
    if meta.has_video {
        value["resolution"] = json!([meta.width, meta.height]);
    }
    value
}

pub(crate) fn timeline_json(session: &Session, id: TimelineId) -> Value {
    let timeline = &session.project.timelines[id];
    let length = timeline.total_frames();
    json!({
        "id": key_to_string(id),
        "revision": session.timeline_revision(id),
        "name": timeline.name,
        "fps": fps_json(timeline.fps),
        "resolution": [timeline.resolution.0, timeline.resolution.1],
        "length_frames": length,
        "length_secs": length as f64 / timeline.fps.as_f64().max(1e-9),
        "video_tracks": timeline.tracks_of_kind(TrackKind::Video).count(),
        "audio_tracks": timeline.tracks_of_kind(TrackKind::Audio).count(),
    })
}

pub(crate) fn track_name(project: &Project, timeline: TimelineId, track_index: usize) -> String {
    let timeline = &project.timelines[timeline];
    let prefix = match timeline.tracks[track_index].kind {
        TrackKind::Video => "V",
        TrackKind::Audio => "A",
    };
    format!("{prefix}{}", timeline.track_number(track_index))
}

/// Tracks top to bottom as the agent addresses them, with their clips;
/// only the tracks in `only` when given.
pub(crate) fn timeline_detail_json(
    session: &Session,
    id: TimelineId,
    only: Option<&[usize]>,
) -> Value {
    let project = &session.project;
    let timeline = &project.timelines[id];
    let mut value = timeline_json(session, id);
    value["tracks"] = timeline
        .tracks
        .iter()
        .enumerate()
        .filter(|(index, _)| only.is_none_or(|only| only.contains(index)))
        .map(|(index, track)| {
            let clips: Vec<_> = track
                .clips
                .iter()
                .map(|clip| {
                    let mut clip = clip_json(project, id, index, clip);
                    clip.as_object_mut().map(|c| c.remove("track"));
                    clip
                })
                .collect();
            let mut value = json!({
                "name": track_name(project, id, index),
                "kind": match track.kind { TrackKind::Video => "video", TrackKind::Audio => "audio" },
                "clips": clips,
            });
            for (flag, on) in [("muted", track.muted), ("solo", track.solo), ("locked", track.locked)] {
                if on {
                    value[flag] = json!(true);
                }
            }
            value
        })
        .collect();
    value["markers"] = timeline.markers.iter().map(marker_json).collect();
    value
}

/// A clip with only what differs from a fresh one: `get_timeline` lists
/// hundreds of them.
pub(crate) fn clip_json(
    project: &Project,
    timeline: TimelineId,
    track_index: usize,
    clip: &Clip,
) -> Value {
    let mut value = json!({
        "id": clip.id.0.to_string(),
        "track": track_name(project, timeline, track_index),
        "start": clip.timeline_start,
        "end": clip.timeline_end(),
    });
    match &clip.source {
        ClipSource::Media(media_id) => {
            value["media"] = json!(key_to_string(*media_id));
            value["source_in"] = json!(clip.source_in());
            value["source_out"] = json!(clip.source_out());
            let audio = project.timelines[timeline].tracks[track_index].kind == TrackKind::Audio;
            if audio && clip.audio_stream_index != 0 {
                value["audio_stream"] = json!(clip.audio_stream_index);
            }
        }
        ClipSource::SolidColor => value["type"] = json!("solid_color"),
        ClipSource::Text => {
            value["type"] = json!("title");
            value["text"] = json!(
                clip.effects
                    .title
                    .as_ref()
                    .map(|t| t.content.value_at(clip.source_in()))
            );
        }
        ClipSource::Adjustment => value["type"] = json!("adjustment"),
    }
    if let Some(group) = clip.linked_group {
        value["link_group"] = json!(group.0.to_string());
    }
    if clip.disabled {
        value["disabled"] = json!(true);
    }
    if clip.fade_in != 0 {
        value["fade_in"] = json!(clip.fade_in);
    }
    if clip.fade_out != 0 {
        value["fade_out"] = json!(clip.fade_out);
    }
    if let Some(color) = clip.display_color {
        value["clip_color"] = json!(color_name(color));
    }
    let effects = effect_names(clip);
    if !effects.is_empty() {
        value["effects"] = json!(effects);
    }
    if clip.speed() != Rational::one() {
        value["speed"] = json!(clip.speed().as_f64());
    }
    if let Some(frame) = clip.freeze {
        value["freeze_frame"] = json!(frame);
    }
    value
}

/// The effects that differ from a fresh clip; `get_clip` has their values.
fn effect_names(clip: &Clip) -> Vec<&'static str> {
    let effects = &clip.effects;
    let mut names = Vec::new();
    if !effects.transform.is_pristine() {
        names.push("transform");
    }
    if !effects.gain_db.is_constant() || effects.gain_db.default != 0.0 {
        names.push("gain");
    }
    if !effects.filters.is_empty() {
        names.push("filters");
    }
    if !effects.masks.is_empty() {
        names.push("masks");
    }
    if effects.transition_in.is_some() {
        names.push("transition_in");
    }
    if effects.transition_out.is_some() {
        names.push("transition_out");
    }
    if effects.blend_mode != Default::default() {
        names.push("blend_mode");
    }
    if effects.matte.is_some() {
        names.push("matte");
    }
    names
}

/// Everything about a clip, effects in full.
pub(crate) fn clip_detail_json(
    project: &Project,
    timeline: TimelineId,
    track_index: usize,
    clip: &Clip,
) -> Value {
    let mut value = clip_json(project, timeline, track_index, clip);
    value["effects"] = effects_json(&clip.effects);
    keyframes_to_timeline(&mut value["effects"], clip);
    value
}

/// Keyframes are stored on source frames; an agent works on the timeline's.
fn keyframes_to_timeline(value: &mut Value, clip: &Clip) {
    match value {
        Value::Object(fields) => {
            for (key, field) in fields {
                match field.as_array_mut() {
                    Some(keyframes) if key == "keyframes" => {
                        for keyframe in keyframes {
                            if let Some(frame) = keyframe[0].as_i64() {
                                keyframe[0] = json!(clip.timeline_frame_at(frame));
                            }
                        }
                    }
                    _ => keyframes_to_timeline(field, clip),
                }
            }
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| keyframes_to_timeline(item, clip)),
        _ => {}
    }
}

/// The effects set on a clip, parameters by name, a value without
/// keyframes as a plain number; what is at its default is left out.
fn effects_json(effects: &EffectStack) -> Value {
    // Through text: `to_value` widens f32 to f64, turning 0.4 into 0.4000000059604645.
    let mut value: Value = serde_json::to_string(effects)
        .and_then(|text| serde_json::from_str(&text))
        .unwrap_or(Value::Null);
    let Some(fields) = value.as_object_mut() else {
        return value;
    };
    if let Some(transform) = fields.get_mut("transform") {
        let default = Transform::default();
        let mut named = serde_json::Map::new();
        for (param, track) in TransformParam::ALL.iter().zip(params_of(transform)) {
            let pristine = track["keyframes"].as_array().is_some_and(Vec::is_empty)
                && track["default"].as_f64() == Some(param.of(&default) as f64);
            if !pristine {
                named.insert(transform_param_name(*param).into(), track);
            }
        }
        if transform["flip"] != json!([false, false]) {
            named.insert("flip".into(), transform["flip"].take());
        }
        *transform = Value::Object(named);
    }
    if let Some(masks) = fields.get_mut("masks").and_then(Value::as_array_mut) {
        for mask in masks {
            let named: serde_json::Map<_, _> = MaskParam::ALL
                .iter()
                .zip(params_of(mask))
                .map(|(param, track)| (mask_param_name(*param).into(), track))
                .collect();
            mask["params"] = Value::Object(named);
        }
    }
    fields.retain(|key, field| match key.as_str() {
        "blend_mode" => field != "Normal",
        "gain_db" => *field != json!({"default": 0.0, "keyframes": []}),
        _ => {
            !(field.is_null()
                || field.as_array().is_some_and(Vec::is_empty)
                || field.as_object().is_some_and(|o| o.is_empty()))
        }
    });
    flatten_constants(&mut value);
    round_decimals(&mut value);
    value
}

/// Four decimals: a value dragged in the editor is stored as 1.1899998.
fn round_decimals(value: &mut Value) {
    match value {
        Value::Number(n) if n.is_f64() => {
            if let Some(x) = n.as_f64() {
                *value = json!((x * 1e4).round() / 1e4);
            }
        }
        Value::Object(fields) => fields.values_mut().for_each(round_decimals),
        Value::Array(items) => items.iter_mut().for_each(round_decimals),
        _ => {}
    }
}

fn params_of(value: &mut Value) -> Vec<Value> {
    match value.get_mut("params").map(Value::take) {
        Some(Value::Array(params)) => params,
        _ => Vec::new(),
    }
}

/// `{"default": v, "keyframes": []}` → `v`, everywhere in `value`.
fn flatten_constants(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            let constant = fields.len() == 2
                && fields
                    .get("keyframes")
                    .and_then(Value::as_array)
                    .is_some_and(Vec::is_empty);
            if constant && let Some(default) = fields.get_mut("default") {
                *value = default.take();
                flatten_constants(value);
                return;
            }
            fields.values_mut().for_each(flatten_constants);
        }
        Value::Array(items) => items.iter_mut().for_each(flatten_constants),
        _ => {}
    }
}

/// The names `set_clip_properties` takes, per axis.
fn transform_param_name(param: TransformParam) -> &'static str {
    match param {
        TransformParam::ZoomX => "scale_x",
        TransformParam::ZoomY => "scale_y",
        TransformParam::PositionX => "position_x",
        TransformParam::PositionY => "position_y",
        TransformParam::Rotation => "rotation",
        TransformParam::AnchorX => "anchor_x",
        TransformParam::AnchorY => "anchor_y",
        TransformParam::CropLeft => "crop_left",
        TransformParam::CropTop => "crop_top",
        TransformParam::CropRight => "crop_right",
        TransformParam::CropBottom => "crop_bottom",
        TransformParam::CropSoftness => "crop_softness",
        TransformParam::Opacity => "opacity",
    }
}

fn mask_param_name(param: MaskParam) -> &'static str {
    match param {
        MaskParam::CenterX => "center_x",
        MaskParam::CenterY => "center_y",
        MaskParam::Width => "width",
        MaskParam::Height => "height",
        MaskParam::Rotation => "rotation",
        MaskParam::Roundness => "roundness",
        MaskParam::Feather => "feather",
        MaskParam::Expansion => "expansion",
        MaskParam::Opacity => "opacity",
    }
}
