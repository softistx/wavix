#!/usr/bin/env bash
# Downloads the models the agent runs (Silero VAD, about 2 MB; Parakeet TDT
# 0.6B v3 int8, about 670 MB; the Piper French voice, about 63 MB; Kokoro-82M
# v1.0 int8 with its English voice, about 93 MB) into ./models (gitignored)
# and checks each against its pinned SHA-256. Safe to re-run: a file that already matches
# is left alone.
#
#   scripts/fetch-models.sh [models-dir]
set -euo pipefail

dir="${1:-$(cd "$(dirname "$0")/.." && pwd)/models}"
mkdir -p "$dir"

# name | url | sha256 | licence
models=(
  "silero_vad.onnx|https://github.com/snakers4/silero-vad/raw/v5.1.2/src/silero_vad/data/silero_vad.onnx|2623a2953f6ff3d2c1e61740c6cdb7168133479b267dfef114a4a3cc5bdd788f|MIT (snakers4/silero-vad v5.1.2)"
  "parakeet-tdt-0.6b-v3/nemo128.onnx|https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce/nemo128.onnx|a9fde1486ebfcc08f328d75ad4610c67835fea58c73ba57e3209a6f6cf019e9f|CC BY 4.0 (NVIDIA parakeet-tdt-0.6b-v3, ONNX export by istupakov, attribution in crates/wavix-agent/fixtures/README.md)"
  "parakeet-tdt-0.6b-v3/encoder-model.int8.onnx|https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce/encoder-model.int8.onnx|6139d2fa7e1b086097b277c7149725edbab89cc7c7ae64b23c741be4055aff09|CC BY 4.0 (NVIDIA parakeet-tdt-0.6b-v3, ONNX export by istupakov, attribution in crates/wavix-agent/fixtures/README.md)"
  "parakeet-tdt-0.6b-v3/decoder_joint-model.int8.onnx|https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce/decoder_joint-model.int8.onnx|eea7483ee3d1a30375daedc8ed83e3960c91b098812127a0d99d1c8977667a70|CC BY 4.0 (NVIDIA parakeet-tdt-0.6b-v3, ONNX export by istupakov, attribution in crates/wavix-agent/fixtures/README.md)"
  "parakeet-tdt-0.6b-v3/vocab.txt|https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce/vocab.txt|d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d|CC BY 4.0 (NVIDIA parakeet-tdt-0.6b-v3, ONNX export by istupakov, attribution in crates/wavix-agent/fixtures/README.md)"
  "piper/fr_FR-siwis-medium.onnx|https://huggingface.co/rhasspy/piper-voices/resolve/b9110752e0ab85cfcf6fc4606b9a08df4c5c1c25/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx|b1d946fd68d0347155fa59bce0a018924abbef3c1561181db45ca463d83963ef|CC BY 4.0 (SIWIS dataset, University of Edinburgh; Piper voice fr_FR-siwis-medium by rhasspy, commercial use allowed with attribution, see crates/wavix-agent/fixtures/README.md)"
  "piper/fr_FR-siwis-medium.onnx.json|https://huggingface.co/rhasspy/piper-voices/resolve/b9110752e0ab85cfcf6fc4606b9a08df4c5c1c25/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx.json|3b3efdbcdcae930c40d8255527170ec5c87bf05e510b67f53d75fd028df40f43|CC BY 4.0 (SIWIS dataset, University of Edinburgh; Piper voice fr_FR-siwis-medium by rhasspy, commercial use allowed with attribution, see crates/wavix-agent/fixtures/README.md)"
  "kokoro-82m-v1.0/model_quantized.onnx|https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/onnx/model_quantized.onnx|fbae9257e1e05ffc727e951ef9b9c98418e6d79f1c9b6b13bd59f5c9028a1478|Apache-2.0 (Kokoro-82M v1.0 by hexgrad, ONNX export by onnx-community, see crates/wavix-agent/fixtures/README.md)"
  "kokoro-82m-v1.0/tokenizer.json|https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/tokenizer.json|77a02c8e164413299b4b4c403b14f8e0e1c1b727db4d46a09d6327b861060a34|Apache-2.0 (Kokoro-82M v1.0 by hexgrad, ONNX export by onnx-community, see crates/wavix-agent/fixtures/README.md)"
  "kokoro-82m-v1.0/voices/af_heart.bin|https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/af_heart.bin|d583ccff3cdca2f7fae535cb998ac07e9fcb90f09737b9a41fa2734ec44a8f0b|Apache-2.0 (Kokoro-82M v1.0 by hexgrad, ONNX export by onnx-community, see crates/wavix-agent/fixtures/README.md)"
)

sha() { if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi; }

for entry in "${models[@]}"; do
  IFS='|' read -r name url want licence <<<"$entry"
  target="$dir/$name"
  mkdir -p "$(dirname "$target")"
  if [[ -f "$target" && "$(sha "$target")" == "$want" ]]; then
    echo "ok       $name"
    continue
  fi
  echo "fetching $name ($licence)"
  tmp="$(mktemp "$(dirname "$target")/.$(basename "$name").XXXXXX")"
  trap 'rm -f "$tmp"' EXIT
  curl -fsSL --retry 3 -o "$tmp" "$url"
  got="$(sha "$tmp")"
  if [[ "$got" != "$want" ]]; then
    echo "error: $name has sha256 $got, expected $want" >&2
    exit 1
  fi
  mv "$tmp" "$target"
  trap - EXIT
  echo "ok       $name"
done
