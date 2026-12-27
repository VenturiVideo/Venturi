use super::*;

#[test]
fn weight_norm_scales_each_slice_of_the_last_axis_to_g() {
    // v[2][1][2]: slices along the last axis are (3, 4) and (0, 2).
    let mut v = vec![3.0, 0.0, 4.0, 2.0];
    weight_norm_last_axis(&[10.0, 1.0], &mut v);
    assert_eq!(v, [6.0, 0.0, 8.0, 1.0]);
}

#[test]
fn the_graph_was_exported_for_the_italian_vocab() {
    let italian = crate::languages::language("it").unwrap().vocab().unwrap();
    let proto = tract_onnx::onnx()
        .proto_model_for_read(&mut &*GRAPH)
        .unwrap();
    let graph = proto.graph.unwrap();
    let head = graph
        .initializer
        .iter()
        .find(|t| t.name == "lm_head.bias")
        .unwrap();
    assert_eq!(head.dims, [italian.tokens.len() as i64]);
}

/// The GPU gives the CPU's logits. Needs the Italian weights in the cache
/// and a GPU; run with:
/// `cargo test -p vv-transcribe --features parakeet-webgpu -- --ignored --nocapture`.
#[test]
#[ignore]
fn the_gpu_gives_the_logits_of_the_cpu() {
    let language = crate::languages::language("it").unwrap();
    let weights = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap()
        .join(".cache/venturi/models")
        .join(language.weights_file_name());
    // Noise under a rising tone: anything the model reacts to.
    let mut seed = 1u32;
    let samples: Vec<f32> = (0..crate::SAMPLE_RATE as usize * 10)
        .map(|i| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let t = i as f32 / crate::SAMPLE_RATE as f32;
            0.3 * (t * t * 400.0).sin() + (seed >> 8) as f32 / (1u32 << 24) as f32 * 0.1
        })
        .collect();
    let samples = crate::normalized(&samples);
    let cpu = Model::load(&weights, language, Device::Cpu)
        .unwrap()
        .logits(samples.clone())
        .unwrap();
    let gpu = Model::load(&weights, language, Device::Gpu)
        .unwrap()
        .logits(samples)
        .unwrap();
    assert_eq!(cpu.len(), gpu.len());
    let worst = cpu
        .iter()
        .flatten()
        .zip(gpu.iter().flatten())
        .map(|(a, b)| {
            assert!(a.is_finite() && b.is_finite(), "logits {a} and {b}");
            (a - b).abs()
        })
        .fold(0.0, f32::max);
    eprintln!("largest logit difference: {worst}");
    assert!(worst < 5e-2, "largest logit difference {worst}");
}

#[test]
fn only_the_model_s_own_errors_are_inference_failures() {
    assert!(inference_failed(&format!(
        "{INFERENCE_FAILED}out of memory"
    )));
    assert!(!inference_failed("cancelled"));
    assert!(!inference_failed("the words do not fit the audio"));
}

/// The GPU transcribes what the CPU does, but for a near tie between two
/// letters now and then (a garbled word spelled or split another way).
/// Needs the Italian weights, a GPU and the bench recording; run as
/// `the_gpu_gives_the_logits_of_the_cpu`.
#[test]
#[ignore]
fn the_gpu_transcribes_as_the_cpu() {
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap();
    let language = crate::languages::language("it").unwrap();
    let weights = home
        .join(".cache/venturi/models")
        .join(language.weights_file_name());
    let wav =
        std::fs::read(home.join(".cache/venturi/bench-audio/a-2026-09-24_09-22-47.wav")).unwrap();
    // 16-bit mono 16 kHz.
    let data = &wav[wav.windows(4).position(|w| w == b"data").unwrap() + 8..];
    let samples: Vec<f32> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b) as f32 / 32768.0)
        .collect();
    let words = |device| {
        let model = Model::load(&weights, language, device).unwrap();
        crate::transcribe(&model, &samples, |_| std::ops::ControlFlow::Continue(())).unwrap()
    };
    let (cpu, gpu) = (words(Device::Cpu), words(Device::Gpu));
    let same = cpu
        .iter()
        .filter(|c| {
            gpu.iter().any(|g| {
                (g.start, g.end, &g.text) == (c.start, c.end, &c.text)
                    && (g.confidence - c.confidence).abs() < 1e-3
            })
        })
        .count();
    // Of the longer: words only the GPU wrote count against it too.
    let words = cpu.len().max(gpu.len());
    eprintln!("{same} of {words} words the same");
    assert!(cpu.len() > 100);
    assert!(same * 100 >= words * 98, "{same} of {words}");
}
