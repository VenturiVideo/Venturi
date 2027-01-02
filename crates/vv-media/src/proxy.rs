//! Low-resolution all-intra proxies, generated in the background. On
//! long-GOP sources a scrub has to decode from the previous keyframe on
//! every frame and cannot keep up; in the proxy every frame is a keyframe.
//! Preview only: the export always uses the originals.
//!
//! Global cache keyed by `content_hash`, not next to the project: it serves
//! every project using the same file, even before saving.

use crate::decode::{Chroma, ColorMatrix, Decoder, Transfer};
use ffmpeg::Dictionary;
use ffmpeg::codec::{self, encoder};
use ffmpeg::format::{self, Pixel};
use ffmpeg::software::scaling::{context::Context as Scaler, flag::Flags};
use ffmpeg::util::color;
use ffmpeg_next as ffmpeg;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

/// Files no longer used. A mark and not a deletion, which fails in a read-only
/// folder and, on Windows, on a file the preview has open.
static OUTDATED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

/// Trade-off between decoding speed and sharpness of the preview. Each
/// quality has its own file, so switching back does not regenerate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProxyQuality {
    Low,
    #[default]
    Medium,
    High,
}

impl ProxyQuality {
    pub const ALL: [ProxyQuality; 3] =
        [ProxyQuality::Low, ProxyQuality::Medium, ProxyQuality::High];

    /// Key in the settings file: must never be changed.
    pub fn id(self) -> &'static str {
        match self {
            ProxyQuality::Low => "low",
            ProxyQuality::Medium => "medium",
            ProxyQuality::High => "high",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|q| q.id() == id)
    }

    /// Height in proportion, even for 4:2:0. A narrower source is not
    /// enlarged.
    pub fn max_width(self) -> u32 {
        match self {
            ProxyQuality::Low => 640,
            ProxyQuality::Medium => 960,
            ProxyQuality::High => 1920,
        }
    }

    fn crf(self) -> &'static str {
        match self {
            ProxyQuality::Low => "30",
            ProxyQuality::Medium => "26",
            ProxyQuality::High => "21",
        }
    }

    /// Medium keeps the unsuffixed name of the proxies generated before
    /// qualities existed.
    fn file_suffix(self) -> &'static str {
        match self {
            ProxyQuality::Low => "-low",
            ProxyQuality::Medium => "",
            ProxyQuality::High => "-high",
        }
    }
}

pub fn proxies_dir() -> PathBuf {
    crate::cache_dir("proxies")
}

/// Path of the proxy file for this `content_hash`, whether the file exists
/// yet or not — see `proxy_exists`.
pub fn proxy_path_for(content_hash: u64, quality: ProxyQuality) -> PathBuf {
    let hdr = file_path(content_hash, quality, true);
    if hdr.is_file() {
        hdr
    } else {
        file_path(content_hash, quality, false)
    }
}

/// HDR proxies have their own name: one made before they were tagged can be
/// open in the preview, which goes to the new one because the path changes.
fn file_path(content_hash: u64, quality: ProxyQuality, hdr: bool) -> PathBuf {
    let hdr = if hdr { "-hdr" } else { "" };
    let suffix = quality.file_suffix();
    proxies_dir().join(format!("{content_hash:016x}{suffix}{hdr}.mp4"))
}

/// Whether there is a proxy to use: `check_proxy` rules out the outdated ones.
/// Asks the disk at every call: the file is written by another thread.
pub fn proxy_exists(content_hash: u64, quality: ProxyQuality) -> bool {
    let path = proxy_path_for(content_hash, quality);
    path.is_file() && !OUTDATED.lock().unwrap().contains(&path)
}

/// Generates the proxy and writes it atomically (temporary file + `rename`),
/// decoding on the first of `hw` that works.
/// `on_frame(frames_written)` may block (pause); `false` cancels without
/// leaving files on disk.
pub fn generate_proxy(
    source_path: &Path,
    content_hash: u64,
    quality: ProxyQuality,
    hw: &[crate::hw::HwDevice],
    mut on_frame: impl FnMut(u64) -> bool,
) -> Result<PathBuf, crate::MediaError> {
    crate::probe::ensure_init();

    // Low: runs alongside the playback, whose decoders come first.
    let mut decoder = Decoder::open_with(source_path, hw, crate::hw::HwPriority::Low)?;
    // Real dimensions and color metadata from the first decoded frame, as
    // in the preview path.
    let Some((_, first_frame)) = decoder.next_frame()? else {
        return Err(crate::MediaError::NoStream(format!(
            "no decodable frame in {}",
            source_path.display()
        )));
    };
    let (src_w, src_h) = (first_frame.width, first_frame.height);
    let (dst_w, dst_h) = scaled_dimensions(src_w, src_h, quality.max_width());

    let dir = proxies_dir();
    std::fs::create_dir_all(&dir)?;
    let hdr = first_frame.transfer != Transfer::Sdr;
    let final_path = file_path(content_hash, quality, hdr);
    let tmp_path = dir.join(format!(
        "{content_hash:016x}{}.tmp-{}.mp4",
        quality.file_suffix(),
        std::process::id()
    ));

    let written = (|| {
        let mut enc = ProxyEncoder::new(
            &tmp_path,
            dst_w,
            dst_h,
            quality,
            decoder.fps(),
            first_frame.matrix,
            first_frame.full_range,
            first_frame.transfer,
        )?;
        enc.write_frame(&first_frame)?;
        let mut frames = 1u64;
        if !on_frame(frames) {
            return Err(crate::MediaError::Cancelled);
        }
        while let Some((_, frame)) = decoder.next_frame()? {
            // The proxy stream carries a single tag.
            if frame.transfer != first_frame.transfer {
                return Err(crate::MediaError::NoStream(format!(
                    "the transfer function changes within {}",
                    source_path.display()
                )));
            }
            enc.write_frame(&frame)?;
            frames += 1;
            if !on_frame(frames) {
                return Err(crate::MediaError::Cancelled);
            }
        }
        enc.finish()?;
        std::fs::rename(&tmp_path, &final_path)?;
        Ok(())
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }

    OUTDATED.lock().unwrap().remove(&final_path);
    if hdr {
        // The one it replaces, if any: when it cannot go now, it is not used.
        let _ = std::fs::remove_file(file_path(content_hash, quality, false));
    }
    Ok(final_path)
}

/// Marks the proxy of an HDR source made before proxies carried the HDR tag:
/// the preview would show other colors than the export. `false` if the source
/// could not be read to tell. Opens the files: not for the UI thread.
pub fn check_proxy(source_path: &Path, content_hash: u64, quality: ProxyQuality) -> bool {
    let proxy_path = proxy_path_for(content_hash, quality);
    if !proxy_path.is_file() || first_transfer(&proxy_path) != Some(Transfer::Sdr) {
        return true;
    }
    let Some(source) = first_transfer(source_path) else {
        return false;
    };
    if source != Transfer::Sdr {
        OUTDATED.lock().unwrap().insert(proxy_path);
    }
    true
}

/// From the first frame, like the tag `generate_proxy` writes: a new proxy is
/// never outdated.
fn first_transfer(path: &Path) -> Option<Transfer> {
    let (_, frame) = Decoder::open(path).ok()?.next_frame().ok()??;
    Some(frame.transfer)
}

/// Dimensions scaled preserving the aspect ratio, width at most `max_w`,
/// both even (required by YUV420P). A source already narrower than `max_w`
/// stays at its native resolution.
fn scaled_dimensions(src_w: u32, src_h: u32, max_w: u32) -> (u32, u32) {
    if src_w <= max_w {
        return (even(src_w), even(src_h));
    }
    let ratio = max_w as f64 / src_w as f64;
    (even(max_w), even((src_h as f64 * ratio).round() as u32))
}

fn even(x: u32) -> u32 {
    let x = x.max(2);
    if x.is_multiple_of(2) { x } else { x + 1 }
}

fn to_ffmpeg_space(matrix: ColorMatrix) -> color::Space {
    match matrix {
        ColorMatrix::Bt601 => color::Space::SMPTE170M,
        ColorMatrix::Bt709 => color::Space::BT709,
        ColorMatrix::Bt2020 => color::Space::BT2020NCL,
    }
}

fn to_ffmpeg_range(full_range: bool) -> color::Range {
    if full_range {
        color::Range::JPEG
    } else {
        color::Range::MPEG
    }
}

fn hdr_characteristic(transfer: Transfer) -> Option<ffmpeg::ffi::AVColorTransferCharacteristic> {
    use ffmpeg::ffi::AVColorTransferCharacteristic::*;
    match transfer {
        Transfer::Sdr => None,
        Transfer::Hlg => Some(AVCOL_TRC_ARIB_STD_B67),
        Transfer::Pq => Some(AVCOL_TRC_SMPTE2084),
    }
}

/// Proxy encoder: video only (preview audio comes from the originals),
/// tuned for speed and not quality. Opposite goals to the export `Encoder`,
/// hence not shared.
struct ProxyEncoder {
    octx: format::context::Output,
    encoder: encoder::Video,
    /// Built for the format of the frames, which changes if the decoder
    /// falls back from HW (NV12) to software (planar).
    scaler: Option<Scaler>,
    dst_size: (u32, u32),
    stream_index: usize,
    time_base: ffmpeg::Rational,
    ost_time_base: ffmpeg::Rational,
    next_pts: i64,
}

impl ProxyEncoder {
    #[allow(clippy::too_many_arguments)]
    fn new(
        path: &Path,
        dst_w: u32,
        dst_h: u32,
        quality: ProxyQuality,
        fps: vv_core::Rational,
        matrix: ColorMatrix,
        full_range: bool,
        transfer: Transfer,
    ) -> Result<Self, crate::MediaError> {
        let mut octx = format::output(path)?;
        let global_header = octx.format().flags().contains(format::Flags::GLOBAL_HEADER);

        let codec = encoder::find(codec::Id::H264)
            .ok_or_else(|| crate::MediaError::NoStream("H264 encoder not available".into()))?;
        let ost = octx.add_stream(codec)?;
        let stream_index = ost.index();

        let time_base = ffmpeg::Rational::new(fps.den, fps.num);
        let mut ctx = codec::context::Context::new_with_codec(codec)
            .encoder()
            .video()?;
        ctx.set_width(dst_w);
        ctx.set_height(dst_h);
        ctx.set_format(Pixel::YUV420P);
        ctx.set_time_base(time_base);
        ctx.set_frame_rate(Some(ffmpeg::Rational::new(fps.num, fps.den)));
        ctx.set_colorspace(to_ffmpeg_space(matrix));
        ctx.set_color_range(to_ffmpeg_range(full_range));
        if let Some(trc) = hdr_characteristic(transfer) {
            // ffmpeg-next has no setter for primaries/trc.
            unsafe {
                let raw = ctx.as_mut_ptr();
                (*raw).color_primaries = ffmpeg::ffi::AVColorPrimaries::AVCOL_PRI_BT2020;
                (*raw).color_trc = trc;
            }
        }
        if global_header {
            ctx.set_flags(codec::Flags::GLOBAL_HEADER);
        }

        let mut opts = Dictionary::new();
        // Fast to encode and decode; the quality is enough for scrubbing.
        opts.set("preset", "veryfast");
        opts.set("crf", quality.crf());
        // All-intra: the whole point of the proxy.
        opts.set("g", "1");
        opts.set("keyint_min", "1");
        opts.set("sc_threshold", "0");

        let encoder = ctx.open_with(opts)?;
        let mut ost = ost;
        ost.set_parameters(&encoder);

        octx.write_header()?;
        let ost_time_base = octx.stream(stream_index).unwrap().time_base();

        Ok(Self {
            octx,
            encoder,
            scaler: None,
            dst_size: (dst_w, dst_h),
            stream_index,
            time_base,
            ost_time_base,
            next_pts: 0,
        })
    }

    fn write_frame(&mut self, frame: &crate::decode::FrameYuv420) -> Result<(), crate::MediaError> {
        let format = match frame.chroma {
            Chroma::Planar { .. } => Pixel::YUV420P,
            Chroma::Interleaved(_) => Pixel::NV12,
        };
        let mut src = ffmpeg::frame::Video::new(format, frame.width, frame.height);
        crate::encode::fill_plane(&mut src, 0, &frame.y, frame.width as usize);
        let chroma_width = frame.chroma_width as usize;
        match &frame.chroma {
            Chroma::Planar { u, v } => {
                crate::encode::fill_plane(&mut src, 1, u, chroma_width);
                crate::encode::fill_plane(&mut src, 2, v, chroma_width);
            }
            Chroma::Interleaved(uv) => crate::encode::fill_plane(&mut src, 1, uv, 2 * chroma_width),
        }

        let fits = self.scaler.as_ref().is_some_and(|s| {
            let input = s.input();
            (input.format, input.width, input.height) == (format, frame.width, frame.height)
        });
        if !fits {
            let (dst_w, dst_h) = self.dst_size;
            self.scaler = Some(Scaler::get(
                format,
                frame.width,
                frame.height,
                Pixel::YUV420P,
                dst_w,
                dst_h,
                Flags::BILINEAR,
            )?);
        }
        let mut scaled = ffmpeg::frame::Video::empty();
        self.scaler.as_mut().unwrap().run(&src, &mut scaled)?;
        scaled.set_pts(Some(self.next_pts));
        scaled.set_kind(ffmpeg::picture::Type::None);
        self.next_pts += 1;

        self.encoder.send_frame(&scaled)?;
        self.drain_packets()
    }

    fn drain_packets(&mut self) -> Result<(), crate::MediaError> {
        crate::encode::drain_packets(
            &mut self.octx,
            &mut self.encoder,
            self.stream_index,
            self.time_base,
            self.ost_time_base,
        )
    }
    fn finish(mut self) -> Result<(), crate::MediaError> {
        self.encoder.send_eof()?;
        self.drain_packets()?;
        self.octx.write_trailer()?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "tests/proxy.rs"]
mod tests;
