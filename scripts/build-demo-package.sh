#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
HMI_ROOT="${HMI_ROOT:-$ROOT/../hmi-studio-v2}"
PLATFORM="${PLATFORM:-linux}"
JOBS="${JOBS:-2}"

# Resolve cargo's output directory instead of hardcoding `target/`: a global
# `CARGO_TARGET_DIR` (or a per-package one) would silently break the copy step.
cargo_target_dir() {
  local manifest="$1"
  (cd "$(dirname "$manifest")" && cargo metadata --format-version 1 --no-deps 2>/dev/null \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
}

WORKSPACE_TARGET="$(cargo_target_dir "$ROOT/Cargo.toml")"
DESKTOP_CORE_TARGET="$(cargo_target_dir "$ROOT/apps/desktop-console/core/Cargo.toml")"
DESKTOP_SHELL_TARGET="$(cargo_target_dir "$ROOT/apps/desktop-console/src-tauri/Cargo.toml")"
if [[ -z "$WORKSPACE_TARGET" || -z "$DESKTOP_CORE_TARGET" || -z "$DESKTOP_SHELL_TARGET" ]]; then
  echo "cargo metadata failed; cannot resolve target directories" >&2
  exit 1
fi

case "$PLATFORM" in
  linux)
    OUT_ROOT="${OUT_ROOT:-$ROOT/demo-output/simulator-demo}"
    BINARY_DIR="$WORKSPACE_TARGET/release"
    BIN_EXT=""
    ;;
  windows)
    OUT_ROOT="${OUT_ROOT:-$ROOT/demo-output/simulator-demo-windows}"
    BINARY_DIR="$WORKSPACE_TARGET/x86_64-pc-windows-msvc/release"
    BIN_EXT=".exe"
    ;;
  *)
    echo "unsupported PLATFORM=$PLATFORM (expected linux or windows)" >&2
    exit 1
    ;;
esac
ZIP="${ZIP:-$OUT_ROOT.zip}"
# Normalize both paths before the final subshell changes directory. Relative
# `OUT_ROOT`/`ZIP` values otherwise make the archive step depend on where the
# caller happened to invoke the script from (and can create a nested path).
OUT_ROOT="$(realpath -m "$OUT_ROOT")"
ZIP="$(realpath -m "$ZIP")"

# "Delivered bytes == tested bytes": every copied binary must match the file
# cargo just produced.
verify_copy() {
  local src="$1" dst="$2"
  if command -v sha256sum >/dev/null 2>&1; then
    local a b
    a="$(sha256sum "$src" | cut -d' ' -f1)"
    b="$(sha256sum "$dst" | cut -d' ' -f1)"
    if [[ "$a" != "$b" ]]; then
      echo "sha256 mismatch after copy: $src != $dst" >&2
      exit 1
    fi
  fi
}

if [[ ! -f "$HMI_ROOT/package.json" ]]; then
  echo "hmi-studio-v2 not found at $HMI_ROOT (set HMI_ROOT=...)" >&2
  exit 1
fi
if [[ ! -d "$HMI_ROOT/node_modules" ]]; then
  echo "missing $HMI_ROOT/node_modules; run: npm --prefix \"$HMI_ROOT\" ci" >&2
  exit 1
fi
if ! command -v zip >/dev/null 2>&1; then
  echo "zip command not found" >&2
  exit 1
fi
if [[ -e "$OUT_ROOT" ]]; then
  echo "output already exists: $OUT_ROOT (set OUT_ROOT to a fresh path)" >&2
  exit 1
fi
if [[ -e "$ZIP" ]]; then
  echo "zip already exists: $ZIP (set ZIP to a fresh path)" >&2
  exit 1
fi

mkdir -p "$OUT_ROOT/bin" "$OUT_ROOT/web/hmi" "$OUT_ROOT/seed" "$OUT_ROOT/scripts"

echo "[demo] build hmi-studio-v2"
npm --prefix "$HMI_ROOT" run build
cp -a "$HMI_ROOT/dist/." "$OUT_ROOT/web/hmi/"

echo "[demo] export hmi seed"
node "$ROOT/scripts/export-hmi-seed.mjs" \
  --hmi-root "$HMI_ROOT" \
  --out "$OUT_ROOT/seed"

echo "[demo] build simulator (rest+lua+lua-io-serial) and demo-host for $PLATFORM"
if [[ "$PLATFORM" == "windows" ]]; then
  if ! command -v cargo-xwin >/dev/null 2>&1; then
    echo "cargo-xwin not found; install it to build Windows packages" >&2
    exit 1
  fi
  cargo xwin build --release -j "$JOBS" --target x86_64-pc-windows-msvc -p simulator --no-default-features --features "rest,lua,lua-io-serial"
  cargo xwin build --release -j "$JOBS" --target x86_64-pc-windows-msvc -p demo-host
  echo "[demo] build consolectl and the Tauri desktop shell for $PLATFORM"
  (cd apps/desktop-console/core && cargo xwin build --release -j "$JOBS" --target x86_64-pc-windows-msvc --bin consolectl)
  (cd apps/desktop-console/src-tauri && cargo xwin build --release -j "$JOBS" --target x86_64-pc-windows-msvc)
else
  cargo build --release -j "$JOBS" -p simulator --no-default-features --features "rest,lua,lua-io-serial"
  cargo build --release -j "$JOBS" -p demo-host
  echo "[demo] build consolectl for $PLATFORM"
  (cd apps/desktop-console/core && cargo build --release -j "$JOBS" --bin consolectl)
  echo "[demo] build the Tauri desktop shell for $PLATFORM (Ubuntu 24.04 container)"
  TAURI_TARGET_DIR="$DESKTOP_SHELL_TARGET" \
    "$ROOT/scripts/build-tauri-linux.sh" build --release -j "$JOBS" --locked
fi

cp "$BINARY_DIR/simulator$BIN_EXT" "$OUT_ROOT/bin/simulator$BIN_EXT"
verify_copy "$BINARY_DIR/simulator$BIN_EXT" "$OUT_ROOT/bin/simulator$BIN_EXT"
cp "$BINARY_DIR/demo-host$BIN_EXT" "$OUT_ROOT/bin/demo-host$BIN_EXT"
verify_copy "$BINARY_DIR/demo-host$BIN_EXT" "$OUT_ROOT/bin/demo-host$BIN_EXT"
if [[ "$PLATFORM" == "windows" ]]; then
  cp "$DESKTOP_CORE_TARGET/x86_64-pc-windows-msvc/release/consolectl.exe" "$OUT_ROOT/bin/consolectl.exe"
  verify_copy "$DESKTOP_CORE_TARGET/x86_64-pc-windows-msvc/release/consolectl.exe" "$OUT_ROOT/bin/consolectl.exe"
  cp "$DESKTOP_SHELL_TARGET/x86_64-pc-windows-msvc/release/desktop-console.exe" \
     "$OUT_ROOT/desktop-console.exe"
  verify_copy "$DESKTOP_SHELL_TARGET/x86_64-pc-windows-msvc/release/desktop-console.exe" "$OUT_ROOT/desktop-console.exe"
else
  cp "$DESKTOP_CORE_TARGET/release/consolectl" "$OUT_ROOT/bin/consolectl"
  verify_copy "$DESKTOP_CORE_TARGET/release/consolectl" "$OUT_ROOT/bin/consolectl"
  cp "$DESKTOP_SHELL_TARGET/release/desktop-console" "$OUT_ROOT/desktop-console"
  chmod +x "$OUT_ROOT/desktop-console"
  verify_copy "$DESKTOP_SHELL_TARGET/release/desktop-console" "$OUT_ROOT/desktop-console"
fi
cp "$ROOT/apps/desktop-console/console.demo.toml" "$OUT_ROOT/console.toml"
cp "$ROOT/docs/demo-agent-guide.md" "$OUT_ROOT/AGENTS.md"
cp "$ROOT/examples/plant-demo.yaml" "$OUT_ROOT/plant.yaml"
cp "$ROOT"/examples/scripts/plant_demo.lua "$ROOT"/examples/scripts/pv_model.lua "$OUT_ROOT/scripts/"

cat > "$OUT_ROOT/run.sh" <<'RUNSH'
#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
SIM_PID=""
HOST_PID=""
cleanup() {
  [[ -n "$SIM_PID" ]] && kill "$SIM_PID" 2>/dev/null || true
  [[ -n "$HOST_PID" ]] && kill "$HOST_PID" 2>/dev/null || true
}
trap cleanup EXIT INT TERM
./bin/simulator run plant.yaml > simulator.log 2>&1 &
SIM_PID=$!
./bin/demo-host --bind 127.0.0.1:18080 --sim http://127.0.0.1:28080 \
  --hmi-dir web/hmi --seed-dir seed > demo-host.log 2>&1 &
HOST_PID=$!
sleep 1
echo "Open http://127.0.0.1:18080/ (HMI: /hmi/ · simulator console: /simulator/ · Ctrl-C to stop)"
while kill -0 "$SIM_PID" 2>/dev/null && kill -0 "$HOST_PID" 2>/dev/null; do
  sleep 1
done
RUNSH
chmod +x "$OUT_ROOT/run.sh"

cat > "$OUT_ROOT/run.cmd" <<'RUNCMD'
@echo off
cd /d "%~dp0"
start "" /B cmd /C "bin\simulator.exe run plant.yaml > simulator.log 2>&1"
start "" /B cmd /C "bin\demo-host.exe --bind 127.0.0.1:18080 --sim http://127.0.0.1:28080 --hmi-dir web\hmi --seed-dir seed > demo-host.log 2>&1"
timeout /t 2 >nul
start "" http://127.0.0.1:18080/
RUNCMD

cat > "$OUT_ROOT/README.txt" <<'DEMO_README_EOF'
simulator-v2 + hmi-studio-v2 演示包
==================================

启动：
  Linux/macOS: ./run.sh
  Windows:     run.cmd
  浏览器打开:  http://127.0.0.1:18080/
  HMI 演示:    http://127.0.0.1:18080/hmi/
  Simulator:   http://127.0.0.1:18080/simulator/
  演示登录:    POST /api/v1/user/login（等价 /api/gw/login），必须带 JSON body:
               curl -X POST http://127.0.0.1:18080/api/v1/user/login \
                 -H 'content-type: application/json' \
                 -d '{"user_id":"admin","pass":"任意非空"}'
               失败响应取决于请求前提：
                 - 不带 Content-Type + 空 body -> 415 Unsupported Media Type（Json 提取器在 handler 前拒绝）
                 - Content-Type: application/json + 空 body -> 400 EOF while parsing a value at line 1 column 0
                 - Content-Type: application/json + {} 或 user_id/pass 为空 -> 401 invalid user or password

说明：
  - plant.yaml 和 scripts/*.lua 是因果模型；修改 Lua 后重启 simulator 即可，
    不需要重新编译 Rust。
  - 演示包只保留两个因果画面：净水工艺 plant-demo、光伏光储 solar-pv。
  - web/hmi/ 是前端静态产物；替换该目录即可更新页面，不需要重新编译 Rust。
  - seed/ 是演示画面/场景数据；修改画面生成器后重新构建 HMI 并导出 seed 即可。
  - simulator 监听 127.0.0.1:28080，demo-host 监听 127.0.0.1:18080。
  - 仅用于演示，不包含认证、持久化和 AI 助手服务。
  - 本包已编入 Lua 客户端通讯（TCP/UDP/串口）。默认关闭；在 plant.yaml 的
    lua.io.enable 打开后，scripts/*.lua 可用 ctx.io 发起 client 通讯，
    详见包根 AGENTS.md §3.2.1。

AI Agent 二次开发：
  先读包根 AGENTS.md：说明本包内可改的数据/配置（plant.yaml、scripts/*.lua、
  seed/screens|symbols、console.toml）、不可改的编译产物，以及能/不能开发的功能边界。

桌面控制台（推荐）：
  Windows：双击 desktop-console.exe。
  Linux：  ./desktop-console（需要图形桌面；无界面服务器用 ./run.sh 或 consolectl）。
  它会按 console.toml 的依赖顺序拉起后台服务，
  就绪后在应用内窗口打开 Web 入口（不调用系统浏览器）。
  - 关闭窗口不会停止服务（console.toml 的 close_behavior = "keep"），
    需要停止请点窗口里的「停止全部」，或把 close_behavior 改成 "stop"。
  - 同一时刻只用一种启动方式：desktop-console（或 .exe） / run.cmd / run.sh，不要同时用。
  - console.toml 里所有相对路径都相对于该文件所在目录，整包可任意搬动。

命令行编排（Windows / Linux 通用，适合脚本和排障）：
  ./bin/consolectl [--config console.toml] status [--json] | start [id...] | stop [id...] | snapshot

系统要求：
  Windows 10 1803+（WebView2 Runtime 系统自带）。更老的系统用 run.cmd + 浏览器。
  Linux 桌面壳基线：Ubuntu 24.04，需要图形会话和 WebKitGTK 4.1/GTK3 运行库。
  Debian/Ubuntu 目标机可安装：
    sudo apt install libwebkit2gtk-4.1-0 libjavascriptcoregtk-4.1-0 \
      libgtk-3-0t64 libsoup-3.0-0 libglib2.0-0t64 librsvg2-2 \
      libayatana-appindicator3-1 libxdo3
  包内不捆绑这些系统运行库；无 DISPLAY/Wayland 的服务器请用 run.sh 或 consolectl。
DEMO_README_EOF

(
  cd "$(dirname "$OUT_ROOT")"
  zip -qr "$ZIP" "$(basename "$OUT_ROOT")"
)
if command -v sha256sum >/dev/null 2>&1; then
  (cd "$(dirname "$ZIP")" && sha256sum "$(basename "$ZIP")" > "$(basename "$ZIP").sha256")
fi
echo "[demo] package: $ZIP"
ls -lh "$ZIP"
