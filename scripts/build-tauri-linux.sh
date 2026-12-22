#!/usr/bin/env bash
set -euo pipefail

# Build the Linux Tauri shell in an Ubuntu 24.04 container.  The build host
# only needs Docker and the host Rust toolchain; WebKitGTK/GTK are not required
# on the host and the resulting binary deliberately keeps its dynamic runtime
# dependencies on those libraries.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MANIFEST="${TAURI_MANIFEST:-$ROOT/apps/desktop-console/src-tauri/Cargo.toml}"
IMAGE="${TAURI_LINUX_IMAGE:-simulator-v2-tauri-linux:latest}"
DOCKERFILE="$ROOT/scripts/docker/tauri-linux.Dockerfile"
CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"

if [[ ! -f "$MANIFEST" ]]; then
  echo "missing Tauri manifest: $MANIFEST" >&2
  exit 1
fi
if [[ ! -x "$CARGO_HOME/bin/cargo" ]]; then
  echo "cargo not found at $CARGO_HOME/bin/cargo (set CARGO_HOME)" >&2
  exit 1
fi
if [[ ! -d "$RUSTUP_HOME/toolchains" ]]; then
  echo "rustup toolchains not found at $RUSTUP_HOME (set RUSTUP_HOME)" >&2
  exit 1
fi

TARGET_DIR="${TAURI_TARGET_DIR:-}"
if [[ -z "$TARGET_DIR" ]]; then
  TARGET_DIR="$(cd "$(dirname "$MANIFEST")" && "$CARGO_HOME/bin/cargo" metadata \
    --format-version 1 --no-deps 2>/dev/null \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
fi
if [[ -z "$TARGET_DIR" ]]; then
  echo "cargo metadata failed; cannot resolve target directory" >&2
  exit 1
fi

if [[ $# -eq 0 ]]; then
  set -- build --release
fi

BUILD_MODE="${TAURI_LINUX_BUILD:-docker}"
if [[ "$BUILD_MODE" == "host" ]]; then
  if ! pkg-config --exists webkit2gtk-4.1 javascriptcoregtk-4.1 gtk+-3.0; then
    echo "host WebKitGTK/GTK development libraries are missing" >&2
    echo "use the default Docker build, or install libwebkit2gtk-4.1-dev libgtk-3-dev" >&2
    exit 1
  fi
  echo "[tauri-linux] host cargo $* (target: $TARGET_DIR)"
  exec "$CARGO_HOME/bin/cargo" "$@" \
    --manifest-path "$MANIFEST" \
    --target-dir "$TARGET_DIR"
fi
if [[ "$BUILD_MODE" != "docker" ]]; then
  echo "unsupported TAURI_LINUX_BUILD=$BUILD_MODE (expected docker or host)" >&2
  exit 1
fi
if ! command -v docker >/dev/null 2>&1; then
  echo "docker not found; install Docker or set TAURI_LINUX_BUILD=host" >&2
  exit 1
fi

# Always run the image build: Docker's layer cache makes an unchanged
# Dockerfile cheap, while a changed dependency list cannot silently keep an old
# image around.  `--network host` is intentionally not used; the build must work
# with the normal Docker network and the host's cargo registry cache.
echo "[tauri-linux] building image $IMAGE"
docker build \
  --tag "$IMAGE" \
  --file "$DOCKERFILE" \
  "$ROOT/scripts/docker"

MOUNTS=(
  --volume "$ROOT:$ROOT"
  --volume "$CARGO_HOME:$CARGO_HOME"
  --volume "$RUSTUP_HOME:$RUSTUP_HOME"
)
# A global CARGO_TARGET_DIR may live outside the source tree; mount it too.
if [[ "$TARGET_DIR" != "$ROOT"/* && "$TARGET_DIR" != "$ROOT" ]]; then
  mkdir -p "$TARGET_DIR"
  MOUNTS+=(--volume "$TARGET_DIR:$TARGET_DIR")
fi

echo "[tauri-linux] cargo $* (target: $TARGET_DIR)"
docker run --rm \
  --user "$(id -u):$(id -g)" \
  --env HOME=/tmp \
  --env CARGO_HOME="$CARGO_HOME" \
  --env RUSTUP_HOME="$RUSTUP_HOME" \
  --env PATH="$CARGO_HOME/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" \
  "${MOUNTS[@]}" \
  --workdir "$(dirname "$MANIFEST")" \
  "$IMAGE" \
  "$CARGO_HOME/bin/cargo" "$@" \
  --manifest-path "$MANIFEST" \
  --target-dir "$TARGET_DIR"
