# simulator-v2 进度账本

> 用途：长任务/上下文压缩后的重定位锚点。每个 task 完成必须更新本文件。
> 规则：状态只有 `pending / in_progress / done / blocked / skipped`；`done` 必须有 `verification.md` 证据。

## 1. 当前状态

| 项 | 值 |
|---|---|
| 当前 milestone | **M1–M2 done**；M3 pending |
| 当前 task | M3 / T3.0 Driver trait + minimal registry（未开始） |
| 下一个动作 | 开 M3 前先读 `docs/implementation-plan.md` 与 `docs/decisions.md` |
| 阻塞 | 无 |
| 最近代码提交 | `b9426e6` fix: harden M1-M2 preflight for M3 |
| 门禁 | `just gate` 通过（2026-12-14） |

## 2. 里程碑

| 里程碑 | 状态 | 备注 |
|---|---|---|
| M0 文档/schema/示例 | done | 架构、schema、示例、执行文档 |
| M1 sim-core | done | 模型/校验/bindings/调度/快照/CLI |
| M2 sim-lua | done | VM/沙箱/ctx/热加载/physics/储罐 |
| M3 Modbus + OPC UA + REST | pending | 依赖 M2 |
| M4 DriverManager + IEC104 | pending | 依赖 M3 |
| M5 其余协议 + 迁移 | pending | 依赖 M4 |

## 3. M1 任务

| Task | 状态 | 证据 |
|---|---|---|
| T1.0 Workspace / toolchain / gates | done | `just gate`、`tools/check_schema.py` |
| T1.1 Value / Quality / DataValue | done | `crates/sim-core/tests/m1.rs` |
| T1.2 Schema v1 收口 | done | schema/example + 负例 |
| T1.3 Model loader + validation | done | model/override/driver 校验测试 |
| T1.4 Bindings merge + Modbus block | done | 深合并/自动分配/冲突测试 |
| T1.5 Scheduler + sources + clock/seed | done | source/clock/确定性测试 |
| T1.6 Snapshot + write queue | done | 写回/ack/确定性测试 |
| T1.7 `simulator check` CLI | done | `cli_check.rs` + 手工运行 |
| T1.8 M1 gate | done | `just gate` |

## 4. M2 任务

| Task | 状态 | 证据 |
|---|---|---|
| T2.0 VM / sandbox | done | engine 测试 |
| T2.1 ctx API | done | `tests/ctx.rs` 5 例 |
| T2.2 Script load / dry-run / manifest | done | `tests/scripts.rs` |
| T2.3 Per-device VM / state / degraded | done | `tests/degraded.rs` |
| T2.4 Hot reload | done | `reload_device` + `reload_if_changed` 测试 |
| T2.5 Physics / alarm stdlib | done | `stdlib/` + require 测试 |
| T2.6 Tank example + deterministic test | done | `deterministic_tank.rs` 3 例 |
| T2.7 M2 gate | done | `just gate` |

## 5. 进度日志

### 2026-12-14 / M0

- 完成 `docs/architecture.md`、`schema/plant.schema.yaml`、示例与执行控制面。
- 初始化本地 git（`main`，无 remote）。

### 2026-12-14 / M1

- 建立三 crate workspace：`sim-core` / `sim-lua` / `simulator`。
- 实现 Value/Quality/DataValue、model/overrides、bindings 深合并、Modbus 多 unit 地址分配、scheduler/sources/clock/seed、snapshot/write queue、`simulator check`。
- `cargo test -p sim-core`：24 个测试通过（11 单元 + 13 集成）。
- `just gate` 通过。

### 2026-12-14 / M2

- 实现 mlua 0.12 沙箱、每设备 VM/state、ctx API、脚本 dry-run/manifest、degraded、热加载、physics/alarm stdlib。
- 储罐示例：确定性两次运行一致、写命令接受/拒绝、液位越限 quality、热加载状态保留/坏脚本回滚、单设备 degraded 不影响其他设备。
- `cargo test -p sim-lua`：13 个测试通过（4 单元 + 5 ctx + 4 scripts）。
- `cargo test -p simulator`：8 个测试通过（2 CLI + degraded + 5 tank）。
- `just gate` 通过；`schema-check: ok`。

### 2026-12-14 / M1-M2 前置修复（M3 review P0）

- 增加 `LuaRuntime::step_real` + `run_real_for`；储罐 real-clock 测试通过。
- Modbus 投影改为 `BTreeMap<driver_id, ModbusMap>`；每个驱动实例只投影自己选中的设备，多实例同地址测试通过。
- `simulator check` 接入 Lua dry-run；`dry_run_with_roots` 与运行时 require 根一致，语法错误脚本被 CLI 拒绝。
- `LuaRuntime::write_with_ack` 接收 `WriteSource` + ack；REST/Protocol 来源可区分，接受/拒绝回执测试通过。
- `just gate` 再次通过；测试总数 45（sim-core 24、sim-lua 13、simulator 8）。

## 6. 已知未覆盖 / 下一步

- M3–M5 协议驱动未实现；没有任何 Modbus/OPC UA/REST 网络 e2e。
- 物理 RTU/101 串口环回不可达；M3+ 串口测试用 `socat` pty，Windows COM 可选/SKIP。
- `PmuSim` 不在工作区；PMU 互操作 e2e 将按 `SIM_PMUSIM_DIR` SKIP。
- `simulator` 目前只有 `check` 子命令；没有 `run`/REST 服务。
- 热加载仍是 `reload_if_changed` 轮询式检测，M3 run loop 需要主动调用。

## 7. 更新规则

- 开始 task：把状态改为 `in_progress`，写当前动作。
- 完成 task：改为 `done`，在 `verification.md` 追加证据。
- 阻塞：改为 `blocked`，写 `BLOCKED.md` 路径与影响。
- 跳过：改为 `skipped`，写原因和影响；不得把 skip 当 pass。
- 每个 milestone 完成：更新里程碑表，记录提交 hash。
