//! Parakeet TDT 0.6B v3: a NeMo FastConformer encoder with a TDT
//! prediction/joint decoder, run by ONNX Runtime on the GPU. The
//! preprocessor turns the waveform into 128 log-mel features; the
//! encoder subsamples them 8×; the decoder emits one token per step.

use std::ops::ControlFlow;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use ort::session::Session;
use ort::value::{OwnedTensorArrayData, Tensor};

use crate::SAMPLE_RATE;
use crate::chunks;
use crate::ctc::FrameWord;

/// Where the sessions run. `Gpu` is WebGPU or CUDA, whichever feature
/// the crate was built with.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Device {
    Cpu,
    Gpu,
}

/// The encoder subsamples the feature frames by this factor, and one
/// feature frame covers `HOP` samples: an output frame is
/// `SUBSAMPLE * HOP / SAMPLE_RATE` seconds.
const SUBSAMPLE: usize = 8;
const HOP: usize = 160;
const SECS_PER_FRAME: f64 = (SUBSAMPLE * HOP) as f64 / SAMPLE_RATE as f64;

/// The encoder's output channels, the joint's hidden width.
const CHANNELS: usize = 1024;
/// The prediction network's state: two layers of 640 units.
const STATE_VALUES: usize = 2 * 640;
/// The duration head's bins: 0 to `DURATIONS - 1` frames.
const DURATIONS: usize = 5;
/// A run of duration-0 tokens this long advances the frame anyway, so a
/// decoder that never predicts a duration cannot stall.
const MAX_RUN: usize = 10;
/// SentencePiece starts every word with this.
const WORD_START: char = '\u{2581}';

struct Graphs {
    preprocessor: Session,
    encoder: Session,
    decoder: Session,
}

/// The three graphs ready to run. `Session::run` needs `&mut self` and
/// the pieces run one after another, hence the mutex.
pub struct Model {
    graphs: Mutex<Graphs>,
    vocab: Vec<String>,
    blank: usize,
}

impl Model {
    /// `dir`: the folder with `nemo128.onnx`, `encoder-model.onnx` (and
    /// its `.onnx.data`), `decoder_joint-model.onnx` and `vocab.txt`.
    pub fn load(dir: &Path, device: Device) -> Result<Self, String> {
        let vocab = vocab(dir)?;
        let Some(blank) = vocab.iter().rposition(|token| token == "<blk>") else {
            return Err(format!(
                "{}: no <blk> token",
                dir.join("vocab.txt").display()
            ));
        };
        let env = environment()?;
        let gpu = device == Device::Gpu;
        let open = |file: &str, on_gpu: bool| -> Result<Session, String> {
            let path = dir.join(file);
            let mut builder =
                Session::builder(env).map_err(|e| format!("{}: {e}", path.display()))?;
            if on_gpu {
                #[cfg(feature = "parakeet-webgpu")]
                let ep = ort::ep::WebGPU::default().build().error_on_failure();
                #[cfg(feature = "parakeet-cuda")]
                let ep = ort::ep::CUDA::default().build().error_on_failure();
                builder = builder
                    .with_execution_providers([ep])
                    .map_err(|e| format!("{}: {e}", path.display()))?;
            }
            builder
                .commit_from_file(&path)
                .map_err(|e| format!("{}: {e}", path.display()))
        };
        Ok(Self {
            graphs: Mutex::new(Graphs {
                preprocessor: open("nemo128.onnx", gpu)?,
                encoder: open("encoder-model.onnx", gpu)?,
                // One decoder step is tiny tensors: a WebGPU dispatch of
                // one costs ~9 ms against ~0.5 ms on the CPU, so there the
                // decoder stays on CPU. On CUDA a GPU step (~0.4 ms) still
                // beats the CPU (~0.6 ms), so there it runs on the GPU.
                decoder: open(
                    "decoder_joint-model.onnx",
                    gpu && !cfg!(feature = "parakeet-webgpu"),
                )?,
            }),
            vocab,
            blank,
        })
    }
}

/// ort allows only one environment per process, so it is built once, with
/// no execution providers: each session registers its own.
static ENV: OnceLock<Result<ort::environment::Environment, String>> = OnceLock::new();

fn environment() -> Result<&'static ort::environment::Environment, String> {
    ENV.get_or_init(|| ort::init().build().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(Clone::clone)
}

fn vocab(dir: &Path) -> Result<Vec<String>, String> {
    let path = dir.join("vocab.txt");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse_vocab(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Lines of `<token> <id>`, in id order.
fn parse_vocab(text: &str) -> Result<Vec<String>, String> {
    let mut vocab = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let (token, id) = line
            .rsplit_once(' ')
            .ok_or_else(|| format!("line {}: not `<token> <id>`: {line:?}", n + 1))?;
        let id: usize = id
            .parse()
            .map_err(|_| format!("line {}: bad id {id:?}", n + 1))?;
        if id != n {
            return Err(format!("line {}: id {id} out of order", n + 1));
        }
        vocab.push(token.to_owned());
    }
    if vocab.is_empty() {
        return Err("empty".into());
    }
    Ok(vocab)
}

/// Audio of this many seconds around a piece that the preprocessor and
/// encoder see besides the piece itself, so a word at the edge is not
/// cut. See `is_of_piece` for the words placed in it.
const PAD: f64 = 0.2;

/// Tunables of `transcribe`.
pub struct Options {
    /// A pause of at least this many seconds separates two pieces; `0.0`
    /// keeps the round 1 pieces of `chunks::split`.
    pub min_pause: f64,
}

impl Default for Options {
    fn default() -> Self {
        Self { min_pause: 0.3 }
    }
}

/// The pieces `transcribe` runs: cut at every pause, or, with no pause
/// threshold, the round 1 pieces.
fn pieces(samples: &[f32], options: &Options) -> Vec<(usize, usize)> {
    let pause_hops = (options.min_pause * 100.0).round() as usize;
    if pause_hops == 0 {
        chunks::split(samples)
    } else {
        chunks::utterances(samples, pause_hops)
    }
}

/// How many pieces `transcribe` runs on `samples`.
pub fn piece_count(samples: &[f32], options: &Options) -> usize {
    pieces(samples, options).len()
}

/// Same contract as `crate::transcribe`: words of mono 16 kHz samples,
/// times in seconds from the first sample, progress in seconds done.
pub fn transcribe(
    model: &Model,
    samples: &[f32],
    options: &Options,
    mut on_progress: impl FnMut(f64) -> ControlFlow<()>,
) -> Result<Vec<crate::Word>, String> {
    // The round 1 pieces are transcribed as they are; the padding is the
    // context the `utterances` pieces need at their edges.
    let round_one = (options.min_pause * 100.0).round() as usize == 0;
    let pad = if round_one {
        0
    } else {
        (PAD * SAMPLE_RATE as f64) as usize
    };
    let mut words = Vec::new();
    let piece_ranges = pieces(samples, options);
    // Audio with no piece at all (all quiet): still report the whole
    // duration once, so a cancelled caller learns of it.
    if piece_ranges.is_empty()
        && !samples.is_empty()
        && on_progress(samples.len() as f64 / SAMPLE_RATE as f64).is_break()
    {
        return Err("cancelled".into());
    }
    for (piece_from, piece_to) in piece_ranges {
        let from = piece_from.saturating_sub(pad);
        let to = (piece_to + pad).min(samples.len());
        let offset = from as f64 / SAMPLE_RATE as f64;
        let mut piece_words = piece(model, &samples[from..to])?;
        piece_words.retain(|word| {
            let start = from + word.start * SUBSAMPLE * HOP;
            is_of_piece(start, &word.text, piece_from..piece_to, words.last())
        });
        join_punctuation(&mut piece_words);
        for word in piece_words {
            words.push(crate::Word {
                start: offset + word.start as f64 * SECS_PER_FRAME,
                end: offset + word.end as f64 * SECS_PER_FRAME,
                text: word.text,
                confidence: word.confidence,
            });
        }
        if on_progress(piece_to as f64 / SAMPLE_RATE as f64).is_break() {
            return Err("cancelled".into());
        }
    }
    Ok(words)
}

/// Whether a word placed at the `start` sample is `piece`'s own. After a
/// pause the decoder places the first word early, often in the leading
/// padding: the piece before never heard it, unless it is its `last` word
/// again.
fn is_of_piece(
    start: usize,
    text: &str,
    piece: std::ops::Range<usize>,
    last: Option<&crate::Word>,
) -> bool {
    let heard_before = last.is_some_and(|last| {
        (last.end * SAMPLE_RATE as f64).round() as usize > start && bare(&last.text) == bare(text)
    });
    start < piece.end && (start >= piece.start || !heard_before)
}

/// The two pieces may punctuate and capitalize the same word differently.
fn bare(text: &str) -> String {
    text.trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

/// A word with no alphanumeric character (like `.........`) is
/// punctuation, not a word: it joins the text of the previous word, or
/// is dropped when there is none.
fn join_punctuation(words: &mut Vec<FrameWord>) {
    let mut kept: Vec<FrameWord> = Vec::with_capacity(words.len());
    for word in std::mem::take(words) {
        if word.text.chars().all(|c| !c.is_alphanumeric()) {
            if let Some(last) = kept.last_mut() {
                last.text.push_str(&word.text);
            }
        } else {
            kept.push(word);
        }
    }
    *words = kept;
}

/// One piece: features, encoding, greedy TDT, words in frames.
fn piece(model: &Model, samples: &[f32]) -> Result<Vec<FrameWord>, String> {
    let mut graphs = model
        .graphs
        .lock()
        .map_err(|_| "the sessions are poisoned".to_string())?;
    let (features, length) = features(&mut graphs.preprocessor, samples)?;
    let (encoded, frames) = encode(&mut graphs.encoder, features, length)?;
    let tokens = decode(
        &mut graphs.decoder,
        &encoded,
        frames,
        model.vocab.len(),
        model.blank,
    )?;
    Ok(words(&tokens, &model.vocab))
}

/// `Tensor::from_array`, with the error as a string.
fn tensor<T: ort::value::PrimitiveTensorElementType + std::fmt::Debug>(
    input: impl OwnedTensorArrayData<T>,
) -> Result<Tensor<T>, String> {
    Tensor::from_array(input).map_err(|e| e.to_string())
}

/// Waveform to `[1, 128, T]` log-mel features and their length.
fn features(session: &mut Session, samples: &[f32]) -> Result<(Vec<f32>, i64), String> {
    let outputs = session
        .run(ort::inputs! {
            "waveforms" => tensor(
                ndarray::Array2::from_shape_vec((1, samples.len()), samples.to_vec())
                    .map_err(|e| e.to_string())?
            )?,
            "waveforms_lens" => tensor((vec![1], vec![samples.len() as i64]))?,
        })
        .map_err(|e| e.to_string())?;
    let (_, data) = outputs["features"]
        .try_extract_tensor::<f32>()
        .map_err(|e| e.to_string())?;
    let (_, lengths) = outputs["features_lens"]
        .try_extract_tensor::<i64>()
        .map_err(|e| e.to_string())?;
    let Some(&length) = lengths.first() else {
        return Err("the preprocessor returned no length".into());
    };
    Ok((data.to_vec(), length))
}

/// `[1, 128, T]` features to `[1, 1024, T']` encodings and the frame
/// count `T'`.
fn encode(
    session: &mut Session,
    features: Vec<f32>,
    length: i64,
) -> Result<(Vec<f32>, usize), String> {
    let frames = features.len() / 128;
    let outputs = session
        .run(ort::inputs! {
            "audio_signal" => tensor((vec![1, 128, frames], features))?,
            "length" => tensor((vec![1], vec![length]))?,
        })
        .map_err(|e| e.to_string())?;
    let (_, data) = outputs["outputs"]
        .try_extract_tensor::<f32>()
        .map_err(|e| e.to_string())?;
    Ok((data.to_vec(), data.len() / CHANNELS))
}

/// The prediction network's states: the two layers, `STATE_VALUES`
/// values each.
type States = (Vec<f32>, Vec<f32>);

/// The decoder's decision at one frame, given the previous token.
#[derive(Debug)]
struct Decision {
    token: usize,
    /// Frames the token covers: `0` to `DURATIONS - 1`.
    duration: usize,
    /// Probability of `token` over the vocab logits.
    probability: f32,
}

/// A token the decoder emitted, at frame `frame` of its piece.
#[derive(Debug)]
struct Emitted {
    token: usize,
    frame: usize,
    duration: usize,
    probability: f32,
}

/// Greedy TDT over `frames` frames: `step` is called with the frame,
/// the previous token and the states, and returns the decision there
/// with the states the step produced. The states advance only with an
/// emitted token, like `previous`: on a blank the next step gets them
/// again.
fn decode_tdt(
    frames: usize,
    blank: usize,
    mut step: impl FnMut(usize, usize, &States) -> Result<(Decision, States), String>,
) -> Result<Vec<Emitted>, String> {
    let mut emitted = Vec::new();
    let mut previous = blank;
    let mut states: States = (vec![0.0; STATE_VALUES], vec![0.0; STATE_VALUES]);
    let mut frame = 0;
    let mut run = 0;
    while frame < frames {
        let (decision, next) = step(frame, previous, &states)?;
        if decision.token != blank {
            previous = decision.token;
            states = next;
            emitted.push(Emitted {
                token: decision.token,
                frame,
                duration: decision.duration,
                probability: decision.probability,
            });
            run += 1;
        }
        if decision.duration > 0 {
            frame += decision.duration;
            run = 0;
        } else if decision.token == blank || run == MAX_RUN {
            frame += 1;
            run = 0;
        }
    }
    Ok(emitted)
}

/// Greedy TDT decoding of `encoded`, `[1, 1024, T']` row-major.
fn decode(
    decoder: &mut Session,
    encoded: &[f32],
    frames: usize,
    vocab_len: usize,
    blank: usize,
) -> Result<Vec<Emitted>, String> {
    decode_tdt(frames, blank, |frame, previous, (state1, state2)| {
        // Channel `c` of frame `f` is at `c * frames + f`: row-major
        // over `[1, 1024, T']`.
        let column: Vec<f32> = (0..CHANNELS).map(|c| encoded[c * frames + frame]).collect();
        let outputs = decoder
            .run(ort::inputs! {
                "encoder_outputs" => tensor((vec![1, CHANNELS, 1], column))?,
                "targets" => tensor((vec![1, 1], vec![previous as i32]))?,
                "target_length" => tensor((vec![1], vec![1]))?,
                "input_states_1" => tensor((vec![2, 1, 640], state1.clone()))?,
                "input_states_2" => tensor((vec![2, 1, 640], state2.clone()))?,
            })
            .map_err(|e| e.to_string())?;
        let (_, logits) = outputs["outputs"]
            .try_extract_tensor::<f32>()
            .map_err(|e| e.to_string())?;
        let Some(window) = logits.len().checked_sub(vocab_len + DURATIONS) else {
            return Err("the decoder output is too short".into());
        };
        let window = &logits[window..];
        let (token, probability) = softmax_max(&window[..vocab_len]);
        let duration = argmax(&window[vocab_len..]);
        // `decode_tdt` drops these on a blank, so extracting them
        // unconditionally costs nothing but two small tensors.
        let mut states: States = (Vec::new(), Vec::new());
        for (name, state) in [
            ("output_states_1", &mut states.0),
            ("output_states_2", &mut states.1),
        ] {
            let (_, data) = outputs[name]
                .try_extract_tensor::<f32>()
                .map_err(|e| e.to_string())?;
            state.extend_from_slice(data);
        }
        Ok((
            Decision {
                token,
                duration,
                probability,
            },
            states,
        ))
    })
}

/// Groups the emitted tokens into words: a token starting with `▁`
/// starts a new word; a bare `▁` closes the open word without opening a
/// new one, so a continuation after it starts a fresh word. A word ends
/// `max(duration, 1)` frames after its last token, never past the start
/// of the next word (a frame long at least, when it starts where this
/// one does); a continuation that is only punctuation joins the
/// text but not the end.
fn words(tokens: &[Emitted], vocab: &[String]) -> Vec<FrameWord> {
    let mut words = Vec::new();
    let mut open: Option<(FrameWord, Vec<f32>)> = None;
    let mut finish = |open: &mut Option<(FrameWord, Vec<f32>)>| {
        if let Some((mut word, probabilities)) = open.take() {
            word.confidence = probabilities.iter().sum::<f32>() / probabilities.len() as f32;
            words.push(word);
        }
    };
    for token in tokens {
        let Some(text) = vocab.get(token.token) else {
            continue;
        };
        let end = token.frame + token.duration.max(1);
        if let Some(stripped) = text.strip_prefix(WORD_START) {
            if let Some((word, _)) = open.as_mut() {
                // Never past the next word's start, but a frame long at
                // least, when it starts where this one does.
                word.end = word.end.min(token.frame.max(word.start + 1));
            }
            finish(&mut open);
            if !stripped.is_empty() {
                open = Some((
                    FrameWord {
                        start: token.frame,
                        end,
                        text: stripped.to_owned(),
                        confidence: 0.0,
                    },
                    vec![token.probability],
                ));
            }
        } else {
            // A continuation joins the open word, or opens one when the
            // piece starts mid-word.
            match open.as_mut() {
                Some((word, probabilities)) => {
                    word.text.push_str(text);
                    // The "." of a word after a pause is emitted late and
                    // would stretch the word: only letters move the end.
                    if text.chars().any(|c| c.is_alphanumeric()) {
                        word.end = end;
                    }
                    probabilities.push(token.probability);
                }
                None => {
                    open = Some((
                        FrameWord {
                            start: token.frame,
                            end,
                            text: text.to_owned(),
                            confidence: 0.0,
                        },
                        vec![token.probability],
                    ));
                }
            }
        }
    }
    finish(&mut open);
    words
}

fn softmax_max(logits: &[f32]) -> (usize, f32) {
    let (best, max) = logits
        .iter()
        .copied()
        .enumerate()
        .fold((0, f32::MIN), |a, (i, v)| if v > a.1 { (i, v) } else { a });
    let sum: f32 = logits.iter().map(|v| (v - max).exp()).sum();
    (best, 1.0 / sum)
}

fn argmax(values: &[f32]) -> usize {
    values
        .iter()
        .copied()
        .enumerate()
        .fold((0, f32::MIN), |a, (i, v)| if v > a.1 { (i, v) } else { a })
        .0
}

#[cfg(test)]
#[path = "tests/parakeet.rs"]
mod tests;
