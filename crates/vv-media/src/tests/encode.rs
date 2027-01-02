use super::*;

// Checks the produced file by re-reading it with the decoding functions
// already existing/tested in this same crate (`probe`/`Decoder`/
// `decode_audio_track`), instead of introducing a dependency on
// ffprobe/JSON just for the tests: the same "dogfooding" principle already
// implicit in the rest of the test suite (the fixtures generated with the
// `ffmpeg` CLI are verified by decoding them with this crate).

#[test]
fn encodes_video_only_file_with_correct_dimensions_and_frame_count() {
    let dir = crate::test_support::TempDir::new("vv-media-encode-test");
    let path = dir.join("video_only.mp4");

    let fps = vv_core::Rational::new(25, 1);
    let mut encoder = Encoder::new(&path, 16, 16, fps, &VideoSettings::default(), None).unwrap();
    // Red in BT.709 limited range.
    let red = solid_i420(16, 16, [63, 102, 240]);
    for _ in 0..25 {
        encoder.write_video_frame(&red).unwrap();
    }
    encoder.finish().unwrap();

    let meta = crate::probe::probe(&path).unwrap();
    assert_eq!(meta.width, 16);
    assert_eq!(meta.height, 16);
    assert!(!meta.has_audio, "video only, no audio");

    let mut decoder = crate::decode::Decoder::open(&path).unwrap();
    let mut count = 0;
    while decoder.next_frame().unwrap().is_some() {
        count += 1;
    }
    // With B-frames (default x264 preset) the encoder/muxer reordering
    // can shorten by one frame what is read back from the container:
    // the same tolerance already used elsewhere in this crate for
    // GOP/container rounding, not an exact count.
    assert!((24..=25).contains(&count), "count={count}");
}

#[test]
fn encodes_video_and_audio_streams_together() {
    let dir = crate::test_support::TempDir::new("vv-media-encode-test");
    let path = dir.join("video_audio.mp4");

    let fps = vv_core::Rational::new(25, 1);
    let mut encoder = Encoder::new(
        &path,
        16,
        16,
        fps,
        &VideoSettings::default(),
        Some((48000, 2, &AudioSettings::default())),
    )
    .unwrap();
    let black = solid_i420(16, 16, [16, 128, 128]);
    for _ in 0..25 {
        encoder.write_video_frame(&black).unwrap();
    }
    // 1s of stereo audio at 48kHz, a simple hand-generated sine.
    let samples: Vec<f32> = (0..48000 * 2)
        .map(|i| {
            let t = (i / 2) as f32 / 48000.0;
            (t * 440.0 * std::f32::consts::TAU).sin() * 0.5
        })
        .collect();
    encoder.write_audio_samples(&samples).unwrap();
    encoder.finish().unwrap();

    let meta = crate::probe::probe(&path).unwrap();
    assert!(meta.has_audio);
    assert_eq!(meta.channels, 2);

    let audio = crate::audio::decode_audio_track(&path, 0)
        .unwrap()
        .expect("audio expected");
    let peak = audio.samples.iter().cloned().fold(0.0_f32, f32::max);
    assert!(peak > 0.1, "peak={peak}, expected a non-silent signal");
}

/// Every encoder combination available on this machine must produce a
/// file with both streams.
#[test]
fn encodes_with_every_available_codec_and_preset_choice() {
    let dir = crate::test_support::TempDir::new("vv-media-encode-test");
    let fps = vv_core::Rational::new(25, 1);
    let frame = solid_i420(256, 256, [63, 102, 240]);
    let samples = vec![0.1_f32; 48000 * 2];
    let audio_choices = [
        AudioSettings::default(),
        AudioSettings {
            fast_coder: true,
            bitrate_kbps: 192,
            ..AudioSettings::default()
        },
        AudioSettings {
            codec: AudioCodec::FdkAac,
            ..AudioSettings::default()
        },
    ];
    for codec in VideoCodec::ALL.into_iter().filter(|c| c.is_available()) {
        for (i, audio) in audio_choices
            .iter()
            .filter(|a| a.codec.is_available())
            .enumerate()
        {
            let path = dir.join(format!("{codec:?}-{i}.mp4"));
            let video = VideoSettings {
                codec,
                preset: codec.presets().first().copied().unwrap_or_default().into(),
                quality: codec.default_quality(),
            };
            let mut encoder =
                Encoder::new(&path, 256, 256, fps, &video, Some((48000, 2, audio))).unwrap();
            for _ in 0..10 {
                encoder.write_video_frame(&frame).unwrap();
            }
            encoder.write_audio_samples(&samples).unwrap();
            encoder.finish().unwrap();

            let meta = crate::probe::probe(&path).unwrap();
            assert_eq!((meta.width, meta.height), (256, 256), "{codec:?} {audio:?}");
            assert!(meta.has_audio, "{codec:?} {audio:?}");
        }
    }
}

/// x264 writes the colors right: the check of `is_available` must not
/// reject a sound encoder.
#[test]
fn x264_passes_the_color_check() {
    assert_eq!(VideoCodec::X264.check_colors().unwrap(), None);
    assert!(VideoCodec::X264.is_available());
}

/// A picture written right after an upload does not reach the frame
/// uploaded before it. Skipped where there is no Vulkan device.
#[test]
fn vulkan_upload_keeps_its_picture_when_the_next_one_is_written() {
    use ffmpeg::ffi;
    let (width, height) = (3840, 2160);
    let Ok((mut frames, _)) = vulkan_frames(width, height, None) else {
        eprintln!("no Vulkan device here: skipped");
        return;
    };
    let fill = |nv12: &mut ffmpeg::frame::Video, value: u8| {
        detach_from_upload(nv12).unwrap();
        nv12.data_mut(0).fill(value);
        nv12.data_mut(1).fill(value);
    };
    let mut nv12 = ffmpeg::frame::Video::new(Pixel::NV12, width as u32, height as u32);
    let mut wrong = Vec::new();
    for picture in 0..200u8 {
        fill(&mut nv12, picture);
        // SAFETY: `frames` is the pool of this size.
        let gpu = unsafe { upload(frames, &nv12) }.unwrap();
        fill(&mut nv12, picture + 1);
        let mut back = ffmpeg::frame::Video::empty();
        // SAFETY: `back` is blank, `gpu` a frame of the pool.
        let ret = unsafe { ffi::av_hwframe_transfer_data(back.as_mut_ptr(), gpu.as_ptr(), 0) };
        assert!(ret >= 0, "download failed");
        let stride = back.stride(0);
        let luma = back.data(0);
        let chroma = back.data(1);
        let intact = (0..height as usize).all(|y| {
            luma[y * stride..][..width as usize]
                .iter()
                .all(|&v| v == picture)
        }) && (0..height as usize / 2).all(|y| {
            chroma[y * stride..][..width as usize]
                .iter()
                .all(|&v| v == picture)
        });
        if !intact {
            wrong.push(picture);
        }
    }
    // SAFETY: the reference `vulkan_frames` returned.
    unsafe { ffi::av_buffer_unref(&mut frames) };
    assert!(
        wrong.is_empty(),
        "pictures overwritten after their upload: {wrong:?}"
    );
}

#[test]
fn audio_encoded_on_another_thread_is_the_same_as_inline() {
    let dir = crate::test_support::TempDir::new("vv-media-encode-test");
    let fps = vv_core::Rational::new(25, 1);
    let black = solid_i420(16, 16, [16, 128, 128]);
    // Not a whole number of AAC frames: the last one is padded.
    let samples: Vec<f32> = (0..50_001 * 2)
        .map(|i| ((i / 2) as f32 / 48000.0 * 440.0 * std::f32::consts::TAU).sin() * 0.5)
        .collect();
    let encode = |name: &str, threaded: bool| {
        let path = dir.join(name);
        let audio = Some((48000, 2, &AudioSettings::default()));
        let mut encoder =
            Encoder::new(&path, 16, 16, fps, &VideoSettings::default(), audio).unwrap();
        for _ in 0..25 {
            encoder.write_video_frame(&black).unwrap();
        }
        if threaded {
            let mut audio = encoder.take_audio().unwrap();
            let packets = std::thread::scope(|scope| {
                let encoded = scope.spawn(|| {
                    let mut packets = Vec::new();
                    for part in samples.chunks(7_000) {
                        packets.extend(audio.encode(part).unwrap());
                    }
                    packets.extend(audio.finish().unwrap());
                    packets
                });
                encoded.join().unwrap()
            });
            assert!(packets.is_sorted_by(|a, b| a.start_secs() < b.start_secs()));
            for packet in packets {
                encoder.write_audio_packet(packet).unwrap();
            }
        } else {
            encoder.write_audio_samples(&samples).unwrap();
        }
        encoder.finish().unwrap();
        let audio = crate::audio::decode_audio_track(&path, 0).unwrap();
        audio.expect("audio expected").samples
    };
    let inline = encode("inline.mp4", false);
    assert!(inline.len() >= samples.len());
    assert!(inline == encode("threaded.mp4", true));
}
