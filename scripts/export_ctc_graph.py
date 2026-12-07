#!/usr/bin/env python3
"""Exports the graph of the transcription model, without its weights:
crates/vv-transcribe/model/xlsr-53-italian.onnx.

The weights (1.2 GB) are not in the repository: Venturi downloads the
model's model.safetensors from Hugging Face and rebuilds every initializer
left empty here from the recipe in its doc_string: `name`, `transpose(name)`
or `weight_norm(g,v)`, names of tensors in the file. The export folds
constants (the unfolded graph gives tract wrong shapes), which is why the
weights end up transposed or combined. The result is checked against
PyTorch with the weights rebuilt the same way.

Usage (in a venv with torch, transformers, onnx, onnxruntime and numpy):
    scripts/export_ctc_graph.py model.safetensors crates/vv-transcribe/model/xlsr-53-italian.onnx
model.safetensors must be the file of REVISION below.
"""
import json
import struct
import sys

import numpy as np
import onnx
import onnxruntime as ort
import torch
from onnx import numpy_helper
from transformers import Wav2Vec2ForCTC

REPO = "jonatasgrosman/wav2vec2-large-xlsr-53-italian"
# refs/pr/1, the only revision with a safetensors file.
REVISION = "de6aed5a086b6713798c76a93bc53c73ca1e02b6"
MIN_SIZE = 1024

src, dst = sys.argv[1], sys.argv[2]

with open(src, "rb") as f:
    size = struct.unpack("<Q", f.read(8))[0]
    header = json.loads(f.read(size))
    data = f.read()
header.pop("__metadata__", None)
weights = {
    name: np.frombuffer(data[h["data_offsets"][0]:h["data_offsets"][1]], dtype=np.float32).reshape(h["shape"])
    for name, h in header.items()
}


def weight_norm(g, v):
    """torch.nn.utils.weight_norm(dim=2), as wav2vec2's positional convolution."""
    return g * v / np.sqrt((v.astype(np.float64) ** 2).sum(axis=(0, 1), keepdims=True)).astype(np.float32)


def rebuild(recipe):
    if recipe.startswith("transpose("):
        return weights[recipe[10:-1]].T
    if recipe.startswith("weight_norm("):
        g, v = recipe[12:-1].split(",")
        return weight_norm(weights[g], weights[v])
    return weights[recipe]


by_shape = {}
for name, w in weights.items():
    by_shape.setdefault(w.shape, []).append(("{}", name))
    if w.ndim == 2:
        by_shape.setdefault(w.T.shape, []).append(("transpose({})", name))


def recipe_of(array):
    for pattern, name in by_shape.get(array.shape, []):
        recipe = pattern.format(name)
        if np.array_equal(rebuild(recipe), array):
            return recipe
    g = next(n for n in weights if n.endswith("pos_conv_embed.conv.weight_g"))
    recipe = f"weight_norm({g},{g[:-1]}v)"
    if array.shape == weights[g[:-1] + "v"].shape and np.allclose(rebuild(recipe), array, atol=1e-4):
        return recipe
    return None


model = Wav2Vec2ForCTC.from_pretrained(REPO, revision=REVISION, use_safetensors=True).eval()
audio = torch.from_numpy(np.random.default_rng(0).standard_normal((1, 16000 * 4)).astype(np.float32))
with torch.no_grad():
    torch.onnx.export(model, (audio,), dst, input_names=["audio"], output_names=["logits"],
                      dynamic_axes={"audio": {1: "samples"}, "logits": {1: "frames"}},
                      opset_version=17, dynamo=False)

graph_model = onnx.load(dst)
emptied = 0
for tensor in graph_model.graph.initializer:
    array = numpy_helper.to_array(tensor)
    if array.size < MIN_SIZE or array.dtype != np.float32:
        continue
    recipe = recipe_of(array)
    assert recipe, f"{tensor.name} {array.shape} comes from no tensor of the file"
    tensor.doc_string = recipe
    tensor.ClearField("raw_data")
    tensor.ClearField("float_data")
    emptied += 1
print(f"{emptied} initializers emptied")
onnx.save(graph_model, dst)

filled = onnx.load(dst)
for tensor in filled.graph.initializer:
    if tensor.doc_string:
        tensor.CopyFrom(numpy_helper.from_array(np.ascontiguousarray(rebuild(tensor.doc_string)), tensor.name))
session = ort.InferenceSession(filled.SerializeToString(), providers=["CPUExecutionProvider"])
audio = np.random.default_rng(1).standard_normal((1, 16000 * 7)).astype(np.float32)
with torch.no_grad():
    expected = model(torch.from_numpy(audio)).logits.numpy()
got = session.run(None, {"audio": audio})[0]
print(f"max |onnx - torch| = {np.abs(got - expected).max():.2e}")
assert got.shape == expected.shape and (got.argmax(-1) == expected.argmax(-1)).all()
