#!/usr/bin/env bash
# Downloads the models the agent runs into ./models (gitignored) and checks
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
)

sha() { if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi; }

for entry in "${models[@]}"; do
  IFS='|' read -r name url want licence <<<"$entry"
  target="$dir/$name"
  if [[ -f "$target" && "$(sha "$target")" == "$want" ]]; then
    echo "ok       $name"
    continue
  fi
  echo "fetching $name ($licence)"
  tmp="$(mktemp "$dir/.$name.XXXXXX")"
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
