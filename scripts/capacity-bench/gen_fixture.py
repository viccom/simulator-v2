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
DRIVER_IDS = {
    "iec104": "i104",
    "modbus": "mb1",
    "opcua": "ua1",
    # T8.2 (D115): one driver per face. The probes in
    # tests/protocol_capacity.rs bind these ids by name, so they are part of
    # the contract, not free naming.
    "s7": "s7_1",
    "eip": "eip_1",
    "melsec": "melsec_1",
    "dlms": "dlms_1",
    "pmu": "pmu_1",
    "dlt645": "dlt645_1",
    "iec101": "iec101_1",
    "s7ppi": "ppi_1",
}

# FINS is the one face that needs more than one driver: a FINS node is one
# memory image, and DM holds 32k words while a 1000x100 plant (25 u16 + 75
# f32 per device) needs ~175k words. Split the plant into 200-device nodes
# (fins_1..fins_5), each packing DM first and then CIO. A driver cannot
# select a device another driver already owns, so every node lists its own.
FINS_DEVICES_PER_NODE = 200

# 每面 driver options 的真实约束（都是本工装实测踩出来的）：
#   iec104 必须把 push_ms 调大。默认 push_ms=200 意味着每 200ms 扫一遍 100K 点做自发
#     上送，会与总召抢 k=12 窗口，仓内探针实测 `link closed mid-GI after 0 frames /
#     0 objects`；既有可用夹具因此命名 quiet。调大后实测 best=28.080ms（D107 记录
#     27.987ms，复现良好）。
DRIVER_OPTIONS = {
    "iec104": "{ max_connections: 4, push_ms: 60000 }",
    # 单面按 unit 分片，见下面 MODBUS_UNITS_SPLIT 的地址空间说明
    "modbus": "{ max_connections: 8 }",
    "opcua": "{}",
    "eip": "{}",
    "fins": "{}",
    "s7": "{ max_connections: 8 }",
    "melsec": "{ word_order: low_high, max_connections: 8 }",
    "dlms": "{ max_pdu_size: 512 }",
    "pmu": "{ data_rate_fps: 25 }",
    "dlt645": "{}",
    "iec101": "{ link_addr: 1, baud: 115200 }",
    "s7ppi": "{ station: 2, baud: 115200 }",
}


def block_options(protocol: str, table_key: str) -> str:
    """`options:` written in block style with a nested table. The inline
    `{ ... }` form cannot be followed by an indented `mappings:` key."""
    extra = {
        "s7": "      max_connections: 8\n",
        "melsec": "      word_order: low_high\n      max_connections: 8\n",
        "dlms": "      max_pdu_size: 512\n",
        "s7ppi": "      station: 2\n      baud: 115200\n",
    }.get(protocol, "")
    return f"    options:\n{extra}      {table_key}:\n"


# Modbus 面的两条硬约束（本工装实测）：
#   1) 只要设备级给了 modbus 绑定，该设备的**每个变量**都会继承到一个 merged modbus
#      绑定，而 `ModbusMap::build` 要求 kind —— 变量级不写 kind 会直接
#      `modbus binding requires kind` 拒载（旧 /tmp 夹具正因此已失效）。
#   2) 地址空间按 (unit_id, kind) 分段、单段上限 65536；f32 占 2 个寄存器。
#      本夹具每设备 25 x u16 + 75 x f32 = 175 寄存器 ⇒ 每 unit 最多约 374 台设备，
#      1000 台必须轮转 unit_id（取 200 台/unit，留一倍余量）。
MODBUS_UNITS_SPLIT = 200

# 复杂度历史（D108 实测 → T8.6/D109 修复）：旧实现 ModbusMap::allocate / reserve
# 每分配一个点就全量 sort 已用区间 + 线性扫全部区间，100K 点加载由 O(n^3) 拖到不可用
# （5,000 点 21s、12,500 点 335s、25,000 点 >900s）。T8.6 改为有序区间表 + 二分 +
# 邻接合并后，1000×100 点 release `simulator check` 为 1.05–1.08s（D109）。
# 这里仍按 200 台/unit 分片，原因只剩每 unit 的 65536 地址空间上限，与加载性能无关。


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


def plc_mappings(protocol: str, devices: int, points: int) -> str:
    """The `options.mappings` / `tags` / `objects` table of a mapping-driven
    face. Addresses are dense and non-overlapping by construction; the loader
    validates them anyway."""
    out = []
    if protocol == "s7":
        # One DB per device, 4-byte stride: 100 points = 400 bytes per DB.
        for d in range(devices):
            for p in range(points):
                out.append(f"        - {{ point: dev_{d:05}.p{p:04}, area: db, db: {d + 1}, "
                           f"byte: {p * 4}, type: {var_type(p)} }}\n")
    elif protocol == "melsec":
        # Point index * 2 words on D: u16 leaves one word of padding, f32
        # uses both. 100k points = D0..D199999, inside the 24-bit space.
        for d in range(devices):
            for p in range(points):
                out.append(f"        - {{ point: dev_{d:05}.p{p:04}, device: D, "
                           f"address: {(d * points + p) * 2}, type: {var_type(p)} }}\n")
    return "".join(out)


def eip_tags(devices: int, points: int) -> str:
    out = []
    for d in range(devices):
        for p in range(points):
            ty = "uint" if var_type(p) == "u16" else "real"
            out.append(f"        - {{ point: dev_{d:05}.p{p:04}, "
                       f"tag: dev_{d:05}_p{p:04}, type: {ty} }}\n")
    return "".join(out)


def dlms_objects(devices: int, points: int) -> str:
    """One Register per point. OBIS `0-0:C.D.E*255` with C = 1 + index/65536
    gives 2 x 65,536 distinct logical names, enough for 100k points."""
    out = []
    for index in range(devices * points):
        d, p = divmod(index, points)
        c, dd, e = 1 + index // 65_536, (index // 256) % 256, index % 256
        out.append(f"        - {{ obis: \"0-0:{c}.{dd}.{e}*255\", class_id: 3, "
                   f"point: dev_{d:05}.p{p:04} }}\n")
    return "".join(out)


def pmu_channels(devices: int, points: int) -> str:
    """The CFG-1 channel cap is 2000 phasors = 4000 points; pair consecutive
    points into re/im so the stream carries 4019 values per frame. Smaller
    plants (the smoke check) scale the phasor count down with them."""
    out = []
    phasors = min(2000, devices * points // 2)
    for k in range(phasors):
        d1, p1 = divmod(k * 2, points)
        d2, p2 = divmod(k * 2 + 1, points)
        out.append(f"          - {{ name: ph{k:04}, re: dev_{d1:05}.p{p1:04}, "
                   f"im: dev_{d2:05}.p{p2:04} }}\n")
    out.append("        freq: dev_00000.p0000\n        dfreq: dev_00000.p0001\n")
    return "".join(out)


def dlt645_mappings(devices: int, points: int) -> str:
    """The 2007 energy block DI3=00, DI2 0..=10, DI1 0..=63, DI0 0..=12 is
    9,152 supported DIs — the widest family the slave's table serves. Small
    plants stop at the point count so every mapping names a real point."""
    out = []
    index = 0
    limit = min(9_152, devices * points)
    for di2 in range(11):
        for di1 in range(64):
            for di0 in range(13):
                if index >= limit:
                    return "".join(out)
                d, p = divmod(index, points)
                out.append(f"        - {{ point: dev_{d:05}.p{p:04}, "
                           f"di: \"00{di2:02X}{di1:02X}{di0:02X}\" }}\n")
                index += 1
    return "".join(out)


def s7ppi_mappings(devices: int, points: int) -> str:
    """V memory is 64 KiB and the fixture uses a 4-byte stride, so the V area
    tops out at 16,000 points: 160 devices x 100 points."""
    out = []
    for index in range(min(160, devices) * points):
        d, p = divmod(index, points)
        out.append(f"        - {{ point: dev_{d:05}.p{p:04}, area: v, "
                   f"byte: {index * 4}, type: {var_type(p)} }}\n")
    return "".join(out)


def fins_drivers(devices: int, points: int) -> str:
    """One driver per 200-device node, each packing its points into DM (32k
    words) and then CIO (6k words)."""
    out = []
    nodes = (devices + FINS_DEVICES_PER_NODE - 1) // FINS_DEVICES_PER_NODE
    for node in range(nodes):
        first = node * FINS_DEVICES_PER_NODE
        last = min(devices, first + FINS_DEVICES_PER_NODE)
        selected = ", ".join(f"dev_{d:05}" for d in range(first, last))
        out.append(f"  fins_{node + 1}:\n    protocol: fins\n    enabled: true\n"
                   '    bind: "127.0.0.1:0"\n'
                   f"    devices: [{selected}]\n"
                   "    options:\n"
                   f"      node: {node + 1}\n      word_order: low_high\n      mappings:\n")
        dm = cio = 0
        for d in range(first, last):
            for p in range(points):
                cost = 1 if var_type(p) == "u16" else 2
                if dm + cost <= 32_768:
                    area, addr = "DM", dm
                    dm += cost
                else:
                    area, addr = "CIO", cio
                    cio += cost
                out.append(f"        - {{ point: dev_{d:05}.p{p:04}, area: {area}, "
                           f"address: {addr}, type: {var_type(p)} }}\n")
    return "".join(out)


def build_protocol(args):
    lines = [_header(f"capbench-{args.protocol}", args),
             CORE_TYPE.format(points=args.points)]
    for i in range(args.points):
        t = var_type(i)
        binding = var_binding(args.protocol, t) if args.protocol in ("modbus", "opcua", "iec104", "iec101") else ""
        lines.append(CORE_VAR.format(i=i, t=t, binding=binding))
    lines.append("devices:\n")
    for i in range(args.devices):
        extra = ""
        if args.protocol == "modbus":
            extra = ", bindings: { modbus: { unit_id: %d } }" % (i // MODBUS_UNITS_SPLIT + 1)
        lines.append(f"  - {{ id: dev_{i:05d}, type: bench{extra} }}\n")
    if args.protocol == "fins":
        lines.append("drivers:\n")
        lines.append(fins_drivers(args.devices, args.points))
        return "".join(lines), None
    if args.protocol == "iec104" and args.push_ms is not None:
        options = DRIVER_OPTIONS[args.protocol].replace(
            "push_ms: 60000", f"push_ms: {args.push_ms}")
    else:
        options = DRIVER_OPTIONS[args.protocol]
    # 101 and PPI have no TCP face: their bind is a pty the harness creates.
    serial = args.protocol in ("iec101", "s7ppi")
    bind = args.serial_bind if serial else "127.0.0.1:0"
    lines.append(
        "drivers:\n"
        f"  {DRIVER_IDS[args.protocol]}:\n"
        f"    protocol: {args.protocol}\n"
        "    enabled: true\n"
        f'    bind: "{bind}"\n'
        "    devices: ['*']\n"
    )
    if args.protocol in ("s7", "melsec"):
        lines.append(block_options(args.protocol, "mappings"))
        lines.append(plc_mappings(args.protocol, args.devices, args.points))
    elif args.protocol == "eip":
        lines.append("    options:\n      tags:\n")
        lines.append(eip_tags(args.devices, args.points))
    elif args.protocol == "dlms":
        lines.append(block_options(args.protocol, "objects"))
        lines.append(dlms_objects(args.devices, args.points))
    elif args.protocol == "pmu":
        lines.append("    options:\n      data_rate_fps: 25\n      channels:\n"
                     "        idcode: SIMPMU1\n        stn: SIM-CAP\n        phasors:\n")
        lines.append(pmu_channels(args.devices, args.points))
    elif args.protocol == "dlt645":
        lines.append("    options:\n      station: \"111111111111\"\n      mappings:\n")
        lines.append(dlt645_mappings(args.devices, args.points))
    elif args.protocol == "s7ppi":
        lines.append(block_options(args.protocol, "mappings"))
        lines.append(s7ppi_mappings(args.devices, args.points))
    else:
        lines.append(f"    options: {options}\n")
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
    ap.add_argument("--push-ms", type=int, default=None,
                    help="iec104 only: override push_ms (default keeps the quiet 60000 "
                         "GI fixture; use 200 with --tick-ms 100 for the push probe)")
    ap.add_argument("--serial-bind", default="/tmp/simcap-serial-pty",
                    help="bind path written into the iec101 / s7ppi fixtures "
                         "(a socat pty the harness creates)")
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
