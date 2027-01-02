//! Probe, decode, frame cache, encode, proxy and waveform (see
//! ARCHITECTURE.md). Proxy and waveform are on-disk caches keyed by
//! `content_hash`.

pub mod audio;
pub mod audio_file;
pub mod cache;
pub mod decode;
pub mod disk_cache;
pub mod encode;
pub mod hw;
pub mod probe;
pub mod proxy;
pub mod thumbnail;
pub mod waveform;

pub use audio::{
    AudioBuffer, decode_audio_streams_from, decode_audio_streams_streaming,
    decode_audio_streams_tracked, decode_audio_track,
};
pub use cache::{CachedFrame, GpuFrame, Served, SharedFrameCache, WantedRange};
pub use decode::{
    Chroma, ColorMatrix, DecodedFrame, Decoder, FrameYuv420, Transfer, yuv420_frame_bytes,
};
pub use encode::{AudioCodec, AudioSettings, Encoder, EncoderFrames, VideoCodec, VideoSettings};
pub use hw::{
    ExternalVulkanDevice, HwDevice, HwFrame, HwPriority, SharedVulkanDevice, VulkanImageLock,
    VulkanImageState, wrap_vulkan_device,
};
pub use probe::{
    AUDIO_EXTENSIONS, AUDIO_ONLY_FPS, AudioStreamInfo, IMAGE_EXTENSIONS, IMAGE_FPS,
    VIDEO_EXTENSIONS, audio_streams, content_fingerprint, is_image_path, is_media_path, probe,
    probe_file_info, probe_image, probe_media, probe_tags,
};
pub use thumbnail::{Thumbnail, generate_thumbnail};
pub use waveform::{
    Waveform, generate_waveforms, load_waveform, recommended_num_peaks, waveform_exists,
    waveform_path_for,
};

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("ffmpeg error: {0}")]
    Ffmpeg(#[from] ffmpeg_next::Error),
    #[error("no video/audio stream found in {0}")]
    NoStream(String),
    #[error("operation cancelled")]
    Cancelled,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Folder of cache `name`: see `disk_cache`.
pub fn cache_dir(name: &str) -> std::path::PathBuf {
    disk_cache::dir(name)
}

/// Test fixture (vv-app's too): generates `output` with the ffmpeg CLI.
#[doc(hidden)]
pub mod test_support {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Unique per-test directory, removed on drop.
    pub struct TempDir(PathBuf);

    impl TempDir {
        pub fn new(prefix: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            // `create_dir`, not `create_dir_all`: drop must only remove a
            // directory this guard made, never a stale one from a reused PID.
            loop {
                let dir = std::env::temp_dir().join(format!(
                    "{prefix}-{}-{}",
                    std::process::id(),
                    SEQ.fetch_add(1, Ordering::Relaxed)
                ));
                match std::fs::create_dir(&dir) {
                    Ok(()) => return Self(dir),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => panic!("temp dir {}: {e}", dir.display()),
                }
            }
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl std::ops::Deref for TempDir {
        type Target = Path;

        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl AsRef<Path> for TempDir {
        fn as_ref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Proxy folder of its own for a test, removed on drop.
    pub struct ProxyDir(#[allow(dead_code)] TempDir);

    impl ProxyDir {
        #[allow(clippy::new_without_default)]
        pub fn new() -> Self {
            let dir = TempDir::new("vv-proxies-test");
            crate::disk_cache::set_dir("proxies", Some(dir.to_path_buf()));
            Self(dir)
        }
    }

    impl Drop for ProxyDir {
        fn drop(&mut self) {
            crate::disk_cache::set_dir("proxies", None);
        }
    }

    /// Grey BT.2020 clip in `dir`, tagged with the transfer `trc`.
    pub fn bt2020_clip(dir: &Path, trc: &str) -> PathBuf {
        let path = dir.join(format!("{trc}.mp4"));
        ffmpeg(
            &[
                "-f",
                "lavfi",
                "-i",
                "color=c=gray:size=64x48:rate=25:duration=1",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-x264-params",
                &format!("colorprim=bt2020:transfer={trc}:colormatrix=bt2020nc"),
            ],
            &path,
        );
        path
    }

    pub fn ffmpeg(args: &[&str], output: &std::path::Path) {
        let status = std::process::Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error"])
            .args(args)
            .arg(output)
            .status()
            .expect("ffmpeg CLI not found");
        assert!(status.success(), "ffmpeg {args:?} failed");
    }
}
