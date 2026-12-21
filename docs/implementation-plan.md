# simulator-v2 实施计划

> 状态：M1–M7 完成（T5.11 / T7.7 final gate 通过）；T8 容量与性能收口进行中（T8.5 未排期）。本文是可执行任务清单，不是设计说明；设计见 `architecture.md`。
> 执行方式：逐任务 TDD；每任务更新 `status.md` 与 `verification.md`；每 milestone 跑完整门禁。
> 未决项按 `decisions.md` 默认值裁决，不请求人工确认。

## 0. 范围锁定

v2.0 的目标是“v1 十协议能力 + 设备对象模型 + 每设备 Lua + 动态驱动 + 实时 only”。明确不做：

- 历史数据、回填、趋势、TSDB。
- 跨设备因果、Plant 级脚本。
- IEC 61850 MMS/GOOSE/SV 或完整 61850 建模。
- 完整 OPC UA companion spec / History / Events / Methods / PubSub。
- Web 大屏、云、多租户、认证体系。
- 例外（D124/D125）：设备脚本可 opt-in 发起 TCP/UDP/串口 **client** 通讯；默认关闭，不包含 MQTT/HTTP/北向发布。

协议阶段：

- **M3**：Modbus TCP（多 unit）+ OPC UA（基础地址空间）+ REST/SSE。
- **M4**：DriverManager + 动态启停/重配 + IEC 104。
- **M5**：IEC 101、PMU、S7、EtherNet/IP、MELSEC、FINS、DLMS、Modbus RTU（serial 从站）+ v1 迁移/差分。

## 1. 环境与测试矩阵

| 项 | 约定 |
|---|---|
| 主环境 | Linux x86_64，rustc/cargo 1.100.1，16 核 / 31 GiB |
| 资源 | 所有 cargo 命令 `-j 2`；target 清理按 `AGENTS.md` |
| 端口 | e2e 用 `127.0.0.1:0` 动态端口，不新增固定端口表 |
| 串口 | 用 `socat` pty 对做 RTU/101 自动化；无 pty/物理串口则 SKIP |
| Windows | 只要求编译兼容；COM 口测试可选/SKIP，不阻塞 Linux 门禁 |
| 第三方客户端 | v1 dev-deps 可复用；`PmuSim` 用 `SIM_PMUSIM_DIR`，缺失 SKIP |
| 协议参考 | `../simulator` 只读；`../rs-iot` 只读；`../IEC60870-5-104-Simulator` 可作 dev-dep |

## 2. 里程碑总览

| 里程碑 | 目标 | 验收 |
|---|---|---|
| M1 | sim-core：模型、schema 校验、bindings、调度、快照 | 单元/场景测试；`just gate`；无协议 |
| M2 | sim-lua：每设备 VM、ctx、热加载、physics、储罐示例 | 确定性测试；沙箱限额/degraded |
| M3 | Modbus 多 unit + OPC UA + REST/SSE | 协议 e2e；跨协议同值 |
| M4 | feature 裁剪 + DriverManager + IEC104 | feature 矩阵；驱动生命周期 |
| M5 | 其余七协议 + Modbus RTU + v1 迁移/差分 + 类型库 | v1 协议面 parity（含 Modbus TCP 与 RTU 双面）；差分通过 |

## 3. M1 — sim-core

### T1.0 Workspace / toolchain / gates

- 依赖：无
- 文件：`Cargo.toml`、`rust-toolchain.toml`、`.gitignore`、`justfile`、`tools/check_schema.py`、`crates/sim-core/`、`crates/sim-lua/`、`crates/simulator/`
- 实现：workspace 三 crate；`sim-core` 不依赖协议库/mlua；`simulator` 预留 feature；`justfile` 提供 `fmt/clippy/test/schema-check/gate/gate-full`；`check_schema.py` 校验 schema + examples + 负例。
- 测试：空 workspace 能 build/test；schema 脚本对当前示例通过。
- 验收：`cargo build -j 2 --workspace`、`cargo test -j 2 --workspace`、`cargo fmt --check`、`just schema-check`。

### T1.1 Value / Quality / DataValue

- 依赖：T1.0
- 文件：`crates/sim-core/src/value.rs`、`quality.rs`、`data.rs`、`lib.rs`
- 实现：`Value`（Bool/Int/UInt/Float/String/Bytes/Timestamp/Null）、`Quality`（Good/Uncertain/Bad + reason）、`DataValue { value, quality, source_ts, server_ts }`；类型宽度与范围转换；epoch 毫秒。
- 测试：类型 round-trip；数值边界；quality 序列化；source/server ts。
- 验收：`cargo test -j 2 -p sim-core value quality data`。

### T1.2 Schema v1 收口（P1 默认值）

- 依赖：T1.0
- 文件：`schema/plant.schema.yaml`、`examples/plant.example.yaml`、`tools/check_schema.py`
- 实现：按 `decisions.md` 落实：`enum` 改数组 `[{value,label}]`；`access` 只允许 `R/RW`；加 `device.enabled`、`rest.enabled`、`types_root`；禁止 `bind: "off"`（用 `enabled: false`）；`unit_id` 只允许设备级；`types_root` 默认 `types`；同步更新示例。
- 测试：schema Draft 2020-12；示例通过；负例覆盖 owner/access、enum、off、unit_id、Modbus block。
- 验收：`just schema-check`；负例全部 reject。

### T1.3 Model loader + merge + semantic validation

- 依赖：T1.1、T1.2
- 文件：`crates/sim-core/src/model.rs`、`config.rs`、`validate.rs`、`error.rs`
- 实现：解析 `Plant`；`device_type → device.overrides` 合并；校验 ID/引用/owner/access/source/script_override/script_writable/default 类型/range 类型/interval_ms 仅 source/脚本存在/types/驱动设备；错误带 JSON Pointer。
- 测试：表驱动 valid/invalid；override 合并；重复 ID；未知引用；owner/access 矩阵；脚本缺失。
- 验收：`cargo test -j 2 -p sim-core model validate`。

### T1.4 Bindings merge + Modbus block allocator

- 依赖：T1.3
- 文件：`crates/sim-core/src/bindings.rs`、`modbus_map.rs`、`tests/`
- 实现：按协议块深合并（type→device→variable，对象递归、标量/数组替换、null 删除）；Modbus `unit_id`+`blocks`；变量 address 相对 base/绝对；按声明顺序和类型宽度自动分配；32 位跨寄存器；`(driver, unit, kind, address)` 冲突检测；不支持类型拒绝。
- 测试：三级合并；null 删除；自动分配；显式优先；跨寄存器；block 容量不足；同协议驱动设备重叠。
- 验收：`cargo test -j 2 -p sim-core bindings modbus`。

### T1.5 Scheduler + sources + clock/seed

- 依赖：T1.1、T1.3
- 文件：`crates/sim-core/src/scheduler.rs`、`source.rs`、`clock.rs`、`seed.rs`
- 实现：device tick / variable interval；source 顺序；real/virtual dt；`epoch_ms`；FNV-1a seed 派生；constant/sine/random/ramp/step/expr；确定性设备排序。
- 测试：各 source 输出；interval 向上取整；real clamp；virtual 固定 dt；同 seed 两次一致；expr 错误保持旧值。
- 验收：`cargo test -j 2 -p sim-core scheduler source clock seed`。

### T1.6 Snapshot + write queue + device state

- 依赖：T1.5
- 文件：`crates/sim-core/src/snapshot.rs`、`runtime.rs`、`write.rs`
- 实现：每设备快照；两阶段 tick；客户端写立即生效、脚本下一拍可见；owner/access 校验；写 ack；`on_init/on_tick` 写集合与 source 合并；quality 继承规则。
- 测试：read-your-write；tick 可见性；非法 owner/access 拒绝；并发写串行化；原子提交。
- 验收：`cargo test -j 2 -p sim-core snapshot runtime write`。

### T1.7 `simulator check` CLI

- 依赖：T1.3、T1.4
- 文件：`crates/simulator/src/main.rs`、`cli.rs`、`tests/cli_check.rs`
- 实现：`simulator check <plant.yaml>`；`--print-model`；退出码 0/1；错误 JSON Pointer；脚本 dry-run 占位（M2 接入）。
- 测试：合法配置 0；非法配置 1；错误定位。
- 验收：`cargo run -j 2 -p simulator -- check examples/plant.example.yaml`。

### T1.8 M1 gate

- 依赖：T1.0–T1.7
- 动作：跑 `just gate`；更新 `status.md`、`verification.md`；提交 milestone。
- 验收：M1 全部任务关闭；无协议场景确定性测试通过。

## 4. M2 — sim-lua

### T2.0 VM / sandbox

- 依赖：T1.0
- 文件：`crates/sim-lua/src/engine.rs`、`Cargo.toml`
- 实现：`mlua 0.12`（lua54 + vendored）；`TABLE|STRING|MATH|COROUTINE`；禁 `io/os/debug/package`；指令 hook；内存限额；回调超时；panic 转错误。
- 测试：io/os 被禁；死循环中断；内存超限；coroutine 可用。
- 验收：`cargo test -j 2 -p sim-lua engine`。

### T2.1 ctx API

- 依赖：T2.0、T1.1、T1.6
- 文件：`crates/sim-lua/src/ctx.rs`、`api.rs`、`tests/`
- 实现：`get/get_full/set/set_quality/state/param/now/random/log`；值映射（bool/integer/number/string/bytes/timestamp/null）；未知 tag/错误 owner/类型不匹配报 Lua error；同拍 last-write-wins；`on_write` 不得 `ctx:set`。
- 测试：类型映射；未知 tag；错误 owner；last-write-wins；quality 大小写；on_write 禁止 set。
- 验收：`cargo test -j 2 -p sim-lua ctx`。

### T2.2 Script load / dry-run / manifest

- 依赖：T2.0、T1.3
- 文件：`crates/sim-lua/src/loader.rs`、`manifest.rs`、`script.rs`
- 实现：`scripts_root` 解析；脚本名限制；`on_init/on_tick/on_write/on_start/on_stop` 发现；dry-run；至少一个回调；语法/运行时错误定位。
- 测试：缺失文件；语法错误；空脚本；合法回调；路径穿越拒绝。
- 验收：`cargo test -j 2 -p sim-lua loader manifest`。

### T2.3 Per-device VM / state / degraded

- 依赖：T2.1、T2.2
- 文件：`crates/sim-lua/src/runtime.rs`、`device.rs`
- 实现：每设备 VM/state；`fail_threshold`；连续失败进入 degraded，停止 on_tick、保持最后值 Bad、拒绝写；reload/restart 恢复。
- 测试：一台失败不影响其他；degraded 行为；reload 恢复；state 隔离。
- 验收：`cargo test -j 2 -p sim-lua degraded`。

### T2.4 Hot reload

- 依赖：T2.3
- 文件：`crates/sim-lua/src/hotload.rs`
- 实现：文件 watcher + REST reload（M3 接 API）；默认保留 state；`reset_state` 重跑 on_init；失败回退旧 VM；共享脚本逐设备独立回退。
- 测试：合法/非法 reload；reset_state；共享脚本；状态保留。
- 验收：`cargo test -j 2 -p sim-lua hotload`。

### T2.5 Physics stdlib

- 依赖：T2.0
- 文件：`stdlib/physics.lua`、`stdlib/alarm.lua`、`stdlib/util.lua`、`tests/stdlib/`
- 实现：一阶滞后、积分、斜率限制、PID、噪声、回差；`require` 只允许 `stdlib/` 与 `scripts/lib/`。
- 测试：各函数 golden；非法 require 拒绝。
- 验收：`cargo test -j 2 -p sim-lua stdlib`。

### T2.6 Tank example + deterministic test

- 依赖：T2.1–T2.5
- 文件：`examples/plant.example.yaml`、`examples/scripts/tank.lua`、`tests/deterministic_tank.rs`
- 实现：同一 seed/dt 跑两次，比较全量快照；阀门写入→下一拍可见；液位积分；quality 越限。
- 测试：两次输出逐点一致；写命令生效；越限 quality。
- 验收：`cargo test -j 2 -p simulator --test deterministic_tank`。

### T2.7 M2 gate

- 动作：`just gate`；确定性测试；更新 status/verification；提交 milestone。

## 5. M3 — Modbus + OPC UA + REST

### T3.0 Driver trait + minimal registry

- 依赖：T1.6
- 文件：`crates/simulator/src/driver/mod.rs`、`registry.rs`
- 实现：`ProtocolDriver` trait（validate/start/stop/reconfigure/status）；最小 registry；M3 只注册 Modbus/OPC UA。
- 测试：trait object 生命周期；validate 失败不启动。
- 验收：`cargo test -j 2 -p simulator driver`。

### T3.1 Modbus TCP multi-unit

- 依赖：T3.0、T1.4
- 文件：`crates/simulator/src/driver/modbus/`
- 实现：TCP slave；多 unit；多设备 block；FC 1/2/3/4/5/6/15/16；32 位字节序；写回模型；连接上限；动态端口。
- 测试：多 unit 读写；跨寄存器；写回跨协议；异常码；并发连接。
- 验收：`cargo test -j 2 -p simulator --test modbus_e2e`。

### T3.2 OPC UA address space

- 依赖：T3.0、T1.6
- 文件：`crates/simulator/src/driver/opcua/`
- 实现：Device→Object、Variable→Variable；DataType/AccessLevel/EngineeringUnits/EURange；quality/timestamp；稳定 NodeId；写回模型；model_version 重建；会话 cancel。
- 测试：browse/read/write；多设备；类型映射；quality；重建无旧表。
- 验收：`cargo test -j 2 -p simulator --test opcua_e2e`。

### T3.3 REST / SSE

- 依赖：T1.6、T3.0
- 文件：`crates/simulator/src/rest/`
- 实现：`/api/v1/features/model/devices/values`；`PUT` 写值；SSE values；健康/指标；错误 JSON；动态端口。
- 测试：CRUD 读；写值跨协议；SSE 帧；错误码；模型版本。
- 验收：`cargo test -j 2 -p simulator --test rest_e2e`。

### T3.4 Cross-protocol consistency

- 依赖：T3.1–T3.3
- 文件：`tests/cross_protocol.rs`
- 实现：同一变量经 Modbus/OPC UA/REST 读同一 DataValue；写一侧，另一侧下一拍/下一刷新可见。
- 测试：值/quality/timestamp；写回；设备隔离。
- 验收：`cargo test -j 2 -p simulator --test cross_protocol`。

### T3.5 M3 gate

- 动作：`just gate`；协议 e2e；更新 status/verification；提交 milestone。

### M3 完成记录

2026-12-15 完成 T3.0–T3.5，停在 M3 gate，未进入 M4。实现路径与计划的差异：

- Driver 实现落在 `crates/simulator/src/driver.rs` + `registry.rs`，协议实现为 `driver_modbus.rs` / `driver_opcua.rs`。
- Modbus M3 使用自研 TCP 帧解析（FC 1/2/3/4/5/6/15/16），不引入 RTU 依赖；RTU 由 **T5.8** 承接（M4 未做）。
- REST/SSE 与 `simulator run` 已落地，运行时共享一个 `SimulationState`：快照只读，写统一经 `WriteSource` + ack 回执。
- 协议 e2e 使用 `127.0.0.1:0` 动态端口；示例配置使用非特权端口 `1502/4840/28080`。
- M3 不提供 REST 动态配置 reload；单驱动 `rebuild` 已实现并由 OPC UA 重建测试覆盖，完整 DriverManager 动态生命周期在 M4。

## 6. M4 — DriverManager + IEC104

### T4.0 Feature matrix

- 依赖：T3.0
- 文件：`crates/simulator/Cargo.toml`、`justfile`、`.github/workflows/ci.yml`（可选）
- 实现：`opcua/modbus/iec104/iec101/pmu/s7/eip/melsec/fins/dlms/rest/lua/full` feature；`minimal` 档；未编译协议错误。
- 测试：minimal/default/full 构建；`GET /features`。
- 验收：`cargo build -j 2 -p simulator --no-default-features --features rest`、默认、`full`。

### T4.1 DriverManager lifecycle

- 依赖：T3.0、T1.3
- 文件：`crates/simulator/src/driver/manager.rs`
- 实现：命名实例；start/stop/reload；配置校验；device 集合；同协议重叠拒绝；状态/错误；live vs restart。
- 测试：启停；非法配置；重叠；restart 隔离；状态上报。
- 验收：`cargo test -j 2 -p simulator driver_manager`。

### T4.2 Dynamic config API

- 依赖：T4.1、T3.3
- 文件：`crates/simulator/src/rest/config.rs`
- 实现：`PUT /api/v1/drivers/{id}`；`POST /api/v1/config/reload`；`GET /api/v1/config/status`；`GET /api/v1/events/stream`；model_version。
- 测试：live apply；restart required；reload 失败保留旧模型；事件流。
- 验收：`cargo test -j 2 -p simulator --test config_api`。

### T4.3 IEC104 driver

- 依赖：T4.1
- 文件：`crates/simulator/src/driver/iec104/`
- 实现：复用 v1 `iec104` codec/server 结构；映射 CA/IOA/TI；总召/变化/时钟；45–51 控制；quality/qds；动态口。
- 测试：GI；COT3；控制矩阵；重连；quality。
- 验收：`cargo test -j 2 -p simulator --test iec104_e2e`。

### T4.4 M4 gate

- 动作：feature 矩阵 + lifecycle + IEC104；更新 status/verification；提交 milestone。

### M4 完成记录

2026-12-15 完成 T4.0–T4.4，停在 M4 gate，未进入 M5。实际实现与计划的差异：

- T4.0：`default = opcua+modbus+iec104+rest+lua`；minimal 为 `--no-default-features --features rest`；full 构建包含 M5 预留 feature，但 M4 只注册 Modbus/OPC UA/IEC104，其他协议启用时明确 Unsupported。集成测试用 `[[test]] required-features` 声明依赖（D53），`just feature-matrix` 对 minimal 档额外跑 `clippy --all-targets` 与 `cargo test`，`tests/feature_gates.rs` 覆盖三档裁剪错误路径。
- T4.1：`DriverManager` 落在 `crates/simulator/src/manager.rs`；命名实例、状态、同协议设备重叠拒绝、单实例失败隔离与旧 driver set 回滚均已实现。
- T4.2：动态 API 在 `crates/simulator/src/rest.rs`；`PUT /drivers/{id}`、`POST /config/reload`、`GET /config/status`、`GET /events/stream` 已落地。成功 reload 只递增一次 model_version，兼容值从旧 Snapshot 迁移。
- T4.3：IEC104 复用 `crates/simulator/src/iec104/{link,asdu}.rs` 的 v1 codec，新增 v2 projection server；支持 CA/IOA/TI、STARTDT、GI、COT3、时钟同步、45–51、QDS/CP56 和重连。控制矩阵 e2e 证明 select 不落值、select→execute 落值并回 ActTerm，只读 IOA/未支持 TI/错误 CA 一律负确认且不写模型。
- T4.4：`just gate-full` 包含 feature 三档、M3/M4 e2e、第三方 IEC104 master、feature 裁剪错误路径；真实 `simulator run` 四协议 smoke 通过（115 测试）。

## 7. M5 — 其余协议 + 迁移

每个协议任务都遵循同一模板：复用 v1 codec/server 结构；只重写模型投影/写回/生命周期；用 v1 的第三方客户端做 e2e；动态端口；无固定端口表。

两处例外：串口类任务（T5.1 IEC101、T5.8 Modbus RTU）没有端口可动态分配，改用 `socat` pty 对建虚拟串口，并在 `simulator check` 阶段校验串口参数；T5.8 复用 v2 自己的 Modbus PDU 处理器而非 v1 的 `rmodbus` 栈（理由见该节与 D57）。

### T5.1 IEC101

- 文件：`crates/simulator/src/driver/iec101/`
- 测试：FT1.2、总召、FCB、控制；`socat` pty。
- 验收：`cargo test -j 2 -p simulator --test iec101_e2e`（无 pty 则 SKIP + 记录）。

### T5.2 PMU

- 文件：`crates/simulator/src/driver/pmu/`
- 测试：CFG-1/CFG-2/DATA；fps；双管道；单位。
- 验收：`cargo test -j 2 -p simulator --test pmu_e2e`；`PmuSim` 缺失则 SKIP。

### T5.3 S7

- 文件：`crates/simulator/src/driver/s7/`、`vendor/snap7-server/`
- 测试：DB/MK/PE/PA、bit/word/dword、写回、SZL/clock。
- 验收：`cargo test -j 2 -p simulator --test s7_e2e`。

### T5.4 EtherNet/IP

- 文件：`crates/simulator/src/driver/eip/`
- 测试：显式 tag、Class 1 assembly、写回、双端口。
- 验收：`cargo test -j 2 -p simulator --test eip_e2e`。

### T5.5 MELSEC

- 文件：`crates/simulator/src/driver/melsec/`
- 测试：3E/4E、D/W/M/X/Y/B/F、字序、错误码。
- 验收：`cargo test -j 2 -p simulator --test melsec_e2e`。

### T5.6 FINS

- 文件：`crates/simulator/src/driver/fins/`
- 测试：UDP/TCP、0101/0102/0104、区域、bit、错误码。
- 验收：`cargo test -j 2 -p simulator --test fins_e2e`。

### T5.7 DLMS

- 文件：`crates/simulator/src/driver/dlms/`
- 测试：TCP wrapper、GET/SET、with-list、HLS-GMAC、suite0。
- 验收：`cargo test -j 2 -p simulator --test dlms_e2e`。

### T5.8 Modbus RTU（serial 从站）— **done（2026-12-15）**

- 依赖：T3.1（PDU 处理器）、T4.1（DriverManager 生命周期）
- 文件：`crates/simulator/src/driver_rtu.rs`、`crates/sim-core/src/config.rs`、`crates/sim-core/src/validate.rs`、`schema/plant.schema.yaml`、`crates/simulator/Cargo.toml`
- 背景：v1 把 Modbus 当成**协议族**（TCP 与 RTU 两个面共用一份点表，可同时运行，见 `../simulator/README.md` 协议表的 Modbus TCP / Modbus RTU 两行）。v2 M3 只落了 TCP，本次改动前的 `docs/architecture.md` §6.1 与本文「M3 完成记录」都只写着「RTU 留到 M4/M5」，而 M5 原先没有对应条目——本节补上，否则两头不落地。
- 实现：
  - 配置：`drivers.{id}.options.transport: tcp | rtu`（缺省 `tcp`）。`rtu` 时 `bind` 是**串口路径**（`/dev/ttyUSB0`、`COM4`）而不是 `host:port`；串口参数走 `options`：`baud`（默认 9600）、`data_bits`（5..=8，默认 8）、`stop_bits`（1|2，默认 1）、`parity`（`none|even|odd`，默认 `none`）。这些必须在 `simulator check` 阶段逐项校验并拒绝非法值（v1 是在 load 期校验），schema 同步描述（见 D56）。
  - feature：新增 `modbus-rtu = ["modbus", "dep:serialport"]`，`serialport = "4.9"`（MPL-2.0，v1 已用于同一用途）。**不进 `default`**，只进 `full`，因此 minimal/default 构建不引入串口依赖；未编入该 feature 时配置 `transport: rtu` 必须返回明确 `Unsupported`，不得假可用（同 D49）。`GET /api/v1/features` 在编入时增加 `modbus-rtu`（见 D57）。
  - 帧层：复用 `driver_modbus.rs` 现有处理器——FC 1/2/3/4/5/6/15/16 的入参已是 `&pdu`、返回 `Ok(response_pdu)`，只需把 TCP 的 `respond()` 拆成「成帧 + PDU 派发」两层。RTU 成帧 = 从站地址(1) + PDU + **CRC16**（Modbus 多项式 0xA001，初值 0xFFFF，小端追加），MBAP 的 transaction/protocol-id/length 字段全部不参与；帧边界按 3.5 字符时间做间隔容忍（v1 用短轮询读，可沿用），CRC 或长度错误的帧**静默丢弃**（不回异常，RTU 惯例）。
  - 地址映射：仍按 driver instance 的 `ModbusMap`——RTU 实例有自己的 map 与 unit 空间，与 TCP 实例互不影响；投影只读 Snapshot，写走统一 `WriteSource` + ack（不变量，不得持有独立 image）。
  - **重叠规则修正（硬前提）**：`validate::validate_drivers` 现在只按 `Protocol` 分组，会把「同一设备的 Modbus TCP + Modbus RTU」判成重叠而拒绝，而 v1 语义恰恰是两个面共用同一份点表。改为按 `(protocol, transport)` 分组：**同 transport 内仍拒绝重叠**，不同 transport 允许共存（见 D56，`architecture.md` §6.2 的重叠规则已同步改写）。不修这一条，本节功能无法配置出来。
  - 生命周期：rtu 实例纳入 DriverManager 的 validate/start/stop/reload/status；`GET /api/v1/config/status` 的 `bind` 显示串口路径；`readyz` 计入 enabled 的 rtu 实例；打开串口失败只让该实例 `Failed` 并写 `last_error`，不影响其他驱动（T4.1 隔离语义）。`transport`、`bind`、串口参数变化一律 `restart-required`（`architecture.md` §6.2 已把 bind/串口/协议栈参数列为不可 live apply 项）。
  - 可观测性：启动日志打印实际串口路径与串口参数（不打印任何凭据）；实例停止后必须释放串口句柄，否则第二次 restart 会打不开端口。
- 测试：`tests/modbus_rtu_e2e.rs`（`required-features = ["modbus-rtu"]`）。本机无物理环回口，用 `socat` pty 对建虚拟串口对（AGENTS §6）；自构 RTU 帧覆盖 FC3/FC4 读、FC6/FC16 写回模型、坏 CRC 被丢弃且连接可用、未映射地址→异常码、写拒绝→异常码、CRC 前的地址不匹配不回包。TCP + RTU 双面同设备再加一例：一侧写、另一侧下一拍可见（跨协议同值不变量）。无 `socat`/pty 时按 AGENTS §6 SKIP，并在 `docs/verification.md` 记原因与影响，**不得记成 pass**。
- 验收：`cargo test -j 2 -p simulator --test modbus_rtu_e2e`；`cargo build -j 2 -p simulator --no-default-features --features rest` 成功且 `Cargo.lock` 不因 default 档引入 serialport；`cargo build -j 2 -p simulator --features full` 成功；`gate-full` 增加 rtu 档（`--features modbus-rtu`）与上面这条 e2e。
- 明确不做：RTU **主站**（只做从站）、Modbus ASCII、串口热插拔自动重连策略（首版打不开就 `Failed`，由 restart 恢复）、为 RTU 引入第三方协议栈。

#### T5.8 完成记录

- 落地文件：`crates/sim-core/src/transport.rs`（新增）、`crates/simulator/src/driver_rtu.rs`（新增）、
  `crates/sim-core/src/validate.rs`（重叠改按 `(protocol, transport)`）、`crates/simulator/src/registry.rs`
  （`DriverHandle.transport` + `face_compiled`/`face_name`）、`crates/simulator/src/manager.rs`
  （`build_driver` 按 `(protocol, transport)` 分派 + features 报 `modbus-rtu`）、
  `crates/simulator/src/driver_modbus.rs`（拆出 `dispatch_pdu`）、`schema/plant.schema.yaml`、`justfile`（`m5-e2e` + rtu 构建档 + serialport 归属断言）。
- 测试：`tests/modbus_rtu_e2e.rs` 2 例（pty 帧矩阵 + DriverManager 生命周期/隔离/restart-required）、
  `crates/sim-core/tests/m1.rs` 新增 face 用例（含 8 组非法串口配置）、
  `tests/feature_gates.rs` 新增 rtu 编入/未编入两面、`tests/run_smoke.rs` 增加 RTU 面（写 33/读 44 跨面一致 + 退出码 0）。
- 决策：D58（RTU 只对 map 内 unit 应答、无广播 0；帧边界用定长探测 + 50 ms 读超时替代 3.5 字符间隔，因 pty 不遵守线速）。
- 门禁：`just gate-full` 全绿（default 档 121 测试，RTU 档 simulator 84）；证据见 `docs/verification.md`「2026-12-15 / M5 / T5.8」。
- 与计划的偏差：无。串口 e2e 按硬边界用 `socat` pty 实跑，未 SKIP。

### T5.9 v1 migration + differential

- 依赖：M3–M5 协议
- 文件：`crates/simulator/src/migrate.rs`、`tests/migration.rs`、`tests/differential.rs`
- 实现：v1 `config.yaml` + `points.yaml` → v2 `plant.yaml`；`source.script.expr` → `source.expr`；`unit_id`/address 映射；同场景 v1/v2 双跑，重叠协议响应差分。
- 测试：迁移示例；v1/v2 值/地址/读写一致；差异白名单。
- 验收：`cargo test -j 2 -p simulator --test migration differential`。

#### T5.9 完成记录（2026-12-15）

- 落地：`crates/simulator/src/migrate.rs`（纯函数 `migrate`/`migrate_str`）、`simulator migrate` CLI、
  `tests/migration.rs`、`tests/differential.rs`、`sim-core` 的 `expr` 上下文补齐 v1 数学函数/常量。
- 覆盖：真实 v1 `config-100.yaml` + `points-100.yaml`（100 点）迁移后可加载；50 个 Modbus 映射、
  20 个 104 IOA、显式 TI、16 个 PMU 通道引用、脚本源全部对齐；opt-in 段（S7/MELSEC/FINS/EIP/DLMS/RTU）
  的 point 引用改写为 `device.variable`；无源点保留客户端可写。
- 差分（**部分完成，见 D64**）：常量/step/sine/ramp/expr 的首拍值按 v1 `src/model.rs` 源码语义钉死比对，
  映射投影逐点比对；差异白名单见 `tests/differential.rs`（`update_ms→tick_ms`、random 的
  v1 thread_rng vs v2 种子流、104 timing、OPC UA URL/auth、101 dormant）。
  **未做**：计划原先要求的「同场景 v1/v2 双进程响应差分」。因此线格式级差异没有被覆盖（例如
  v1 Modbus 由独立线程刷存储、比 REST 滞后一个 `update_ms`）——但依 D66 这类差异是 v1 的
  **实现副作用**而非正确性要求，v2 单线程共享同一份 truth 快照因此不存在该滞后，属设计优势。
  该项原拟转 T6.1，现依 D66/D67 **作废（不是欠账）**，改由 `docs/coverage-matrix.md` 回答
  「v2 是否覆盖 v1」，并明确不声称字节等价。
- 门禁：`cargo test -j 2 -p simulator --test migration --test differential` 6 例通过。

### T5.10 Device type library + examples + docs

- 文件：`types/water_meter/`、`types/gas_meter/`、`types/power_meter/`、`types/env_sensor/`、`types/pressure/`、`types/pump/`、`types/valve/`、`types/tank/`；`docs/config-reference.md`
- 实现：每类 `type.yaml` + `default.lua`；`simulator new-device` 复制；示例可跑；README 更新。
- 测试：`simulator check` 所有示例；`new-device` 生成文件可加载。
- 验收：`just schema-check` + `cargo test -j 2 -p simulator --test examples`。

#### T5.10 完成记录（2026-12-15）

- 类型库：`types/{water_meter,gas_meter,power_meter,env_sensor,pressure,pump,valve,tank}/`
  各 `type.yaml` + `default.lua`；每类 3–6 个变量，脚本实现设备内因果（积分/派生量/告警/执行器跟随），
  无跨设备访问。
- CLI：`simulator new-device <plant.yaml> --type <type> --id <id> [--copy-script] [--types-root <dir>]`。
  首次使用类型时把 `default.lua` 复制到 `scripts/<type>.lua`（共享）；`--copy-script` 复制到
  `scripts/<id>.lua`；自动分配下一个 Modbus unit 与 IEC104 CA；plant 临时文件通过
  Model/Lua/Registry 校验后才原子替换，失败回滚并删除新建脚本。
- schema：`tools/check_schema.py` 现在同时校验 `examples/*.yaml` 与 8 份 `types/*/type.yaml`，
  并检查每类 `default.lua` 存在。（T6.9 起另加 `examples/faces/*.yaml` 8 份，见 §11.6。）
- 测试：`tests/examples.rs` 3 例（所有 example `simulator check`、8 类模板加载 + Lua dry-run、
  new-device 两次添加 water_meter 并断言 unit=3/4、ca=3/4 与脚本复制）。
- 文档：`docs/config-reference.md`（顶层/变量/source/Lua/类型库/驱动/迁移/校验）；README 同步。

### T5.11 Final gate

- 动作：`just gate-full`；协议面 e2e（含 Modbus TCP + RTU）；差分；更新 status/verification；最终提交。
- 验收：M5 全部任务关闭；无无主 TODO；无密钥；文档/schema/示例同步。

#### T5.11 完成记录（2026-12-15）

- `just gate-full` 全绿（EXIT=0）：fmt / clippy `-D warnings` / workspace 测试 / schema-check /
  m3-e2e / m4-e2e / m5-e2e（七协议 + RTU + migration + differential + examples + full smoke）/
  feature matrix（minimal、default、full、modbus-rtu，serialport 归属断言）。
- workspace 测试 141 例通过；gate 各档累计 56 个 `test result: ok`、208 次测试执行。
- 修复 smoke 暴露的真实集成缺口：S7/EIP/MELSEC/FINS/DLMS 未注册进 `DriverManager`，PMU
  在 tokio 上下文 `block_on` panic（D61）。
- 文档：status/verification/README/decisions/architecture/implementation-plan/config-reference 同步；
  M5 结束，无历史/跨设备/61850/完整 companion/Web/云/多租户/认证扩展。

## 7.1 M5 收口补漏（2026-12-16 审查新增）

M5 gate 后做了「计划 vs 代码」逐项审查（读断言，不看状态表），发现两处**计划要求但实现缺测试/缺落地**
的项。它们都在 v2 内部、可测试闭环，故补在 M5 收口而不是推到 M6。

### T5.12 MELSEC / FINS 32 位字序 `high_low` 覆盖

- 背景：T5.5/T5.6 的测试项都写了「字序」，实现有 `MelsecWordOrder::HighLow`/`FinsWordOrder::HighLow`
  分支（`crates/simulator/src/melsec/image.rs:279`、`crates/simulator/src/fins/image.rs:401`），
  但**全仓库没有任何断言走 HighLow**——e2e 与单测夹具都固定 LowHigh。字序恰恰是这类
  PLC 协议最易错的地方，未测分支等于没有。
- 实现：给两协议的 image 单测补 HighLow 的 u32/i32/f32 编解码往返 + 「同一值在 LowHigh 与
  HighLow 下字序相反」的对照断言；e2e 各加一例：`word_order: high_low` 实例经第三方客户端
  读回同一 32 位值。
- 验收：`cargo test -j 2 -p simulator --test melsec_e2e --test fins_e2e`；
  `cargo test -j 2 -p simulator --lib melsec fins`。

#### T5.12 完成记录（2026-12-16）

- 单测：`melsec/image.rs` 与 `fins/image.rs` 各新增 4 例（此前两文件的 image 层**没有测试模块**）：
  high_low 与 low_high 字序互为逆序、32 位三类型（u32/i32/f32）在 high_low 下往返、
  用错字序解码必然得到不同值（防两分支退化成一回事）、16 位类型不受字序影响。
- e2e：`melsec_high_low_word_order_reverses_32bit_values`、
  `fins_high_low_word_order_reverses_32bit_values` 各 1 例，用第三方客户端读**原始字序列**
  断言线序（D120 u32=0xEE6B2800 → `[0xEE6B, 0x2800]`，与 low_high 断言的 `[0x2800, 0xEE6B]` 相反），
  并写回原始双字验证读写两侧同规则（`[0x4000, 0x0000]` → 模型 2.0f32）。
  `write_project` 增加 `word_order` 形参，原用例固定传 `low_high` 保持既有断言不变。
- 顺带修掉一个 HEAD 遗留缺陷：`registry::tests::registry_rejects_protocols_that_are_not_compiled_in`
  仍按 M4 前提断言「M5 七协议一律拒绝」，而 D61 已把它们注册进 `face_compiled`；full 档
  `cargo test --lib` 直接失败。默认档能过，所以 `gate-full` 没抓到——这正是 T6.7（full 档未入闸）
  的实例。测试改为按 `cfg!(feature = …)` 双向断言：编入必须 validate 通过，未编入必须 Unsupported。
  已在 default / minimal / full 三档分别验证。

### T5.13 D37 质量投影在无质量协议上落地

- 背景：D37 要求无质量协议「有失败响应则用失败响应，否则返回最后值 + 一次性 warn」。实际
  所有无质量面（Modbus TCP/RTU、S7、EIP、MELSEC、FINS、PMU、DLMS）只取 `value`，
  `quality` 完全不参与——degraded 设备置 `Bad` 后（`crates/sim-core/src/runtime.rs:279`），
  协议侧静默返回坏值，运维无法从日志发现（`docs/status.md` 的 IEC104 记录同样依赖这条）。
- 实现：按 D63 在 `SimulationState` 增加投影读取入口 `project` / `observe_projected`，内部由
  `crates/simulator/src/projection.rs` 的 `QualityWatcher` 做 episode 去重告警与可断言的
  `degraded_points()`；7 个无质量面（Modbus TCP/RTU 经 `snapshot_value`、S7/EIP/MELSEC/FINS/DLMS/PMU
  经 `project`）统一走该入口。不改 wire 语义、不伪造 quality 字段。Modbus 与 RTU 分别以
  `modbus` / `modbus-rtu` 为 face 名上报（`dispatch_pdu` 加 `face` 形参），与 D56 的两面区分一致。
- 测试：watcher 单测（首次劣化告警 1 次、持续劣化不重复、恢复后再次劣化重新告警）；
  一例端到端：设备 degraded 后经 Modbus TCP 读回仍拿到最后值，且告警发生一次。
- 验收：`cargo test -j 2 -p simulator --lib projection` + `just gate`。

#### T5.13 完成记录（2026-12-16）

- 落地：`crates/simulator/src/projection.rs`（`QualityWatcher`：episode 去重 + `degraded_points()`）；
  `SimulationState` 新增 `project` / `observe_projected` / `degraded_points`，并持有唯一的 watcher
  实例（按 `device.variable` 记账，跨驱动共用，所以同一点被 Modbus/S7/REST 同时读也只算一次故障）。
- 接线：S7/EIP/MELSEC/FINS/DLMS/PMU 的逐点读改走 `state.project("<face>", …)`；
  Modbus 保持「每请求 clone 一次快照」的批量路径，在 `snapshot_value` 里调
  `observe_projected(face, …)`，并由 `dispatch_pdu` 新增 `face` 形参把 `modbus` 与
  `modbus-rtu` 分开上报（D56 的两个面各自可归因）。
- 热路径：`check` 先读 `AtomicUsize` 计数，健康且无在记录事件时**不加锁、不分配 key**
  （FC3 一次 125 寄存器 = 125 次调用）；单测 `the_fast_path_reopens_after_every_point_recovers`
  保证计数器不会漂移、事件关闭后快路径不会吞掉新故障。
- 测试：`projection.rs` 单测 4 例（episode 只报一次 / 恢复后再故障重新报 / 按点独立 /
  `check` 与 `observe` 共用状态 / 快路径复归）；`tests/quality_projection.rs` 1 例真实链路
  （`required-features = ["modbus", "lua"]`）：真让一台设备的 Lua 每拍 error → 达到
  `fail_threshold` → degraded → 值置 Bad 冻结，再经**真实 Modbus TCP 服务**读回。
  断言三件事：坏值照旧返回最后值（不伪造 quality）、同服务上的健康点不受影响、
  再读 20 次仍只算一个 episode。
- wire 语义：**未改**。这些协议仍然返回原值、不新增 quality 字段（D37 红线）；
  新增的只是可观测性（stderr 告警 + `degraded_points()`）。
- 门禁：`quality_projection` 已加入 `m5-e2e`；full 档 clippy `-D warnings`、minimal 档
  clippy + build + test、`just gate-full` 全绿。

## 7.2 T6.7 / T6.8 提前收口（2026-12-16）

这两条是「防同类漏网」的廉价项，不等 M6，直接补在收口里。

**T6.7 — full 档单元测试入闸**

- 改动：`just feature-matrix` 增加 `cargo test -j 2 -p simulator --features full --lib`。
- 有效性做了反向验证（否则只是装饰）：把 `registry.rs` 临时回退到修复前版本，full 档
  该行 **FAILED**，而 default 档 `cargo test --lib` 仍 **ok** —— 这正是 M5 期间那条过期
  断言能一路混过 `gate-full` 的确切原因。回退已还原。
- 范围说明：full 档 e2e 已由各 `--test` 行覆盖，这里补的是**单元测试**在 full 档执行。

**T6.8 — 单实例 stop 隔离断言**

- 事实修正（重要）：`apply_driver_cfg`（包括 `enabled: false`）走 `apply_model`，会
  **整套 stop 再整套重新 bind**（D50），所以它不是单实例停止 —— 禁用 mb1 会把 mb2 也
  重绑到新的动态端口。真正的单实例生命周期在 `ProtocolDriver` 层；manager 层的
  `stop_driver/start_driver` 仍属 T6.2。
- 断言因此分两层：
  1. `one_face_can_be_stopped_without_disturbing_the_other`（驱动层，真隔离）：两个
     `ModbusServer` 实例共用一份模型，stop 其一 → 该监听端口确实不再接受连接，邻居仍
     `Running` 且经真实 FC3 读到模型值 7；再用 D48 `rebuild` 单独复活它，全程邻居可服务。
  2. `disabling_a_face_applies_live`（manager 层）：`enabled: false` 是 live 变更、被禁用
     的面如实上报 `enabled=false`、ready 只要求 enabled 的面在跑。
- 顺带修掉一个真实的状态谎报：`DriverManager::stop()` 逐个 `driver.stop()` 却从不回写
  registry，于是进程退出过程中 `GET /api/v1/config/status` 仍把每个面报成 `running`
  （`is_ready` 只因为 simulation 标志才变 false）。supervisor 轮询会看到一套健康的驱动。
  补 `self.registry.set_status(driver.status())`，由 `shutdown_reports_running_faces_as_stopped`
  钉住：该用例在 `stop()` **之前**先断言该面确实 `Running`，未修复时它 FAILED
  （`left: Running, right: Stopped`），修复后 ok。
  注：这条断言最初写在禁用用例里是**空转**的（被禁用的面从来不会 Running），已拆成独立用例。

## 8. 阻塞与降级

- 同一问题 3 轮未解决：写 `BLOCKED.md`，停止该分支，继续不依赖它的任务。
- 缺第三方客户端/串口/网络：SKIP 并记录“不可达原因 + 影响”；不得伪造成通过。
- 协议规范细节冲突：优先按 v1 已验证行为 + 第三方客户端实测；在 `decisions.md` 记录取舍。
- 性能不达标但功能正确：先记录基准，不在 M1–M5 内做非必要优化；除非阻塞测试稳定性。

## 9. M6 Backlog（2026-12-16 依 `docs/coverage-matrix.md` 重排）

**排序依据变更**：原表按「发现顺序」列，现按 D66 的定位重排——
**协议正确性缺口 > 测试债（实现已在，补测即可）> 产品面补齐 > 示例**。
每条右侧「来源」指向 `coverage-matrix.md` 的章节，缺口性质（实现无 / 测试无）已在表内标注。

### 9.1 P0 — 协议正确性缺口（实现本身没有，影响真实采集端）

**P0 已全部关闭（M6-A，见 §10）**：下面四条保留原文以便追溯当初的判定依据，
最终状态以 §10 与 `docs/coverage-matrix.md` 为准。

| 项 | 内容 | 来源 |
|---|---|---|
| ~~T6.3~~ | **IEC104 链路监督**：发送侧 k 窗口节流（`k` 已可配但 `push_changes` 形参是 `_k`、`SeqState::in_flight` 未被 server 使用）+ t1/t2/t3 三个计时器 + 空闲主动 TESTFR + 超时断开 | §5 |
| ~~T6.15~~ | **IEC104 伪确认码对齐**：未识别 TI 应回 `COT 44\|NEG`、unknown CA 应回 `COT 46\|NEG`（v1 `iec104/server.rs:754,764` 即如此并有断言），v2 现在一律回 `COT 7\|NEG`（`server.rs:507`，`asdu.rs` 只有 45/47 且仅 clock-sync 路径用）。master 靠 NEG 位仍能判失败，但 cause 不是标准伪码 → 属规范正确性缺口，不是测试债。**注意这是行为变更**：`iec104_e2e.rs:347`（unknown TI → `COT_ACTCON`+neg）与 `:362`（foreign CA → `cot == COT_ACTCON`）两条断言把现状钉住了，必须先追加决策再同步改写这两条断言，不得靠放宽测试达成。顺带补 strict-GI 拒绝断言：可达分支为 VSQ、QOI 值、QOI 长度三例，第四臂 `RejectNotIc` 在 `TI_C_IC` 匹配分支内按构造不可达 | §5 |
| ~~T6.11~~ | **OPC UA 安全面**：`security_policies`（Basic256Sha256 + SignAndEncrypt）+ 证书/私钥加载配置路径 + `users`（用户名密码、`anonymous: false`、错密码拒绝）+ 加密会话读写 e2e。当前端点硬编码 `SecurityPolicy::None`（`driver_opcua.rs:139`），schema 无对应字段。按 D42 先做依赖审查（async-opcua 已带 crypto，预计不新增依赖） | §13 |

理由：v2 可无限堆积在途 I 帧、链路静默也不断开——对接带监督窗口的生产 master 会暴露；
OPC UA 生产采集端普遍要求加密 + 账号。这两条不是"补个测试"能关掉的。

### 9.2 P1 — 实现已在、测试债（补测不动实现，收益直接）

| 项 | 内容 | 来源 |
|---|---|---|
| ~~T6.11a~~ | OPC UA **subscription + monitored item** e2e：`SimpleNodeManagerImpl::create_value_monitored_items`（async-opcua 0.19 `node_manager/memory/simple.rs:187`）在节点存在 read callback 时把它装成 sampler，v2 每个变量都 `add_read_callback`，故能力很可能已具备但未证实。先用一个 e2e 判定，通则记覆盖，不通升级为缺口 | §13 |
| ~~T6.4~~ | IEC104 非数值类型映射（String/Bytes/Timestamp → 对应 TI；原先 `value_as_f64` 折叠成 0.0）+ SQ 打包 | §5；**done（M6-B，见 §11.1）** |
| ~~T6.12~~ | **S7 测试债（e2e 层）**：u8/i8、clock 往返、length 语义、multi-item 读写、`max_connections`、`idle_timeout_s`、两并发/流水线、畸形与半 TPKT；并裁决 T/C 区与跨 PDU 分片 | §8；**done（M6-B，见 §11.2，D79/D80）** |
| ~~T6.13~~ | **EIP 测试债**：11 种 CIP 类型读写、run/idle header、运行时表替换/删点清零；重复 tag 拒绝**已有单测**，e2e 侧启动拒绝归 T6.14 | §9；**done（M6-B，见 §11.3）** |

### 9.3 P2 — 产品面补齐与小项合集

| 项 | 内容 | 来源 |
|---|---|---|
| ~~T6.2~~ | REST 补齐 `GET /metrics`、`GET /api/v1/drivers`、`POST /api/v1/drivers/{id}/start\|stop\|reload`、`GET /api/v1/devices/{id}[/values]`、`POST /api/v1/devices/{id}/reload`。单实例端点用**新的 manager 方法**（不复用 `apply_driver_cfg`，D65） | §14、D62；**done（M6-B，见 §11.4，D81）** |
| ~~T6.14~~ | 帧层/边界补测合集：Modbus 半帧重组 + 流水线双响应 + qty=0 两个 rmodbus 偏离锁定；RTU **8E1 实际流量**（参数校验已有，e2e 只跑 8N1）；IEC101 未知 FC → FC=15（`session.rs:308` 已实现）与同 IOA 不同 TI 不重复发送；MELSEC/FINS 畸形半帧隔离与运行时增删点的本面 e2e（重叠/错配校验已有单测：`melsec/server.rs:656`、`fins/server.rs:838`）；DLMS 删除点返回 typed zero；PMU SOC/FRACSEC 递增 + STAT=0 断言；per-point `interval_ms` 多档刷新对齐 v1 `integration_intervals.rs` 语义 | §3,4,6,7,9,10,12,14 | **done（M6-B，见 §11.5，D82/D83）** |

### 9.4 P3 — 交付物打磨

| 项 | 内容 | 来源 |
|---|---|---|
| ~~T6.9~~ | M5 协议面的完整可跑示例（现仅 1 份 M3/M4 示例） | 本轮审查 | **done（M6-B，见 §11.6，D84）** |

### 9.5 已完成 / 已作废

| 项 | 状态 | 依据 |
|---|---|---|
| ~~T6.1~~ | **作废**：v1/v2 双进程响应差分。改由 `docs/coverage-matrix.md` 回答「v2 是否覆盖 v1」，不声称字节等价 | D66、D67 |
| ~~T6.5~~ | done（2026-12-16）：S7 e2e 覆盖 PE/PA 读 + 写回统一路径 | 本轮实施 |
| ~~T6.6~~ | done（2026-12-16）：PMU e2e 断言 PHUNIT/ANUNIT/DIGUNIT/FNOM 字节偏移与值 | 本轮实施 |
| ~~T6.7~~ | done（2026-12-16）：`feature-matrix` 增加 full 档 `cargo test --lib`，并反向验证有效性 | §7.2 |
| ~~T6.8~~ | done（2026-12-16）：驱动层单实例 stop 隔离 + manager 禁用/停机状态上报；顺带修 `stop()` 谎报 running | §7.2 |
| ~~T6.10~~ | done（2026-12-16）：`omron-fins`/`plc-comm-slmp`/`snap7-client` 移入 dev-dependencies；`melsec`/`fins` 改空 feature；unused dependency warning 清零 | 本轮实施 |
| ~~T5.12~~ | done：MELSEC / FINS `word_order: high_low` 读写双向断言 | §7.1 |
| ~~T5.13~~ | done：无质量协议面的 degraded 一次性告警（D63 形态） | §7.1 |
| — | 跨设备因果、历史数据、完整 61850/companion、Web 大屏、云、多租户、认证体系：**仍未立项** | §0 范围锁定、§15.2 |


## 10. M6-A 协议覆盖面收口（2026-12-16 立项，**已全部完成**）

**状态**：T6.3 / T6.15 / T6.11 / T6.11a 与 M6-A gate 全部关闭。提交 `346647b`（T6.3+T6.15）、
`6ee63fb`（T6.11+T6.11a）与后续文档提交。workspace 测试 149 → **181**，full 档 `--lib` 162，
`just gate-full` EXIT=0。新增决策 D69–D75。覆盖度改判见 `docs/coverage-matrix.md` §5/§13/§16。

实现期间发现并修掉三个真实缺陷，都不是「补个测试」能盖住的：

1. **IEC104 的 `k` 从 M4 起就被解析却从未生效**：`push_changes` 形参写作 `_k`，
   `SeqState::in_flight` 无人调用。修好后暴露既有测试的 master 从不发 S 帧确认——
   它们以前能过只是因为根本没有窗口，现已按 v1 测试 master 的做法补上确认。
2. **同进程两个 OPC UA 实例共用 pki 目录会让加密握手永久挂起**（D74）。未加密会话完全
   正常，所以 M3–M5 从未暴露。把实例序号钉回 0 可精确复现那两条失败且其余全绿。
3. **`simulator migrate` 会静默丢弃 v1 的 104 `timing` 块与 OPC UA 安全配置**：前者让调好
   的 master 落到默认计时器，后者会把带认证的服务器迁移成匿名明文（安全降级）。


依 `docs/coverage-matrix.md` 的 P0/P1 判定，本轮只做**协议覆盖面**（D66 定位下的业务功能）。
不含 T6.2（REST 产品面）、T6.9（示例）、T6.4（104 类型/SQ）、T6.14（边界补测合集）——
它们留 M6-B，并已全部在 §11 关闭。

### T6.3 IEC104 链路监督

- **v1 语义基线**（`../simulator/src/iec104/server.rs`、`config.rs:510-530`）：
  `t1` = 一个完整 k 窗口保持未确认的上限，超过即**断开该 master**（v1 日志
  `k-window unacknowledged past t1, disconnecting master`）；`t2` = 收到 I 帧后延迟确认上限；
  `t3` = 空闲心跳周期，t3 内无入向字节则**主动发 TESTFR ACT**，再给对端 t1 应答；
  约束 `k >= 1`、`t2 < t1 < t3`（k=0 会让窗口门永久 false 而死锁）。
- **v2 现状**：`Config{max_connections, push_ms, k, w}`（`iec104/server.rs:34-39`），
  `k`/`w` 已解析，`w` 用于收方向 S 帧触发；`k` 传到 `push_changes` 时形参写作 `_k`（`:517`）
  所以**发送侧无节流**；`SeqState::in_flight()`（`link.rs:236`）存在但无人调用；
  `serve_connection` 的 `select!` 只有 `stop` / `push` interval / `read`（`:316-355`），
  **没有任何计时器分支**。
- **实现要点**：① `push_changes` 用 `in_flight() < k` 做门，窗口满时保留 diff 到下一轮
  （不得丢变化，也不得无界缓存——缓存策略写进新决策）；② GI 响应同样过窗口门；
  ③ `select!` 增 `sleep_until` 分支实现 t1/t2/t3，t1 超时返回 Err 让连接拆除。
- **配置**：`drivers.{id}.options.{t1_ms,t2_ms,t3_ms}`（v1 用秒，v2 已有 `push_ms`/`tick_ms`
  毫秒惯例，沿用毫秒并记决策）。这三项属协议栈参数 → **restart-required**（M4 语义）。
- **测试**：`iec104_flow`（新测试文件，名字对齐 v1 `integration_iec104_flow.rs`）：
  停发 S/I 帧使窗口满 → 断言在途数不超过 k 且停止后恢复；空转 > t3 → 断言收到 TESTFR ACT
  并回应后连接保持；只发 STARTDT 不应答 → 断言 t1 后**连接被断开**；非法 `t2 >= t1` 配置拒绝。

### T6.15 IEC104 伪确认码对齐（**行为变更**）

- v1：未识别 TI → `COT 44|0x40`，foreign CA → `COT 46|0x40`
  （`v1 iec104/server.rs:1304-1306` 定义 `PSEUDO_UNKNOWN_TYPE=44`/`PSEUDO_UNKNOWN_CA=46`，
  用在 `:754`/`:764`；断言在 `integration_iec104.rs:507-515`）。
- v2：两者都落到 `_ => send_echo(.., COT_ACTCON | pn::NEG)`（`server.rs:507`）即 `7|0x40`；
  `asdu.rs` 只有 45/47 且仅 clock-sync 路径使用。
- **对称性论据**：v2 的 **IEC101 已经正确**——`iec101_e2e.rs:461` 断言 foreign CA 回
  `46 | pn::NEG`。所以这不是"两种设计选择"，而是 104 面漏了对齐，101 面已给出本仓库内的正确形态。
- **必须同步改写的现有断言**（否则等于放宽测试）：`iec104_e2e.rs:347`
  （`wait_for_echo(.., 52, asdu::COT_ACTCON, true)`）、`:362`（`assert_eq!(other_ca.cot, COT_ACTCON)`）。
  先追加决策记录「采用标准伪码，改写这两条断言的理由」，再动代码。
- 顺带补 strict-GI 拒绝断言：`asdu::check_gi` → `GiVerdict` 已实现（`asdu.rs:342-357`、`server.rs` GI 分支）
  但零测试。已断言**可达**的三例（坏 VSQ、QOI 值非 20、QOI 长度不足）；第四臂 `RejectNotIc` 在
  `TI_C_IC` 匹配分支内按构造不可达（v1 同源注释亦如此），故不写断言。

### T6.11 OPC UA 安全面

- **v2 现状**：端点硬编码单条 `none`——`SecurityPolicy::None` + `MessageSecurityMode::None` +
  `&[ANONYMOUS_USER_TOKEN_ID]`（`driver_opcua.rs:137-143`），另有 `.pki_dir(temp)` 与
  `.create_sample_keypair(true)`（`:118-124,129`）——**证书基础设施已在**，缺的是配置与端点矩阵。
  schema 的 `drivers.*.options` 是 `additionalProperties: true` 开放对象，取值由 sim-core 语义校验强制。
- **依赖前提（已核实，不新增依赖）**：`async-opcua-crypto 0.19` 已在 `cargo tree -p simulator` 内
  （纯 Rust：aes/cbc/hmac/rsa/const-oid，**无 openssl、无 ring**），`ServerBuilder` 已暴露
  `certificate_path` / `private_key_path` / `pki_dir` / `trust_client_certs` / `add_user_token` /
  `with_authenticator`；`ServerUserToken::user_pass(user, pass)` 即 v1 用的形态。
  故按 D42 无需新增第三方 crate。
- **配置形态**（`drivers.{id}.options`，全部 restart-required）：`security_policies`
  （`none | basic128rsa15 | basic256 | basic256sha256`，可多条）、`anonymous: bool`（默认 true，
  保持现网兼容）、`users: [{username, password}]`、`certificate` / `private_key`（可选路径，
  缺省用 sample keypair）、`trust_client_certs: bool`。
- **必须继承的 v1 安全约束**（`v1 src/config.rs:209-218`）：只配了 `none` 却提供明文
  username/password 时**拒绝加载**，错误信息要提示「加一条 secured policy」。这是防止
  凭据在 NoSecurity 通道上裸奔的门禁，不能为了易用放宽。
- **测试**（新 `opcua_security_e2e`，`[[test]] required-features = ["opcua","lua"]`）：
  ① `GetEndpoints` 广告出 `Basic256Sha256` + `SignAndEncrypt`，且 `anonymous: false` 时
  token 列表不含 anonymous；② 错密码会话不可用（读不到 Good 值）；③ 正确密码在
  SignAndEncrypt 通道上读到与 REST 同值、写回模型；④ 非法组合（none+users、未知策略名、
  证书路径不存在）在 `simulator check` 阶段拒绝。测试证书生成到 temp 并互相信任，
  **不得把证书/私钥提交进仓库**。

### T6.11a OPC UA subscription 证实

- **已验证的前提**：async-opcua 0.19 `SimpleNodeManagerImpl::create_value_monitored_items`
  （`async-opcua-server-0.19.0/src/node_manager/memory/simple.rs:187-230`）在节点**已注册
  read callback** 时调用 `self.samplers.add_sampler(.. cb ..)`，即把 callback 当采样源；
  v2 对每个变量都 `add_read_callback`（`driver_opcua.rs:375`）。故订阅**很可能无需实现代码即可工作**。
- **任务**：写 e2e（同文件即可）：`create_subscription` + `MonitoredItemCreateRequest` +
  `DataChangeCallback`，改模型值（REST 写或 tick 推进）后断言回调至少触发一次且值正确；
  再断言 `send_initial_values` 的首值正确。
- **失败分支**：若订阅确实不通，升级为缺口并在同批内实现（届时若需要 `trust_client_certs`
  之外的库能力，先按 D42 记决策）。
- **原「顺带钉死一个语义」经实测不可观测，已删除（D77）**：未注册节点在 async-opcua 里
  根本没有 sampler（只有已注册 read callback 的节点才会被 `add_sampler`），因此既不会静默
  投旧值也不会投状态码，而是**零通知**；把 driver callback 改成返回 Good 默认值也不改变
  该节点的 read 结果（`BadNodeIdUnknown` 出自地址空间查找，不是 callback）。照原样写会
  是永真断言，故不保留。它想防的风险由**更强且可观测**的保证接管：模型变更必经 `rebuild`，
  而 rebuild 拆服务器并使旧会话整体失效（`opcua_e2e::opcua_rebuild_...` 已断言），
  旧订阅不可能继续投已删点的旧值。同时把 `missing_node_reads_...` 收紧为
  「状态恰为 `BadNodeIdUnknown` 且不携带 payload」，并注明状态来源，不再误记为 callback 之功。

### M6-A gate

- `just gate-full` 全绿，且新增 `m6a-e2e` recipe：`iec104_flow`、`iec104_e2e`、`iec104_third_party`、
  `opcua_e2e`、`opcua_security_e2e`；`feature-matrix` 三/四档不得因新代码破功
  （`opcua` 关掉时 security 测试不编、minimal 档 `cargo test` 仍绿）。
- `simulator run` smoke 增一条：带 `security_policies` 的 opcua 实例能启动、日志打印实际地址、
  优雅停止退出码 0。
- 文档同步：`coverage-matrix.md` 对应行改判、`status.md` §6、`verification.md` 证据、
  `config-reference.md` 新增 opcua/iec104 options、`decisions.md` 追加 D69+。

## 11. M6-B 收口记录（2026-12-15 立项，2026-12-16 **已全部完成**）

M6-B 按 `docs/coverage-matrix.md` 的优先级推进：先 P1（协议正确性）与测试债，
再 P2（产品面与小项），最后 P3（示例）。六项全部关闭，各占一节：

| 项 | 内容 | 记录 | 决策 |
|---|---|---|---|
| T6.4 | IEC104 非数值投影（bytes→M_BO）+ SQ 打包 | §11.1 | D78 |
| T6.12 | S7 测试债 + `cpu_state` 缺陷 | §11.2 | D79/D80 |
| T6.13 | EIP 测试债 | §11.3 | — |
| T6.2 | REST 产品面（metrics / 单实例生命周期 / devices） | §11.4 | D81 |
| T6.14 | 帧层/边界补测合集 | §11.5 | D82/D83 |
| T6.9 | M5 各协议面完整可跑示例 | §11.6 | D84 |

**收口状态（M6-B 六项关闭时）**：`cargo test -j 2 --workspace` **216 passed / 0 failed**（默认档）；
full 档 `--lib` **164 passed**；`just gate-full` **EXIT=0，79 个 ok 块、0 FAILED**
（`gate` + m3/m4/m5/m6a/m6b/examples-e2e + feature-matrix）；`serialport` 不在 default 树内；
`Cargo.lock` 未变动（本轮零新增依赖，D42）。backlog 清空。

**收口复验（2026-12-16，D85 互通修复之后，HEAD `d577da4`）**：M6-B 六项关闭之后，rs-iot 互通
实测又落地了三处修复（`4e4ac76`：u16 DPI、控制写 COT=3、S7 18B COTP CC），门禁数值随之变化，
按当前工作树重跑：`cargo test -j 2 --workspace` **218 passed / 0 failed**（+2 = D85 的
`double_point_accepts_bool_and_raw_u16_dpi`，104/101 各一条）；full 档 `--lib` **164 passed**
（不变）；`just gate-full` **EXIT=0，79 个 ok 块 / 540 条通过（跨 recipe 累计）/ 0 FAILED**；`vendor/snap7-server`
在 workspace 外副本独立 **17 passed**。⚠ 本段与 §11.3（T6.13）、§11.5（T6.14）及 §5 对应进度条目里
「`vendor/` 全程未变动」的说法，只对**当时为止**的 M6-B 各项成立——**D85 已改动 `vendor/snap7-server/src/handshake.rs`**
（7 字节 CC → 标准 18 字节参数化 CC，供 `tokio-s7` 解析）。`Cargo.lock` 全程未变动。
证据见 `docs/verification.md`「2026-12-16 / M6-B 收口复验」。

## 11.1 T6.4 — IEC104 非数值类型与 SQ 打包

**状态**：T6.4 关闭。workspace 测试 181 → **193**；full 档 `--lib` 162 → **164**；
`just gate-full` EXIT=0（新增 `m6b-e2e`）。新决策 D78。

### 裁决（D78）

`IEC 60870-5-101/104` 的监视方向**没有字符串类型，也没有独立时间值类型**；CP56Time2a 只在
时标类型（TI 30–40）里作元数据，而本服务器未实现那组类型。因此：

| 模型类型 | 104/101 投影 | 理由 |
|---|---|---|
| `bytes`（≤4 字节） | `m_bo_na_1(7)`，小端零扩展到 32 位 BSI | M_BO 是标准里唯一的 32 位不透明容器；数值可逆，长度信息不保留（线级无长度字段） |
| `bytes`（>4 字节） | BSI=0 + QDS **IV(0x80)** | 无法表示时明示无效，**不截断** |
| `string` | **加载期拒绝**（`simulator check`） | 协议无字符串监视类型；错误信息建议改用 bytes 或去掉绑定 |
| `timestamp` | **加载期拒绝**（`simulator check`） | 无独立时间值类型；错误信息指向 CP56Time2a 只在 TI 30–40 作时标 |

SQ 打包：仅监视方向；同 `(CA, TI)` 且 IOA 连续的点合成一帧，`VSQ = 0x80 | N`，首 IOA + N 个
元素；单元素仍用 SQ=0；`N ≤ 127` 且 `15 + N*elem_len ≤ 255`。GI（COT=20）与变化上送（COT=3）
共用同一打包器，IOA 不连续（缺口）就另起一帧。变化去抖从 `(f64, QDS)` 改为**编码后的信息
元素字节**比较：这是主站唯一能观察到的表示，也是 bytes 唯一精确的比较方式。

### 实现

- `sim-core::{iec104_map,iec101_map}`：`default_ti` 返回 `Option<u8>`，`String/Timestamp`
  为 `None` 并由 `no_monitor_type` 给出可定位的错误；`m_bo_na_1` 接受 `U32/I32/Bytes`。
- `iec104::asdu`：新增 `VSQ_SEQUENCE`、`sequence_capacity`（240/elem_len 与 127 取小）、
  `assemble_monitored_sequence`（VSQ 计数、只写首 IOA）。
- `iec104::server`：`project_element`（含超长 bytes 的 IV 语义）、`send_monitored_set`
  （按 `(CA,TI)` 分组 → 连续 IOA 成段 → 按容量切帧）、`plan_changes` 改按元素去抖；
  `value_as_f64` 把 ≤4 字节读成小端 u32。101 的 `monitored_asdu` 复用 `project_element`。
- 测试：`sim-core` 新增 7 例（104 五例 + 101 两例）；`asdu` 新增 2 例（序列帧 golden 字节、
  容量上限）；新 e2e `iec104_types` 三例（COT=3 打包、GI 打包、超长 bytes 的 IV）。

### 变异验证（每条新断言都先证明会红）

| 变异 | 预期失败 | 实际 |
|---|---|---|
| `send_monitored_set` 强制单元素帧 | 两条打包 e2e | FAILED（找不到 SQ 帧） |
| `value_as_f64` 的 bytes 分支改成 0.0 | 两条 bytes 断言 | FAILED（读回全 0） |
| 超长 bytes 不置 IV | 超长用例 | FAILED（QDS=0x00，期望 0x80） |
| `default_ti` 对 String/Timestamp 仍返回 13 | 两条映射单测 | FAILED（未拒绝） |

### 连带修正

`iec104_flow` 的夹具原先用连续 IOA 11..=14，SQ 后四个点会合成一帧，k=2 的窗口测试就**测不到**
扣留行为了。夹具改为 11/13/15/17（显式说明理由），继续以四帧验证窗口；打包覆盖由
`iec104_types` 承担。没有放宽任何断言。

### 仍未做（不在 T6.4 范围）

- 104 时标监视类型（TI 30–40，CP56Time2a 作 SOE 时标）未实现。
- `bytes` 点即使标 `access: read_write`，`C_BO_NA_1` 写回也会因模型值是字节数组而负确认——
  104 没有字节数组命令类型；读取方向不受影响。
- 101 的 SQ 打包未做（本次只做 104；101 仍每帧一个信息对象）。

## 11.2 T6.12 — S7 测试债清账

**状态**：T6.12 关闭。新增 13 条 e2e（full 档；默认档计数不变，因 `s7` 非 default feature），
`just gate-full` EXIT=0，ok 块 68 → **70**。新决策 D79、D80。证据见 `verification.md`。

原表 12 条「部分 / 缺口」逐条补断言：u8/i8 往返与符号扩展、WORD/INT/DWORD/REAL 的 2/2/4/4
与「length = 元素个数」、multi-item 读写、25 项跨上限分批、RTC 往返、T/C 元素索引不 alias、
`max_connections` 超限关闭 + 释放后重接受、`idle_timeout_s` 关静默连接、两并发客户端、
流水线双请求按 pdu_ref 配对、半 TPKT 与坏 magic 的隔离。

**修掉的真实缺陷**：`cpu_state` 自 M5 起在 `S7Server::bind` 解析完就被 `let _ = cpu_state;`
丢弃，`start()` 从不写进 `DataStore`；store 默认 `Stop`，所以**无论配置写什么都报 STOP**。
覆盖表原来记的是「配置存在，无该行为断言」——补断言才暴露实现根本没接线。修法与 v1 同形态
（`../simulator/src/s7/server.rs:52-55`），run/stop 两臂都有断言，另加一条
`0x29`/`0x28` 控制命令跨连接改变上报状态的断言。

**两条裁决（任务书要求「先裁决做不做」）**

- **D79 — T/C 区不做模型映射**：v1 的 `S7Area` 与 v2 完全相同（只有 db/mk/pe/pa），加进去
  **不提高对 v1 的覆盖度**，而 D66 把覆盖度定为尺度；T/C 承载的是 PLC 执行状态（当前值/预设值
  /时基），接进模型等于让仿真器假装拥有一个它并不实现的走时语义，违反「协议驱动只做模型投影」。
  改为断言裸存取的元素索引行为（`T5` 不 alias `T0`）。
- **D80 — 跨 PDU 分片不由我们实现**：`snap7-client 0.1.7` 的 `read_multi_vars` 自己按
  20 项 + PDU 大小装箱（`src/client.rs:370-410`）；20 项是 Siemens 侧上限，真实 PLC 也不会
  接受装 25 项的 PDU。要防的是反方向的风险——服务器只答第一批、把 20..=24 静默留零，
  故用 25 个互异值的点断言每项都拿到自己的值。

**变异验证**：8 项变异逐个确认变红再恢复（`verification.md` 有表与实际输出）。其中两处值得记：
①夹具最初把两个 8 位点放在相邻地址，把 `num_type()` 改宽会让它们在**加载期**就重叠，
5 例一起红、看不出是谁在起作用；拉开地址后只有目标用例红。②对 vendor 的「去掉连接上限」
变异让 tokio 信号量直接 panic，不是干净的断言失败，因此改为在**我们这侧**把两个选项写死默认值
——两例目标用例干净变红、其余 5 例绿。vendor 侧变异全部逐字节还原（`git diff vendor/` 为空），
`Cargo.lock` 未变动（D42 满足）。

## 11.3 T6.13 — EIP 测试债清账（2026-12-15 完成）

**状态**：T6.13 关闭。新增 4 条 e2e（full 档；默认档计数不变，`eip` 非 default feature），
`just gate-full` EXIT=0，ok 块 70 → **73**，`m6b-e2e` 增至 6 套。

| 新文件 | 断言 |
|---|---|
| `eip_types` | 11 种 CIP 原子类型（SINT..ULINT + LREAL）逐个**客户端写 → 模型落库（decode）→ 客户端读回**，取各族边界值；「模型→tag」的 encode 方向由既有 `eip_e2e`（`Temp` 为 source）覆盖，BOOL 亦然 |
| `eip_io` | `run_idle_header` true/false 两态：O→T 写都进模型，且 32 位头**不**泄漏进 assembly 数据；T→O 按 profile 不带头（适配器 producer `run_idle: None`） |
| `eip_rebuild` | 映射表换成**空**后：tag 面对旧 tag 名报错（无实例可解析）、assembly 面清零、`points=0`、端口重绑 —— 「运行时新建/删点」的投影语义由 rebuild 整体保证，空表是删点的极限情形 |

**裁决**：任务书原文要求「运行时新建点出现在 tag + input assembly」的单点 e2e。实现层面
v2 与 v1 语义不同：v1 是 REST 换表（`/api/points`），v2 的模型变更**必须**走 rebuild（D48），
两者等价物都是「映射表由模型重建」。选择断言更强的空表形态（所有 tag + 全部 assembly 点
一起消失），单点新建/删除落在同一条路径上；`sync_tags` 对缺失点写 0 的分支由既有
image 单测与该 e2e 共同覆盖。

**变异验证**（先证明会红再恢复）：`decode` 的 LINT 截成 i32、SINT 去符号 → `eip_types` 红；
rebuild 跳过 `sync_tags`（旧 tag 残留）→ `eip_rebuild` 红；跳过 `clear_input_assemblies`
（旧 assembly 字节残留）→ 该用例红。`eip_io` 的有效性由 true/false 两态互证（只改选项、
不改断言，两态必须各自成立）。vendor 未改动，`Cargo.lock` 未变动。


## 11.4 T6.2 — REST 产品面补齐（2026-12-15 完成）

**状态**：T6.2 关闭。新增 8 条 REST 路由（13 → 21）；新增 `instances_api` 9 例（default 档）；
`cargo test --workspace` 193 → **201**；`just gate-full` EXIT=0，ok 块 73 → **74**。决策 D81。

**文档漂移更正**：coverage-matrix §14 三条「v1 有」（metrics / 实例管理 / devices 端点）经
v1 源码核对为**不实**——v1 `src/rest.rs` 只有 8 条路由，全仓零 `metrics` 命中。已改判
「v2 独有」，D81 里留了核对记录。

**实现**

| 块 | 内容 |
|---|---|
| manager | `stop_driver`（就地 stop + registry 回写）、`start_driver` / `reload_driver`（统一走 D48 `rebuild`），`DriverLifecycleError::{Unknown,Disabled,WrongState,Driver}`；**不复用** `apply_driver_cfg`（D65） |
| simulation | `SimulationRequest::{Write,ReloadDevice}` 控制通道 + `reload_device()`；`LoadedScript{script,recovered}`；`SimulationCounters{writes_ok,writes_rejected,ticks}` |
| rest | 8 个新 handler + `count_requests` 中间件（按 `MatchedPath` 路由模板打标签） |

**语义要点（实测得出，非假设）**

- 各驱动「stop 后再 start」能力不一致：modbus 在 `start` 里 `take()` 掉 bind 时建的
  listener，二次 `start` 返回 `NotRunning`；S7/EIP 在 `start` 内重新 bind。因此
  `start`/`reload` **统一走 rebuild**，代价是 `:0` 端口会变——响应体回实际 `bind`，
  测试断言调用方必须读它。
- axum 的外层 layer 对未匹配路径也会执行且无 `MatchedPath`，所以 404 全部并入一个
  `unmatched` 桶（probe 实测 `labels=["unmatched"]`），不会按探测路径造时间序列。
- `Option<Json<T>>` 无法表达「空 body 取默认值」（axum 对空 body 直接 400，且先于
  handler 跑，未知设备会答 400 而非 404）——reload 端点改收 `Bytes` 手工解析。
- Lua 的文件 watcher 默认开：测试夹具必须 `lua.watch: false`，否则热加载会让 reload
  端点测试空转通过。

**变异验证（5 项，先证明会红再恢复）**：stop 传染整套（D65 场景）→ 隔离用例红；
reload 空转（请求被 ack 但 engine 不动）→ 3 例红；`reset_state` 被忽略 → reset 用例红；
`recovered` 恒 false → 救回用例红；HTTP 标签改用请求路径 → cardinality 用例红
（`/nope/1` 造出自己的序列）。

**诚实边界（写进 architecture §7.3）**：`/metrics` 只有 RED + 引擎计数，无 CPU/RSS/fd；
D63 的 `degraded_points()` 不作为健康度指标导出（只统计恰好被无质量面读到的点）；
REST 无鉴权（§2.2 非目标）。

## 11.5 T6.14 — 帧层/边界补测合集（2026-12-15 完成）

**状态**：T6.14 关闭。新增 **24** 条用例、跨 8 个测试文件；`cargo test -j 2 --workspace`
默认档 **216 passed / 0 failed**；`just gate-full` EXIT=0。新增决策 D82、D83。
本表 §2/§3/§4/§6/§7/§8/§9/§10/§11/§12/§14/§16 的判定已逐条按 v2 源码与测试重判（下表）。

这一项不是「一次补一堆测试」：合集里 **5 条本表原判定是错的**（能力早已断言，只是登记在
单测而非 e2e 文件），**2 条暴露真实破坏**（migrate 产出自相矛盾的配置、DLMS 源码头注释与
代码相反）。只按原计划补测而不回头核表，这两类问题都会被「已覆盖」字样继续盖住。

### 11.5.1 新增用例

| 文件 | 用例 | 钉住的行为 |
|---|---|---|
| `sim-core/tests/intervals.rs`（新） | 7 例 | `interval_ms` 多档节拍：同设备 fast/slow/未标注三点逐拍钉值；向上取整到设备 tick 的**规则**（30→40、50→60、10→100）；缺省=设备 tick；混拍设备的 gcd 环路；两条校验（非 source 拥有者被拒、范围 10..=60000） |
| `modbus_e2e.rs` | +3（5→8） | 半帧期间**静默**、补齐只答一次、两请求粘包→两条应答且 txn 各自配对、只发 MBAP 前缀不产生脏字节；FC01–04/15/16 的 qty=0 一律异常 0x03（v1/rmodbus 的回空/回显被有意改掉并钉住）；coil/discrete 挂 `u16` 在 `Model::load` 被拒（两种 kind）而 bool 正常 |
| `modbus_rtu_e2e.rs` | +1（2→3） | 夹具参数化后按 **9600 8E1** 开面：status 回显校验位、FC3/FC4 应答字节级等同 8N1、FC6 写入达模型 |
| `dlms_lifecycle.rs`（新） | 2 例 | 对象表随模型 缺失→建点→删点 全周期：`Null` → 带类型值（`LongUnsigned(7)`，来自 `default`）→ SET 77 可见 → 删点后既非 77 也非猜型而是 `Null`；AARQ 前发格式良好的 GET/SET → 实测 `d8 01 01`（operation-not-possible），随后真实关联仍成功 |
| `melsec_e2e.rs` / `fins_e2e.rs` | 各 +1 | 撤掉一个地址（该区仍留其他映射 = **真实缩界**）后：缩界外**拒绝**而非回 `[0]`、邻位照常投影、写仍回模型；FINS 两个栈都验（TCP `11:03` + UDP 失败） |
| `mapping_guardrails.rs`（新） | 4 例 | S7 / MELSEC / EIP 的重叠、重复 tag、重复点、错位类型经**各自的 `bind`**（部署入口）拒绝，并断言错误消息点名规则；附**正对照**：良构表必须 bind 成功 |
| `migration.rs` | +5（4→9） | D82：migrate 对「同 IOA 双点」在**生成前**失败并点名两点；104 面 `bind: off` 时**不得**误报；显式 `asdu_type` 不同同样要拒；IOA 互不相同 / 自动分配仍须成功且产物可加载；越界 IOA 交回 loader 而非被预检查截断成假冲突 |

### 11.5.2 本表改判（原判定 → 现判定）

| 位置 | 原判 | 现判 | 依据 |
|---|---|---|---|
| §3 半帧/流水线、§3 qty=0 | 部分 | 覆盖（T6.14） | 新增 2 例 |
| §3 coil 类型校验 | 部分 → T6.14 | 覆盖（T6.14） | 新增 1 例；并证明 `modbus_map.rs:195` 的**第二道校验不可达**（见 11.5.4） |
| §4 8E1 实际流量 | 部分 | 覆盖（环境受限部分已声明） | 新增 1 例 |
| §6 未知 FC → FC=15 | 部分（"测试无"） | 覆盖 | **原判定错**：`iec101/session.rs:803-806` 自 M5 就有断言，本表只看了 e2e 文件 |
| §6 同 IOA 不同 TI | 部分 | 不适用（D82） | v2 模型在加载期拒绝该形态 |
| §7 SOC/FRACSEC、§7 STAT=0、§7 帧间变化率 | 部分 | 覆盖 | **原判定错**：`pmu_e2e.rs:343,350-357,427` 早已逐帧断言（25 fps 档恰好 40 000 µs、100 fps 档恰好 10 000 µs，均为等值而非范围） |
| §8 S7 重叠映射拒绝 | 覆盖（补 e2e → T6.14） | 覆盖（T6.14） | 断言入口从「起 server 后验端口不监听」改为 `bind`：失败即证明未打开 socket（D31 同一机制），更强 |
| §9 EIP 重复 tag 启动拒绝 | 覆盖（补 e2e 归 T6.14） | 覆盖（T6.14） | `mapping_guardrails` |
| §10 MELSEC 增删点 / 畸形半帧 | 部分 | 覆盖（T6.14） | 前者新增；后者**原判定错**：`melsec_e2e.rs:318-334` 早有断言 |
| §11 FINS 增删点 | 部分（缺本面 e2e） | 覆盖（T6.14） | `fins_rebuild_…` |
| §12 AARQ 前拒绝 | **缺口** | 覆盖（T6.14） | 实测线上字节，判别性用未知 tag→`d8 02 02` 反证 |
| §12 删点 | 部分 → T6.14 | 覆盖（含偏离裁决 D83） | 实测行为是 `Null`，非 typed zero |
| §14 per-point `interval_ms` | 部分 | 覆盖（T6.14） | `intervals.rs` 7 例（虚拟时钟，精确而非统计） |
| §14 SSE `?interval_ms=` | 合并在上行 | 部分（已裁决不做） | 拆成独立行，见 11.5.3 |

### 11.5.3 两条真实破坏（不是测试债）

1. **migrate 产出自相矛盾的 plant**（D82）。实测：v1 允许同一 101/104 IOA 挂不同 ASDU 类型
   （`simulator/src/config.rs:1238` 的键含 ti），v2 投影键是 `(ca, ioa)` 并在加载期拒绝
   （`iec101_map.rs:235`）。于是 `migrate` 成功 → `check` 报 `duplicate iec101 ioa`。
   裁决**不把 v2 键扩成 `(ca, ioa, ti)`**：无任何 v1 生产点表用该形态（扫描 `configs/*.yaml`：
   同 ioa 不同 ti = 0 例），扩键把「一个 IOA 是哪个对象」的不确定性推给上位机，且要连动
   两张 map 的 `reserve`/`index`、`iec104/server.rs` 的 `last_sent` 去重键、101 `session.rs`
   同类键与 SQ 连续段判定。改为 **migrate 生成前失败 + 点名两点**，检查键故意只用 IOA
   （若沿用 v1 的 `(ioa, ti)` 恰好会漏掉唯一会破坏迁移的情形）。
2. **DLMS 源码头注释与代码相反**（D83）。`dlms/store.rs` 与 `dlms/config.rs` 的文件头都写着
   「若曾见过该点类型则读 typed zero」，但 v2 的 store **没有** v1 的 `last_types` 缓存——
   注释描述的是被丢掉的行为。已按实际行为改写，并把差异钉进 `dlms_lifecycle`：v1 原地增删点表
   故能缓存类型，v2 换整份不可变 `Model`，删除后无处可推；猜类型会在网线上谎报对象形状。
   v1 那条测试真正保护的是「永不 serve 旧值」，`Null` 同样满足。

### 11.5.4 变异验证（21 项：20 项使红 + 1 项等价变异存活；另 2 项对照）

每条新断言都先证明会红再恢复。下表按被改动的实现点列出（A–R 为本轮逐条执行，
编号即执行顺序；MUT 全部逐字节还原）。

| # | 变异 | 结果 |
|---|---|---|
| A | 去掉 `interval_ms` 向设备 tick 的向上取整（`div_ceil` 直传） | `interval_ms_is_rounded_up…` 红：30 ms 在 20 ms tick 上不再变 40 ms |
| B | `due()` 的 `>= interval - 1e-9` 改成严格 `>` | **4 例**红（节拍整体退化到下一拍） |
| C | 让节拍门永不开（源每拍都刷） | 3 例红 |
| D | `Scheduler` 环路周期取 `max(tick)` 而非 gcd | 混拍用例红 |
| E | 缺省 `interval_ms` 从 `device.tick_ms` 改为常量 10 | **存活——已证明是等价变异**：`tick_ms` 亦被校验在 `10..=60000`（`validate.rs:74`），而 `ceil(10/tick)*tick == tick` 恒成立，故与「缺省=设备 tick」在任意合法配置下逐拍同值。记录而不编造断言 |
| F | 放宽 `interval_ms` 合法范围到 `1..=600000` | 范围校验用例红 |
| G | 让未知 DLMS 点猜一个类型（`known_type(...).or(Some(U32))`） | 红：回 `DoubleLongUnsigned(0)` 而非 `Null`——正是 D83 拒绝的谎报形状 |
| H | DLMS store 冻结建点（模拟投影不跟模型变） | 红：`Null` vs `LongUnsigned(7)` |
| I | MELSEC device extent 固定为 4096（不随表收缩） | 红，输出正是泄漏形态 `Ok([0])` |
| J | FINS area extent 固定为 4096 | 红：TCP 回 `(0,0)` 而非 `(0x11,0x03)` |
| K | 去掉 migrate 的 IOA 预检查 | **3 例**红 |
| L | 去掉 `face_is_created` 门（协议关掉也检查） | 「104 `off` 不得误报」用例红 |
| M | 去掉 coil/discrete 的变量级 bool 校验 | `modbus_refuses_numeric_variables…` 红 |
| N/O/P | 三处 `bind` 里把 `validate_maps`/`validate_mappings` 的结果改为忽略（去掉 `?`） | S7 / MELSEC / EIP 三个 guardrail 用例**分别**变红，且正对照 `well_formed_tables_still_bind` 仍绿（证明不是夹具加载失败蒙对） |
| Q | 把 `iec104_map::default_ti` 的 bool 从 1 改成 3（模拟镜像漂移） | migrate 的 TI 镜像守卫用例红（`bool must default to M_SP_NA_1`）——保证错误信息里的类型名不会与真实投影脱钩 |
| R | migrate 预检查把 IOA 截断成 `u32` 且不做范围过滤 | `migrate_leaves_out_of_range_ioas_to_the_loader` 红，并**复现出假冲突**：`ioa 4294967303`(=2³²+7) 与 `ioa 7` 被报成同址 |
| 前程 | Modbus `probe_frame` 允许用半帧应答 | 半帧/流水线用例红（前一程已做，属同一提交） |
| 前程 | 还原 rmodbus 的 qty=0 行为（读回空、写回显） | qty=0 用例红，输出正是 v1 形态 `[01, 03, 00]` |
| 前程 | `sim-core/transport.rs` 忽略配置的 parity | 8E1 用例红（status 行回到 `9600 8N1`） |

**两项对照**（不是变异，但同样是「证明断言有判别力」）：AARQ 前探针换成未知 APDU tag →
断言红（`d8 02 02` ≠ `d8 01 01`），证明该用例区分「未关联」与「报文不合法」；
`well_formed_tables_still_bind` 作为 guardrails 的正对照。

`vendor/` 与 `Cargo.lock` 全程未变动（D42：本轮零新依赖）；每次变异后逐字节还原，
最终 `git diff` 只含本任务的改动，`rg MUTANT crates/` 为空。

### 11.5.5 诚实边界

- **pty 不承载串口校验位**：8E1 用例证明的是「该配置能打开、能对外宣告、能按同一帧格式往返」，
  不是偶校验位在线路上的真实增删。v1 对 com0com 的说明同样如此，真机结论未变。
- **RTU 的 3.5 字符间隔**仍按定长探测 + 读超时（D58），物理环回不存在本机，维持原判。
- **PmuSim 互操作**仍 SKIP（本机无该第三方主站）。
- **`modbus_map.rs:195` 的 binding 级 bool 校验不可达**：`ModbusDataType → DataType` 是单射
  （`modbus_map.rs:73-82`），且 `:180` 已强制 binding 声明型与变量型相等，故「bool 变量 + 非 bool
  声明型」会在 `:180` 先被拒、`kind.is_bit()` 时变量必为 bool ⇒ `data_type` 必为 Bool。
  这是**冗余分支**而非缺测，未为它写永不为真的断言。
- **EIP 的编码方向（model→tag）由 `eip_e2e` 覆盖，不由 `eip_types` 覆盖**（沿 §11.3 的说明，未改判）。
- **SSE `?interval_ms=` 查询参数 v2 无**（值流固定 200 ms）：已核对本环境无消费者
  （`hmi-studio-v2` 全仓零 `interval_ms`，其 `src/lib/sse.ts` 连的是 rs-iot，非本模拟器），
  且 v2 有意不做内嵌 dashboard（D62），故记为已声明缺口，不在本任务顺手加端点。

## 11.6 T6.9 — M5 协议面的完整可跑示例（2026-12-16 完成）

**状态**：T6.9 关闭，**M6-B 随之收口**。新增 `examples/faces/` 8 份示例 + 一份入口 README；
新增测试目标 `examples_faces`（2 例，full 档）并接入 `just examples-e2e` / `gate-full`；
`schema-check` 开始校验这 8 份文件。新增决策 **D84**。

**交付物**

| 面 | 文件 | 说明 |
|---|---|---|
| Modbus RTU | `examples/faces/modbus-rtu.yaml` | 9600 8N1 从站，holding/coil 混合，客户端可写 setpoint |
| IEC 60870-5-101 | `examples/faces/iec101.yaml` | 9600 8E1 非平衡从站，IOA 10/20/30（命令 + 测量） |
| PMU | `examples/faces/pmu.yaml` | 4712/4713、25 fps、相量 + 频率 + analog + 4 digital |
| S7comm | `examples/faces/s7.yaml` | DB1 + MK + PE/PA，含位映射与 32 位字 |
| EtherNet/IP | `examples/faces/eip.yaml` | 显式 tag + 两个 assembly + Class-1 I/O |
| MELSEC MC | `examples/faces/melsec.yaml` | 3E/4E 同实例，D/W/M 三类区 |
| OMRON FINS | `examples/faces/fins.yaml` | UDP + TCP 同镜像，DM/HR/CIO |
| DLMS/COSEM | `examples/faces/dlms.yaml` | 4059 wrapper，两个 Register + 两个 Data 对象 |

每份文件头部写明内存布局与客户端接法；串口面在无硬件时用 `socat` pty（README 有命令）。
示例端口取各协议的**常规非特权端口**（4712/4713、44818、5007、9600/9601、4059）；
S7 的真实端口 102 需要 root，示例改用 **1102** 并在文件与 README 中显式说明。

**发现的真实缺陷（D84）**：`simulator check` 只验证「enabled driver 有 bind + 该面已编入」，
从不解析 `options`，而 `run` 会走各面的 `bind` 构造器。于是「S7 缺 `mappings`」「DLMS 对象表
非法」这类配置能通过 `check`、直到启动才失败——`check` 的契约被破坏。修法是让 `check` 调用
**同一个** `build_driver`（各面的 `bind` 构造器只解析配置、socket 在 `start` 才创建），
而不是给每个面复制一份校验。这个问题是「示例必须真的能跑」这条用例逼出来的：最初写示例时
删掉 `mappings` 想制造一个坏例子，`check` 竟然说 ok。

**验证**

```
$ cargo test -j 2 -p simulator --features full --test examples_faces
-> 2 passed（每份示例先 check，再真正启动）
$ cargo test -j 2 --workspace            -> 216 passed / 0 failed（默认档，与 T6.14 后一致）
$ python3 tools/check_schema.py          -> ok (1 example(s), 8 face example(s), 8 type template(s))
```

`every_face_example_really_runs` 会把每份示例的端口改写成测试自己分配的空闲端口（串口面换
`socat` pty），启动 `simulator run`，等待 REST 报告就绪，断言：每个 driver `state=running`、
`bind` 是本测试分配的地址之一、**每个 TCP 地址都能真的 connect 上**、串口面的 pty 链接存在、
进程仍然存活。只断言 `bind` 字符串不够——`Registry::status` 在驱动未上报 bind 时会回退到配置值
（实测：把 DLMS 的 `status().bind` 改成 `None`，状态里仍显示配置地址且示例确实仍在服务，
所以那不是缺陷）；`connect` 才是「监听器真的存在」的证据。

**变异验证**（每项先证明会红再恢复）

| 变异 | 结果 |
|---|---|
| 去掉 `check` 的 `validate_driver_configs` 调用 | `check_rejects_options_that_only_bind_would_catch` 红：`check` 又接受 `run` 拒收的 S7 配置 |
| 让示例丢失整张 `mappings` 表 | 修复前 `run` 红而 `check` 绿（正是上述缺陷）；修复后两者都红 |
| 让 MELSEC 忽略配置端口、改绑 `127.0.0.1:0` | `every_face_example_really_runs` 红：`nothing is listening on <allocated>` |
| 把 DLMS `status().bind` 改成 `None` | **存活且应存活**：监听器仍在，状态回退到配置值；说明该断言不能替代 connect 探测，测试因此加了 connect |

**诚实边界**

- 8E1/8N1 在 `socat` pty 上的差异只是配置与帧层，pty 不承载校验位（与 e2e 同一说明）。
- FINS 的 UDP 端口无法用 connect 证明有监听者（UDP connect 永远成功）；其可达性由
  `state=running`（`start` 绑定成功才会置位）与 TCP 侧 connect 共同覆盖。
- 示例固定端口只用于「照文档跑」；测试一律改写为空闲端口，避免与开发机上的实例冲突。
- PMU 的数据口按 `mgmt + 1` 推导，所以测试为它分配**连续两个**空闲端口（`:0` 会让数据口变成 1）。

## 11.7 T3.1c — S7-200 PPI 从站（2026-12-16 完成）

**立项依据**：rs-iot 侧的 S7 模拟量调研结论是「S7-200 的 `AI`/`AQ`/`SM` 只存在于 PPI
（RS-485），S7comm/TCP 上根本没有这些区」。要验证这条结论、并给未来的 `s7PpiClient`
一个可对测的对端，simulator-v2 必须先有一个 PPI 从站——本机两个仿真器的 S7 面都只实现
`Db/Mk/Pe/Pa`。

**交付**：`protocol: s7ppi`（新 feature `s7-ppi`，D86）。SD1/SD2/SC 成帧（模 256 和校验、
8E1 缺省）、PPI 承载的 S7 PDU 子集（SetupCommunication/Read/Write）、E5→轮询两步应答 +
FCB 重复轮询重发、`ai/aq/sm/v/c/t/i/q/m` 区码与家族窗口校验、模型投影影像与写回。

**测试三层**（细节与实测输出见 `docs/verification.md` T3.1c）
- `s7ppi` 单元 **38**：帧向量、PDU 编解码、影像/写回、会话时序；不需要串口。
- `s7ppi_e2e` **2**：`socat` pty 上用手算字节的 master 打真进程，验全链路与端口释放。
- `s7ppi_interop` **3**：**python-snap7 自己的 `PPIClient`** 驱动同一从站（D87 的
  `SIM_PYTHON_SNAP7_DIR` + SKIP 约定）；另手工用 **rs-snap7** 的 Rust 客户端跑了同一矩阵。
- `sim-core` 另加 1 条：8E1 缺省是配置解析事实，pty 测不出来，必须在配置层断言。

**修掉的真实缺陷**：应答的 transport size 回显了请求。S7 的规则是应答描述从站发什么
（字节/字读统一 `0x04` 按位计数、位读 `0x03`），回显 `0x02`/`0x01` 会让 python-snap7 与
rs-snap7 同时判协议错误。首轮手工互通即撞上，详见验证文档。

**两条变异暴露的覆盖缺口（都已补）**：① 区内越界原先只有单测覆盖，e2e 只测「整区未映射」，
补 W8a 后变异才在 e2e 变红；② 校验位缺省在 pty 上不可观测，改为在 `sim-core` 断言
`link.describe() == "9600 8E1"`。

**诚实边界**：pty 不承载校验位，8E1 只到配置/成帧层；真实 RS-485 时序、碰撞与电气兼容
仍需真机（rs-iot T3.1c 的剩余部分）。不做多主令牌环 / PPI over TCP / SD3 服务；单 item/PDU。
`--no-default-features --features s7-ppi` 单档编不过——**既有形状**（`s7`/`iec101`/`pmu`
单独开同样红），门禁不含任何单协议档，故不影响 `just gate-full`，清理另立。

## 11.8 T3.2f — DL/T 645-2007 从站（2026-12-16 完成）

**立项依据**：rs-iot 侧 T3.2a–e 落地了 `dlt645Client` 南向插件（feature `dlt645`，
自研 2007 帧/DI/BCD 编解码），但本机两个仿真器都没有 645 面，插件只能对测试内手写
mock 做进程内 e2e——codec 自证不能替代真对端。T3.2f 给 simulator-v2 补一个独立的
645 从站，作为 rs-iot 的跨仓 e2e 夹具。

**交付**：`protocol: dlt645`（新 feature `dlt645`，D88）。

- `crates/simulator/src/dlt645/frame.rs`：`68 A0..A5 68 C L DATA CS 16` 编解码，
  地址低字节在前 BCD、数据域 `+0x33`、模 256 和校验、FE 前导跳过与坏帧重同步。
- `di.rs`：附录 A 单 DI 查表（镜像 rs-iot `dlt645Client`：能量/最大需量/变量/
  参变量族）与压缩 BCD 双向编解码（1/2/3/4/5 字节、符号位、0..4 位小数、
  BCD 数字串、ASCII、最大需量+时间）。
- `config.rs`：`station`/`password` 解析与 `point → DI` 映射表校验（未知/重复 DI
  在 `check` 期拒绝）。
- `server.rs`：`ProtocolDriver` 面，TCP 包装（`start` 时才 bind）+ `transport: rtu`
  串口（2400 8E1 缺省）；读投影模型快照，写经统一 `WriteSource::Protocol` ack；
  未寻址到本站/未知控制码静默；异常映射见 D88。
- `examples/faces/dlt645.yaml`：完整可跑示例（12 映射，TCP 2404）。

**测试三层**（实测输出见 `docs/verification.md` T3.2f）

- `dlt645` 单元 **14**：帧 golden/重同步、DI 表、BCD 编解码边界；不需要 socket/串口。
- `dlt645_e2e` **4**：独立手写 master（不复用本仓库 codec）打 TCP 从站，验 11 个
  DI 的读、参数写回读、错误密码/只读/未映射/长度/坏校验码、错误 station 与未知
  控制码静默、stop 释放监听与 rebuild 重开；另 1 例 `socat` pty 串口读写 +
  1 例 `check` 期配置错误。
- **rs-iot 跨仓 `dlt645_sim_e2e` 5 例**（在 rs-iot 仓库，对真从站）：33 个 DI 点位
  格式矩阵读写（Bcd 1/2/3/4/5 字节、数字串 3/4/5/6/7 字节、ASCII 4/6/10/16/32 字节、
  最大需量双解码、1/2/3 字节可写参数）、错误密码 ERR=0x04 保留会话、未映射 ERR=0x02
  投 Null、模型拒绝写后同会话续写、从站重启重连、socat PTY 串口。
- `sim-core` 另加 1 条：645 的 TCP 缺省与 2400 8E1 串口缺省是配置解析事实。

**诚实边界**：pty 不承载校验位，串口 8E1 只到配置/成帧层；真实 RS-485 位时序、
表计密码/权限层级与表厂 DI 差异仍需真机（rs-iot T3.2 的剩余部分）。只做 2007 版、
单 DI 读/写；不做 FF 数据块、0x12 后续帧、广播校时/冻结与 1997 版。
`--no-default-features --features dlt645` 单档编不过——与 `s7-ppi` 同一既有形状
（`manager.rs` 的 `Protocol` import 门）——**本轮实测这条不成立**：
`cargo check -j 2 -p simulator --no-default-features --features dlt645` 通过，
因为 `build_driver` 的新增臂用的是全限定路径 `sim_core::config::Protocol::Dlt645`，
没有落进那条只在 modbus/opcua/iec104 下启用的 `use`。门禁仍只跑四档，
单协议档的可编译性由这条实测记录，不外推到其它协议。

## 12. M7 前端控制台与设备模型管理（2026-12-16 立项）

**设计依据**：`docs/designs/2026-12-16-frontend-console-design.md`（经代码事实深度审查的修订稿）。
**决策**：D89（配置 API 与持久化基线）、D90（内嵌控制台与 `rest.enable_web`）、
D91（从站生命周期与回滚边界）、D92（驱动纯校验与能力表，修正 D84）、
D93（设备 `enabled` 与协议投影范围）、D94（配置校验、路径与脚本事务安全）。

立项理由：用户提出的六个问题（模型 CRUD / 点位与仿真关系 / 虚拟设备增删改 /
类型与设备一对多 / 从站与设备关联 / 从站启用禁用删除）目前**没有一个有 REST 接口**。
现有测试全部绕过 REST：协议 e2e 在进程内 `Model::load` 直起驱动，跨仓 e2e 写临时 YAML。
要给出前端，先把这六个问题的后端补齐。

### 12.1 代码前置项 C1–C7（必须先于对应 API 语义成立）

| 项 | 内容 | 落点 | 状态 |
|---|---|---|---|
| C1 | 设备 `enabled` 运行期语义：disabled 不执行 source/Lua（无 `on_init`/`on_tick`）、不进 snapshot/投影，写返回 `DeviceDisabled` | `sim-core/runtime.rs`、`sim-core/scheduler.rs`、`sim-lua/runtime.rs`、`simulator/simulation.rs` | 完成（T7.1） |
| C2 | 纯配置校验流水线：schema 等价约束、未使用类型与 disabled 设备、`CompiledSource::compile`、Lua dry-run、结构化 pointer；`check` 与 `/config/validate` 同源 | `sim-core/{validate.rs,model.rs,source.rs}`、`simulator/main.rs` | 完成（T7.2） |
| C3 | 驱动 `validate_config` 与 `bind`/`start` 分离：校验不开 socket/串口；严格枚举；能力表元数据同源 | `simulator/{driver.rs,manager.rs,driver_modbus.rs,driver_opcua.rs,iec104/*,**/server.rs}` | 完成（T7.2；能力表在 `simulator/capability.rs`） |
| C4 | `persisted_plant` 持久化基线 + 文件指纹 + `boot_id:model_version` ETag；`PUT /drivers/{id}` 只做运行期 overlay | `simulator/{manager.rs,rest.rs}` + 新增 `config_service.rs`/`plant_store.rs` | 完成（T7.3；ConfigService 在 T7.4 接线） |
| C5 | 统一选择范围与映射投影：所有协议只投影 enabled 且被选中的设备；越界/悬空 mapping 拒绝；disabled 映射惰性 | `sim-core/validate.rs`、各协议 server/map | 完成（T7.1） |
| C6 | 路径根安全 + 脚本文件事务：`scripts_root`/`types_root` 相对且规范 containment，拒绝 symlink 逃逸；`copy_script` 与 plant 同事务 | `sim-core/{validate.rs,model.rs}`、`sim-lua/loader.rs`、`simulator/main.rs` | 完成（T7.2 路径安全 + `script_txn`；REST `copy_script` 接线随 T7.4） |
| C7 | 回滚可观测性：`apply_failed` + `rollback: restored\|failed`，回滚失败标 `Failed`，暴露动态端口变化 | `simulator/manager.rs`、`rest.rs`、`registry.rs` | 完成（T7.3） |

### 12.2 分期任务

| 任务 | 内容 | 依赖 | 状态 |
|---|---|---|---|
| T7.0 | 评审设计稿；D89–D94 入 `decisions.md`；同步 `architecture.md` §7.3、`config-reference.md`、`schema` 描述、`coverage-matrix.md` Web 行 | — | **完成（2026-12-16）** |
| T7.1 | 实施 C1 + C5 | T7.0 | **完成（2026-12-17）** |
| T7.2 | 实施 C2 + C3 + C6 | T7.0 | **完成（2026-12-17）** |
| T7.3 | 实施 C4 + C7 | T7.0 | **完成（2026-12-17）** |
| T7.4 | 实施 C8：`/config/*` REST CRUD + `/config/protocols` + `/config/scripts` + 静态路由 + 契约 e2e | T7.1–T7.3 | **完成（2026-12-17）** |
| T7.5 | 内嵌前端骨架与只读视图（总览/设备/类型/驱动/实时/事件 + SSE + 写值） | T7.4 | **完成（2026-12-17）** |
| T7.6 | 前端编辑流（表单/映射编辑器/422 定位/409 冲突/秘密 `***`/rollback 展示） | T7.5 | **完成（2026-12-17；JSON 编辑器 + 结构化引导）** |
| T7.7 | 测试与文档收口：D53 `required-features`、`just` 配方、feature matrix、status/verification/coverage-matrix | T7.6 | **完成（2026-12-17；`gate-full` EXIT=0）** |
| T7.8 | Phase 2（不阻塞）：Lua 在线编辑、日志 SSE、degraded 查询、按驱动增量应用、模板库管理 | T7.7 | 未立项（Phase 2） |

**前端开工门禁**：T7.5/T7.6 只依赖 T7.4（C8）——设计稿 §9.2 列出 8 条契约冻结判据，
全部满足后前端可按固定 JSON schema 开发，不需要猜后端形状。

## 13. M8 待办（2026-12-17 依 OPC UA 订阅压测与容量评估立项，**未开工**）

立项背景：D101/D102 的 100K 点容量工作暴露了两类遗留——一是库层错误在本仓库**完全不可见**，
二是「大协议」的容量结论只覆盖了内核、OPC UA、IEC 104、Modbus 四条线，其余从站**从未做过量级压测**。
两条都记在 `verification.md` 的「未验证」栏里，按 §7 门禁必须成为有名有姓的任务，不能停在叙述里。

| 任务 | 内容 | 优先级 | 状态 |
|---|---|---|---|
| T8.1 | 安装 tracing subscriber，让 `log.level` / `log.format` 真正生效 | **P0** | done |
| T8.2 | 其余协议从站的 100K 量级压测与结论落表（**D115 done：7 面吞吐 + IEC104 自发上送 + 4 面加载期 O(n²) 修复**） | P1 | done |
| T8.3 | OPC UA 订阅通知速率的剩余差额归因与修复（**D113 归因；D114 更正为 SyncSampler 100 ms 滑拍；D116 补上发布节拍同源滑拍并跨仓实测 1K/10K/100K 全部 100.0000%**） | P2 | done |
| T8.4 | 压低 Lua 每设备每轮 ≈68 µs 的调用固定开销（**D104 剖析 + D105 实施完成**） | **P1** | done |
| T8.5 | Lua 因果的**设备分片多 worker**（未来扩展；默认仍单线程，未排期） | P3 | pending |
| T8.6 | **Modbus 地址表构建超线性**：`ModbusMap::build` 每点 sort + 线性扫，100K 点无法加载（**D109 已修：有序区间表 + 二分，100K 加载 1.06s**） | **P1** | done |
| T8.7 | Lua 设备脚本 opt-in 客户端通讯（TCP/UDP/串口，D124）与深度审查修复（D125：绝对 deadline、独立 idle gap、失败丢弃连接、多地址、串口 open 超时、按设备开关、allowlist） | **P1** | done（2026-12-21） |

### T8.1 日志 sink（P0，D106 已完成）

**实施结果（D106，2026-12-17）**

- 新增 `crates/simulator/src/logging.rs`：`run_plant` 在模型加载后、DriverManager 启动前安装一次
  `tracing` subscriber；`tracing =0.1.44` + `tracing-subscriber =0.3.24`（`fmt/json/tracing-log`）。
- `log.format: text|json` 均写 stderr；JSON 每条事件一行、字段平铺。stdout 的
  `[simulator] ...` 启动/ready/shutdown 行保持不变。
- `log.level` per-target：`info` 放行 `simulator`/`sim_core`/`sim_lua`，第三方 info 压到 warn；
  `debug`/`trace` 打开 async-opcua 等依赖的完整日志。`try_init` 同时安装 `tracing-log`，
  依赖的 `log` crate 记录也进入同一 sink。
- TDD：`logging` lib 单测 7 项 + `logging_e2e` 真实子进程 3 项（error 静默、debug text、
  debug JSON）；`just gate` / `just gate-full` 见 verification.md D106。
- `log.level`/`log.format` 仍是 restart-required；不实现文件轮转、按设备采样、日志 SSE。

**现象**：D102 的第二个缺陷（客户端 `Array length 1200 exceeds decoding limit 1000` → 关 transport）
在两端**没有任何输出**：订阅静默停摆、服务端 CPU 照常、同一 session 的 read 照常，只有把
`tracing_subscriber` 临时挂到探针上才看到那条 error。定位一个「通知恒为 0」花了整轮压测。

**根因（代码事实）**：
- `crates/simulator/src/runner.rs` 全程 `println!` / `eprintln!`，**没有安装任何 `tracing` subscriber**；
  全仓 `rg tracing_subscriber|set_global_default|fmt::init` 在 `crates/**/src` 零命中。
- `tracing-subscriber` 只作为 dev-dependency 传递进来（`cargo tree -p simulator -i tracing-subscriber`
  → `rust-ethernet-ip`），运行期不装载，所以 async-opcua / 各驱动里 `warn!`/`error!` 的调用
  全部落在「无 subscriber」上被丢弃。
- 后果：`log: { level, format }`（`crates/sim-core/src/config.rs:197`）**只有校验没有消费者**——
  `validate_log`（`crates/sim-core/src/validate.rs:629`）认真检查枚举、`manager.rs:1029` 还把
  `log.level` 变化列为 reload 理由，但改它不会让任何一行日志变多或变少。这是 AGENTS.md §3
  「非一次性代码有结构化日志」门禁下的**产品面缺陷**，不是测试债。

**验收判据**
1. `log.level: error` 时不出现 info 级行；改成 `debug` 能看到 async-opcua 的 debug 行——
   即「配置真的管用」，用一条断言证明（可在 `tests/run_smoke.rs` 形态上加子进程用例，
   或抽一个可注入的 `init_logging(&LogCfg)` 做单测）。
2. `log.format: json` 输出可被 `json.loads` 逐行解析；`text` 保持人类可读。
3. 库层错误不再静默：构造一次「服务端发出不被客户端接受的响应」，stderr 里能看到 error 行。
4. 默认级别不得比现在更吵（默认 `info`），且不引入对 mock/测试环境的强制依赖；新增依赖按 D42 交代
   （`tracing`/`tracing-subscriber` 需从 dev/传递依赖提升为直接依赖，要写明版本固定与 feature 面，
   并确认 `--no-default-features --features rest` 单档仍可编译）。

**不做**：日志文件轮转、按设备采样、日志 SSE（那是 T7.8 Phase 2 的另一件事）。

### T8.2 其余协议从站的量级压测（P1）

**实施结果（D115，2026-12-19，done）**：详见 `decisions.md` D115、`verification.md` D115、
`architecture.md` §7.5。要点：

- **先修加载期**：1000×100 夹具下 S7 13.43 s / MELSEC 10.75 s / IEC101 20.58 s / IEC104 19.20 s
  才能通过 `simulator check`（O(n²) 的映射重叠校验与 IOA 分配）。新增 `sim-core::IntervalSet`
  给 IEC 101/104；S7/MELSEC/FINS/PPI 的 `validate_maps` 改为分桶排序只比相邻项。修后
  **0.56–1.92 s**。守卫：`iec_map_scale`（2 项）、`protocol_map_scale`（4 项），先红后绿。
- **吞吐（release，15 s/面）**：S7 **979,942 reads/s**（全表 102 ms，146%）；MELSEC **2,325,351
  reads/s**（43 ms，97%）；FINS node-1 **3,236,624 reads/s**（2 万点 9.3 ms，96%）；EIP 单 tag
  15,634 reads/s（客户端无批量读）；DLMS 25,005 reads/s；DLT645 29,841 reads/s；PMU 2000 相量
  25 fps = **100,604 值/s**（3.4%）。探针 `crates/simulator/tests/protocol_capacity.rs`（默认 ignored）。
- **IEC104 自发上送复测**：**479,575 obj/s = 上限（100K/push = 500K/s）的 96%**，与 D101 同口径；
  口径钉死：diff 推送合并两次 push 间的变化，供给上限由 `push_ms` 决定。顺带修掉测试主站
  `Master::next_nr` 的 N(R) 溢出（32,766 帧后窗口卡死）。
- **串口面不报 100K 吞吐**（pty 无真实线速，不可外推），只报加载期。
- **工具箱**：`gen_fixture.py` 扩到 12 个协议面（含 FINS 5 节点、`--push-ms`、`--serial-bind`），
  `bench.py fixture` 直接打印各面探针命令，`smoke` 覆盖 18 种夹具。
- `just gate` EXIT=0。**未覆盖**：EIP/DLMS/DLT645 批量读上限、多客户端并发、除 S7 外的 10 分钟 soak。

**口径先钉住（2026-12-17 复核，见 `verification.md` D103）**：目标是
**1000 设备 × 100 点、每秒每个点都变化 = 100,000 点·变化/秒 = 1 轮/秒**（`tick_ms: 1000`）。
**该目标已达成**：Lua 因果 1.000 轮/秒 = 99,997 点·变化/s（100 点位逐点比对 100/100 全变）；
D105 优化后同一目标档 120s soak 为 0.998–1.000 轮/秒、CPU 平均 104.3 ms/轮（≈10.4% 单核）、
RSS 284→293 MB 平台、0 脚本失败（优化前 D103 为 20.1% CPU / 863 MB）。
本表早期版本写的「Lua 单线程容量边界 ≈49.5 万点·更新/s，是 100K 点的瓶颈」**作废**——那是按
`tick_ms: 100`（要求 10 轮/秒，= 目标的 10 倍压力档）测出来的数，我当时把压力档当成了目标档。
压力档确实到不了 10 轮/秒，但根因**不是脚本写入量**：空 `on_tick` 也只有 7.83 轮/秒，
真凶是**每设备每轮 ≈70 µs 的 Lua 调用固定开销**（D103 四档对照；D105 已压到约 14.4 µs/设备·轮）。
附带真实约束：默认 `lua.hook_instr_limit=1,000,000` 撑不住「每轮写 98 个变量」的脚本
（1000 设备全部 `instruction limit exceeded` 停摆），压测须显式设 `10_000_000`——默认值如何定，随 T8.4 一并裁决。

**仍未压测**：S7、EtherNet/IP、MELSEC、FINS、DLMS、PMU、IEC 101、S7-200 PPI、DL/T 645——
这九个面有功能 e2e（`gate-full` 813 项），但没有「1000 设备 × 100 点、1 轮/秒」下的 CPU/RSS/吞吐数字。

**Modbus 档已收口（D109/D110，2026-12-18）**：T8.6 把 `ModbusMap::build` 改成有序区间表后，
100K 点夹具 `simulator check` 1.05–1.08s、从站 ready 1.80s；release 实测单请求 0.042ms、
单连接 19–20K req/s、4 连接聚合 32,460 req/s（D110）。旧 `/tmp/capbench/modbus-100k.yaml`
因 `kind` 必填已失效，D101/D107 那条历史数字由本轮同口径复测取代。


**追加（D107，2026-12-18 收口）：IEC104 100K GI 已在当前二进制上重测。**
D101 的「GI 69.96ms → 1.43M obj/s」在 D105+D106 后用 `iec104_flow` 主站复跑：
1000 设备 × 100 点 = 100,000 对象，暖机 + 5 次 GI 每次都精确返回 100,000 对象、2086 I 帧，
best **27.987ms（3,573,096 obj/s）** / median **29.549ms（3,384,207 obj/s）**。
D101 的 3002 帧是另一份打包口径，故只报实测、不做倍率结论。**自发上送**
（D101 的 491,356 obj/s）仍未复测，仍是 T8.2 的剩余项。

**D110 追加（2026-12-18，T8.6 后最新二进制）**：IEC104 100K GI 复跑 best 28.067ms /
3,562,935 obj/s（与 D107 差 0.3%，可复现）。**仍未在最新二进制复测**：OPC UA 主动查询
（D101：41.6–54.6 万 reads/s）、OPC UA 订阅（D102：93,937 notif/s × 10 分钟）、
IEC104 自发上送（D101：49.1 万 obj/s）——这三项在最新代码上必须重跑后才能标「最新」。

**D111 追加（2026-12-18）**：OPC UA 主动查询与订阅已在最新二进制补测——全表扫描
**542,352 reads/s**、热批 **758,326 reads/s**；订阅 100K 项在 D102 口径（`tick_ms: 100`、
1 s 采样）下 **90,469 通知/秒（120s）**，与 D102 的 93,937 差 3.7%，RSS 992→1001 MiB 平台、
0 断链。新增仓内容量探针 `crates/simulator/tests/opcua_capacity.rs`（默认 ignored）并接入
`bench.py fixture --protocol opcua`。

**D112 追加（2026-12-18）**：**订正 D111 的「62,279 是夹具口径」——那是错的**。夹具设计上
每秒供给 100K 变化，是仿真源自己漏了约 40% 的拍：`SourceRuntime::due` 用
`t - last_t >= interval_s - 1e-9` 判到期，而真实时钟每拍推进 0.999993 s（比 1.0 s 少 7 µs），
远大于 1 ns 容差，于是隔拍跳过。改成按设备 tick 计数（`interval_ticks`）后：
`tick_ms: 1000` 的 100K 订阅 **62,279 → 94,614 通知/秒（60s）**，ticks 60/60，RSS 989 MiB 恒定；
源更新率从 7/12 提到 12/12。新增两条抖动回归测试（修复前红在 `tick 2: 1.0 != 2.0` 与
`7 != 10`，修复后全绿）。**仍未在最新二进制复测**：IEC104 自发上送（D101：49.1 万 obj/s）。

**做法硬约束（保留）**：复用仓内 `crates/simulator/tests/iec104_flow.rs` 里已被测试证明可用的主站
（`next_nr()` / `ack()` / 有界 `next_frame(limit)` 轮询），**不要再手写一个主站**——
手写主站的 ack 与心跳处理会让探针自己变成瓶颈，测出来的是探针而非产品。
GI 测完必须**先关闭主站 socket 再 `stop()`**，否则服务端会卡在排空这条连接上。

**新增教训（已验证）**：`Master::send_i` 必须把 `send.rsn` 同步为当前 N(R)；否则第二条 GI
携带 N(R)=0 会把服务端 ack 水位倒回，已确认的 4170 帧被误判 in-flight，k=12 窗口在 15s 后
按 t1 断链。夹具必须有**变量级** `bindings.iec104`（设备级只提供 CA/IOA base，不产生投影点），
且 `tick_ms` 不要设 60s（`sim.stop()` 会等一个完整 tick）。

**做法**：复用 D101/D102 的方法学（release、1000 设备 × 100 点、`/tmp/capbench` 形态的夹具与采样脚本，
每 30s 记 CPU/RSS/threads/fds + 吞吐，跑够 10 分钟判定有无泄漏），逐面给出「就绪时间 / 稳态吞吐 /
CPU / RSS / 是否泄漏」五元组；串口类（IEC101 / PPI / DLT645 RTU / Modbus RTU）按 pty 上限说明并标注不可外推到真机。
结论并入 `verification.md` 新章节 + `coverage-matrix.md` 的容量列，**不允许**把「有 e2e」写成「已压测」。

### T8.3 订阅速率差额归因（P2）

**实施结果（D113，2026-12-18，done）**：已归因为 **async-opcua 轮询式 `SyncSampler` 的采样混叠
与饱和**，不是数据供给、不是队列丢弃、也不是值变化过滤。方法：给 `driver_opcua` 加永久
read 回调计数器，`opcua_capacity` 探针同时统计读取率与通知率，并记录首 item 的 `source_ts`
间隔直方图。

- **数据供给排除**：D112 后源 12/12 拍更新，每拍 10 万点全变。
- **队列丢弃排除**：1s 与 100ms 采样两档均无 `Maximum number of queued notifications exceeded` 告警。
- **值变化过滤排除**：1s 采样 reads≈92–94K/s、notifications≈92–95K/s，几乎每次读取都产出通知。
- **真因**：1s 采样对 1s 变化，`SyncSampler` 的 100 ms 循环抖动让约 6% 的采样周期被拉长，
  读取率只有 ~94K/s；采样相位相对源相位漂移，偶尔一个采样间隔跨过两次源更新——首 item 的
  `source_ts` 直方图为 `{1000 ms: 24, 2000 ms: 4}`（4 次通知的值新了 2 拍，两次变化合并成一条）。
- **缩短采样间隔不可行**：500 ms 反而降到 91.4K/s；100 ms 下采样器饱和（reads 49.5 万/秒 vs
  100 万 nominal，创建 10 万项要 25–32 秒），投递率跌到 85.6%，首 item 出现 11–12 秒饥饿间隔。

**D114 订正（2026-12-19）**：D113 的「10 万点规模固有损耗」不准确——1K/10K/100K 都掉同样的
~3–5%，真因是 async-opcua `SyncSampler` 把唤醒时刻当采样时刻造成的 100 ms 滑拍（任意规模
都存在）；已 vendor `async-opcua-server 0.19.0` 并用一行修复（`tick.tick().await.into_std()`），
新增回归测试 `opcua_sampler_cadence`（未修 180/250 红 → 修复 250/250 绿）。修复后 100K、1s、
30s：reads 100,002/s（100%），`queue_size=10` 通知 99,819/s（99.8%）、首 item `source_ts`
全部 1000ms。详见 `decisions.md` D114、`verification.md` D114 与 `vendor/async-opcua-server/PATCH.md`。
**D116 订正（2026-12-19）**：D114 把 `queue_size=1` 的 93.3% 归因为「客户端发布队列覆盖」是错的——
真因在服务端**发布节拍**：`run_subscription_ticks` 丢弃 `tick.tick().await` 的调度时刻，
`periodic_tick` 用唤醒时刻判 `elapsed >= publishing_interval`，100 ms tick 早醒几微秒就跳过本拍，
发布周期 1000/1100 ms 交替，60 s 只发 56 拍（到达直方图 `{999:4, 1000:21, 1099:19, 1100:10}`）。
跨仓实测（rs-iot `opcuaClient` 订阅本仓，`publishing_interval=1000`、q=1、60 s）：修复前 1K/10K
93.33%、100K 92.84%；vendor 第二处修复（同一 `into_std()` 手法传给 `periodic_tick`）后
**1K/10K/100K 全部 100.0000%**（回归测试 `opcua_publish_cadence` 未修 190/250 → 修复 250/250）。
**实践建议**：1 Hz 数据用 1 s 采样；丢拍问题已由 vendor 修复，`queue_size` 只用于吸收发布周期内的
突发（`sampling_interval=0` 最快采样时 q=10 仍会在滑拍处溢出，不能靠它避丢）；不要在
10 万点规模下把采样间隔缩到 100 ms（采样器饱和）。

### T8.4 Lua 每设备每轮固定开销（P1，2026-12-17 依 D103 立项；**D104 剖析 + D105 实施完成**）

**实施结果（D105，2026-12-17）**

- `ctx` API 改为每 VM 安装一次、每回调只复制 9 个槽位；`CtxData` 持久化，`snapshot` 直接持有
  `DeviceSnapshot`，`vars`/`params` 不再每拍重建；脚本写集合改为按变量下标的
  `Vec<Option<ScriptWrite>>`，`apply_script_writes` 直接用下标。
- 同法复测（1000×100、`tick_ms: 100`、要求 10 轮/秒）：空 `on_tick` **77.97→20.71 ms/轮**；
  预生成名写 98 点 **163.66→74.96 ms/轮**；`string.format` 写 98 点 **188.65→96.87 ms/轮**；
  三档均达到 **10.00 轮/秒**。Lua 固定开销约 **68.25→14.4 µs/设备·轮**，
  预生成名写入边际约 **0.79→0.55 µs/次**。
- 目标档（1000×100、`tick_ms: 1000`）120s soak：**0.998–1.000 轮/秒**，
  CPU 平均 **104.3 ms/轮（≈10.4% 单核）**，RSS 284→293 MB 后平台；对比 D103 的
  **20.1% CPU / 863 MB**，CPU 约减半、RSS 约降至三分之一。
- 120s 高刷 soak：轮速 9.972–10.080、CPU 72.4–75.1 ms/轮、RSS 恒 304 MB、0 脚本失败。
- TDD 守卫 `crates/sim-lua/tests/ctx_reuse.rs` 2 项 + `crates/sim-core/tests/script_writes.rs` 3 项；
  `just gate` / `just gate-full` 均 **EXIT=0**（full：110 目标 818 passed / 0 failed，`--lib` 234 passed）。
  证据见 `verification.md` D105。

**遗留**：高刷档每轮约 53 ms 自愿阻塞仍未定位（需 root）；`hook_instr_limit` 默认值未改动
（仍 1,000,000，宽点表压测显式设 10,000,000），留作后续配置裁决。以下 D104 剖析与外部经验
保留为实施依据。

**已证事实**（D103 四档 + D104 五档，release / 16 核 / 线程级 `schedstat`）：要求 10 轮/秒时
无 Lua 每轮 5.85 ms、空 `on_tick` 74.1 ms、每轮写 98 点 199.6 ms。
⇒ **Lua 固定开销 ≈68 µs/设备·轮，单次 `ctx:set`+落库 ≈0.79 µs（固定开销的 1/86）**；
空回调与写 98 点都撞在同一堵墙上，**瓶颈不是脚本写多少，是每轮每设备那一趟调用**。

**剖析结果（第 1 步已完成，`perf record -F 399 --call-graph dwarf`）**
开销**不花在 mlua / Lua 执行上，而花在 Rust 侧每轮重复构造又丢弃的临时结构**：

| 每轮 CPU（空回调档 74.1 ms） | 归属 | 位置 |
|---|---|---|
| ≈53% | `ctx_data`：重建 `snapshot`（`Arc<Vec<String>>` 又 `.cloned()` 成 100 个新 `String`）+ 重建 `vars`（全是模型期静态元数据） | `crates/sim-lua/src/runtime.rs:337` |
| ≈33% | `ctx::install`：新建 `ctx` 表 + `state.clone()` + **重新 `create_function` 注册 8 个闭包** | `crates/sim-lua/src/ctx.rs:41` |
| ≈1% | 真正执行 `on_tick` 脚本本体 | — |

写入档（151.5 ms/轮）另加：`ctx:set` 闭包 40.3%（≈61 ms，内含变量名 `tag.clone()` 做 `BTreeMap` key、
写前 `remove` 保质量再 `insert`）、`apply_script_writes` 12.05%（≈18 ms，
用 `iter().position()` **线性扫 + 字符串比较**定位变量）。完整表格与层级说明见 `verification.md` D104。

**四处可修根因**
1. `ctx::install` 每轮每设备重建 `ctx` 表与 8 个闭包（最大单项，且与脚本内容无关）。
2. `ctx_data` 每轮 clone 100 个 `String` 变量名，**把 D101 刚做的共享 `Arc` 优化抵消掉**。
3. `ctx_data` 每轮重建 `vars`（`CtxVar` 四项全为模型不可变数据），应按 `(device, model_version)` 缓存。
4. `apply_script_writes` 有现成的 `DeviceRuntime::variable_index: Arc<HashMap<String, usize>>`
   （`crates/sim-core/src/runtime.rs:20`，D101 引入）**却没用**，改成下标定位即可。

**外部经验对照（skynet / freeioe：「缓存变化、批量应用、攒够批量或到时才广播」）**
- **攒批这一半本仓已经具备，不是缺口**：脚本内 `ctx:set` 只写进本设备本轮的 `CtxData.writes` 表，
  `on_tick` 返回后由 `take_writes` 一次性取出、`apply_script_writes` 批量落库，
  每轮**只 publish 一次快照**；协议侧也全是变化驱动（IEC104 `plan_changes`、
  EIP/FINS/MELSEC 的 `Arc::ptr_eq` 变更检测、OPC UA data-change 通知）。
  所以**「每次设值都广播给所有消费者」这个反模式不存在**，无需再攒批。
- 他的**诊断方向采纳且比他说的更严重**：「设置数据哪里每一次调入的时间消耗」在本仓不是零头。
  按每设备·轮拆「每轮写 98 点」档：`内核 5.85 µs + Lua 固定 68.25 µs + 写入边际 77.4 µs = 151.5 µs`——
  **写入侧与固定开销同量级**（perf 独立印证：`ctx:set` 闭包 61.1 ms + `apply_script_writes` 18.3 ms
  = 79.4 ms/轮，与差值法的 77.4 ms 吻合）。单次 `ctx:set` 0.79 µs 虽优于他说的 0.1 ms 约 126 倍，
  但**只改固定开销最多把高刷档拿回一半**，必须连带把写入路径的字符串开销一起去掉（根因 1、4）。
- **改造点仍在 Rust 侧**：不在 Lua 侧攒批（已批量），也不在 mlua/Lua 执行（只占约 1%）。
- 他提到的「按变化缓存再广播」在本仓对应的是快照发布（D101 已改成 `Arc` 共享，不复制），已达成熟形态。

**剩余未定位（第二阶段，需 root）**：高刷档每轮墙钟比 CPU 多约 53 ms 的**自愿阻塞**——
`schedstat` runqueue 等待 ≈0、majflt 0、无 swap、cgroup 无 CPU 限流、`watch` 开关无影响，
但 `ptrace`（strace）与 `/sys/kernel/tracing`（perf tracepoint）均因权限不可用，**无法指认等待点**。
目标档（1 轮/秒）优化后 CPU 约 10.4%，此项不影响达标。

**D104 实施计划（已执行，结果见上）**
1. 固化基准：把 D104 的档 0/2/3b 夹具与 `schedstat` 采样脚本落成可复跑基准，作为优化前后**同一方法**的对照。
2. 按根因 1→4 逐项实施，**每改一项复测一次**，确认收益归属（避免一次性改完说不清谁起作用）。
3. 硬约束：保持 D52/D20 的「每设备一份 VM」隔离与沙箱语义不变
   （`hook_instr_limit`、`mem_limit_mb`、`callback_timeout_ms`、degraded 行为都不动）；
   `ctx` 表与闭包复用不得让跨设备共享可变状态（`ctx.state` 必须仍按设备隔离）。
4. **中性结果即回退**（AGENTS.md §3）。目标：档 2 从 74.1 ms/轮 向档 0 的 5.85 ms/轮 显著靠拢，
   并把 1000 设备的高刷档从 7.8 轮/秒抬到接近 10 轮/秒（即单线程承载 100 万点·变化/秒）。
5. 顺带裁决 `hook_instr_limit` 默认值（现状 1,000,000 会让宽点表脚本静默停摆），
   并把结论写进 `docs/config-reference.md`。

**边界**：不改「每设备一份 Lua」的产品模型；不引入跨设备共享 VM（D20/D52）。

### T8.5 Lua 因果多 worker 分片（P3，未来扩展；2026-12-17 依容量评审立项，**未排期**）

**定位**：D105 之后单线程已经够用——1000 设备 × 100 点的目标档（1 轮/秒 = 10 万点·变化/秒）
只用约 **10.4% 单核**，10 倍压力档（10 轮/秒 ≈ 99 万点·变化/秒）约 **73% 单核**（预生成变量名档）。
本条不是待修缺陷，而是把「将来把每设备 VM 并行化」的**设计与红线**先写死，
避免下一次直接把 `run_due` 换成线程池而破坏确定性、写语义与设备隔离。

**为什么不能直接并行（代码事实）**

- `crates/sim-lua/src/runtime.rs` 的 `LuaRuntime` 由**单个仿真线程独占**：一台设备的 tick 是
  `update_sources_for_device` → `prepare_ctx_data` → `call_on_tick` → `take_writes` →
  `apply_script_writes` 五步，全部共享同一份 `&mut core`。
- `mlua::Lua` 是 `!Send + !Sync`，VM 不能跨线程搬运 ⇒ 并行的**唯一合法形态是设备分片**
  （每个 worker 线程持有自己那批 `LuaDevice`），不是「一个 VM 多线程跑」，更不是跨设备共享 VM。
- `crates/simulator/src/simulation.rs` 每轮 `state.publish(engine.snapshot())`，快照是**全厂一份**
  `Arc<Snapshot>`，所有协议面读同一个 Arc。分片后必须仍是「一轮一次发布、读到完整一轮」，
  不能让协议面读到半轮状态。
- 外部写走 `SimulationRequest::Write` → 仿真线程 `write_with_ack` → `apply_external_write`
  → `publish` → ack，语义是「ack 返回时值已可见」。分片后这条链**不能退化成异步最终一致**。

**设计思路（三步，每步都能单独回退）**

1. **T8.5a 结构预备（不引入线程）**：把 `LuaRuntime` 的设备集合切成 N 个 shard
   （`N = 1` 时行为与现在**逐字一致**）；`Snapshot.devices` 的值改为 `Arc<DeviceSnapshot>`，
   publish 变成浅合并——只替换本轮有变化的设备项。目标：把每轮合并成本从
   「与全厂点数成正比」降到「与**变化设备数**成正比」。这一步必须先单独实测；
   回归若超过测量噪声，**不进入 5b**。
2. **T8.5b worker 池 + tick 屏障**：新增 `simulation.workers`（默认 `1`；`> 1` 才建线程，
   改动列入 `restart_reasons`）。分片按**设备 ID 稳定分配**（同一模型版本下映射唯一、可复现）；
   全局时钟仍由 coordinator 推进，`now_s` / `dt` 以参数下发，**worker 不得推进时钟**；
   每轮 coordinator 等所有 shard 到齐后再 merge + publish。`degraded` / failure 计数留在 shard 内，
   `mark_degraded` 由回传队列交 coordinator 应用（避免多线程争抢同一个 `DeviceRuntime`）。
3. **T8.5c 写路由与生命周期**：写请求按 `device → shard` 路由，由**属主 worker** 处理后再 ack；
   设备 reload、脚本热加载、`apply_model` 都会改设备集合 ⇒ 需要**重新分片**（模型版本变化即重建映射），
   并用测试固定「一个 shard 在 reload 期间停摆不影响其它 shard」。

**硬约束（红线）**

- **默认必须仍是单线程**：AGENTS.md §1 的「仿真默认单线程、确定性排序、两阶段 tick；并行不是默认」。
  `workers > 1` 只能是显式 opt-in，文档要写明它会改变 CPU/RSS 的预算形态。
- 每设备一份 VM、一份 `ctx.state`；**跨设备共享 VM 永久排除**（D20 / D52）。
- 同一 seed + 同一模型下，`workers = 1 / 2 / 4` 的**逐点值必须完全一致**（可断言，不是「大致相同」）。
- 每轮仍只 publish 一次全厂快照；协议面读到的是完整一轮。
- `hook_instr_limit` / `mem_limit_mb` / `fail_threshold` 语义不变；RSS 需按 worker 数重估——
  D105 实测 1000 个 VM 平台在 **293 MB**，分片只改调度，**不减少 VM 总量**。

**验收判据**

1. 同法（`simulant-tick` 线程级 `schedstat`）复测 D105 的五档，给出 `workers = 1 / 2 / 4` 的
   CPU/轮、轮/秒、RSS 对照表；**扩展比按实测写**，不写「理论 4 倍」。
2. 确定性：三种 worker 数 × 同一 seed × ≥50 轮，逐点比对全等（沿用 `tests/deterministic_tank.rs` 形态）。
3. 写语义：`workers > 1` 时 REST / 协议写的「ack 即可见」与单线程一致（含超时与回滚路径）。
4. 端到端不得回退：同一夹具下 OPC UA 订阅、IEC104 GI、Modbus 轮询吞吐不低于单线程基线——
   用来证明瓶颈没有被搬到 merge 上。
5. `just gate` / `just gate-full` 全绿；新配置项进 `docs/config-reference.md`。

**预期收益与停止条件**

- 收益受 Amdahl 约束：D105 的档 0 显示每轮固定成本里约 **6.3 ms** 是内核源更新 + publish，
  协议面还各自吃 CPU。Lua 侧从 73% 摊到 4 线程后，**瓶颈会先落在快照 merge 与协议面**，
  因此在测出 merge 成本之前不宣称倍数。
- 若 T8.5a 的浅合并做不到中性（回归超过噪声），**T8.5b / 5c 直接搁置**，继续走单线程路线
  （压写入边际、脚本侧预生成变量名）。

**不做**：跨设备因果与 Plant 级脚本（属另一项产品模型决策）、worker 数运行期热调整、
把协议驱动改成多进程。

### T8.6 Modbus 地址表构建超线性（P1，2026-12-18 依 D108 立项，**done，D109**）

**实施结果（D109，2026-12-18）**：`crates/sim-core/src/modbus_map.rs` 的 `used` 从
`Vec<(start,end)> + 每点全量 sort` 改为 `BTreeMap<start,end>`（按 `(unit_id, kind)` 分段的
**有序不重叠区间表**）：`reserve` 用两次二分定位前驱/后继判重叠，再把相邻区间合并；
`allocate` 的候选地址不再 `+1` 试探，而是**跳到重叠区间的 end**，再走同一 `reserve`。
复杂度从 O(n³) 降到 O(n log n)。TDD：`crates/sim-core/tests/modbus_build_scale.rs`
——1000 设备 × 100 点 = 100K 点，断言 `ModbusMap::build` **< 5s**（修复前该测试 10s 超时被 kill，
实测旧实现 25K 点就 >900s）；加一条显式地址/自动分配语义守卫（102/100 显式、f32 自动填 103、
u16 自动填 101 的空洞复用，证明等价加速不改地址值）。release 实测：
`simulator check` 加载 100K 点 **1.05 / 1.06 / 1.08 s**（maxrss ≈ 527 MiB），
`simulator run` 到 Modbus 从站 ready **1.80 s**。
T8.2 的 modbus 档已回补（单请求 0.042 ms、单连接 19–20K req/s、4 连接聚合 32.5K req/s，见 D110）。
`just gate` EXIT=0（新增 2 项，共 311 passed / 0 failed / 1 ignored）。

**现象**：`simulator check` 加载 modbus 模型的时间随点数接近三次方增长——实测
5,000 点 = 21s、12,500 点 = 335s（点数 2.5 倍、耗时 16 倍 ≈ 2.5³）；25,000 点
> 900s 未返回（已终止）。100K 点（项目目标口径）按三次方外推约 16～48 小时，
**实际不可用**。

**根因**（perf：`ModbusMap::build` self 99.79%，25,000 点档 3.6M 样本）：
`crates/sim-core/src/modbus_map.rs` 里

- `reserve()`（:385）每次插入后 `ranges.sort_by_key(...)`（:406）——对已用区间全量排序；
- `allocate()`（:410）候选地址逐个 `+1` 试探，每步对全部已用区间 `any()` 线性判重叠
  （:429），命中后同样全量 sort（:432）。

设每段点数 n：候选地址每次从头 +1 试探，第 k 个点最坏走 O(k) 步、每步线性扫 O(k)
个区间 ⇒ 单点 O(n²)、n 个点合计 **O(n³)**；每点插入后的全量 sort 另加 O(n² log n)。
实测增长指数约 2.9（点数 2.5 倍、耗时 16 倍），与三次方项主导一致。

**修法**：按 `(unit_id, kind)` 维护**有序不重叠区间表**，插入用二分定位 + 邻接合并
（每点摊还 O(log n)）；显式地址的重叠检查同样改二分；sort 移出热路径。

**判据（必须做成回归守卫，否则会静默回退）**

1. 新增 `crates/sim-core/tests/modbus_build_scale.rs`：构造 100K 点 modbus 模型，断言
   `ModbusMap::build` 在 **< 5 s** 内完成（当前 > 16 小时，必红）；
2. 既有 `modbus_range.rs` / `snapshot_share.rs` 全绿，且地址分配结果与现实现**逐点一致**
   （同声明顺序 ⇒ 同地址表；等价加速，不改语义）；
3. 修好后立即回补 T8.2 的 modbus 档：用 `scripts/capacity-bench/gen_fixture.py
   --kind protocol --protocol modbus` 生成 100K 点夹具，补 `verification.md` 的
   就绪/吞吐/RSS/泄漏五元组，并订正 D101/D107 那条已不可复现的 Modbus 历史数字。

**红线**：不改 `unit_id`/`kind` 分段语义、不改自动分配的地址值（只做等价加速）；
不借机改协议投影逻辑。
