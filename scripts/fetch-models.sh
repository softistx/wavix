#!/usr/bin/env bash
# Downloads the models the agent runs (Silero VAD, about 2 MB; Parakeet TDT
# 0.6B v3 int8, about 670 MB) into ./models (gitignored) and checks
# each against its pinned SHA-256. Safe to re-run: a file that already matches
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
