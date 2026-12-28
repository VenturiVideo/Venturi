# Driving Venturi from an AI agent (MCP)

Venturi speaks the [Model Context Protocol](https://modelcontextprotocol.io):
an agent such as Claude Code can import media, build and cut timelines, add
titles, look at frames, measure audio and export, through the same editing
code the UI uses. It works in two ways:

- **Headless**: `vv-app mcp` runs without a window. The agent has a project
  of its own.
- **Attached**: the agent works in the Venturi window you have open, on the
  project you are editing. You see every change, and you can undo it.

Both speak MCP over stdin/stdout, so any MCP client can use them.

## Setup

The commands below use `vv-app`, the binary built from source. Installed by
`install.sh` or `scripts/install-linux.sh`, the command is `venturi`
(`~/.local/bin/venturi mcp`); the old `vv-app` there is removed, so update
existing MCP configs. With a release AppImage, use the AppImage itself
(`/path/to/Venturi-x86_64.AppImage mcp`) or, on macOS,
`/Applications/Venturi.app/Contents/MacOS/vv-app mcp`.

### Headless

```sh
claude mcp add venturi -- /path/to/vv-app mcp
```

To start from an existing project, add its path:
`vv-app mcp /path/to/project.vvproj`. The agent saves with `save_project`.
Nothing is saved automatically.

A project is open in one place at a time: opening one that is open in a
Venturi window, or saving over it, is an error. To work on it together, attach
to the window. While a project is open, a hidden `.~lock.<name>#` file sits
next to it; one left by a crash does no harm. This does not protect a project
synced between two computers, one also open in a Venturi too old to know the
lock, or one in a folder where the lock cannot be created.

In other MCP clients, the server entry looks like this:

```json
{ "mcpServers": { "venturi": { "command": "/path/to/vv-app", "args": ["mcp"] } } }
```

### Attached to the editor window

1. In Venturi, turn on **Settings > Integrations > Let AI agents work in this
   window (MCP)**. It stays on across restarts. To turn it on for one run
   only, start Venturi with `--mcp`. The Integrations section shows the
   exact command to use.
2. Register the command:

   ```sh
   claude mcp add venturi -- /path/to/vv-app mcp --attach
   ```

`--attach` connects to the Venturi window that is running. With several
windows open, pick one with `--pid <process id>`; the error message lists the
candidates. While a client is connected, the toolbar shows an orange
**● MCP**. Its tooltip shows the last tool the agent called.

The window listens on a Unix socket,
`$XDG_RUNTIME_DIR/venturi/mcp-<pid>.sock` (in the temporary folder when
`XDG_RUNTIME_DIR` is not set), that only your user can open.
Venturi opens no network port. Windows and the Flatpak build do not support
attaching yet.

While attached, the agent shares the window with you:

- It keeps working while the window is hidden or on another workspace;
  the window catches up when you come back. Only `screenshot_ui` needs the
  window to be drawn.
- Its edits wait while you are in the middle of a gesture (dragging a clip,
  a slider, a handle in the viewer). They never merge into your undo step:
  each agent call is a step of its own in **Edit > Undo History**.
- While a dialog is waiting for your answer (unsaved changes, reusing OTIO
  media, forced relink), the agent's edits are refused. Reading still works.
- `new_project` and `open_project` are refused if the open project has
  unsaved changes.
- Media the agent imports do not change your selection or the viewer. A
  timeline it imports is not opened. Its exports appear in the usual
  progress window.

## Conventions

- **Ids are strings**: media, timelines, clips, markers, export jobs. Take
  them from the results; don't build them yourself.
- **Frames are integers.** Positions and lengths are frames of the timeline
  (its fps is in `get_timeline`). Only `source_in`/`source_out` and
  `get_audio_levels` on a media are frames of the media. Ranges are
  `[start, end)`: the end is excluded.
- **Tracks are named** as in the UI: `V1`, `V2`… and `A1`, `A2`….
- **Colors** of clips and markers are the editor's palette: `red`, `orange`,
  `yellow`, `green`, `cyan`, `blue`, `indigo`, `purple`, `magenta`, `rose`,
  `slate`, `gray`.
- **One call, one undo step.** `undo` reverts the last step, whoever made it.
  A call that fails leaves nothing behind.
- **Revisions.** Every result that describes a timeline carries its
  `revision`, and every edit returns the new one. Pass it back as
  `if_revision`: if the timeline changed in the meantime (in attached mode
  you may be editing it too), the edit is refused instead of landing on
  different material. Edits to other timelines do not change it.
- **Locked tracks** are never changed; a call that would change one fails.
- Failures come back as tool errors with a plain message, e.g.
  `track V1 is locked` or `no clip "12" in this timeline`.

## Tools

### Reading

| Tool | What it returns |
|---|---|
| `get_project` | Media pool (id, kind, fps, duration in frames and seconds, resolution, audio streams, offline flag), timelines, folders, file path, unsaved flag |
| `get_timeline(timeline_id, tracks?)` | Tracks with their clips and markers. A clip has `id`, `start`, `end`, `media` with `source_in`/`source_out` (or `type` for solid colors, titles and adjustments), then only what differs from a fresh clip: `link_group`, `audio_stream`, `disabled`, fades, `clip_color`, `effects` set, `speed`, `freeze_frame`. `tracks` (e.g. `["V1"]`) lists only those: linked audio tracks usually repeat the video's cuts |
| `get_clip(timeline_id, clip_id)` | One clip with the effects set on it, parameters by name (e.g. `transform.opacity`, `transform.scale_x`). A parameter without keyframes is its value (a number; the title's text a string, a color an `{r, g, b, a}` object), an animated one `{default, keyframes}`, each keyframe `[frame, value, interpolation]` on a timeline frame. What is at its default is left out |
| `get_markers(timeline_id)` | The markers: id, start, duration, note, color |

### Project

| Tool | Notes |
|---|---|
| `new_project`, `open_project(path)` | Replace the open project |
| `save_project(path?)` | Without `path`, saves to the current file. Atomic: the file is written next to the destination and renamed over it, so a failed save keeps the previous file and the project path; no client-side temp-and-rename is needed |
| `import_media(paths)` | Answers once every file is probed, with ids and metadata; files already in the pool are reported with their existing ids |
| `import_otio(path, reuse_existing_media?)` | Timelines from an OpenTimelineIO file (e.g. from DaVinci Resolve) |
| `create_timeline(name, from_media?, fps?, resolution?)` | Tracks V1 and A1. Format taken from `from_media`, or given; default 25 fps, 1920×1080 |
| `add_track(timeline_id, kind)` | `video` or `audio`; returns the new track's name |
| `set_track(timeline_id, track, muted?, solo?, locked?)` | |

### Editing

Every call below is one undo step.

| Tool | Notes |
|---|---|
| `insert_clip(timeline_id, media_id, at, source_in?, source_out?, video_track?, audio_track?, video?, audio?)` | Overwrites what is at `at`. Puts the video on the timeline plus one linked audio clip per audio stream; the audio follows the video track's number (V2 → A2) unless `audio_track` is given, and audio tracks are created as needed |
| `split(timeline_id, frame, clip_ids?)` | Returns the left and right id of each cut clip |
| `delete_clips(timeline_id, clip_ids, ripple?)` | With `ripple`, the gaps close and linked clips go too |
| `delete_ranges(timeline_id, ranges, ripple?, tracks?, media_id?)` | Removes `[start, end)` ranges, cutting clips at the edges. With `ripple`, every unlocked track closes up, so audio and video stay in sync. With `media_id` the ranges are frames of that media: Venturi finds that material wherever it is on the timeline, after any earlier cut, and reports the timeline ranges it removed |
| `cut_words(timeline_id, remove, track?, language?, max_pause?, if_revision?)` | The tool for cleaning a recording ([Cleaning a recording](#cleaning-a-recording)): drops every item of the transcript whose middle is inside a `remove` range (`[s, e]` frames as `transcribe` returned them), puts each cut edge in quiet audio near the boundary, never inside the core of a kept word — all but its outer 0.1 s, or its middle third when very short, the margin being the transcript's timing tolerance on word bounds, less any silence at its ends — and shortens the pauses between the kept items to `max_pause` (seconds, default 0.3). Pauses are measured on the audio, not on the word bounds: only audio near the recording's noise floor and without speech is a pause, so a breath or a word's tail the transcript missed is never trimmed, and silence the word bounds stretch over is still shortened. Items listed in the result's `not_removed` stayed in the timeline (usually a word whose transcript bounds overlap a kept word with no audible gap between them). The result's `repeats` are those of the timeline after the cut, as `transcribe` lists them. One undo step, rippling every unlocked track. The audio track must be transcribed already, in the language `language` names, as `transcribe` was called |
| `move_clips(timeline_id, moves)` | `moves`: `{clip_id, start, track?}`. Overwrites what is at the destination; linked clips must be listed too |
| `trim_clip(timeline_id, clip_id, edge, frame)` | `edge` is `start` or `end`; the error names the allowed range |
| `set_clip_properties(timeline_id, clip_ids, …)` | Static values: `opacity` (0-100), `position` and `scale` (`[x, y]`), `rotation` (degrees), `gain_db`, `disabled`, `fade_in`/`fade_out` (frames), `fill_color` (solid color clips), `matte` (`alpha`, `alpha_inverted`, `luma`, `luma_inverted` or `none`: the clip is hidden and cuts out the layer below it). Values with keyframes keep following them; a warning says so |
| `set_keyframes(timeline_id, clip_id, params)` | Animates parameters: `params` is a list of `{param, keyframes}`, each keyframe `{frame, value, interpolation?}` on a timeline frame inside the clip, `interpolation` (`linear`, `ease_in_out`, `ease_in`, `ease_out`, `hold`) towards the next one. They replace those the parameter had; an empty list goes back to the static value. Params: `scale` (both axes), `scale_x`/`scale_y`, `position_x`/`position_y`, `rotation`, `anchor_x`/`anchor_y`, `crop_left`/`top`/`right`/`bottom`, `crop_softness`, `opacity`, and `gain_db` on audio tracks. On an adjustment clip, scale and position zoom on a part of everything below it |
| `set_transition(timeline_id, clip_ids, edge, kind?, duration?, direction?, ease?, curve?)` | Video clips. On the `start` or `end` edge, `push` (default) slides the clip in from, or out to, the edge of the frame over what is below, `cross_dissolve` fades it against what is below; `kind: none` removes it. Defaults: 0.45 s, `right`, `in_out` (`none` for a dissolve), curve 0.5; options not given keep the value already on that edge. Reported by `get_clip` as `transition_in`/`transition_out` |
| `add_title(timeline_id, text, at, duration?, track?, size?, color?, position?)` | |
| `add_solid_color(timeline_id, at, duration?, track?, color?)` | |
| `add_adjustment_clip(timeline_id, at, duration?, track?)` | |
| `link_clips`, `unlink_clips(timeline_id, clip_ids)` | Unlinking dissolves the whole group |
| `set_clip_color(timeline_id, clip_ids, color)` | The clips' color on the timeline, to tag them (e.g. takes to review): a palette color or `none` for the default. Reported as `clip_color` |
| `set_clip_masks(timeline_id, clip_id, masks)` | Video clips. Replaces the masks: `rectangle`, `ellipse` or `path` (`points`, at least 3), each with `center`, `size`, `rotation`, `roundness`, `feather`, `expansion`, `opacity` (0-100), `invert` and `mode` (`add`, `subtract`, `intersect`). Pixels of the timeline from the clip's center, Y up. On an adjustment clip they limit where its filters apply. Reported by `get_clip` under `effects.masks` |
| `add_marker(timeline_id, at, duration?, note?, color?)`, `edit_marker`, `delete_marker` | Marker color from the palette, default yellow |
| `undo`, `redo` | Return the name of the step |

### Seeing and hearing

| Tool | Notes |
|---|---|
| `render_frame(timeline_id, frame, max_width?)` | A PNG of one frame (default 960 px wide). The frame is decoded exactly as the export decodes it, never taken from the preview cache |
| `render_frames(timeline_id, frames? \| start?, end?, step?, crop?, width?, columns?)` | Up to 100 frames in one PNG, a grid with the frame number on each image (480 px wide by default), rendered like `render_frame` but keeping the decoders open. `crop` (`[x, y, width, height]`, timeline pixels) shows only a part |
| `find_visual_changes(timeline_id, start?, end?, step?, min_percent?, threshold?, crop?)` | When and where the picture changes: compares a frame every `step` (default 0.2 s) and lists `[frame, percent, [x0, y0, x1, y1]]` for the changes of at least `min_percent` (default 1) of the picture, the box in timeline pixels. At most 1000 per call, then `next_start` |
| `get_audio_levels(media_id + stream? \| timeline_id, start, end, window?)` | RMS and peak in dBFS per window of `window` frames (default 1). Digital silence reads -120. Measures one audio stream of a media, or everything the timeline plays mixed together. At most 20 000 windows per call |
| `transcribe(media_id + stream? \| timeline_id + track?, start?, end?, language?, detail?, pause?)` | The words spoken in a range of a media or of a timeline's audio track (default all of it), verbatim, grouped in phrases or one by one, with their frames; on a timeline also the `repeats`, words heard twice close together: see [Transcribing](#transcribing) |
| `find_silences(timeline_id, track? \| clip_ids?, language?, threshold?, min_silence_secs?, head_secs?, tail_secs?, apply?, if_revision?)` | The pauses of the speech, as the editor's *Remove Silences* finds them: for pauses only, when there is no transcript — [Cleaning a recording](#cleaning-a-recording) cuts with words via `cut_words`. Words of an existing transcript are never cut: transcribe first to protect quiet words. `language`, as `transcribe` was called with, names the transcript whose words are protected |

### Export

| Tool | Notes |
|---|---|
| `export(timeline_id, path, range?, scale_percent?, audio?)` | Starts in the background and returns a `job_id`. Edits made afterwards do not affect it. One export at a time |
| `export_status(job_id)` | `running`, `done`, `failed` or `cancelled`, with frames written of the total, overall `fps` and the `stage_fps` of decode, compose and encode (each stage's own speed, without waiting on the others) |
| `cancel_export(job_id)` | |

### Editor window only

Without `--attach` these return an error asking to attach to the window.

| Tool | Notes |
|---|---|
| `get_state` | The open timeline, the playhead and your selection, so you can tell the agent "cut *this*" |
| `screenshot_ui` | A PNG of the whole window |
| `set_active_timeline(timeline_id)` | Shows that timeline in the editor |

## Example: removing the pauses from a recording

What an agent does to cut the pauses from `talk.mp4`:

1. `import_media({"paths": ["/home/me/talk.mp4"]})` returns the media id.
2. `create_timeline({"name": "Talk", "from_media": "<media id>"})`, then
   `insert_clip({"timeline_id": "<id>", "media_id": "<media id>", "at": 0})`.
3. `find_silences({"timeline_id": "<id>"})` analyzes the clips of the first
   audio track with media (or `track`, or `clip_ids`) by voice activity
   detection, as the editor's *Remove Silences* dialog does: background
   noise and breaths are not speech, as they would be to a loudness
   threshold. It returns the timeline ranges to cut and the `revision`:

   ```json
   { "ranges": [[0, 24], [74, 104], [137, 168]], "total_frames": 85,
     "params": { "threshold": 0.5, "min_silence_secs": 0.3, "head_secs": 0.1, "tail_secs": 0.1 },
     "applied": false, "revision": "…", … }
   ```

   Unset parameters take the dialog's defaults, echoed in `params`.
   `threshold` is the speech probability (0-1) above which speech starts:
   keep the default, as lowering it keeps breaths as speech. Pauses shorter
   than `min_silence_secs` are kept; `head_secs` and `tail_secs` of each
   pause stay next to the speech, so words are not clipped. A range counts
   only where every analyzed clip is without speech.
4. Either call it again with `"apply": true` and `"if_revision"`, which
   removes every range in one undo step rippling every unlocked track, or
   pass the ranges it keeps to `delete_ranges` with `"ripple": true`.
5. `render_frame` around the cuts confirms the result. `undo` restores
   everything if it went wrong.
6. `export({"timeline_id": "<id>", "path": "/home/me/talk_cut.mp4"})`, then
   `export_status` until the state is `done`.

The analysis decodes each media stream whole, once: it is kept until
Venturi quits and shared with the editor, so a second call, or one after
the user opened the dialog on the same media, answers at once. If the
timeline changes while it runs, the call is refused: call it again.

Removing the pauses of a recording without a transcript is
`find_silences`'s job; one with a transcript is cleaned with `cut_words`
([Cleaning a recording](#cleaning-a-recording)). `get_audio_levels` is for
other loudness questions: with a threshold of your own on loudness it
returns RMS per frame, and you can cut what you choose with `delete_ranges`,
with `media_id` if the frames are of the media.

## Cleaning a recording

To clean a recording (pauses, retakes, false starts):

1. `transcribe` the timeline (`detail` `phrases`, the default) and read every
   phrase. The text has no punctuation and a phrase ends at a pause or a cut,
   not at a sentence end: one sentence often spans several phrases.
2. List what goes, each with its reason. The goal is a recording that sounds
   said well in one take: every idea heard once, no abandoned attempt left.
   - **False starts**: words said, broken off and said AGAIN right after, with
     the same words or nearly ("let's open the let's open the file", "this
     command is this command lets us", "then then we go"): drop the broken
     attempt, keep the restart. Also a false start: a few words broken off,
     often on a cut-off or mangled word, and the sentence resumed with OTHER
     words in their place ("we save it in the fol in a separate directory":
     drop "in the fol"); the test is that the sentence reads whole without
     the broken piece and the piece completes nothing. Otherwise it is a
     false start only when the repetition follows: a sentence said in pieces,
     with pauses between them and nothing repeated or replaced, stays whole
     (`cut_words` shortens its pauses).
   - **Restatements**: the same idea said two or more times in a row, even in
     other words: keep ONE, the most complete and fluent (not necessarily the
     last), and drop the others whole, never halfway. A sentence begun again
     from its opening words right after it ended ("and a counter that is now
     at eight and a counter that goes up at every change") is a second take
     of that sentence even when both are complete: keep the more complete
     one.
   - **Repeated takes**: a block of sentences said again from the start: keep
     the best version whole, drop the others whole.
   - **Fillers and asides**: "uh", "um", "okay", "so" where the sentence does
     not need them, and remarks the speaker makes to themselves, not to the
     audience.
   - **`[?]`**: speech the engine could not transcribe, almost always a
     stumble or a broken word, and the viewer hears it as one: drop it,
     wherever it stands. Keep one only in the middle of a sentence that does
     not read whole without it: a real word may hide there.

   Do not drop:
   - a sentence that adds information, even when it resembles an earlier one
     (unless it is a second take, see above).
   - a piece that completes or continues the previous phrase, even after a
     long pause ("we install it with the" then "package manager of course" is
     one sentence).
   - the word linking two kept sentences ("and", "so", "but").
   - the short word right before a restart that stays ("is", "the", "a"): a
     range starts at the first word of the attempt, not at the word before it.

   Then read the transcript once more looking ONLY for false starts and
   restatements (close repetitions, even of one to three words) and add the
   missed ones. On a timeline `transcribe` also lists `repeats`,
   `[earlier, later, text]` with the `[s, e]` of each occurrence: words heard
   twice close together. Each is a candidate false start or second take to
   check (usually the EARLIER occurrence goes, with the broken words around
   it), not an order to cut: some repetitions are wanted. For each doubtful
   spot `transcribe` its range with `detail` `words` to get the exact words
   to drop.
3. One `cut_words` with all of them in `remove` (the `[s, e]` of the phrases
   or words as `transcribe` returned them) and their `revision` as
   `if_revision` (every read the ranges come from must have returned that
   same `revision`; if one differs the timeline changed in between: read
   again): it drops them and shortens the pauses between the kept words in
   the same undo step — pauses measured on the audio, every cut
   edge in quiet audio near the boundary, never inside the core of a kept word
   (its outer 0.1 s, the transcript's timing tolerance, and any silence at its
   ends may be cut). No `delete_ranges`, no `find_silences` after it. Ranges
   covering every item are refused: removing everything is `delete_ranges`'s
   job. Items listed in the result's `not_removed` stayed in the timeline
   (usually a word whose transcript bounds overlap a kept word with no audible
   gap between them): do not report them as removed; keep them, or take the
   overlap with `delete_ranges` at the price of the kept word's edge.
4. `transcribe` again and read it as a viewer would hear it: every sentence
   reaches its end, no repetition and no false start is left, no word is cut
   off or left alone. `cut_words`' result already lists the `repeats` left.
   Fix what remains with one more `cut_words` (or `undo`).

The same recipe is in the server instructions sent to every client, and in
the `clean_recording` [prompt](#prompts), which puts it in the user turn:
small models follow it better there.

## Prompts

Besides tools, the server offers MCP prompts: ready-made user messages a
client inserts into the conversation, usually shown as a slash command.

| Prompt | Arguments | Message |
|---|---|---|
| `clean_recording` | `timeline?`: id or name; without it, the active timeline, or the only one | Clean the recording: the [recipe above](#cleaning-a-recording), ending with a short summary of what was removed and why |

## Transcribing

`transcribe` gives the words spoken, so an agent can cut by words: repeated
takes, false starts, a script. It reads either an audio track of a timeline
(`timeline_id`, `track` default the first with media on it), in timeline
frames, or one audio stream of a media (`media_id`, `stream`), in media
frames:

```json
{"timeline_id":"1","track":"A1","revision":"b2cfb38c00e815ab","language":"it",
 "fps":{"num":60,"den":1,"value":60.0},"start":0,"end":19259,"fields":["s","e","text"],
 "phrases":[[8,82,"ciò che sto per mostrarvi è"],[98,344,"abbastanza cripi ma usato nel modo giusto"], ...]}
```

Each item is a tuple whose slots `fields` names. `s` is the first frame,
`e` the frame after the last. `detail` picks what comes back:

| `detail` | Items |
|---|---|
| `phrases` (default) | `[s, e, text]`: the words between two silences of at least `pause` frames (default half a second) or, on a timeline, two clips |
| `words` | `[s, e, w]`, one per word |
| `full` | `[s, e, w, c]`, `c` the confidence in percent: low on mumbled or cut-off words |

The text has no punctuation and no sentence capitals: a phrase ends at a
pause or a cut, never at a sentence end.

`[?]` marks speech the engine did not transcribe, often a mumble or a false
start: listen to nothing, just treat it as a fragment to cut, unless the
sentence around it does not read whole without it.

On a timeline the result also has `repeats`, tuples named by
`repeat_fields`: `[earlier, later, text]`, `earlier` and `later` the `[s, e]`
of two occurrences of the same words heard close together, `text` the
words. Case and punctuation are ignored and `[?]` never matches. A single
word counts only back to back within 2 s ("then then"), two words within
3 s, three or more within 10 s ("let's open the let's open the file", "and
a counter that is at eight and a counter that goes up"); each later
occurrence is listed once, with its longest earlier match. They are
candidates for a false start or a second take, not orders: some
repetitions are wanted. `[]` when there are none.

Phrases are the cheap way to read a whole timeline: repeated takes usually
sit in phrases of their own, and the gap between two phrases is a gap
between two words, so a cut can go there. A timeline already edited has
few pauses left, so its phrases also end at every cut. For a cut inside a
phrase, ask `words` for that phrase's range only, kept inside the
`start`/`end` asked before: the transcript is cached, so it answers at
once. A word belongs to the range its middle falls in, so a phrase can
stick out of that range, and asking a media for the part outside
transcribes it.

On a timeline, drop those items with `cut_words` and the `revision` the
transcript came with as `if_revision`: it cuts them and shortens the pauses
left in one undo step ([Cleaning a recording](#cleaning-a-recording)); use
`delete_ranges` for cuts that are not transcript items. Pass the same
`language` `transcribe` was called with: transcripts are cached per
language, and `cut_words` reads the cache `transcribe` wrote. Put all the
ranges of one read in one call: they are taken where they were when read,
while a ripple cut moves everything after it, so a second call would land in
the wrong place. Transcribe again after cutting: it answers at once.

`language` is the ISO 639-1 code of the language spoken: `en`, `es`, `fr`,
`de`, `it`, `pt`, `nl`, `pl`, `ru`, `hu` or `el`. Without it, the default
picked in Venturi's settings (Transcript), or the only language installed.
A language not installed yet is downloaded first.

Which engine transcribes is the Engine setting (Transcript), or the
`VV_TRANSCRIBE_ENGINE` environment variable (`ctc` or `parakeet`): the
per-language models described below, or Parakeet, one multilingual model
that runs on the GPU and falls back to the CPU. Parakeet detects the
language itself, so `language` is ignored and the response's `language` is
then `null`; it keeps false starts and repeated takes. Its punctuation is
a guess at every pause, so `transcribe` leaves it out, with the capital it
puts after a guessed sentence end. Word times are accurate to about 20 ms with the per-language
models. Parakeet's own times are when its decoder wrote a word, up to half
a second off its sound: with a language model installed, the default one
places Parakeet's words on the audio. Audio in another
language keeps Parakeet's times.

- **Verbatim, with times to about 20 ms.** The per-language models are CTC
  ones, one per language (for Italian
  [wav2vec2-large-xlsr-53-italian](https://huggingface.co/jonatasgrosman/wav2vec2-large-xlsr-53-italian)):
  they write what they hear, frame by frame, without rewriting it into
  fluent text. False starts, repeated takes and cut-off words (`l'alt`,
  `interval`) stay. Hesitations (eh, ehm) come out as `e`/`ee`, usually
  long and with low confidence. Spelling is phonetic and words are
  sometimes glued or split; foreign and technical words come out garbled
  (`tamnail`). Each model knows one language: speech in another comes out
  as phonetic nonsense.
- **Cut between words.** A word's `e` tends to fall early (the model marks a
  character where it is clearest), so put each cut edge in the gap between
  two words, e.g. its middle, not on a word's frames.
- **Only what the timeline uses.** A timeline transcribes just the media
  its clips play. On a media, pass the clips' `source_in`/`source_out` as
  `start`/`end` rather than the whole file. Edges are heard with a second of
  margin, so words there come out whole.
- **It is cached.** Per media file (by content), stream and language — with
  Parakeet, the one its words are placed with — in
  `$XDG_CACHE_HOME/venturi/transcripts`, shared with the editor's
  Transcript panel: what the panel shows answers at once. Asking again for a range already
  transcribed answers at once, and a range overlapping one transcribed only
  transcribes the rest. Editing the timeline transcribes nothing new: its
  words are placed again from the same cache.
- **Cost.** Each model is downloaded once from Hugging Face, into
  `$XDG_CACHE_HOME/venturi/models` (1.2 GB for each language's). The
  models run on the GPU or the CPU, as the settings say (Transcript), or
  the `VV_TRANSCRIBE_DEVICE` environment variable (`gpu` or `cpu`). On the
  CPU a per-language model runs at about 5× real time on a desktop
  machine, also to place Parakeet's words; on the GPU, many times faster.
  When the video memory cannot hold both, Parakeet and the per-language
  model take turns; with too little for one, it runs on the CPU. Loading
  the models takes a few seconds; they stay loaded a minute after the
  last transcription, or for good if the settings say so.
- **It reports its progress.** To a client that asks for it (a
  `progressToken`), about once a second while it works: the seconds of audio
  done of the total, and the stage (downloading or loading the model,
  transcribing, analyzing the speech). The last one covers the whole files
  and follows the transcription, so a call goes on a little after every word
  is there. It is about a hundred times faster, and the total counts it so.
  `find_silences` and `cut_words` report their speech analysis too.
- **Cut with media frames.** On a media transcript, `delete_ranges` with
  `media_id` takes those frames as they are and finds the material on the
  timeline, even after earlier cuts.

For readable text, or a language with no model above, a Whisper container is in
`container/whisper/` (faster-whisper, word timestamps): its text reads
better, but it merges retakes into one fluent sentence and its word times
are off by a few tenths of a second.

## Screenshots of web pages

For cover images (a product's homepage over the talk), take the screenshot
with `ghcr.io/karakeep-app/karakeep-chrome`, a headless Chromium driven
over the DevTools protocol (CDP) on port 9222:

```sh
podman run -d --name vv-shot -p 127.0.0.1:9222:9222 ghcr.io/karakeep-app/karakeep-chrome:latest
node shot.mjs out/          # the script below, Node 22+ (built-in WebSocket)
podman rm -f vv-shot
```

- Its `headless-shell` ignores `--screenshot` on the command line: drive it
  through CDP. `docker.io/zenika/alpine-chrome --screenshot` renders some
  sites without their CSS and hangs on others.
- The `webSocketDebuggerUrl` it returns names the container's address:
  replace the host with `127.0.0.1:9222`.
- Settings that give a clean frame: viewport 1920×1080 at scale factor 1
  (`Emulation.setDeviceMetricsOverride`), wait for `Page.loadEventFired`
  plus about 4 s for animations, then click the cookie banner's refusing
  or accepting button and hide the scrollbars, wait 1.5 s and capture.

```js
import { writeFileSync } from "node:fs";
const sites = { netbird: "https://netbird.io" };
const sleep = ms => new Promise(r => setTimeout(r, ms));
for (const [name, url] of Object.entries(sites)) {
  const t = await (await fetch("http://127.0.0.1:9222/json/new?about:blank", { method: "PUT" })).json();
  const ws = new WebSocket(t.webSocketDebuggerUrl.replace(/ws:\/\/[^/]+/, "ws://127.0.0.1:9222"));
  await new Promise(r => (ws.onopen = r));
  let id = 0; const pending = new Map(); let loaded = false;
  ws.onmessage = m => { const d = JSON.parse(m.data);
    if (pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); }
    else if (d.method === "Page.loadEventFired") loaded = true; };
  const send = (method, params = {}) => new Promise(r => { pending.set(++id, r); ws.send(JSON.stringify({ id, method, params })); });
  await send("Page.enable");
  await send("Emulation.setDeviceMetricsOverride", { width: 1920, height: 1080, deviceScaleFactor: 1, mobile: false });
  await send("Page.navigate", { url });
  for (let i = 0; i < 150 && !loaded; i++) await sleep(100);
  await sleep(4000);
  await send("Runtime.evaluate", { expression: `(() => {
    const st = document.createElement('style');
    st.textContent = '::-webkit-scrollbar{display:none}html{scrollbar-width:none}';
    document.head.appendChild(st);
    const re = /^(reject all|required only cookies|accept( all)?( cookies)?|i agree|got it)$/i;
    for (const b of document.querySelectorAll('button, a[role=button]'))
      if (re.test(b.innerText.trim())) { b.click(); return; } })()` });
  await sleep(1500);
  const r = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(`${process.argv[2]}/${name}.png`, Buffer.from(r.result.data, "base64"));
  ws.close();
  await fetch(`http://127.0.0.1:9222/json/close/${t.id}`);
}
```

Look at every image before using it: a banner the regex misses stays in
the frame. Put the images on a video track above the talk with
`insert_clip`; an image media has its own fps (25), so `source_out` is in
those frames, not the timeline's.

## Limits

- `get_audio_levels` on a timeline decodes the whole audio files involved,
  so it is slow with long media. On a media it decodes only up to the end of
  the range, so measure the media when you can.
- Not available yet: keyframe editing, speed changes, transitions between
  two adjacent clips (only one edge against what is below), compound
  clips, pasting properties, OTIO export, playback control, a ripple
  (insert) mode for `insert_clip`.
