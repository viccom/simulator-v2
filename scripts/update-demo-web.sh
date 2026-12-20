#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
HMI_ROOT="${HMI_ROOT:-$ROOT/../hmi-studio-v2}"
PKG="${1:-$ROOT/demo-output/simulator-demo}"
WITH_SEED=0
for arg in "${@:2}"; do
  [[ "$arg" == "--with-seed" ]] && WITH_SEED=1
done

if [[ ! -d "$PKG/web/hmi" ]]; then
  echo "demo package not found: $PKG/web/hmi" >&2
  exit 1
fi

echo "[demo] rebuild HMI static assets only (no Rust compile)"
npm --prefix "$HMI_ROOT" run build
cp -a "$HMI_ROOT/dist/." "$PKG/web/hmi/"
if [[ "$WITH_SEED" == "1" ]]; then
  node "$ROOT/scripts/export-hmi-seed.mjs" --hmi-root "$HMI_ROOT" --out "$PKG/seed"
fi
echo "[demo] updated $PKG/web/hmi (restart not required; refresh browser)"
