//! The model: the graph in `model/`, its weights from the downloaded
//! safetensors file.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use serde::Deserialize;
use tract_onnx::pb::TensorProto;
use tract_onnx::prelude::*;

const GRAPH: &[u8] = include_bytes!("../model/xlsr-53-italian.onnx");

/// `<pad>`, `<s>`, `</s>`, `<unk>`, then the word delimiter `|`: the model's
/// vocab.json in id order.
pub(crate) const VOCAB: [&str; 44] = [
    "", "", "", "", "|", "'", "-", "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m",
    "n", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x", "y", "z", "à", "á", "è", "é", "ì", "í",
    "ò", "ó", "ù", "ú", "š",
];
pub(crate) const BLANK: usize = 0;
pub(crate) const DELIMITER: usize = 4;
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

pub(crate) type Plan = Arc<TypedSimplePlan>;

/// The model ready to run, shareable across threads.
#[derive(Clone)]
pub struct Model {
    pub(crate) plan: Plan,
}

impl Model {
    /// `weights`: the model.safetensors of `crate::download::WEIGHTS`.
    pub fn load(weights: &Path) -> Result<Self, String> {
        let onnx = tract_onnx::onnx();
        let mut proto = onnx
            .proto_model_for_read(&mut &*GRAPH)
            .map_err(|e| e.to_string())?;
        let mut weights = Weights::open(weights)?;
        let graph = proto.graph.as_mut().ok_or("the graph is missing")?;
        for tensor in graph
            .initializer
            .iter_mut()
            .filter(|t| !t.doc_string.is_empty())
        {
            fill(tensor, &mut weights)?;
        }
        drop(weights);
        let plan = onnx
            .model_for_proto_model(&proto)
            .and_then(|model| {
                drop(proto);
                let samples = model.symbols.sym("samples");
                model
                    .with_input_fact(0, f32::fact(&[1.to_dim(), samples.to_dim()]).into())?
                    .into_optimized()?
                    .into_runnable()
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { plan })
    }

    /// The model loaded by an earlier call if still in use: it holds over a
    /// gigabyte, so it is not kept once every user is done.
    pub fn shared(weights: &Path) -> Result<Arc<Self>, String> {
        static LOADED: Mutex<Weak<Model>> = Mutex::new(Weak::new());
        let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(model) = loaded.upgrade() {
            return Ok(model);
        }
        let model = Arc::new(Self::load(weights)?);
        *loaded = Arc::downgrade(&model);
        Ok(model)
    }

    /// Logits `[frames][VOCAB.len()]` of normalized 16 kHz samples.
    pub(crate) fn logits(&self, samples: Vec<f32>) -> Result<Vec<Vec<f32>>, String> {
        let len = samples.len();
        let run = || -> TractResult<Vec<Vec<f32>>> {
            let input = tract_ndarray::Array2::from_shape_vec((1, len), samples)?;
            let outputs = self.plan.run(tvec![input.into_tensor().into()])?;
            let logits = outputs[0].to_plain_array_view::<f32>()?;
            Ok(logits
                .outer_iter()
                .flat_map(|batch| {
                    batch
                        .outer_iter()
                        .map(|row| row.iter().copied().collect())
                        .collect::<Vec<_>>()
                })
                .collect())
        };
        run().map_err(|e| e.to_string())
    }
}

fn fill(tensor: &mut TensorProto, weights: &mut Weights) -> Result<(), String> {
    let (shape, values) = weights.rebuild(&tensor.doc_string)?;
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

#[cfg(test)]
#[path = "tests/model.rs"]
mod tests;
