#!/usr/bin/env python3
"""simulator-v2 容量压测工装（开箱可用）。

口径权威源 = `docs/architecture.md` §7.5：**1000 设备 × 100 点、每秒每点都产生新值
= 100,000 点·变化/秒 = 1 轮/秒**（`tick_ms: 1000`）。压力档 `tick_ms: 100` = 10 轮/秒
= 目标的 10 倍，**不是**达标口径（D103 曾把压力档误当目标档，本节按订正后的口径）。

    ./bench.py list
    ./bench.py smoke
    ./bench.py run --group core
    ./bench.py run --scene lua-full-target
    ./bench.py fixture --protocol iec104          # 为仓内已验证主站生成夹具 + 打印命令

测法要点（全部照 verification.md D103/D104/D105 的订正口径）：
- CPU 用 **`simulant-tick` 线程级** `schedstat` run_time 差分 ÷ `simulator_ticks_total`
  差分（不是进程级 `ps pcpu`，两者在纯仿真档接近但不等价，跨档比较必须统一）；
- 点级变化用 REST 两次快照**逐点比对**实测，不靠"脚本写了多少"推算；
- 泄漏判定：采样窗口内 RSS/threads/fds 是否继续增长；
- 脚本停摆：扫描 stderr 日志（`instruction limit` / `degraded`），`hook_instr_limit`
  默认 1,000,000 撑不住每轮写 98+ 的脚本，夹具生成器已显式抬高到 10,000,000。

结果只写 `--out-root`（默认 /tmp），**不入库**。
"""
from __future__ import annotations

import argparse
import json
import os
import signal
import statistics
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
DEFAULT_BIN = ROOT / "target" / "release" / "simulator"
GEN = HERE / "gen_fixture.py"
SCENARIOS = HERE / "scenarios.json"
TICK_THREAD = "simulant-tick"

# 可生成的协议面清单以生成器的 DRIVER_OPTIONS 为唯一事实源；这里再抄一份必然漂移
# （bench 曾长期接受已被生成器移除的 --protocol iec101，直到子进程才报错）。
sys.path.insert(0, str(HERE))
from gen_fixture import DRIVER_OPTIONS  # noqa: E402


def eprint(*a):
    print(*a, file=sys.stderr)


# ---------------- 采样原语 ----------------

def metrics(port: int) -> dict:
    """按 `name{labels}` 原样建键（不合并 label——`simulator_writes_total` 的
    ok/rejected 两族必须分开读），另提供按名字前缀求和的 .total()。"""
    with urllib.request.urlopen(f"http://127.0.0.1:{port}/metrics", timeout=30) as r:
        text = r.read().decode()
    series = {}
    for line in text.splitlines():
        if line.startswith("simulator_") and " " in line:
            key, _, val = line.rpartition(" ")
            try:
                series[key] = float(val)
            except ValueError:
                pass
    return series


def total(series: dict, name: str) -> float:
    """同名所有 label 序列求和（用于无 label 的 ticks_total 等）。"""
    prefix = name + "{"
    return sum(v for k, v in series.items() if k == name or k.startswith(prefix))


def labeled(series: dict, name: str, label: str, value: str) -> float:
    key = f"{name}{{{label}=\"{value}\"}}"
    return series.get(key, 0.0)


def device_values(port: int, device: str) -> dict:
    url = f"http://127.0.0.1:{port}/api/v1/devices/{device}/values"
    with urllib.request.urlopen(url, timeout=30) as r:
        return json.load(r)["values"]


def find_tick_tid(pid: int) -> int | None:
    task = Path(f"/proc/{pid}/task")
    for tid in task.iterdir():
        try:
            if (tid / "comm").read_text().strip() == TICK_THREAD:
                return int(tid.name)
        except OSError:
            continue
    return None


def thread_cpu_ms(pid: int, tid: int) -> float:
    """schedstat 第 1 字段 = run_time（纳秒）。"""
    parts = Path(f"/proc/{pid}/task/{tid}/schedstat").read_text().split()
    return int(parts[0]) / 1e6


def proc_rss_mib(pid: int) -> float:
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        if line.startswith("VmRSS:"):
            return int(line.split()[1]) / 1024
    return 0.0


def proc_counts(pid: int) -> tuple[int, int]:
    threads = len(list(Path(f"/proc/{pid}/task").iterdir()))
    fds = len(list(Path(f"/proc/{pid}/fd").iterdir()))
    return threads, fds


# ---------------- 进程生命周期 ----------------

def start(binary: Path, plant: Path, log_path: Path) -> subprocess.Popen:
    """必须用**绝对路径**的 plant 文件：相对路径会让 `scripts_root` 解析基准为空目录，
    进程以 `io error: No such file or directory` 退出（本工装实测踩坑）。"""
    log = open(log_path, "wb")
    proc = subprocess.Popen([str(binary), "run", str(plant.resolve())],
                            stdout=log, stderr=subprocess.STDOUT,
                            start_new_session=True)
    return proc, log


def wait_ready(proc: subprocess.Popen, log_path: Path, timeout: int = 120) -> int:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"simulator exited early (code {proc.returncode}): "
                               f"{log_path.read_text(errors='replace')[-400:]}")
        text = log_path.read_text(errors="replace")
        if "[simulator] ready:" in text:
            for line in text.splitlines():
                if "rest listening on" in line:
                    return int(line.rsplit(":", 1)[1])
            raise RuntimeError("ready 行出现但没有 REST 监听行（rest.enabled 未开？）")
        time.sleep(0.2)
    raise RuntimeError(f"simulator not ready in {timeout}s")


def stop(proc: subprocess.Popen, log) -> None:
    """SIGTERM 走 runner 的优雅关闭；`tick_ms` 很大时 `stop()` 会等一个完整 tick，
    所以超时给足（D107 教训：tick_ms 设 60s 会让停机看起来像卡死）。"""
    if proc.poll() is None:
        try:
            os.killpg(os.getpgid(proc.pid), signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            proc.wait(timeout=30)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(os.getpgid(proc.pid), signal.SIGKILL)
            except ProcessLookupError:
                pass
            proc.wait(timeout=10)
    log.close()


# ---------------- 场景执行 ----------------

def changed_point_ratio(samples_a: dict, samples_b: dict) -> tuple[int, int]:
    """逐点比对新值出现率（B 相对 A 不同的点数, 参与比对的点数）。"""
    common = set(samples_a) & set(samples_b)
    changed = 0
    for key in common:
        if samples_a[key].get("value") != samples_b[key].get("value"):
            changed += 1
    return changed, len(common)


def scan_log(path: Path) -> dict:
    text = path.read_text(errors="replace")
    return {
        "instruction_limit_lines": text.count("instruction limit"),
        "degraded_lines": text.count("degraded"),
        "error_lines": sum(1 for line in text.splitlines() if " ERROR " in line),
    }


def run_scene(scene: dict, binary: Path, out_root: Path) -> dict:
    scene_dir = out_root / scene["name"]
    scene_dir.mkdir(parents=True, exist_ok=True)
    plant = scene_dir / "plant.yaml"
    gen = [sys.executable, str(GEN), "--kind", scene["kind"], "--out", str(plant),
           "--devices", str(scene["devices"]), "--points", str(scene["points"]),
           "--tick-ms", str(scene["tick_ms"])]
    if scene["kind"] == "lua":
        gen += ["--lua-variant", scene["lua_variant"],
                "--watch" if scene.get("watch", True) else "--no-watch"]
    subprocess.run(gen, check=True, capture_output=True, text=True)
    subprocess.run([str(binary), "check", str(plant)], check=True,
                   capture_output=True, text=True)

    log_path = scene_dir / "server.log"
    proc, log = start(binary, plant, log_path)
    try:
        port = wait_ready(proc, log_path)
        time.sleep(scene["warmup"])
        device = "dev_00000"
        first = metrics(port)
        tid = find_tick_tid(proc.pid)
        if tid is None:
            raise RuntimeError(f"线程 {TICK_THREAD} 未找到（pid {proc.pid}）——无法按订正口径测 CPU")
        cpu_start = thread_cpu_ms(proc.pid, tid)
        ticks_start = total(first, "simulator_ticks_total")
        base_values = device_values(port, device)
        wall_start = time.time()
        samples = []
        ticks_prev, cpu_prev = ticks_start, cpu_start
        for _ in range(scene["duration"]):
            time.sleep(1.0)
            m = metrics(port)
            ticks_now = total(m, "simulator_ticks_total")
            cpu_now = thread_cpu_ms(proc.pid, tid)
            rss = proc_rss_mib(proc.pid)
            threads, fds = proc_counts(proc.pid)
            samples.append({
                "rounds_per_s": ticks_now - ticks_prev,
                "cpu_ms_per_round": (cpu_now - cpu_prev) / max(1.0, ticks_now - ticks_prev),
                "rss_mib": rss, "threads": threads, "fds": fds,
            })
            ticks_prev, cpu_prev = ticks_now, cpu_now
        wall_span = time.time() - wall_start
        cpu_span_ms = cpu_prev - cpu_start
        ticks_span = max(1.0, ticks_prev - ticks_start)
        final = metrics(port)
        now_values = device_values(port, device)
        changed, sampled = changed_point_ratio(base_values, now_values)
    finally:
        stop(proc, log)

    rounds = [s["rounds_per_s"] for s in samples]
    cpu = [s["cpu_ms_per_round"] for s in samples]
    rss = [s["rss_mib"] for s in samples]
    target_rounds = 1000.0 / scene["tick_ms"]
    rounds_mean = statistics.mean(rounds)
    point_slots_per_s = rounds_mean * scene["devices"] * scene["points"]
    changed_ratio = changed / sampled if sampled else 0.0
    result = {
        "scene": scene["name"], "kind": scene["kind"],
        "devices": scene["devices"], "points": scene["points"],
        "tick_ms": scene["tick_ms"],
        "target_rounds_per_s": round(target_rounds, 3),
        "rounds_per_s_mean": round(rounds_mean, 3),
        "rounds_ratio": round(rounds_mean / target_rounds, 3),
        "point_slots_per_s": round(point_slots_per_s),
        "changed_points_observed": f"{changed}/{sampled}",
        "changed_points_per_s_sampled": round(point_slots_per_s * changed_ratio),
        "cpu_ms_per_round_mean": round(statistics.mean(cpu), 2),
        # 总量法：窗口内线程 CPU 增量 ÷ 墙钟（稳态下 == ms/轮 × 轮/秒；抖动时更稳）
        "cpu_ms_per_round_total": round(cpu_span_ms / ticks_span, 2),
        # 口径：`simulant-tick` 线程 CPU 增量 ÷ 窗口墙钟（等价 ms/轮 × 实测轮速 ÷ 1000）。
        # 用**实测**轮速而非目标轮速折算，否则未达标档会把占用虚高。
        # D105 自洽核对：74.96 ms/轮 @ 10 轮/s ⇒ 75.0% 单核。
        "thread_cpu_cores": round(cpu_span_ms / (wall_span * 1000), 3),
        "cpu_single_core_pct": round(cpu_span_ms / (wall_span * 1000) * 100, 1),
        "rss_first_mib": round(rss[0]), "rss_last_mib": round(rss[-1]),
        "rss_max_mib": round(max(rss)),
        "threads_last": samples[-1]["threads"], "fds_last": samples[-1]["fds"],
        "writes_ok": int(labeled(final, "simulator_writes_total", "result", "ok")),
        "writes_rejected": int(labeled(final, "simulator_writes_total", "result", "rejected")),
        "log_scan": scan_log(log_path),
        "duration_s": scene["duration"],
        "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
    }
    (scene_dir / "result.json").write_text(json.dumps(result, ensure_ascii=False, indent=2))
    print(json.dumps(result, ensure_ascii=False))
    print(f"| {scene['name']} | {scene['devices']}×{scene['points']} @ {scene['tick_ms']}ms | "
          f"{result['rounds_per_s_mean']:.3f}/{target_rounds:g} 轮/s | "
          f"{result['point_slots_per_s']:,} | {result['changed_points_observed']} | "
          f"{result['changed_points_per_s_sampled']:,} | "
          f"{result['cpu_single_core_pct']}% | {result['rss_max_mib']} MiB | "
          f"{result['log_scan']['instruction_limit_lines']} |")
    return result


def cmd_list(_args) -> int:
    for s in json.loads(SCENARIOS.read_text())["scenes"]:
        print(f"{s['name']:22s} {s['kind']:8s} {s['devices']:>5}×{s['points']:<4} "
              f"tick={s['tick_ms']:<5} {'lua=' + s.get('lua_variant', '-') if s['kind'] == 'lua' else '':18s}"
              f" {','.join(s['group'])}")
    return 0


def cmd_run(args) -> int:
    if not args.binary.exists():
        eprint(f"binary not found: {args.binary}\n先执行: cargo build -j 2 --release")
        return 1
    scenes = json.loads(SCENARIOS.read_text())["scenes"]
    if args.scene:
        scenes = [s for s in scenes if s["name"] == args.scene]
        if not scenes:
            eprint(f"unknown scene: {args.scene}")
            return 1
    else:
        scenes = [s for s in scenes if args.group == "all" or args.group in s["group"]]
    out_root = args.out_root / time.strftime("%Y%m%d-%H%M%S")
    out_root.mkdir(parents=True, exist_ok=True)
    print(f"| scene | 规模 | 轮速 | 点位刷新/秒 | 逐点抽样 | 抽样变化/秒 | CPU(单核%) | RSS 峰 | 停摆行 |")
    print(f"|---|---|---|---:|---|---:|---:|---:|---:|")
    failed = 0
    rows = []
    for scene in scenes:
        try:
            rows.append(run_scene(scene, args.binary, out_root))
        except Exception as exc:  # noqa: BLE001 - 逐档独立报告
            failed += 1
            eprint(f"SCENE FAILED {scene['name']}: {exc}")
            if args.fail_fast:
                return 1
    (out_root / "summary.json").write_text(json.dumps(rows, ensure_ascii=False, indent=2))
    eprint(f"done: {len(rows) - failed}/{len(scenes)} ok, out={out_root}")
    return 1 if failed else 0


def cmd_smoke(args) -> int:
    """小规模自检：验证夹具生成 → check → run → 采样 → 优雅停止全链路。"""
    out_root = args.out_root / time.strftime("%Y%m%d-%H%M%S")
    out_root.mkdir(parents=True, exist_ok=True)
    # 先覆盖生成器的全部形态（尤其 Lua prenames 曾因字面量 {} 被 str.format
    # 误当成占位符而崩溃）。这些只做 check，不启动进程，成本可忽略。
    fixtures = [("core", [])]
    fixtures += [(f"lua-{v}", ["--lua-variant", v])
                 for v in ("full", "prenames", "light", "empty")]
    fixtures += [(f"protocol-{p}", ["--protocol", p]) for p in sorted(DRIVER_OPTIONS)]
    fixtures += [("protocol-iec104-push",
                  ["--protocol", "iec104", "--tick-ms", "100", "--push-ms", "200"])]
    fixture_root = out_root / "_fixtures"
    for name, extra in fixtures:
        plant = fixture_root / name / "plant.yaml"
        kind = name.split("-", 1)[0]
        gen = [sys.executable, str(GEN), "--kind", kind, "--devices", "20",
               "--points", "10", "--tick-ms", "100", "--out", str(plant)] + extra
        subprocess.run(gen, check=True, capture_output=True, text=True)
        subprocess.run([str(args.binary), "check", str(plant)], check=True,
                       capture_output=True, text=True)
    print(f"smoke fixtures checked: {len(fixtures)}")
    # core 档只走内置源；lua 档才会经过脚本加载、沙箱指令计数与 ctx 写入路径。
    # 两个都自检，否则 hook_instr_limit / scripts_root 这类坑要等跑正式档才暴露。
    scenes = [
        {"name": "smoke-core", "kind": "core", "devices": 20, "points": 10,
         "tick_ms": 100, "warmup": 2, "duration": 5},
        {"name": "smoke-lua", "kind": "lua", "lua_variant": "full", "watch": True,
         "devices": 20, "points": 10, "tick_ms": 100, "warmup": 2, "duration": 5},
    ]
    for scene in scenes:
        run_scene(scene, args.binary, out_root)
    return 0


def cmd_fixture(args) -> int:
    """为**仓内已验证的协议主站探针**生成夹具并打印命令（不重写主站——AGENTS/计划硬约束）。"""
    out = Path(args.out).resolve()
    scene = {"kind": "protocol", "protocol": args.protocol,
             "devices": args.devices, "points": args.points, "tick_ms": args.tick_ms}
    gen = [sys.executable, str(GEN), "--kind", scene["kind"], "--protocol", scene["protocol"],
           "--devices", str(scene["devices"]), "--points", str(scene["points"]),
           "--tick-ms", str(scene["tick_ms"]), "--out", str(out)]
    if args.push_ms is not None:
        gen += ["--push-ms", str(args.push_ms)]
    if args.protocol in ("iec101", "s7ppi"):
        gen += ["--serial-bind", args.serial_bind]
    subprocess.run(gen, check=True, capture_output=True, text=True)
    print(f"fixture: {out}")
    if args.protocol == "opcua":
        print("复用仓内容量探针（读扫描 + 100K monitored items 订阅，默认 ignored）：")
        print(f"  SIM_OPCUA_CAP_FIXTURE={out} cargo test -j 2 --release -p simulator "
              f"--features opcua --test opcua_capacity -- --ignored --nocapture read_100k_in_batches")
        print(f"  SIM_OPCUA_CAP_FIXTURE={out} SIM_OPCUA_CAP_SUB_SECS=120 cargo test -j 2 --release "
              f"-p simulator --features opcua --test opcua_capacity -- --ignored --nocapture "
              f"subscription_100k_items")
        print("  订阅档：tick_ms 1000 下稳态约 9.5 万通知/秒（D112 修复源漏拍后）；"
              "tick_ms 100 下约 9 万（1 s 采样的上限是 10 万/秒）。")
    elif args.protocol == "iec104":
        print("复用仓内主站（含 next_nr/ack/有界轮询，勿手写主站）：")
        print(f"  SIM_IEC104_CAP_FIXTURE={out} cargo test -j 2 --release -p simulator "
              f"--features full --test iec104_flow -- --ignored --nocapture "
              f"capacity_gi_returns_all_100k_objects")
        if args.push_ms is not None:
            print("自发上送探针（夹具 tick 100ms / push 200ms，供给上限 100K/push = 500K obj/s）：")
            print(f"  SIM_IEC104_CAP_FIXTURE={out} SIM_IEC104_PUSH_SECS=15 cargo test -j 2 "
                  f"--release -p simulator --features full --test iec104_flow -- --ignored "
                  f"--nocapture capacity_spontaneous_push_keeps_up_with_the_tick")
    elif args.protocol in ("s7", "eip", "melsec", "fins", "dlms", "dlt645", "pmu"):
        probes = {"s7": "s7_100k_sweep", "eip": "eip_100k_tag_reads",
                  "melsec": "melsec_100k_sweep", "fins": "fins_100k_sweep",
                  "dlms": "dlms_100k_register_reads", "dlt645": "dlt645_di_reads",
                  "pmu": "pmu_2000_phasor_stream"}
        print("复用仓内容量探针（第三方客户端 + 全进程 CPU 口径）：")
        print(f"  SIM_CAP_FIXTURE={out} SIM_CAP_SECONDS=15 cargo test -j 2 --release -p simulator "
              f"--features full --test protocol_capacity -- --ignored --nocapture "
              f"{probes[args.protocol]}")
        if args.protocol == "fins":
            print("  夹具是 5 个 FINS 节点（每节点 200 设备）；探针只压 node 1 的 2 万点。")
    else:
        print("串口面（pty）：没有 100K 量级吞吐口径，只能测加载/就绪；"
              "线速与校验位由 socat pty 决定，不可外推到真机。就绪时间可直接用本工装测：")
        print(f"  启动 `simulator run {out}`，从 stdout 读 `[simulator] ready:` 行计时；"
              f"投影点数走 GET /api/v1/drivers 的 points 字段")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description="simulator-v2 容量压测工装")
    sub = ap.add_subparsers(dest="command", required=True)

    def common(p):
        p.add_argument("--binary", type=Path, default=DEFAULT_BIN)
        p.add_argument("--out-root", type=Path,
                       default=Path("/tmp/simulator-v2-capacity"))
        p.add_argument("--fail-fast", action="store_true")

    common(sub.add_parser("list", help="列出场景矩阵"))
    common(sub.add_parser("smoke", help="小规模全链路自检"))
    run = sub.add_parser("run", help="跑场景")
    common(run)
    run.add_argument("--group", default="core", choices=["core", "extended", "all"])
    run.add_argument("--scene")
    fix = sub.add_parser("fixture", help="为协议面生成夹具 + 打印探针命令")
    fix.add_argument("--protocol", default="iec104", choices=sorted(DRIVER_OPTIONS))
    fix.add_argument("--devices", type=int, default=1000)
    fix.add_argument("--points", type=int, default=100)
    fix.add_argument("--tick-ms", type=int, default=1000)
    fix.add_argument("--push-ms", type=int, default=None,
                     help="iec104 自发上送探针用的 push_ms（配 --tick-ms 100）")
    fix.add_argument("--out", default="/tmp/simcap/protocol-100k.yaml")
    args = ap.parse_args()
    if args.command == "fixture":
        args.serial_bind = "/tmp/simcap-serial-pty"
    return {"list": cmd_list, "run": cmd_run, "smoke": cmd_smoke,
            "fixture": cmd_fixture}[args.command](args)


if __name__ == "__main__":
    sys.exit(main())
