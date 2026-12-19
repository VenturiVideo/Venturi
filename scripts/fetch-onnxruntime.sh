#!/bin/bash
# Downloads ONNX Runtime and its WebGPU plugin, which a build with the
# parakeet-webgpu feature loads at run time. Microsoft's builds, not ort's:
# those need a CPU with BMI2.
#
# Usage: scripts/fetch-onnxruntime.sh <dir>
set -euo pipefail

# At least the api-* feature of ort in crates/vv-transcribe/Cargo.toml.
ORT_VERSION="1.31.0"
ORT_SHA256="cc5c72baf5ae5c8238a6841f0897227be2d02826b9cf98eaf02fdefaeeb03a57"
WEBGPU_VERSION="0.6.0"
WEBGPU_SHA256="791d991f2779ae23cdd273d4689413e798080cfa4b736012ec53da8cd14a7c79"
WEBGPU_URL="https://files.pythonhosted.org/packages/98/57/656e7b4071d754674fc9f749bcd9dc0229efc685b084ca71932a34d7cad4/onnxruntime_ep_webgpu-$WEBGPU_VERSION-py3-none-manylinux_2_28_x86_64.whl"

if [ "$(uname -sm)" != "Linux x86_64" ]; then
    echo "no ONNX Runtime is pinned for $(uname -sm)" >&2
    exit 1
fi

mkdir -p "$1"
DEST="$(cd "$1" && pwd)"
STAMP="$DEST/.onnxruntime-stamp"
manifest() {
    printf '# %s %s\n' "$ORT_SHA256" "$WEBGPU_SHA256"
    sha256sum libonnxruntime.so libonnxruntime_providers_webgpu.so \
        ThirdPartyNotices-onnxruntime-webgpu.txt ThirdPartyNotices-onnxruntime.txt
}
# Older stamps listed the notices in the locale's glob order.
if [ -f "$STAMP" ] &&
    CURRENT="$(cd "$DEST" && manifest 2>/dev/null | LC_ALL=C sort)" &&
    [ "$CURRENT" = "$(LC_ALL=C sort "$STAMP")" ]; then
    exit 0
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
cd "$TMP"
ORT="onnxruntime-linux-x64-$ORT_VERSION"
curl -fsSL --retry 3 -o ort.tgz \
    "https://github.com/microsoft/onnxruntime/releases/download/v$ORT_VERSION/$ORT.tgz"
curl -fsSL --retry 3 -o webgpu.whl "$WEBGPU_URL"
sha256sum -c --quiet <<EOF
$ORT_SHA256  ort.tgz
$WEBGPU_SHA256  webgpu.whl
EOF

tar -xzf ort.tgz
if command -v unzip >/dev/null; then
    unzip -q webgpu.whl -d webgpu
else
    python3 -m zipfile -e webgpu.whl webgpu
fi
# Written back last: an interrupted update is not taken for a complete one.
rm -f "$STAMP"
install -m644 "$ORT/lib/libonnxruntime.so.$ORT_VERSION" "$DEST/libonnxruntime.so"
install -m644 webgpu/onnxruntime_ep_webgpu/libonnxruntime_providers_webgpu.so "$DEST/"
install -m644 "$ORT/ThirdPartyNotices.txt" "$DEST/ThirdPartyNotices-onnxruntime.txt"
install -m644 webgpu/*.dist-info/licenses/ThirdPartyNotices.txt \
    "$DEST/ThirdPartyNotices-onnxruntime-webgpu.txt"
cd "$DEST"
manifest > "$STAMP.new"
mv "$STAMP.new" "$STAMP"
