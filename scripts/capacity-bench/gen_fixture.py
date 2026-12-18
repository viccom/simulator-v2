#!/usr/bin/env python3
"""simulator-v2 容量压测夹具生成器（替代历史上散落在 /tmp 的手工夹具）。

口径权威源：`docs/architecture.md` §7.5 —— 目标 = 1000 设备 × 100 点、每秒每点都变
= 100,000 点·变化/秒 = 1 轮/秒（`tick_ms: 1000`）。测法与踩坑见本目录 README.md。

    ./gen_fixture.py --kind core     --out /tmp/x.yaml
    ./gen_fixture.py --kind lua --lua-variant full --out /tmp/x.yaml
    ./gen_fixture.py --kind protocol --protocol iec104 --out /tmp/x.yaml

约束（AGENTS.md §6）：REST 与协议 bind 一律 `127.0.0.1:0`（动态端口），不引入固定端口表。
"""
from __future__ import annotations

import argparse
import os
import sys


def var_type(i: int) -> str:
    """与 D103/D105 夹具一致的类型序列（每第 4 个 u16，其余 f32）。"""
    return "u16" if i % 4 == 0 else "f32"


# 协议 -> 驱动 id。**iec104 不是自由命名**：仓内唯一的容量探针
# tests/iec104_flow.rs::capacity_gi_returns_all_100k_objects 硬编码
# `Iec104Server::bind(&model, "i104")`，写成别的会直接 panic `unknown driver`
# （本生成器首版踩过）。
DRIVER_IDS = {"iec104": "i104", "modbus": "mb1", "opcua": "ua1"}

# 每面 driver options 的真实约束（都是本工装实测踩出来的）：
#   iec104 必须把 push_ms 调大。默认 push_ms=200 意味着每 200ms 扫一遍 100K 点做自发
#     上送，会与总召抢 k=12 窗口，仓内探针实测 `link closed mid-GI after 0 frames /
#     0 objects`；既有可用夹具因此命名 quiet。调大后实测 best=28.080ms（D107 记录
#     27.987ms，复现良好）。
DRIVER_OPTIONS = {
    "iec104": "{ max_connections: 4, push_ms: 60000 }",
    # 单面规模受限，见下面 MODBUS_UNITS_SPLIT 上方的实测上限说明
    "modbus": "{ max_connections: 8 }",
    "opcua": "{}",
}


# Modbus 面的两条硬约束（本工装实测）：
#   1) 只要设备级给了 modbus 绑定，该设备的**每个变量**都会继承到一个 merged modbus
#      绑定，而 `ModbusMap::build` 要求 kind —— 变量级不写 kind 会直接
#      `modbus binding requires kind` 拒载（旧 /tmp 夹具正因此已失效）。
#   2) 地址空间按 (unit_id, kind) 分段、单段上限 65536；f32 占 2 个寄存器。
#      本夹具每设备 25 x u16 + 75 x f32 = 175 寄存器 ⇒ 每 unit 最多约 374 台设备，
#      1000 台必须轮转 unit_id（取 200 台/unit，留一倍余量）。
MODBUS_UNITS_SPLIT = 200

# 实测规模上限（2026-12-18，本工装跑出，不是推测）：modbus 地址分配在
# ModbusMap::allocate / reserve 里每分配一个点就 sort 一次已用区间 + 线性扫全部区间，
# simulator check 的加载时间随点数接近三次方增长（点数 2.5 倍, 耗时 16 倍）：
#     5,000 点 = 21s   12,500 点 = 335s   25,000 点 > 900s 未返回（已终止）
# perf 归属（25,000 点档，3.6M 样本）：ModbusMap::build self 99.79% —— 热区就在这两处。
# 所以 100,000 点的 modbus 夹具当前无法生成（按三次方外推约 16～48 小时，该档未实测）；
# 要铺 100K 点必须像 D101 那样拆成多个 driver 面、每面 <= 5K 点。这是 T8.2 的阻塞项，
# 已登记 verification.md D108；按 AGENTS.md §7「不顺手做性能优化」，本工具箱只记录
# 实测证据与根因，不改分配算法。


def var_binding(protocol: str, t: str) -> str:
    """变量级投影绑定：只有写在变量上才会产生投影点（设备级只给 unit/CA 基准）。"""
    if protocol == "modbus":
        return (", bindings: { modbus: { kind: holding_register, type: %s } }" % t)
    return ", bindings: { %s: {} }" % protocol


HEADER = """version: 1
plant: {{ id: {plant_id} }}
simulation: {{ tick_ms: {tick_ms}, clock: real, epoch_ms: 0, seed: 1 }}
rest: {{ enabled: true, bind: "127.0.0.1:0", enable_web: false }}
log: {{ level: error }}
{lua_block}scripts_root: scripts
"""

CORE_TYPE = ("device_types:\n"
             "  bench:\n"
             "    description: capacity bench ({points} points/device)\n"
             "    variables:\n")

# {binding} 显式占位，插在 flow mapping 收尾 ` }` 之前 —— 不用字符串切片
# （早期版本用切片，把 bindings 塞进了 source 内部，yaml 直接拒绝）。
CORE_VAR = ("      - {{ id: p{i:04}, type: {t}, kind: measurement, access: R, owner: source, "
            "unit: u, source: {{ sine: {{ amplitude: 10, offset: 50, period_s: 7 }} }}"
            "{binding} }}\n")

LUA_TYPE = """device_types:
  tank:
    description: {points}-var causal tank (every point changes each round)
    default_script: tank.lua
    variables:
      - {{ id: inflow, type: f32, kind: measurement, access: R, owner: source, unit: m3/h,
          source: {{ sine: {{ amplitude: 2.0, period_s: 60.0, offset: 30.0, phase: 0.0 }} }} }}
{script_vars}      - {{ id: wr_count, type: u32, kind: measurement, access: R, owner: script, unit: n, default: 0 }}
"""

LUA_LEVEL_VAR = ("      - {{ id: level_{i:03d}, type: f32, kind: measurement, access: R, "
                 "owner: script, unit: m, default: 5.0 }}\n")


# Lua 档位与 verification.md D103/D104/D105 的五档成本阶梯一一对应。
# {last}/{levels}/{writes} 由 points 推导：inflow(source) + levels 个 script 变量
# + wr_count = points，故 levels = points - 2、writes = levels + 1。
LUA_SCRIPTS = {
    # 注意：本字典的脚本会经过 str.format，Lua 里的字面花括号必须写成 {{}}。
    # 档 3（目标档夹具）：每轮写满 level_* + wr_count，名字用 string.format 现算
    "full": """function on_init(ctx)
  ctx.state.acc = 5.0
  ctx.state.writes = 0
  ctx:set("wr_count", ctx.state.writes)
end

function on_tick(ctx, dt)
  local inflow = ctx:get("inflow") or 0
  local x = inflow / 3600 * dt
  ctx.state.acc = ctx.state.acc + x
  if ctx.state.acc < 0 then ctx.state.acc = 0 elseif ctx.state.acc > 10 then ctx.state.acc = 10 end
  local v = ctx.state.acc
  for i = 0, {last} do
    v = v * 0.999 + 0.001 * (i + 1)
    ctx:set(string.format("level_%03d", i), v)
  end
  ctx.state.writes = ctx.state.writes + {writes}
  ctx:set("wr_count", ctx.state.writes)
end

function on_write(ctx, tag, value)
  return false
end
""",
    # 档 3b：写入量与 full 相同，但变量名在 on_init 预生成（隔离 string.format 成本）
    "prenames": """local names = {{}}

function on_init(ctx)
  ctx.state.acc = 5.0
  ctx.state.writes = 0
  for i = 0, {last} do names[i + 1] = string.format("level_%03d", i) end
  ctx:set("wr_count", ctx.state.writes)
end

function on_tick(ctx, dt)
  local inflow = ctx:get("inflow") or 0
  ctx.state.acc = ctx.state.acc + inflow / 3600 * dt
  local v = ctx.state.acc
  for i = 1, {levels} do
    v = v * 0.999 + 0.001 * i
    ctx:set(names[i], v)
  end
  ctx.state.writes = ctx.state.writes + {writes}
  ctx:set("wr_count", ctx.state.writes)
end

function on_write(ctx, tag, value)
  return false
end
""",
    # 档 B：每轮只写 2 个点（examples/scripts/tank.lua 形态）
    "light": """function on_init(ctx)
  ctx.state.acc = 5.0
end

function on_tick(ctx, dt)
  local inflow = ctx:get("inflow") or 0
  ctx.state.acc = ctx.state.acc + inflow / 3600 * dt
  ctx:set("level_000", ctx.state.acc)
  ctx:set("wr_count", 1)
end

function on_write(ctx, tag, value)
  return false
end
""",
    # 档 1/2：空 on_tick —— 隔离「每设备每轮调用一次 Lua」的固定开销
    "empty": """function on_init(ctx)
end

function on_tick(ctx, dt)
end

function on_write(ctx, tag, value)
  return false
end
""",
}


def _header(plant_id: str, args) -> str:
    lua_block = ""
    if args.kind == "lua":
        lua_block = (f"lua: {{ hook_instr_limit: {args.hook_instr_limit}, "
                     f"watch: {'true' if args.watch else 'false'} }}\n")
    return HEADER.format(plant_id=plant_id, tick_ms=args.tick_ms, lua_block=lua_block)


def build_core(args):
    lines = [_header("capbench-core", args), CORE_TYPE.format(points=args.points)]
    for i in range(args.points):
        lines.append(CORE_VAR.format(i=i, t=var_type(i), binding=""))
    lines.append("devices:\n")
    for i in range(args.devices):
        lines.append(f"  - {{ id: dev_{i:05d}, type: bench }}\n")
    lines.append("drivers: {}\n")
    return "".join(lines), None


def build_protocol(args):
    lines = [_header(f"capbench-{args.protocol}", args),
             CORE_TYPE.format(points=args.points)]
    for i in range(args.points):
        t = var_type(i)
        lines.append(CORE_VAR.format(i=i, t=t, binding=var_binding(args.protocol, t)))
    lines.append("devices:\n")
    for i in range(args.devices):
        extra = ""
        if args.protocol == "modbus":
            extra = ", bindings: { modbus: { unit_id: %d } }" % (i // MODBUS_UNITS_SPLIT + 1)
        lines.append(f"  - {{ id: dev_{i:05d}, type: bench{extra} }}\n")
    lines.append(
        "drivers:\n"
        f"  {DRIVER_IDS[args.protocol]}:\n"
        f"    protocol: {args.protocol}\n"
        "    enabled: true\n"
        '    bind: "127.0.0.1:0"\n'
        "    devices: ['*']\n"
        f"    options: {DRIVER_OPTIONS[args.protocol]}\n"
    )
    return "".join(lines), None


def build_lua(args):
    lines = [_header("capbench-lua", args)]
    levels = args.points - 2      # inflow(source) + levels 个 script 变量 + wr_count = points
    lines.append(LUA_TYPE.format(
        points=args.points,
        script_vars="".join(LUA_LEVEL_VAR.format(i=i) for i in range(levels))))
    lines.append("devices:\n")
    for i in range(args.devices):
        lines.append(f"  - {{ id: dev_{i:05d}, type: tank, "
                     f"params: {{ rated_flow: 20, area_m2: 1.0 }} }}\n")
    lines.append("drivers: {}\n")
    script = LUA_SCRIPTS[args.lua_variant].format(
        last=levels - 1, levels=levels, writes=levels + 1)
    return "".join(lines), script


def main() -> int:
    ap = argparse.ArgumentParser(description="simulator-v2 容量压测夹具生成器")
    ap.add_argument("--kind", required=True, choices=["core", "lua", "protocol"])
    ap.add_argument("--devices", type=int, default=1000)
    ap.add_argument("--points", type=int, default=100)
    ap.add_argument("--tick-ms", type=int, default=1000,
                    help="1000 = 目标档（1 轮/秒）；100 = 压力档（10 轮/秒，= 目标 10 倍）")
    ap.add_argument("--lua-variant", default="full", choices=sorted(LUA_SCRIPTS))
    ap.add_argument("--watch", action=argparse.BooleanOptionalAction, default=True,
                    help="脚本热加载 watcher：档 1 = --no-watch，档 2 = --watch")
    ap.add_argument("--hook-instr-limit", type=int, default=10_000_000,
                    help="默认 1,000,000 撑不住每轮写 98+ 的脚本（1000 设备全部停摆）")
    ap.add_argument("--protocol", default="iec104", choices=sorted(DRIVER_OPTIONS))
    ap.add_argument("--out", required=True,
                    help="plant.yaml 输出路径（lua 档同时写同级 scripts/tank.lua）")
    args = ap.parse_args()

    builders = {"core": build_core, "protocol": build_protocol, "lua": build_lua}
    yaml_text, script = builders[args.kind](args)

    out = os.path.abspath(args.out)
    os.makedirs(os.path.dirname(out) or ".", exist_ok=True)
    with open(out, "w", encoding="utf-8") as handle:
        handle.write(yaml_text)
    if script is not None:
        scripts_dir = os.path.join(os.path.dirname(out), "scripts")
        os.makedirs(scripts_dir, exist_ok=True)
        with open(os.path.join(scripts_dir, "tank.lua"), "w", encoding="utf-8") as handle:
            handle.write(script)
    print(out)
    return 0


if __name__ == "__main__":
    sys.exit(main())
