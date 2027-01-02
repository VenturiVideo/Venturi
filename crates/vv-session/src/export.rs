//! Export: walks the timeline and writes H.264+AAC with the same layers and
//! the same mix as the preview. Runs on a dedicated thread, on a
//! snapshot of the project.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex};

use vv_core::{Clip, ClipId, FrameIdx, Project, Timeline, TimelineId};

use vv_audio::mixer::{PROJECT_SAMPLE_RATE, timeline_frame_to_sample};

use crate::audio_render::{LevelCache, render_offline};

use crate::frame_provider::{
    FrameProvider, GpuCompounds, OwnedLayer, VideoFrame, media_source_frame, stack_layers,
    track_layers_at,
};
use vv_render::video_interop::FrameImporter;

pub(crate) const PROJECT_CHANNELS: u16 = 2;
const RENDER_AHEAD_FRAMES: usize = 8;
/// Mixed audio chunks (a few seconds each) ready ahead of the encoder.
const AUDIO_AHEAD_CHUNKS: usize = 2;
/// Encoded audio, in batches of a second, ready ahead of the muxer.
const AUDIO_AHEAD_BATCHES: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AspectMode {
    #[default]
    Fit,
    Fill,
    Stretch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportSettings {
    pub output_path: PathBuf,
    /// Percentage of the timeline resolution.
    pub scale_percent: u32,
    pub custom_size: Option<(u32, u32)>,
    pub aspect: AspectMode,
    pub video: vv_media::VideoSettings,
    /// `None` = export without audio.
    pub audio: Option<vv_media::AudioSettings>,
    /// GPU decoders to try, in order; empty decodes on the CPU.
    pub hw_decode: Vec<vv_media::HwDevice>,
    /// With a Vulkan decoder in `hw_decode`, compose on its device so its
    /// frames never go through system memory (#124). Falls back by itself
    /// where the device does not allow it.
    pub zero_copy: bool,
}

impl ExportSettings {
    pub const SCALE_CHOICES: [u32; 4] = [100, 75, 50, 25];
    pub const MIN_DIMENSION: u32 = 2;

    pub fn new(output_path: PathBuf) -> Self {
        Self {
            output_path,
            scale_percent: 100,
            custom_size: None,
            aspect: AspectMode::Fit,
            video: vv_media::VideoSettings::default(),
            audio: Some(vv_media::AudioSettings::default()),
            hw_decode: Vec::new(),
            zero_copy: true,
        }
    }

    /// Like `new`, but with the fastest encoders available on this
    /// machine (`VideoCodec::preferred`, FDK). `new` stays deterministic
    /// for the tests. Blocks on the encoders' checks, up to a second each
    /// the first time.
    pub fn preferred(output_path: PathBuf) -> Self {
        let mut settings = Self::with_preferred_audio(output_path);
        let available = vv_media::VideoCodec::preferred()
            .iter()
            .find(|codec| codec.is_available());
        if let Some(&codec) = available {
            settings.video = vv_media::VideoSettings::for_codec(codec);
        }
        settings
    }

    /// `preferred` but for the video encoder, left to x264.
    pub fn with_preferred_audio(output_path: PathBuf) -> Self {
        let mut settings = Self::new(output_path);
        if vv_media::AudioCodec::FdkAac.is_available()
            && let Some(audio) = &mut settings.audio
        {
            audio.codec = vv_media::AudioCodec::FdkAac;
        }
        settings
    }

    /// Reduced to even dimensions (required by the encoders' 4:2:0);
    /// at 100% it stays exactly the timeline's.
    pub fn output_size(&self, timeline_size: (u32, u32)) -> (u32, u32) {
        if let Some(size) = self.custom_size {
            return size;
        }
        if self.scale_percent >= 100 {
            return timeline_size;
        }
        let scale = |v: u32| ((v * self.scale_percent / 100) & !1).max(Self::MIN_DIMENSION);
        (scale(timeline_size.0), scale(timeline_size.1))
    }

    pub fn valid_output_size(&self, timeline_size: (u32, u32)) -> bool {
        let (width, height) = self.output_size(timeline_size);
        [width, height]
            .into_iter()
            .all(|value| value >= Self::MIN_DIMENSION && value % 2 == 0)
    }

    fn needs_timeline_texture(&self, timeline_size: (u32, u32)) -> bool {
        let (width, height) = self.output_size(timeline_size);
        self.custom_size.is_some()
            && u64::from(width) * u64::from(timeline_size.1)
                != u64::from(height) * u64::from(timeline_size.0)
    }

    fn valid_render_size(&self, timeline_size: (u32, u32), texture_limit: u32) -> bool {
        let fits = |(width, height)| width <= texture_limit && height <= texture_limit;
        self.valid_output_size(timeline_size)
            && fits(self.output_size(timeline_size))
            && (!self.needs_timeline_texture(timeline_size) || fits(timeline_size))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportError {
    TimelineNotFound,
    MediaNotFound,
    Cancelled,
    /// Decoding, composition or encoding failed.
    Failed(String),
}

impl ExportError {
    pub(crate) fn failed(e: impl std::fmt::Display) -> Self {
        Self::Failed(e.to_string())
    }
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TimelineNotFound => f.write_str("timeline not found"),
            Self::MediaNotFound => f.write_str("media not found"),
            Self::Cancelled => f.write_str("export cancelled"),
            Self::Failed(e) => f.write_str(e),
        }
    }
}

#[derive(Default)]
pub struct ExportProgress {
    pub current_frame: FrameIdx,
    pub total_frames: FrameIdx,
    pub done: bool,
    pub error: Option<ExportError>,
    /// Updated along with `current_frame`, not only at the end.
    pub elapsed: std::time::Duration,
    pub decode: StageStats,
    pub compose: StageStats,
    pub encode: StageStats,
    pub output_path: PathBuf,
    /// Decode paths used so far, `None` being the CPU. Still images are left
    /// out: decoded once, they say nothing about the speed.
    pub decoders: Vec<Option<vv_media::HwDevice>>,
    /// GPU adapter of the composition.
    pub compositor: Option<String>,
    pub encoder: Option<vv_media::VideoCodec>,
    /// Until the first frame is written.
    pub startup: Option<std::time::Duration>,
    /// After the last frame is written: encoder flush and audio tail.
    pub finalize: Option<std::time::Duration>,
}

impl ExportProgress {
    pub fn fps(&self) -> Option<f64> {
        rate(self.current_frame, self.elapsed)
    }

    /// Share of the elapsed time `stage` spent working; the rest it waited
    /// on the other stages.
    pub fn busy_share(&self, stage: &StageStats) -> Option<f64> {
        (!self.elapsed.is_zero())
            .then(|| (stage.busy.as_secs_f64() / self.elapsed.as_secs_f64()).min(1.0))
    }
}

/// Time a pipeline stage spent working, without the waits on the other
/// stages: its fps is how fast it would go alone, so the slowest one is the
/// bottleneck.
#[derive(Default, Clone, Copy)]
pub struct StageStats {
    pub frames: FrameIdx,
    pub busy: std::time::Duration,
    /// Of `busy`, moving frames between system and GPU memory: what
    /// zero-copy would save (issue #124).
    pub copy: std::time::Duration,
    /// The stage copies where it cannot be timed (inside NVENC or
    /// VideoToolbox): `copy_share` is `None`, not a misleading zero.
    pub copy_unmeasured: bool,
}

impl StageStats {
    pub fn fps(&self) -> Option<f64> {
        rate(self.frames, self.busy)
    }

    pub fn copy_share(&self) -> Option<f64> {
        (!self.busy.is_zero() && !self.copy_unmeasured)
            .then(|| (self.copy.as_secs_f64() / self.busy.as_secs_f64()).min(1.0))
    }

    fn add(&mut self, busy: std::time::Duration, copy: std::time::Duration) {
        self.frames += 1;
        self.busy += busy;
        self.copy += copy;
    }
}

fn rate(frames: FrameIdx, time: std::time::Duration) -> Option<f64> {
    (frames > 0 && !time.is_zero()).then(|| frames as f64 / time.as_secs_f64())
}

/// Decoder kept open for the active video clip, with a seek/reopen only
/// when the clip changes (not a new decoder for every output frame:
/// every seek is a flush to a keyframe, too slow to do on every frame).
struct ActiveClipDecoder {
    decoder: vv_media::Decoder,
    /// A conformed clip asks for the same source frame on consecutive
    /// timeline frames, and the decoder does not go back.
    last: Option<(FrameIdx, VideoFrame)>,
}

impl ActiveClipDecoder {
    /// With `importer`, Vulkan frames are copied on the GPU into its
    /// textures instead of downloaded.
    fn open_for(
        path: &Path,
        target_source_frame: FrameIdx,
        is_image: bool,
        hw: &[vv_media::HwDevice],
        importer: Option<&FrameImporter>,
    ) -> Result<Self, ExportError> {
        // `Decoder::open` on an image would hit EOF after the first frame.
        let mut decoder = if is_image {
            vv_media::Decoder::open_image(path)
        } else {
            vv_media::Decoder::open_with(path, hw, vv_media::HwPriority::Normal)
        }
        .map_err(ExportError::failed)?;
        decoder.set_keep_on_gpu(importer.is_some());
        let secs = target_source_frame as f64 / decoder.fps().as_f64().max(1e-9);
        let exclusion = importer.and_then(|i| i.decode_exclusion.as_deref());
        // Seeking decodes a frame.
        lock_exclusion(exclusion, || decoder.seek_to_time(secs)).map_err(ExportError::failed)?;
        let mut me = Self {
            decoder,
            last: None,
        };
        me.advance_to(target_source_frame, importer)?;
        Ok(me)
    }

    /// Decodes forward up to `target`; if already reached it returns the last
    /// frame again. `None` at the end of the stream.
    fn advance_to(
        &mut self,
        target: FrameIdx,
        importer: Option<&FrameImporter>,
    ) -> Result<Option<VideoFrame>, ExportError> {
        if let Some((idx, frame)) = &self.last
            && *idx >= target
        {
            return Ok(Some(frame.clone()));
        }
        loop {
            let exclusion = importer.and_then(|i| i.decode_exclusion.as_deref());
            let next = lock_exclusion(exclusion, || self.decoder.next_any_frame());
            match next.map_err(ExportError::failed)? {
                Some((idx, frame)) if idx >= target => {
                    let frame = match (frame, importer) {
                        (vv_media::DecodedFrame::Cpu(frame), _) => VideoFrame::Cpu(frame),
                        (vv_media::DecodedFrame::Gpu(frame), Some(importer)) => {
                            VideoFrame::Gpu(Arc::new(import(importer, &frame)?))
                        }
                        (vv_media::DecodedFrame::Gpu(_), None) => {
                            unreachable!("GPU frames only with an importer")
                        }
                    };
                    self.last = Some((idx, frame.clone()));
                    return Ok(Some(frame));
                }
                Some(_) => continue,
                None => return Ok(None),
            }
        }
    }
}

thread_local! {
    static EXCLUSION_WAIT: std::cell::Cell<std::time::Duration> = const {
        std::cell::Cell::new(std::time::Duration::ZERO)
    };
}

/// Runs `f` holding `exclusion` (`FrameImporter::decode_exclusion`), adding
/// the wait for it to this thread's `take_exclusion_wait`.
pub(crate) fn lock_exclusion<T>(exclusion: Option<&Mutex<()>>, f: impl FnOnce() -> T) -> T {
    let t = std::time::Instant::now();
    let _guard = exclusion.map(|l| l.lock().unwrap());
    EXCLUSION_WAIT.set(EXCLUSION_WAIT.get() + t.elapsed());
    f()
}

/// Time this thread waited in `lock_exclusion` since the last call: a wait
/// on another stage, not work.
fn take_exclusion_wait() -> std::time::Duration {
    EXCLUSION_WAIT.take()
}

fn import(
    importer: &FrameImporter,
    frame: &vv_media::HwFrame,
) -> Result<vv_render::GpuYuvFrame, ExportError> {
    let mut lock = frame
        .lock_vulkan()
        .ok_or_else(|| ExportError::failed("decoded frame is not a single Vulkan image"))?;
    let state = lock.state();
    let image = vv_render::video_interop::ExternalImage {
        image: state.image,
        layout: state.layout,
        set_access: state.set_access,
        queue_family: state.queue_family,
        semaphore: state.semaphore,
        semaphore_value: state.semaphore_value,
    };
    // SAFETY: an 8-bit NV12 image of the importer's device (the decoder was
    // opened on it), locked with its state; FFmpeg reuses it only after
    // the semaphore value the copy signals.
    Ok(unsafe {
        importer.import(
            image,
            frame.width,
            frame.height,
            frame.matrix,
            frame.full_range,
        )
    })
}

/// A wgpu device FFmpeg's Vulkan decoders share, with what imports their
/// frames and the decoder to open them with.
pub struct ZeroCopyDevice {
    pub instance: vv_render::wgpu::Instance,
    pub adapter: vv_render::wgpu::Adapter,
    pub device: vv_render::wgpu::Device,
    pub queue: vv_render::wgpu::Queue,
    pub importer: FrameImporter,
    /// `HwDevice::VulkanShared` on `device`.
    pub decoder: vv_media::HwDevice,
}

/// `None`, saying why on stderr, where the adapter has no Vulkan video decode.
pub fn open_zero_copy(adapter_name: Option<&str>) -> Option<ZeroCopyDevice> {
    let video = vv_render::video_interop::open(adapter_name)?;
    let importer = FrameImporter::new(&video);
    let vv_render::video_interop::VideoDevice {
        instance,
        adapter,
        device,
        queue,
        handles,
    } = video;
    let external = vv_media::ExternalVulkanDevice {
        get_instance_proc_addr: handles.get_instance_proc_addr,
        instance: handles.instance,
        physical_device: handles.physical_device,
        device: handles.device,
        instance_extensions: handles.instance_extensions,
        device_extensions: handles.device_extensions,
        features: handles.features.as_ptr(),
        graphics_family: handles.graphics_family,
        compute_family: handles.compute_family,
        decode_family: handles.decode_family,
        encode_family: handles.encode_family,
        decode_video_caps: handles.decode_video_caps,
        encode_video_caps: handles.encode_video_caps,
        lock_queue: {
            let locks = importer.queue_locks.clone();
            Box::new(move |family, index| locks.lock(family, index))
        },
        unlock_queue: {
            let locks = importer.queue_locks.clone();
            Box::new(move |family, index| locks.unlock(family, index))
        },
        // FFmpeg's context can outlive the compositor (`ExportProgress::decoders`).
        keepalive: Box::new((handles.features, device.clone(), queue.clone())),
    };
    // SAFETY: handles of `device`, which the keepalive holds until FFmpeg
    // frees its context; vv-render submits to its queue under the same lock
    // as FFmpeg.
    let decoder = match unsafe { vv_media::wrap_vulkan_device(external) } {
        Ok(decoder) => decoder,
        Err(e) => {
            eprintln!("zero-copy decode unavailable: {e}");
            return None;
        }
    };
    Some(ZeroCopyDevice {
        instance,
        adapter,
        device,
        queue,
        importer,
        decoder,
    })
}

/// The compositor on a device the Vulkan decoder of `hw` shares, and `hw`
/// with that decoder pointed at it. `None` to export as before.
fn zero_copy_setup(
    hw: &[vv_media::HwDevice],
    precision: vv_core::ProcessingPrecision,
) -> Option<(
    vv_render::Compositor,
    FrameImporter,
    Vec<vv_media::HwDevice>,
)> {
    // Another device's shared decoder would hand its images to this importer.
    let mut hw: Vec<_> = hw
        .iter()
        .filter(|d| !matches!(d, vv_media::HwDevice::VulkanShared(_)))
        .cloned()
        .collect();
    let position = hw
        .iter()
        .position(|d| matches!(d, vv_media::HwDevice::Vulkan(_)))?;
    let vv_media::HwDevice::Vulkan(adapter_name) = &hw[position] else {
        unreachable!()
    };
    let zero_copy = open_zero_copy(adapter_name.as_deref())?;
    let compositor = vv_render::Compositor::new(
        &zero_copy.adapter,
        Arc::new(zero_copy.device),
        Arc::new(zero_copy.queue),
        precision,
    );
    hw[position] = zero_copy.decoder;
    Some((compositor, zero_copy.importer, hw))
}

/// A frame of `importer`'s device scaled to `HwFrame::target` (see
/// `FrameImporter::import_now`): for decoders whose device others submit
/// to meanwhile.
pub fn import_now(
    importer: &FrameImporter,
    frame: &Arc<vv_media::HwFrame>,
) -> Result<vv_render::GpuYuvFrame, ExportError> {
    let mut lock = frame
        .lock_vulkan()
        .ok_or_else(|| ExportError::failed("decoded frame is not a single Vulkan image"))?;
    let state = lock.state();
    let image = vv_render::video_interop::ExternalImage {
        image: state.image,
        layout: state.layout,
        set_access: state.set_access,
        queue_family: state.queue_family,
        semaphore: state.semaphore,
        semaphore_value: state.semaphore_value,
    };
    // SAFETY: an 8-bit NV12 image of the importer's device, locked with its
    // state; the frame stays referenced until the copy is done.
    unsafe {
        importer.import_now(
            image,
            (frame.width, frame.height),
            frame.target,
            frame.matrix,
            frame.full_range,
            Box::new(frame.clone()),
        )
    }
    .map_err(|e| ExportError::failed(format!("zero-copy import: {e}")))
}

/// Decoders kept open from one frame to the next, reopened only when the
/// clip changes.
#[derive(Default)]
struct StreamingFrameProvider {
    /// One per clip: several tracks can be active on the same frame.
    /// Pruned by `sweep`.
    active: HashMap<ClipId, ActiveClipDecoder>,
    /// The clips asked for since the last `sweep`.
    touched: HashSet<ClipId>,
    hw: Vec<vv_media::HwDevice>,
    /// As `ExportProgress::decoders`.
    used: Vec<Option<vv_media::HwDevice>>,
    /// HW frames downloaded since the last `take_transfer_time`.
    transfer_time: std::time::Duration,
    importer: Option<FrameImporter>,
}

impl StreamingFrameProvider {
    /// Closes the decoders of the clips not asked for since the last call:
    /// whatever `track_layers_at` decoded, nested timelines and crossings
    /// included, stays open for the next frame.
    fn sweep(&mut self) {
        let touched = std::mem::take(&mut self.touched);
        self.active.retain(|id, _| touched.contains(id));
    }

    fn take_transfer_time(&mut self) -> std::time::Duration {
        std::mem::take(&mut self.transfer_time)
    }
}

impl FrameProvider for StreamingFrameProvider {
    fn frame_for(
        &mut self,
        project: &Project,
        clip: &Clip,
        timeline_frame: FrameIdx,
    ) -> Result<Option<Arc<vv_media::FrameYuv420>>, ExportError> {
        match self.video_frame_for(project, clip, timeline_frame)? {
            Some(VideoFrame::Cpu(frame)) => Ok(Some(frame)),
            Some(VideoFrame::Gpu(_)) => Err(ExportError::failed("frame left on the GPU")),
            None => Ok(None),
        }
    }

    fn video_frame_for(
        &mut self,
        project: &Project,
        clip: &Clip,
        timeline_frame: FrameIdx,
    ) -> Result<Option<VideoFrame>, ExportError> {
        self.touched.insert(clip.id);
        let Some((media_id, source_frame)) = media_source_frame(clip, timeline_frame) else {
            self.active.remove(&clip.id);
            return Ok(None);
        };
        let item = project
            .media_pool
            .get(media_id)
            .ok_or(ExportError::MediaNotFound)?;

        // A compound clip is not decoded: `GpuCompounds` composes it.
        // Getting here means it stopped at the nesting limit —
        // no layer for this clip, as for a missing media.
        if item.compound.is_some() {
            return Ok(None);
        }

        let path = item.path.clone();
        let is_image = item.meta.is_image();

        let transferred = self
            .active
            .get(&clip.id)
            .map_or(std::time::Duration::ZERO, |d| d.decoder.transfer_time());
        let decoder = match self.active.entry(clip.id) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => e.insert(ActiveClipDecoder::open_for(
                &path,
                source_frame,
                is_image,
                &self.hw,
                self.importer.as_ref(),
            )?),
        };
        let frame = decoder.advance_to(source_frame, self.importer.as_ref())?;
        self.transfer_time += decoder.decoder.transfer_time().saturating_sub(transferred);
        let device = decoder.decoder.hw_device();
        if !is_image && !self.used.iter().any(|used| used.as_ref() == device) {
            self.used.push(device.cloned());
        }
        Ok(frame)
    }
}

/// An export of `timeline` started during a first plugin scan would play
/// its enabled plugins as pass-through: the installed list is incomplete.
/// Video-only exports and timelines without plugins never wait.
pub fn scan_blocks_export(
    scanning: bool,
    project: &Project,
    timeline: TimelineId,
    audio: bool,
) -> bool {
    scanning
        && audio
        && project
            .timelines
            .get(timeline)
            .is_some_and(Timeline::has_audio_clips)
        && project.timeline_uses_enabled_plugins(timeline)
}

/// Exports the frames in `range` to `output_path`. Blocking.
pub fn export_timeline(
    project: &Project,
    timeline_id: TimelineId,
    settings: &ExportSettings,
    range: std::ops::Range<FrameIdx>,
    progress: &Mutex<ExportProgress>,
    cancel: &AtomicBool,
) -> Result<(), ExportError> {
    let started = std::time::Instant::now();
    let finish = || {
        let mut p = progress.lock().unwrap();
        let now = started.elapsed();
        if p.current_frame > 0 {
            p.finalize = Some(now.saturating_sub(p.elapsed));
        }
        p.elapsed = now;
        p.done = true;
    };
    let timeline = project
        .timelines
        .get(timeline_id)
        .ok_or(ExportError::TimelineNotFound)?;

    if !settings.valid_output_size(timeline.resolution) {
        return Err(ExportError::failed(format!(
            "output dimensions must be even and at least {} pixels",
            ExportSettings::MIN_DIMENSION,
        )));
    }

    let range = range.start.max(0)..range.end.min(timeline.total_frames());
    let total_frames = (range.end - range.start).max(0);
    progress.lock().unwrap().total_frames = total_frames;
    if total_frames <= 0 {
        finish();
        return Ok(());
    }

    let audio_settings = settings
        .audio
        .as_ref()
        .filter(|_| timeline.has_audio_clips());

    let (out_w, out_h) = settings.output_size(timeline.resolution);
    // Compound decode and composition must share the same GPU device. The
    // decoders, which may use the compositor's VkDevice (`hw`), end with
    // their thread, before it.
    let (compositor, importer, hw) = settings
        .zero_copy
        .then(|| zero_copy_setup(&settings.hw_decode, project.precision))
        .flatten()
        .map_or_else(
            || {
                let compositor =
                    vv_render::Compositor::new_headless_with_precision(project.precision);
                (compositor, None, settings.hw_decode.clone())
            },
            |(compositor, mut importer, hw)| {
                // NVENC (driver 580) corrupts composed frames like a Vulkan
                // encoder on its own device (#133), and has no device to
                // share: decode and composition take turns instead.
                if settings.video.codec == vv_media::VideoCodec::Nvenc {
                    importer.decode_exclusion = Some(Default::default());
                }
                (compositor, Some(importer), hw)
            },
        );
    let texture_limit = compositor.device().limits().max_texture_dimension_2d;
    if !settings.valid_render_size(timeline.resolution, texture_limit) {
        return Err(ExportError::failed(format!(
            "output or intermediate dimensions exceed the GPU's {texture_limit}-pixel texture limit"
        )));
    }
    // On NVIDIA (driver 580), a Vulkan encoder on a VkDevice of its own
    // sporadically corrupts the frames composed from zero-copy decodes
    // (#133): it shares the compositor's.
    let shared_vulkan = hw.iter().find_map(|d| match d {
        vv_media::HwDevice::VulkanShared(shared) => Some(shared),
        _ => None,
    });
    let mut encoder = vv_media::Encoder::new_on(
        &settings.output_path,
        out_w,
        out_h,
        timeline.fps,
        &settings.video,
        audio_settings.map(|a| (PROJECT_SAMPLE_RATE, PROJECT_CHANNELS, a)),
        shared_vulkan,
    )
    .map_err(ExportError::failed)?;

    // Decode, GPU composition and encode on three threads: in series each one
    // waited for the others and none saturated the machine.
    let (decoded_tx, decoded_rx) =
        std::sync::mpsc::sync_channel::<Result<Vec<OwnedLayer>, ExportError>>(RENDER_AHEAD_FRAMES);
    let (composed_tx, composed_rx) =
        std::sync::mpsc::sync_channel::<Result<Composed, ExportError>>(RENDER_AHEAD_FRAMES);
    let gpu_target = importer.as_ref().and_then(|importer| {
        Some(GpuTarget {
            frames: encoder.shared_frames()?,
            writer: importer.nv12_writer(),
        })
    });
    let gpu_target = gpu_target.as_ref();
    let resolution = timeline.resolution;
    let output = vv_render::OutputFrame::scaled(out_w, out_h, resolution);
    {
        let mut p = progress.lock().unwrap();
        p.output_path = settings.output_path.clone();
        p.compositor = Some(compositor.adapter_name().to_owned());
        p.encoder = Some(settings.video.codec);
        p.encode.copy_unmeasured = matches!(
            settings.video.codec,
            vv_media::VideoCodec::Nvenc | vv_media::VideoCodec::VideoToolbox
        );
    }
    let compositor = &compositor;
    std::thread::scope(|scope| {
        // The AAC encoder has a thread of its own: on the video encoder's, a
        // slow one (FFmpeg 9.1's `twoloop`) held the whole export back.
        let audio_packets = encoder.take_audio().map(|audio_encoder| {
            let (mix_tx, mix_rx) = std::sync::mpsc::sync_channel::<Vec<f32>>(AUDIO_AHEAD_CHUNKS);
            let samples = audio_samples(timeline, range.clone());
            // Stops once the AAC thread is gone.
            let mix = scope.spawn(move || {
                let levels = &mut LevelCache::on_disk();
                render_offline(project, timeline, samples, levels, |chunk| {
                    match mix_tx.send(chunk.to_vec()) {
                        Ok(()) => ControlFlow::Continue(()),
                        Err(_) => ControlFlow::Break(()),
                    }
                })
            });
            let (packets_tx, packets_rx) = std::sync::mpsc::sync_channel(AUDIO_AHEAD_BATCHES);
            // Stops once the muxer side is gone.
            scope.spawn(move || {
                encode_audio(audio_encoder, mix_rx, || join_mix(mix), &packets_tx);
            });
            packets_rx
        });

        let decode_exclusion = importer.as_ref().and_then(|i| i.decode_exclusion.clone());
        let decode_range = range.clone();
        scope.spawn(move || {
            let mut provider = StreamingFrameProvider {
                hw,
                importer,
                ..Default::default()
            };
            for frame in decode_range {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let t = std::time::Instant::now();
                let decoded = decode_video_frame(
                    project,
                    timeline,
                    &mut provider,
                    compositor,
                    frame,
                    resolution,
                );
                let busy = t.elapsed().saturating_sub(take_exclusion_wait());
                // Compound clips compose on this thread: their uploads count here.
                let copy = provider.take_transfer_time() + vv_render::take_copy_time();
                let mut p = progress.lock().unwrap();
                p.decode.add(busy, copy);
                if p.decoders != provider.used {
                    p.decoders.clone_from(&provider.used);
                }
                drop(p);
                let failed = decoded.is_err();
                // `send` fails only if the next stage has already stopped.
                if decoded_tx.send(decoded).is_err() || failed {
                    return;
                }
            }
        });

        scope.spawn(move || {
            for decoded in decoded_rx {
                let t = std::time::Instant::now();
                let composed = lock_exclusion(decode_exclusion.as_deref(), || {
                    decoded.and_then(|layers| {
                        compose_for_encoder(compositor, &layers, output, settings, gpu_target)
                    })
                });
                let busy = t.elapsed().saturating_sub(take_exclusion_wait());
                let copy = vv_render::take_copy_time();
                progress.lock().unwrap().compose.add(busy, copy);
                let failed = composed.is_err();
                if composed_tx.send(composed).is_err() || failed {
                    return;
                }
            }
        });

        // Inside the closure: if the encoder exits with an error `composed_rx` must
        // be closed before the join, or the upstream stages stay on `send`.
        let composed_rx = composed_rx;
        // The audio must be written along with the video: all of it after the video and
        // the muxer keeps the whole video in RAM and the interleaving becomes
        // quadratic (minutes on a timeline of a few minutes).
        let mut audio = audio_packets.map(|batches| AudioInterleaver::new(batches, cancel));
        let fps = timeline.fps.as_f64();
        range.clone().try_for_each(|frame| {
            if cancel.load(Ordering::Relaxed) {
                return Err(ExportError::Cancelled);
            }
            let composed = match composed_rx.recv() {
                Ok(composed) => composed?,
                Err(_) => return Err(ExportError::Cancelled),
            };
            let t = std::time::Instant::now();
            let uploaded = encoder.upload_time();
            match &composed {
                Composed::I420(frame) => encoder.write_video_frame(frame),
                Composed::Gpu(frame) => encoder.write_gpu_frame(frame),
            }
            .map_err(ExportError::failed)?;
            drop(composed);
            if let Some(audio) = &mut audio {
                audio.write_until(&mut encoder, (frame - range.start + 1) as f64 / fps)?;
            }

            let copy = encoder.upload_time() - uploaded;
            let mut p = progress.lock().unwrap();
            p.encode.add(t.elapsed(), copy);
            p.current_frame = frame - range.start + 1;
            p.elapsed = started.elapsed();
            if p.startup.is_none() {
                p.startup = Some(p.elapsed);
            }
            Ok(())
        })?;
        match &mut audio {
            Some(audio) => audio.write_until(&mut encoder, f64::INFINITY),
            None => Ok(()),
        }
    })?;

    encoder.finish().map_err(ExportError::failed)?;
    finish();
    Ok(())
}

#[cfg(test)]
fn render_video_frame(
    project: &Project,
    timeline: &Timeline,
    compositor: &vv_render::Compositor,
    provider: &mut StreamingFrameProvider,
    frame: FrameIdx,
    resolution: (u32, u32),
) -> Result<Vec<u8>, ExportError> {
    let layers = decode_video_frame(project, timeline, provider, compositor, frame, resolution)?;
    let output = vv_render::OutputFrame::exact(resolution.0, resolution.1);
    Ok(compose_video_frame(compositor, &layers, output))
}

/// One timeline frame, decoded and composed as the export does it, in RGBA8
/// at `size` (the timeline's aspect ratio). Frame-accurate: it decodes the
/// frame itself, nothing comes from a cache.
pub fn render_frame_rgba(
    project: &Project,
    timeline_id: TimelineId,
    frame: FrameIdx,
    size: (u32, u32),
    compositor: &vv_render::Compositor,
) -> Result<Vec<u8>, ExportError> {
    let timeline = project
        .timelines
        .get(timeline_id)
        .ok_or(ExportError::TimelineNotFound)?;
    let mut provider = StreamingFrameProvider::default();
    let layers = decode_video_frame(
        project,
        timeline,
        &mut provider,
        compositor,
        frame,
        timeline.resolution,
    )?;
    let layers: Vec<vv_render::Layer> = layers.iter().map(OwnedLayer::as_render).collect();
    let output = vv_render::OutputFrame::scaled(size.0, size.1, timeline.resolution);
    Ok(compositor.render_layers(&layers, output))
}

/// The layers of the frame, from bottom to top. A missing media frame
/// (past the real end of the file) leaves out only that layer.
fn decode_video_frame(
    project: &Project,
    timeline: &Timeline,
    provider: &mut StreamingFrameProvider,
    compositor: &vv_render::Compositor,
    frame: FrameIdx,
    resolution: (u32, u32),
) -> Result<Vec<OwnedLayer>, ExportError> {
    let clips = timeline.active_video_clips_at(frame);
    let exclusion = provider
        .importer
        .as_ref()
        .and_then(|i| i.decode_exclusion.clone());
    let mut gpu = GpuCompounds::new(provider, compositor).with_exclusion(exclusion);
    let mut groups = Vec::with_capacity(clips.len());
    for (track_index, clip) in clips {
        let layers = track_layers_at(
            project,
            timeline,
            track_index,
            clip,
            frame,
            resolution,
            &mut gpu,
        )?;
        groups.push((clip.effects.matte, layers));
    }
    let layers = stack_layers(groups, &mut gpu, resolution);
    provider.sweep();
    Ok(layers)
}

#[cfg(test)]
fn compose_video_frame(
    compositor: &vv_render::Compositor,
    layers: &[OwnedLayer],
    output: vv_render::OutputFrame,
) -> Vec<u8> {
    let layers: Vec<vv_render::Layer> = layers.iter().map(OwnedLayer::as_render).collect();
    compositor.render_layers_i420(&layers, output)
}

/// A composed frame on its way to the encoder.
enum Composed {
    I420(Vec<u8>),
    /// A frame of the encoder's own pool, written on the GPU.
    Gpu(vv_media::HwFrame),
}

/// Where the compose stage leaves frames for a Vulkan encoder on its
/// device, so they never go through system memory (#124).
struct GpuTarget {
    frames: vv_media::EncoderFrames,
    writer: vv_render::video_interop::Nv12Writer,
}

impl GpuTarget {
    fn compose(
        &self,
        compositor: &vv_render::Compositor,
        layers: &[vv_render::Layer],
        output: vv_render::OutputFrame,
    ) -> Result<Composed, ExportError> {
        let frame = self.frames.take().map_err(ExportError::failed)?;
        {
            let mut lock = frame
                .lock_vulkan()
                .ok_or_else(|| ExportError::failed("encoder frame is not a single Vulkan image"))?;
            let state = lock.state();
            let image = vv_render::video_interop::ExternalImage {
                image: state.image,
                layout: state.layout,
                set_access: state.set_access,
                queue_family: state.queue_family,
                semaphore: state.semaphore,
                semaphore_value: state.semaphore_value,
            };
            compositor.render_layers_nv12_with(layers, output, |nv12| {
                // SAFETY: an NV12 image of the writer's device (the encoder
                // was opened on it) of the output's even size, locked with
                // its state; the encoder waits for the semaphore value the
                // copy signals.
                unsafe { self.writer.write(nv12, image, output.width, output.height) }
            });
        }
        Ok(Composed::Gpu(frame))
    }
}

#[cfg(test)]
fn compose_export_frame(
    compositor: &vv_render::Compositor,
    layers: &[OwnedLayer],
    output: vv_render::OutputFrame,
    settings: &ExportSettings,
) -> Vec<u8> {
    match compose_for_encoder(compositor, layers, output, settings, None) {
        Ok(Composed::I420(frame)) => frame,
        _ => unreachable!("without a GPU target the frame is read back"),
    }
}

/// With `gpu`, the frame is written into one of the encoder's.
fn compose_for_encoder(
    compositor: &vv_render::Compositor,
    layers: &[OwnedLayer],
    output: vv_render::OutputFrame,
    settings: &ExportSettings,
    gpu: Option<&GpuTarget>,
) -> Result<Composed, ExportError> {
    let finish = |layers: &[vv_render::Layer]| match gpu {
        Some(gpu) => gpu.compose(compositor, layers, output),
        None => Ok(Composed::I420(
            compositor.render_layers_i420(layers, output),
        )),
    };
    let (width, height) = output.timeline_size;
    if !settings.needs_timeline_texture(output.timeline_size) {
        let layers: Vec<vv_render::Layer> = layers.iter().map(OwnedLayer::as_render).collect();
        return finish(&layers);
    }
    // Resize the completed timeline so clip positions, masks and effects keep their geometry.
    let layers: Vec<_> = layers.iter().map(OwnedLayer::as_render).collect();
    let texture = compositor.render_layers_to_owned_texture_transparent(
        &layers,
        vv_render::OutputFrame::exact(width, height),
    );
    let sx = output.width as f32 / width.max(1) as f32;
    let sy = output.height as f32 / height.max(1) as f32;
    let scale = sx.min(sy);
    let zoom = match settings.aspect {
        AspectMode::Fit => [1.0; 2],
        AspectMode::Fill => [sx.max(sy) / scale; 2],
        AspectMode::Stretch => [sx / scale, sy / scale],
    };
    let layer = vv_render::Layer::new(
        vv_render::LayerContent::Texture {
            texture: &texture,
            source_size: (width, height),
        },
        vv_core::Transform {
            zoom,
            ..Default::default()
        },
    );
    finish(&[layer])
}

/// How often a wait for the audio encoder checks for a cancelled export.
const CANCEL_POLL: std::time::Duration = std::time::Duration::from_millis(50);

struct AudioBatch {
    packets: Vec<vv_media::AudioPacket>,
    /// Tells the end of the audio from a thread that died.
    last: bool,
}

/// A panic of the mix becomes an error: passed on, it would unwind the whole
/// export.
fn join_mix(
    mix: std::thread::ScopedJoinHandle<'_, Result<(), ExportError>>,
) -> Result<(), ExportError> {
    mix.join()
        .unwrap_or_else(|_| Err(ExportError::failed("the audio mix thread panicked")))
}

/// Encodes the `mix` chunks into `batches` until they end or one fails, then
/// closes `mix` and calls `mixed`, which says whether the mix is complete. An
/// error is the last thing sent.
fn encode_audio(
    mut encoder: vv_media::AudioEncoder,
    mix: std::sync::mpsc::Receiver<Vec<f32>>,
    mixed: impl FnOnce() -> Result<(), ExportError>,
    batches: &std::sync::mpsc::SyncSender<Result<AudioBatch, ExportError>>,
) {
    let second = PROJECT_SAMPLE_RATE as usize * PROJECT_CHANNELS as usize;
    let all_sent = mix.into_iter().all(|chunk| {
        chunk.chunks(second).all(|samples| {
            let batch = encoder
                .encode(samples)
                .map(|packets| AudioBatch {
                    packets,
                    last: false,
                })
                .map_err(ExportError::failed);
            let failed = batch.is_err();
            batches.send(batch).is_ok() && !failed
        })
    });
    // Even after a failure: a panic of an unjoined mix would unwind the export.
    let mixed = mixed();
    if !all_sent {
        return;
    }
    let last = mixed
        .and_then(|()| encoder.finish().map_err(ExportError::failed))
        .map(|packets| AudioBatch {
            packets,
            last: true,
        });
    // Fails only if the muxer side has already stopped.
    let _ = batches.send(last);
}

/// Writes the audio packets to the muxer as they arrive, aligned to the video
/// frames: all of them after the video and the muxer would keep the whole
/// video in RAM.
struct AudioInterleaver<'a> {
    batches: std::sync::mpsc::Receiver<Result<AudioBatch, ExportError>>,
    packets: std::iter::Peekable<std::vec::IntoIter<vv_media::AudioPacket>>,
    /// `packets` are the last ones.
    ended: bool,
    cancel: &'a AtomicBool,
}

impl<'a> AudioInterleaver<'a> {
    fn new(
        batches: std::sync::mpsc::Receiver<Result<AudioBatch, ExportError>>,
        cancel: &'a AtomicBool,
    ) -> Self {
        Self {
            batches,
            packets: Vec::new().into_iter().peekable(),
            ended: false,
            cancel,
        }
    }

    /// Writes the packets that start before `end_secs` of the output, waiting
    /// for the audio encoder to get there.
    fn write_until(
        &mut self,
        encoder: &mut vv_media::Encoder,
        end_secs: f64,
    ) -> Result<(), ExportError> {
        loop {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(ExportError::Cancelled);
            }
            while let Some(packet) = self.packets.next_if(|p| p.start_secs() < end_secs) {
                encoder
                    .write_audio_packet(packet)
                    .map_err(ExportError::failed)?;
            }
            if self.ended || self.packets.peek().is_some() {
                return Ok(());
            }
            match self.batches.recv_timeout(CANCEL_POLL) {
                Ok(batch) => {
                    let AudioBatch { packets, last } = batch?;
                    self.packets = packets.into_iter().peekable();
                    self.ended = last;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(ExportError::failed("the audio encoder stopped early"));
                }
            }
        }
    }
}

fn audio_samples(timeline: &Timeline, range: std::ops::Range<FrameIdx>) -> std::ops::Range<u64> {
    let fps = timeline.fps.as_f64();
    timeline_frame_to_sample(range.start, fps, PROJECT_SAMPLE_RATE)
        ..timeline_frame_to_sample(range.end, fps, PROJECT_SAMPLE_RATE)
}

/// Mix of all the audio tracks at `PROJECT_SAMPLE_RATE`/`PROJECT_CHANNELS`,
/// over the timeline frames in `range`: the same `mix_range` as the preview.
pub(crate) fn mix_audio_track(
    project: &Project,
    timeline: &Timeline,
    range: std::ops::Range<FrameIdx>,
) -> Result<Vec<f32>, ExportError> {
    let samples = audio_samples(timeline, range);
    let mut mixed =
        Vec::with_capacity((samples.end - samples.start) as usize * PROJECT_CHANNELS as usize);
    render_offline(
        project,
        timeline,
        samples,
        &mut LevelCache::on_disk(),
        |chunk| {
            mixed.extend_from_slice(chunk);
            ControlFlow::Continue(())
        },
    )?;
    Ok(mixed)
}

#[cfg(test)]
#[path = "tests/export.rs"]
mod tests;
