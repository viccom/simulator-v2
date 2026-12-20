#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
HMI_ROOT="${HMI_ROOT:-$ROOT/../hmi-studio-v2}"
PLATFORM="${PLATFORM:-linux}"
JOBS="${JOBS:-2}"
case "$PLATFORM" in
  linux)
    OUT_ROOT="${OUT_ROOT:-$ROOT/demo-output/simulator-demo}"
    BINARY_DIR="$ROOT/target/release"
    BIN_EXT=""
    ;;
  windows)
    OUT_ROOT="${OUT_ROOT:-$ROOT/demo-output/simulator-demo-windows}"
    BINARY_DIR="$ROOT/target/x86_64-pc-windows-msvc/release"
    BIN_EXT=".exe"
    ;;
  *)
    echo "unsupported PLATFORM=$PLATFORM (expected linux or windows)" >&2
    exit 1
    ;;
esac
ZIP="${ZIP:-$OUT_ROOT.zip}"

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

echo "[demo] build simulator (rest+lua) and demo-host for $PLATFORM"
if [[ "$PLATFORM" == "windows" ]]; then
  if ! command -v cargo-xwin >/dev/null 2>&1; then
    echo "cargo-xwin not found; install it to build Windows packages" >&2
    exit 1
  fi
  cargo xwin build --release -j "$JOBS" --target x86_64-pc-windows-msvc -p simulator --no-default-features --features "rest,lua"
  cargo xwin build --release -j "$JOBS" --target x86_64-pc-windows-msvc -p demo-host
else
  cargo build --release -j "$JOBS" -p simulator --no-default-features --features "rest,lua"
  cargo build --release -j "$JOBS" -p demo-host
fi

cp "$BINARY_DIR/simulator$BIN_EXT" "$OUT_ROOT/bin/simulator$BIN_EXT"
cp "$BINARY_DIR/demo-host$BIN_EXT" "$OUT_ROOT/bin/demo-host$BIN_EXT"
cp "$ROOT/examples/plant-demo.yaml" "$OUT_ROOT/plant.yaml"
cp "$ROOT"/examples/scripts/plant_*.lua "$OUT_ROOT/scripts/"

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
echo "Open http://127.0.0.1:18080/hmi/ (Ctrl-C to stop)"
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
start "" http://127.0.0.1:18080/hmi/
RUNCMD

cat > "$OUT_ROOT/README.txt" <<'DEMO_README_EOF'
simulator-v2 + hmi-studio-v2 演示包
==================================

启动：
  Linux/macOS: ./run.sh
  Windows:     run.cmd
  浏览器打开:  http://127.0.0.1:18080/hmi/
  演示登录:    用户名 admin，密码任意非空

说明：
  - plant.yaml 和 scripts/*.lua 是因果模型；修改 Lua 后重启 simulator 即可，
    不需要重新编译 Rust。
  - web/hmi/ 是前端静态产物；替换该目录即可更新页面，不需要重新编译 Rust。
  - seed/ 是演示画面/场景数据；修改画面生成器后重新构建 HMI 并导出 seed 即可。
  - simulator 监听 127.0.0.1:28080，demo-host 监听 127.0.0.1:18080。
  - 仅用于演示，不包含认证、持久化和 AI 助手服务。
DEMO_README_EOF

(
  cd "$(dirname "$OUT_ROOT")"
  zip -qr "$(basename "$ZIP")" "$(basename "$OUT_ROOT")"
)
if command -v sha256sum >/dev/null 2>&1; then
  (cd "$(dirname "$ZIP")" && sha256sum "$(basename "$ZIP")" > "$(basename "$ZIP").sha256")
fi
echo "[demo] package: $ZIP"
ls -lh "$ZIP"
