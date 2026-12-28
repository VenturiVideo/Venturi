//! The MCP protocol side: each tool translates its arguments into a
//! `ToolCall`, submits it to the host and waits for the result.

use base64::Engine;
use rmcp::handler::server::router::prompt::PromptRouter;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, Implementation, ProgressNotificationParam, PromptMessage, Role,
    ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt, prompt, prompt_handler, prompt_router, tool,
    tool_handler, tool_router,
};
use tokio::sync::oneshot;
use vv_session::Session;

use crate::stdout_guard::ProtocolOut;
use crate::tools::*;
use crate::{McpHandle, Progress, channel, run_headless};

/// The recording-cleaning steps: in `INSTRUCTIONS` and in the
/// `clean_recording` prompt, which puts them in the user turn, where small
/// models follow them better.
macro_rules! recipe {
    () => {
        "1. `transcribe` the timeline (`detail` `phrases`, the default) and read every phrase. The text has no punctuation and a phrase ends at a pause or a cut, not at a sentence end: one sentence often spans several phrases.\n\
2. List what goes, each with its reason. The goal is a recording that sounds said well in one take: every idea heard once, no abandoned attempt left. False starts: words said, broken off and said AGAIN right after, with the same words or nearly (\"let's open the let's open the file\", \"this command is this command lets us\", \"then then we go\"): drop the broken attempt, keep the restart. Also a false start: a few words broken off, often on a cut-off or mangled word, and the sentence resumed with OTHER words in their place (\"we save it in the fol in a separate directory\": drop \"in the fol\"); the test is that the sentence reads whole without the broken piece and the piece completes nothing. Otherwise it is a false start only when the repetition follows: a sentence said in pieces, with pauses between them and nothing repeated or replaced, stays whole (`cut_words` shortens its pauses). Restatements: the same idea said two or more times in a row, even in other words: keep ONE, the most complete and fluent (not necessarily the last), and drop the others whole, never halfway. A sentence begun again from its opening words right after it ended (\"and a counter that is now at eight and a counter that goes up at every change\") is a second take of that sentence even when both are complete: keep the more complete one. Repeated takes: a block of sentences said again from the start: keep the best version whole, drop the others whole. Fillers and asides: \"uh\", \"um\", \"okay\", \"so\" where the sentence does not need them, and remarks the speaker makes to themselves, not to the audience. `[?]`: speech the engine could not transcribe, almost always a stumble or a broken word, and the viewer hears it as one: drop it, wherever it stands. Keep one only in the middle of a sentence that does not read whole without it: a real word may hide there. Do not drop: a sentence that adds information, even when it resembles an earlier one (unless it is a second take, see above); a piece that completes or continues the previous phrase, even after a long pause (\"we install it with the\" then \"package manager of course\" is one sentence); the word linking two kept sentences (\"and\", \"so\", \"but\"); the short word right before a restart that stays (\"is\", \"the\", \"a\"): a range starts at the first word of the attempt, not at the word before it. Then read the transcript once more looking ONLY for false starts and restatements (close repetitions, even of one to three words) and add the missed ones. On a timeline `transcribe` also lists `repeats`, `[earlier, later, text]` with the `[s, e]` of each occurrence: words heard twice close together. Each is a candidate false start or second take to check (usually the EARLIER occurrence goes, with the broken words around it), not an order to cut: some repetitions are wanted. For each doubtful spot `transcribe` its range with `detail` `words` to get the exact words to drop.\n\
3. One `cut_words` with all of them in `remove` (the `[s, e]` of the phrases or words as `transcribe` returned them) and their `revision` as `if_revision` (every read the ranges come from must have returned that same `revision`; if one differs the timeline changed in between: read again): it drops them and shortens the pauses between the kept words in the same undo step, so no `delete_ranges` and no `find_silences` are needed. Items listed in the result's `not_removed` stayed in the timeline (usually a word whose transcript bounds overlap a kept word with no audible gap between them): do not report them as removed; keep them, or take the overlap with `delete_ranges` at the price of the kept word's edge.\n\
4. `transcribe` again and read it as a viewer would hear it: every sentence reaches its end, no repetition and no false start is left, no word is cut off or left alone. `cut_words`' result already lists the `repeats` left. Fix what remains with one more `cut_words` (or `undo`)."
    };
}

const RECIPE: &str = recipe!();

const INSTRUCTIONS: &str = concat!(
    "Venturi is a video editor. Ids (media, timelines, clips, markers) are strings; positions and lengths are integer frames of the timeline (fps in `get_timeline`), only `source_in`/`source_out` are frames of the media.\n\
Every editing call is one undo step (`undo` reverts it) and locked tracks are never touched; every result describing a timeline carries its `revision`: pass it back as `if_revision` when editing, so an edit computed on a timeline that changed meanwhile is refused instead of landing in the wrong place.\n\
\n\
To clean a recording (pauses, retakes, false starts):\n",
    recipe!(),
    "\n\n\
Details in docs/MCP.md, section Cleaning a recording."
);

type ToolReturn = Result<CallToolResult, ErrorData>;

#[derive(Clone)]
pub struct VenturiServer {
    handle: McpHandle,
    tool_router: ToolRouter<Self>,
    prompt_router: PromptRouter<Self>,
}

fn tool_return(result: Result<ToolResult, oneshot::error::RecvError>) -> ToolReturn {
    let result =
        result.unwrap_or_else(|_| Err(ToolError("Venturi stopped before answering".into())));
    Ok(match result {
        Ok(output) => {
            let text = serde_json::to_string(&output.value)
                .unwrap_or_else(|e| format!("unserializable result: {e}"));
            let mut content = vec![ContentBlock::text(text)];
            if let Some(png) = output.image_png {
                content.push(ContentBlock::image(
                    base64::engine::general_purpose::STANDARD.encode(png),
                    "image/png",
                ));
            }
            CallToolResult::success(content)
        }
        Err(e) => CallToolResult::error(vec![ContentBlock::text(e.0)]),
    })
}

#[tool_router]
impl VenturiServer {
    pub fn new(handle: McpHandle) -> Self {
        Self {
            handle,
            tool_router: Self::tool_router(),
            prompt_router: Self::prompt_router(),
        }
    }

    async fn call(&self, call: ToolCall) -> ToolReturn {
        tool_return(self.handle.submit(call).await)
    }

    /// `call`, sending the progress of the work to a client that asked for it.
    async fn call_reporting(
        &self,
        call: ToolCall,
        context: RequestContext<RoleServer>,
    ) -> ToolReturn {
        let Some(token) = context.meta.get_progress_token() else {
            return self.call(call).await;
        };
        let (progress, mut reports) = Progress::channel();
        let mut result = self.handle.submit_reporting(call, progress);
        loop {
            tokio::select! {
                // No progress may follow the result.
                biased;
                result = &mut result => return tool_return(result),
                Some(report) = reports.recv(), if !context.ct.is_cancelled() => {
                    let params = ProgressNotificationParam::new(token.clone(), report.done)
                        .with_total(report.total)
                        .with_message(report.message);
                    let _ = context.peer.notify_progress(params).await;
                }
            }
        }
    }

    #[tool(
        description = "The project: media pool (ids, kind, fps, duration in frames and seconds, resolution, audio streams, offline flag), timelines (id, fps, resolution, length), folders, file path and unsaved flag."
    )]
    async fn get_project(&self) -> ToolReturn {
        self.call(ToolCall::GetProject).await
    }

    #[tool(
        description = "A timeline: tracks (name, kind; muted/solo/locked only when set) with their clips and markers. A clip has id, start, end exclusive, `media` (the media id; its name is in get_project) with `source_in`/`source_out` frames, or `type` (solid_color, title with `text`, adjustment); then only what differs from a fresh clip: link_group, audio_stream (default 0), disabled, fade_in/fade_out, clip_color, effects (the names of those set; get_clip has their values), speed, freeze_frame. `tracks` (e.g. [\"V1\"]) lists only those: linked audio tracks usually repeat the video's cuts."
    )]
    async fn get_timeline(&self, Parameters(args): Parameters<GetTimelineArgs>) -> ToolReturn {
        self.call(ToolCall::GetTimeline(args)).await
    }

    #[tool(
        description = "One clip with its effects: those set only (a fresh clip has none), parameters by name (transform: scale_x/y, position_x/y, rotation, anchor_x/y, crop_left/top/right/bottom, crop_softness, opacity 0-100, flip; gain_db; color; title; filters; masks; transitions; blend_mode; matte). A parameter without keyframes is its value (a number; the title's text a string, a color an {r, g, b, a} object); an animated one is `{default, keyframes: [[frame, value, interpolation], ...]}`, on timeline frames."
    )]
    async fn get_clip(&self, Parameters(args): Parameters<ClipArgs>) -> ToolReturn {
        self.call(ToolCall::GetClip(args)).await
    }

    #[tool(description = "Replaces the open project with an empty one. Unsaved changes are lost.")]
    async fn new_project(&self) -> ToolReturn {
        self.call(ToolCall::NewProject).await
    }

    #[tool(
        description = "Opens a .vvproj file, replacing the open project. Unsaved changes are lost."
    )]
    async fn open_project(&self, Parameters(args): Parameters<OpenProjectArgs>) -> ToolReturn {
        self.call(ToolCall::OpenProject(args)).await
    }

    #[tool(
        description = "Saves the project, to `path` or to its current file. Atomic: a failed save leaves the previous file intact and the project path unchanged."
    )]
    async fn save_project(&self, Parameters(args): Parameters<SaveProjectArgs>) -> ToolReturn {
        self.call(ToolCall::SaveProject(args)).await
    }

    #[tool(
        description = "Adds files to the media pool and answers once they are probed, with their ids and metadata (files already in the pool included) and the files that failed."
    )]
    async fn import_media(&self, Parameters(args): Parameters<ImportMediaArgs>) -> ToolReturn {
        self.call(ToolCall::ImportMedia(args)).await
    }

    #[tool(
        description = "Imports the timelines of an OpenTimelineIO file (e.g. from DaVinci Resolve) with their media, into a folder named after the file."
    )]
    async fn import_otio(&self, Parameters(args): Parameters<ImportOtioArgs>) -> ToolReturn {
        self.call(ToolCall::ImportOtio(args)).await
    }

    #[tool(
        description = "Creates a timeline with tracks V1 and A1; fps and resolution from `from_media` or given explicitly. Not an undo step."
    )]
    async fn create_timeline(
        &self,
        Parameters(args): Parameters<CreateTimelineArgs>,
    ) -> ToolReturn {
        self.call(ToolCall::CreateTimeline(args)).await
    }

    #[tool(description = "Appends a video or audio track; returns its name.")]
    async fn add_track(&self, Parameters(args): Parameters<AddTrackArgs>) -> ToolReturn {
        self.call(ToolCall::AddTrack(args)).await
    }

    #[tool(description = "Mutes, solos or locks a track.")]
    async fn set_track(&self, Parameters(args): Parameters<SetTrackArgs>) -> ToolReturn {
        self.call(ToolCall::SetTrack(args)).await
    }

    #[tool(
        description = "Puts a portion of a media on the timeline at frame `at`, overwriting what is there: a video clip plus one linked audio clip per audio stream. Returns the new clips."
    )]
    async fn insert_clip(&self, Parameters(args): Parameters<InsertClipArgs>) -> ToolReturn {
        self.call(ToolCall::InsertClip(args)).await
    }

    #[tool(
        description = "Cuts clips at a timeline frame. The right halves of linked clips are linked to each other. Returns left and right ids."
    )]
    async fn split(&self, Parameters(args): Parameters<SplitArgs>) -> ToolReturn {
        self.call(ToolCall::Split(args)).await
    }

    #[tool(description = "Deletes clips, leaving gaps, or with `ripple` closing them.")]
    async fn delete_clips(&self, Parameters(args): Parameters<DeleteClipsArgs>) -> ToolReturn {
        self.call(ToolCall::DeleteClips(args)).await
    }

    #[tool(
        description = "Removes ranges [start, end) from the tracks, cutting the clips at the edges; with `ripple` the later material slides back, keeping all tracks in sync. With `media_id` the ranges are frames of that media (e.g. from its audio levels) and Venturi finds where they are on the timeline, even after earlier cuts: prefer it whenever the ranges come from the media. To drop what `transcribe` found, `cut_words` is the tool for cleaning a recording."
    )]
    async fn delete_ranges(&self, Parameters(args): Parameters<DeleteRangesArgs>) -> ToolReturn {
        self.call(ToolCall::DeleteRanges(args)).await
    }

    #[tool(
        description = "Moves clips to a new start frame and/or track of the same kind, overwriting what is at the destination."
    )]
    async fn move_clips(&self, Parameters(args): Parameters<MoveClipsArgs>) -> ToolReturn {
        self.call(ToolCall::MoveClips(args)).await
    }

    #[tool(
        description = "Moves the start or end edge of a clip; the content under the other edge stays where it is."
    )]
    async fn trim_clip(&self, Parameters(args): Parameters<TrimClipArgs>) -> ToolReturn {
        self.call(ToolCall::TrimClip(args)).await
    }

    #[tool(
        description = "Sets static values on clips: opacity, position, scale, rotation, gain, fades, enabled state, fill of solid color clips, track matte. Parameters with keyframes keep following them (reported as warnings)."
    )]
    async fn set_clip_properties(
        &self,
        Parameters(args): Parameters<SetClipPropertiesArgs>,
    ) -> ToolReturn {
        self.call(ToolCall::SetClipProperties(args)).await
    }

    #[tool(
        description = "Animates parameters of a clip with keyframes, in one undo step: smooth zooms and pans, moves, opacity or volume changes. `params`: for each one its `keyframes`, `{frame, value, interpolation}`, `frame` on the timeline and inside the clip, `interpolation` (`linear` by default, `ease_in_out`, `ease_in`, `ease_out`, `hold`) towards the next keyframe. They replace the ones the parameter had; before the first and after the last the value stays still. `scale` animates both axes; transform parameters are for clips on video tracks, `gain_db` for audio ones. To zoom on a point of the picture without touching its clips, animate an adjustment clip above them: with scale s, the point (x, y) of a W x H timeline, from the top left, lands in the center with position_x = -s*(x - W/2) and position_y = s*(y - H/2); no edge shows while |position_x| <= (s-1)*W/2 and |position_y| <= (s-1)*H/2. Give scale and position the same frames and interpolations. Returns the keyframes set, as `get_clip` lists them."
    )]
    async fn set_keyframes(&self, Parameters(args): Parameters<SetKeyframesArgs>) -> ToolReturn {
        self.call(ToolCall::SetKeyframes(args)).await
    }

    #[tool(description = "Adds a text title clip on a video track.")]
    async fn add_title(&self, Parameters(args): Parameters<AddTitleArgs>) -> ToolReturn {
        self.call(ToolCall::AddTitle(args)).await
    }

    #[tool(description = "Adds a solid color clip on a video track.")]
    async fn add_solid_color(&self, Parameters(args): Parameters<AddSolidColorArgs>) -> ToolReturn {
        self.call(ToolCall::AddSolidColor(args)).await
    }

    #[tool(
        description = "Adds an adjustment clip on a video track: its effects apply to everything below it."
    )]
    async fn add_adjustment_clip(
        &self,
        Parameters(args): Parameters<AddAdjustmentClipArgs>,
    ) -> ToolReturn {
        self.call(ToolCall::AddAdjustmentClip(args)).await
    }

    #[tool(
        description = "Links clips into one group: they are selected, moved and deleted together in the editor."
    )]
    async fn link_clips(&self, Parameters(args): Parameters<ClipsArgs>) -> ToolReturn {
        self.call(ToolCall::LinkClips(args)).await
    }

    #[tool(
        description = "Dissolves the link groups of these clips (the whole group, not only the given clips)."
    )]
    async fn unlink_clips(&self, Parameters(args): Parameters<ClipsArgs>) -> ToolReturn {
        self.call(ToolCall::UnlinkClips(args)).await
    }

    #[tool(
        description = "Adds a marker on the timeline ruler, on one frame or over a range, with an optional note and color (default yellow)."
    )]
    async fn add_marker(&self, Parameters(args): Parameters<AddMarkerArgs>) -> ToolReturn {
        self.call(ToolCall::AddMarker(args)).await
    }

    #[tool(description = "The markers of a timeline: id, start frame, duration, note, color.")]
    async fn get_markers(&self, Parameters(args): Parameters<TimelineArgs>) -> ToolReturn {
        self.call(ToolCall::GetMarkers(args)).await
    }

    #[tool(
        description = "Colors clips on the timeline with a palette color (or `none` for their default), e.g. to tag takes. It does not change the picture. `get_timeline` and `get_clip` report it as `clip_color`."
    )]
    async fn set_clip_color(&self, Parameters(args): Parameters<SetClipColorArgs>) -> ToolReturn {
        self.call(ToolCall::SetClipColor(args)).await
    }

    #[tool(
        description = "Sets the masks of a video clip: rectangles, ellipses or polygons, soft-edged with `feather`, possibly inverted. On an adjustment clip they limit where its filters apply (e.g. blur or darken only a region, or everything but it); on any other clip, where the clip shows. Replaces the clip's masks; `get_clip` reports them under `effects.masks`."
    )]
    async fn set_clip_masks(&self, Parameters(args): Parameters<SetClipMasksArgs>) -> ToolReturn {
        self.call(ToolCall::SetClipMasks(args)).await
    }

    #[tool(
        description = "Sets or removes (`kind: none`) the transition on one edge of video clips: `push` slides the clip in from, or out to, the edge of the frame over what is below; `cross_dissolve` fades it in or out against what is below. Options not given keep the value already on that edge, else the defaults. `get_clip` reports it as `transition_in`/`transition_out`."
    )]
    async fn set_transition(&self, Parameters(args): Parameters<SetTransitionArgs>) -> ToolReturn {
        self.call(ToolCall::SetTransition(args)).await
    }

    #[tool(description = "Changes a marker's position, duration, note or color.")]
    async fn edit_marker(&self, Parameters(args): Parameters<EditMarkerArgs>) -> ToolReturn {
        self.call(ToolCall::EditMarker(args)).await
    }

    #[tool(description = "Deletes a marker.")]
    async fn delete_marker(&self, Parameters(args): Parameters<MarkerArgs>) -> ToolReturn {
        self.call(ToolCall::DeleteMarker(args)).await
    }

    #[tool(
        description = "Renders one timeline frame as a PNG image, decoded exactly (not from a preview cache) and composited as the export does. Use it to check an edit visually."
    )]
    async fn render_frame(&self, Parameters(args): Parameters<RenderFrameArgs>) -> ToolReturn {
        self.call(ToolCall::RenderFrame(args)).await
    }

    #[tool(
        description = "Many timeline frames in one PNG: a contact sheet, each image with its frame number in the top left corner, in increasing order by rows. Rendered as `render_frame` does, but much faster than a call per frame. Either `frames`, or a range (`start`, `end`, `step`). `crop` shows only a part, larger. At most 100 images; for text to be readable ask fewer, wider ones."
    )]
    async fn render_frames(
        &self,
        Parameters(args): Parameters<RenderFramesArgs>,
        context: RequestContext<RoleServer>,
    ) -> ToolReturn {
        self.call_reporting(ToolCall::RenderFrames(args), context)
            .await
    }

    #[tool(
        description = "When and where the picture of a timeline changes, without looking at it: compares a frame every `step` with the one before, as composited, and lists the changes of at least `min_percent` as tuples named by `fields`: `frame` (the first compared frame showing it: it happened in the `step` frames up to there), `percent` of the picture changed, `box` `[x0, y0, x1, y1]` around it in timeline pixels from the top left, without the outermost 2% of points per side. Use it to find the moments of a screencast worth a zoom, or a still picture, then look at them with `render_frames`. A video playing on screen changes at every step; cuts are already in `get_timeline`. At most 1000 changes: then `next_start` is where to go on from."
    )]
    async fn find_visual_changes(
        &self,
        Parameters(args): Parameters<FindVisualChangesArgs>,
        context: RequestContext<RoleServer>,
    ) -> ToolReturn {
        self.call_reporting(ToolCall::FindVisualChanges(args), context)
            .await
    }

    #[tool(
        description = "Audio loudness per window of frames: RMS and peak in dBFS (floored at -120, digital silence), from the decoded samples. Of one stream of a media (media frames) or of the timeline mix (timeline frames). Thresholds are yours: e.g. RMS below -45 dB for 10+ consecutive frames is usually a pause. To remove pauses, prefer `find_silences`; this tool answers other loudness questions."
    )]
    async fn get_audio_levels(&self, Parameters(args): Parameters<AudioLevelsArgs>) -> ToolReturn {
        self.call(ToolCall::GetAudioLevels(args)).await
    }

    #[tool(
        description = "Words spoken, as tuples named by `fields`: in an audio stream of a media (its frames), or on an audio track of a timeline (`timeline_id`, `track` default the first with media; its frames, after every cut, with the timeline's `revision`). `s` first frame, `e` frame after the last. By default `phrases` `[s, e, text]`, the words between two pauses of at least `pause` frames (default half a second) or, on a timeline, two clips: enough to spot repeated takes and cut between phrases. The text has no punctuation and no sentence capitals: a phrase ends at a pause or a cut, never at a sentence end, so judge where a sentence ends by its words. `detail` `words` gives `[s, e, w]` per word, `full` adds `c`, the confidence in percent (low on mumbled or cut-off words); ask them only for the ranges to cut inside. On a timeline also `repeats`, `[earlier, later, text]` (named by `repeat_fields`; `earlier` and `later` the `[s, e]` of each occurrence): words heard twice close together, case and punctuation ignored, \"[?]\" never — the same word back to back, two words within 3 s, three or more within 10 s. Candidates for a false start or a second take, not orders: some repetitions are wanted. \"[?]\" marks speech the engine did not transcribe, often a mumble or a false start: listen to nothing, just treat it as a fragment to cut, unless the sentence around it does not read whole without it. Verbatim: false starts, repeated takes and cut-off words are kept as heard, hesitations (eh, ehm) come out as e/ee; with the per-language models the spelling is phonetic, foreign and technical words come out garbled. Times are accurate to about 20 ms with the per-language models, about 0.1 s with Parakeet (its frames are 80 ms). Which engine transcribes is a setting of the user: Parakeet (multilingual, on the GPU, CPU as fallback, detects the language and ignores `language`) or the per-language models (`language`, ISO 639-1: en, es, fr, de, it, pt, nl, pl, ru, hu, el, default the one picked in Venturi's settings; a language not installed is downloaded first, 1.2 GB, once; about 5x real time on the CPU). Either way it runs only on what no earlier request transcribed: the cache is per media (plus language with the per-language models) and shared with the editor's Transcript panel, so what the panel shows, or anything asked before, answers at once, on the timeline too after cutting it. In the cleaning recipe of the server instructions, `transcribe` is steps 1 and 4, and `detail` `words` is how to choose the ranges to drop inside a phrase (repeated words, a restart)."
    )]
    async fn transcribe(
        &self,
        Parameters(args): Parameters<TranscribeArgs>,
        context: RequestContext<RoleServer>,
    ) -> ToolReturn {
        self.call_reporting(ToolCall::Transcribe(args), context)
            .await
    }

    #[tool(
        description = "The pauses of the speech on a timeline, found as the editor's Remove Silences does: voice activity detection (not loudness, so background noise and breaths are not speech) on the clips of an audio track (`track`, default the first with media) or on `clip_ids`. Returns the `[start, end)` timeline ranges to cut, each already keeping `head_secs`/`tail_secs` of the pause next to the speech, with the timeline's `revision`. A range counts only where every analyzed clip is without speech. Words of an existing transcript are never cut: transcribe first to protect quiet words. With `apply` it removes them too, rippling every unlocked track, in one undo step; else cut them (or some) with delete_ranges and `ripple`. Unset parameters take the dialog's defaults, echoed in `params`. Each media stream is decoded and analyzed whole, once: the analysis is shared with the editor and kept until Venturi quits. For pauses only, when there is no transcript: cleaning a recording that has one is `cut_words`'s job."
    )]
    async fn find_silences(
        &self,
        Parameters(args): Parameters<FindSilencesArgs>,
        context: RequestContext<RoleServer>,
    ) -> ToolReturn {
        self.call_reporting(ToolCall::FindSilences(args), context)
            .await
    }

    #[tool(
        description = "The tool for cleaning a recording, in one call: drops the transcribed items you list in `remove` (`[s, e]` timeline frames as `transcribe` returned them, a phrase or a word; every item whose middle is inside is dropped, may be empty) and shortens the pauses between the kept words (`max_pause` seconds, default 0.3). Pauses are measured on the audio, not on the transcript's word bounds: only audio near the recording's noise floor and without speech is a pause, so a breath or a word's tail the transcript missed is never trimmed, and silence the word bounds stretch over is still shortened. Each cut edge lands in quiet audio near the boundary, never inside the core of a kept word — all but its outer 0.1 s (the transcript's timing tolerance on word bounds), or its middle third when very short, less any silence at its ends. Items listed in `not_removed` in the result stayed in the timeline — usually a word whose transcript bounds overlap a kept word with no audible gap between them. `repeats` in the result are those of the timeline after the cut, as `transcribe` lists them. One undo step, rippling every unlocked track; pass the `revision` as `if_revision`. The audio track (`track`, default the first with media) must be transcribed already, in the language `language` names, as `transcribe` was called."
    )]
    async fn cut_words(
        &self,
        Parameters(args): Parameters<CutWordsArgs>,
        context: RequestContext<RoleServer>,
    ) -> ToolReturn {
        self.call_reporting(ToolCall::CutWords(args), context).await
    }

    #[tool(
        description = "Starts exporting a timeline (or a range of it) to a video file in the background; returns a job id. Edits made afterwards do not affect it. One export at a time."
    )]
    async fn export(&self, Parameters(args): Parameters<ExportArgs>) -> ToolReturn {
        self.call(ToolCall::Export(args)).await
    }

    #[tool(
        description = "Progress of an export: state running/done/failed/cancelled, frames written of the total, elapsed time, error."
    )]
    async fn export_status(&self, Parameters(args): Parameters<JobArgs>) -> ToolReturn {
        self.call(ToolCall::ExportStatus(args)).await
    }

    #[tool(description = "Stops a running export; the partial file is left as is.")]
    async fn cancel_export(&self, Parameters(args): Parameters<JobArgs>) -> ToolReturn {
        self.call(ToolCall::CancelExport(args)).await
    }

    #[tool(
        description = "Editor window only: the open timeline, the playhead, what the user selected. Lets the user point at something and say \"this\"."
    )]
    async fn get_state(&self) -> ToolReturn {
        self.call(ToolCall::GetState).await
    }

    #[tool(description = "Editor window only: a PNG screenshot of the whole Venturi window.")]
    async fn screenshot_ui(&self) -> ToolReturn {
        self.call(ToolCall::ScreenshotUi).await
    }

    #[tool(description = "Editor window only: shows this timeline in the editor.")]
    async fn set_active_timeline(&self, Parameters(args): Parameters<TimelineArgs>) -> ToolReturn {
        self.call(ToolCall::SetActiveTimeline(args)).await
    }

    #[tool(
        description = "Undoes the last step: one editing call, or one action of the user in the editor."
    )]
    async fn undo(&self) -> ToolReturn {
        self.call(ToolCall::Undo).await
    }

    #[tool(description = "Redoes the last undone step.")]
    async fn redo(&self) -> ToolReturn {
        self.call(ToolCall::Redo).await
    }
}

#[prompt_router]
impl VenturiServer {
    #[prompt(
        name = "clean_recording",
        description = "Clean a recording: remove pauses, retakes, false starts and fillers from a timeline"
    )]
    async fn clean_recording(
        &self,
        Parameters(args): Parameters<CleanRecordingArgs>,
    ) -> Vec<PromptMessage> {
        vec![PromptMessage::new_text(
            Role::User,
            clean_recording_text(args.timeline.as_deref()),
        )]
    }
}

/// The `clean_recording` prompt's message: the task, then `RECIPE`.
fn clean_recording_text(timeline: Option<&str>) -> String {
    // Clients may send an argument left blank as "".
    let target = match timeline.filter(|t| !t.trim().is_empty()) {
        Some(timeline) => format!("timeline `{timeline}`"),
        None => "the timeline of the open project (the active one; ask `get_project` if there \
                 are several)"
            .to_owned(),
    };
    format!(
        "Clean the recording on {target}: remove its pauses, retakes, false starts and fillers \
         following these steps, then give a short summary of what was removed and why.\n\n\
         {RECIPE}"
    )
}

#[tool_handler(router = self.tool_router)]
#[prompt_handler(router = self.prompt_router)]
impl ServerHandler for VenturiServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_prompts()
                .build(),
        )
        .with_server_info(Implementation::new("venturi", env!("CARGO_PKG_VERSION")))
        .with_instructions(INSTRUCTIONS)
    }
}

#[cfg(unix)]
fn protocol_writer(out: ProtocolOut) -> tokio::fs::File {
    tokio::fs::File::from_std(out)
}

#[cfg(not(unix))]
fn protocol_writer(_: ProtocolOut) -> tokio::io::Stdout {
    tokio::io::stdout()
}

/// Serves MCP on stdin and the protected output until the client
/// disconnects. Blocking.
pub fn serve_stdio(handle: McpHandle, out: ProtocolOut) -> std::io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let service = VenturiServer::new(handle)
            .serve((tokio::io::stdin(), protocol_writer(out)))
            .await
            .map_err(std::io::Error::other)?;
        service.waiting().await.map_err(std::io::Error::other)?;
        Ok(())
    })
}

/// `vv-app mcp`: the session is served on this thread, the protocol on
/// another; returns when the client disconnects.
pub fn serve_headless_stdio(session: Session, out: ProtocolOut) -> std::io::Result<()> {
    let (handle, inbox) = channel(|| {});
    let transport = std::thread::spawn(move || serve_stdio(handle, out));
    run_headless(session, inbox);
    transport
        .join()
        .unwrap_or_else(|_| Err(std::io::Error::other("MCP transport panicked")))
}

#[cfg(test)]
#[path = "tests/server.rs"]
mod tests;
