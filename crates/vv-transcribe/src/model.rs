//! The model: the graph in `model/`, its weights from the downloaded
//! safetensors file of a language. The graph was exported from the Italian
//! model: the output layer is resized to each language's vocab on loading.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use crate::Device;
use crate::languages::{Language, Vocab};

use serde::Deserialize;
use tract_onnx::pb::TensorProto;
use tract_onnx::prelude::*;

const GRAPH: &[u8] = include_bytes!("../model/xlsr-53-italian.onnx");

const HEAD_WEIGHT: &str = "lm_head.weight";
/// Input samples per output frame: the strides of the feature encoder.
pub const SAMPLES_PER_FRAME: usize = 320;

const FLOAT: i32 = 1;

#[derive(Deserialize)]
struct Entry {
    dtype: String,
    shape: Vec<usize>,
    data_offsets: [u64; 2],
}

struct Weights {
    file: File,
    data_start: u64,
    entries: HashMap<String, Entry>,
}

impl Weights {
    fn open(path: &Path) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut len = [0u8; 8];
        file.read_exact(&mut len).map_err(|e| e.to_string())?;
        let len = u64::from_le_bytes(len);
        let mut header = vec![0u8; len as usize];
        file.read_exact(&mut header).map_err(|e| e.to_string())?;
        let mut entries: HashMap<String, serde_json::Value> =
            serde_json::from_slice(&header).map_err(|e| e.to_string())?;
        entries.remove("__metadata__");
        let entries = entries
            .into_iter()
            .map(|(name, value)| Ok((name, serde_json::from_value(value)?)))
            .collect::<Result<_, serde_json::Error>>()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            file,
            data_start: 8 + len,
            entries,
        })
    }

    fn tensor(&mut self, name: &str) -> Result<(Vec<usize>, Vec<f32>), String> {
        let entry = self
            .entries
            .get(name)
            .ok_or_else(|| format!("the weights have no tensor {name}"))?;
        if entry.dtype != "F32" {
            return Err(format!("{name} is {}, not F32", entry.dtype));
        }
        let [from, to] = entry.data_offsets;
        let mut bytes = vec![0u8; (to - from) as usize];
        self.file
            .seek(SeekFrom::Start(self.data_start + from))
            .and_then(|_| self.file.read_exact(&mut bytes))
            .map_err(|e| e.to_string())?;
        let values = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        Ok((entry.shape.clone(), values))
    }

    /// The data of an initializer from its recipe (see
    /// `scripts/export_ctc_graph.py`).
    fn rebuild(&mut self, recipe: &str) -> Result<(Vec<usize>, Vec<f32>), String> {
        if let Some(name) = recipe
            .strip_prefix("transpose(")
            .and_then(|r| r.strip_suffix(')'))
        {
            let (shape, values) = self.tensor(name)?;
            let [rows, cols] = shape[..] else {
                return Err(format!("{name} is not a matrix"));
            };
            let mut transposed = vec![0.0; values.len()];
            for r in 0..rows {
                for c in 0..cols {
                    transposed[c * rows + r] = values[r * cols + c];
                }
            }
            return Ok((vec![cols, rows], transposed));
        }
        if let Some(args) = recipe
            .strip_prefix("weight_norm(")
            .and_then(|r| r.strip_suffix(')'))
        {
            let (g, v) = args
                .split_once(',')
                .ok_or_else(|| format!("bad recipe {recipe}"))?;
            let (_, g) = self.tensor(g)?;
            let (shape, mut v) = self.tensor(v)?;
            weight_norm_last_axis(&g, &mut v);
            return Ok((shape, v));
        }
        self.tensor(recipe)
    }
}

/// `g * v / ‖v‖`, the norm over every axis but the last (weight norm with
/// `dim=2` on a 3-D kernel).
pub(crate) fn weight_norm_last_axis(g: &[f32], v: &mut [f32]) {
    let last = g.len();
    let mut norms = vec![0.0f64; last];
    for (i, x) in v.iter().enumerate() {
        norms[i % last] += (*x as f64) * (*x as f64);
    }
    for (i, x) in v.iter_mut().enumerate() {
        *x = (g[i % last] as f64 * *x as f64 / norms[i % last].sqrt()) as f32;
    }
}

enum Runner {
    Tract(Arc<TypedSimplePlan>),
    #[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
    /// `Session::run` needs `&mut self`.
    Ort(Mutex<ort::session::Session>),
}

/// The model ready to run, shareable across threads.
#[derive(Clone)]
pub struct Model {
    runner: Arc<Runner>,
    pub(crate) vocab: Arc<Vocab>,
}

impl Model {
    /// `weights`: the model.safetensors of `language`.
    pub fn load(weights: &Path, language: &Language, device: Device) -> Result<Self, String> {
        let vocab = language.vocab()?;
        let onnx = tract_onnx::onnx();
        let mut proto = onnx
            .proto_model_for_read(&mut &*GRAPH)
            .map_err(|e| e.to_string())?;
        let mut weights = Weights::open(weights)?;
        let head_rows = weights.entries.get(HEAD_WEIGHT).map(|e| e.shape[0]);
        if head_rows != Some(vocab.tokens.len()) {
            return Err(format!(
                "the weights have {head_rows:?} outputs, the vocab {}",
                vocab.tokens.len()
            ));
        }
        let graph = proto.graph.as_mut().ok_or("the graph is missing")?;
        for tensor in &mut graph.initializer {
            // Too small for the export to leave empty (see
            // `scripts/export_ctc_graph.py`), they hold the Italian values:
            // refilled from the weights they are named after.
            if tensor.doc_string.is_empty() && weights.entries.contains_key(&tensor.name) {
                tensor.doc_string = tensor.name.clone();
            }
            if !tensor.doc_string.is_empty() {
                fill(tensor, &mut weights)?;
            }
        }
        drop(weights);
        resize_output(graph, vocab.tokens.len());
        let runner = match device {
            Device::Cpu => Runner::Tract(tract_plan(proto)?),
            Device::Gpu => gpu_runner(proto)?,
        };
        Ok(Self {
            runner: Arc::new(runner),
            vocab: Arc::new(vocab),
        })
    }

    /// The model of `language` on `device` loaded by an earlier call if
    /// still in use: it holds over a gigabyte, so it is not kept once every
    /// user is done.
    pub fn shared(
        weights: &Path,
        language: &'static Language,
        device: Device,
    ) -> Result<Arc<Self>, String> {
        type Loaded = Vec<((&'static str, Device), Weak<Model>)>;
        static LOADED: Mutex<Loaded> = Mutex::new(Vec::new());
        let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
        loaded.retain(|(_, model)| model.strong_count() > 0);
        let key = (language.code, device);
        if let Some(model) = loaded
            .iter()
            .find(|(k, _)| *k == key)
            .and_then(|(_, model)| model.upgrade())
        {
            return Ok(model);
        }
        let model = Arc::new(Self::load(weights, language, device)?);
        loaded.push((key, Arc::downgrade(&model)));
        Ok(model)
    }

    pub fn device(&self) -> Device {
        match *self.runner {
            Runner::Tract(_) => Device::Cpu,
            #[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
            Runner::Ort(_) => Device::Gpu,
        }
    }

    /// Logits `[frames][vocab]` of normalized 16 kHz samples.
    pub(crate) fn logits(&self, samples: Vec<f32>) -> Result<Vec<Vec<f32>>, String> {
        let width = self.vocab.tokens.len();
        let flat = match &*self.runner {
            Runner::Tract(plan) => tract_logits(plan, samples),
            #[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
            Runner::Ort(session) => ort_logits(session, samples),
        }?;
        Ok(flat.chunks(width).map(<[f32]>::to_vec).collect())
    }
}

fn tract_plan(proto: tract_onnx::pb::ModelProto) -> Result<Arc<TypedSimplePlan>, String> {
    let onnx = tract_onnx::onnx();
    onnx.model_for_proto_model(&proto)
        .and_then(|model| {
            drop(proto);
            let samples = model.symbols.sym("samples");
            model
                .with_input_fact(0, f32::fact(&[1.to_dim(), samples.to_dim()]).into())?
                .into_optimized()?
                .into_runnable()
        })
        .map_err(|e| e.to_string())
}

fn tract_logits(plan: &Arc<TypedSimplePlan>, samples: Vec<f32>) -> Result<Vec<f32>, String> {
    let len = samples.len();
    let run = || -> TractResult<Vec<f32>> {
        let input = tract_ndarray::Array2::from_shape_vec((1, len), samples)?;
        let outputs = plan.run(tvec![input.into_tensor().into()])?;
        Ok(outputs[0]
            .to_plain_array_view::<f32>()?
            .iter()
            .copied()
            .collect())
    };
    run().map_err(|e| e.to_string())
}

#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
fn gpu_runner(proto: tract_onnx::pb::ModelProto) -> Result<Runner, String> {
    use prost::Message;
    let bytes = proto.encode_to_vec();
    drop(proto);
    let session = crate::runtime::builder(true)?
        .commit_from_memory(&bytes)
        .map_err(|e| e.to_string())?;
    Ok(Runner::Ort(Mutex::new(session)))
}

#[cfg(not(any(feature = "parakeet-webgpu", feature = "parakeet-cuda")))]
fn gpu_runner(_: tract_onnx::pb::ModelProto) -> Result<Runner, String> {
    Err("built without a GPU backend".into())
}

#[cfg(any(feature = "parakeet-webgpu", feature = "parakeet-cuda"))]
fn ort_logits(
    session: &Mutex<ort::session::Session>,
    samples: Vec<f32>,
) -> Result<Vec<f32>, String> {
    let input = ort::value::Tensor::from_array((vec![1, samples.len()], samples))
        .map_err(|e| e.to_string())?;
    let mut session = session.lock().unwrap_or_else(|e| e.into_inner());
    let outputs = session
        .run(ort::inputs![input])
        .map_err(|e| e.to_string())?;
    let (_, logits) = outputs[0]
        .try_extract_tensor::<f32>()
        .map_err(|e| e.to_string())?;
    Ok(logits.to_vec())
}

fn fill(tensor: &mut TensorProto, weights: &mut Weights) -> Result<(), String> {
    let (shape, values) = weights.rebuild(&tensor.doc_string)?;
    if tensor.doc_string.contains("lm_head") && tensor.dims.len() == shape.len() {
        tensor.dims = shape.iter().map(|&d| d as i64).collect();
    }
    let dims: Vec<usize> = tensor.dims.iter().map(|&d| d as usize).collect();
    if dims != shape || tensor.data_type != FLOAT {
        return Err(format!(
            "{} is {dims:?}, its recipe {} gives {shape:?}",
            tensor.name, tensor.doc_string
        ));
    }
    tensor.raw_data = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    Ok(())
}

/// The logits' last axis, declared as wide as the Italian vocab.
fn resize_output(graph: &mut tract_onnx::pb::GraphProto, vocab: usize) {
    use tract_onnx::pb::tensor_shape_proto::dimension::Value;
    use tract_onnx::pb::type_proto::Value as Type;
    for output in &mut graph.output {
        if let Some(Type::TensorType(tensor)) =
            output.r#type.as_mut().and_then(|t| t.value.as_mut())
            && let Some(last) = tensor.shape.as_mut().and_then(|s| s.dim.last_mut())
        {
            last.value = Some(Value::DimValue(vocab as i64));
        }
    }
}

#[cfg(test)]
#[path = "tests/model.rs"]
mod tests;
