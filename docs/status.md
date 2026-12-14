# simulator-v2 进度账本

> 用途：长任务/上下文压缩后的重定位锚点。每个 task 完成必须更新本文件。
> 规则：状态只有 `pending / in_progress / done / blocked / skipped`；`done` 必须有 `verification.md` 证据。

## 1. 当前状态

| 项 | 值 |
|---|---|
| 当前 milestone | M0 完成，M1 待开始 |
| 当前 task | T1.0 Workspace / toolchain / gates |
| 下一个动作 | 创建 Rust workspace 与 `justfile` |
| 阻塞 | 无 |
| 最近提交 | `060a4a7` docs: add implementation plan and execution guardrails；`a0bf80a` chore: bootstrap simulator-v2 M0 design and schema |

## 2. 里程碑

| 里程碑 | 状态 | 备注 |
|---|---|---|
| M0 文档/schema/示例 | done | 架构、schema、示例、执行文档已就绪 |
| M1 sim-core | pending | 从 T1.0 开始 |
| M2 sim-lua | pending | 依赖 M1 |
| M3 Modbus + OPC UA + REST | pending | 依赖 M2 |
| M4 DriverManager + IEC104 | pending | 依赖 M3 |
| M5 其余协议 + 迁移 | pending | 依赖 M4 |

## 3. M1 任务

| Task | 状态 | 证据 |
|---|---|---|
| T1.0 Workspace / toolchain / gates | pending | — |
| T1.1 Value / Quality / DataValue | pending | — |
| T1.2 Schema v1 收口 | pending | — |
| T1.3 Model loader + validation | pending | — |
| T1.4 Bindings merge + Modbus block | pending | — |
| T1.5 Scheduler + sources + clock/seed | pending | — |
| T1.6 Snapshot + write queue | pending | — |
| T1.7 `simulator check` CLI | pending | — |
| T1.8 M1 gate | pending | — |

## 4. 进度日志

### 2026-12-14 / M0

- 完成 `docs/architecture.md`、`schema/plant.schema.yaml`、`examples/plant.example.yaml`、`examples/scripts/tank.lua`。
- 完成 P0 1–8 的文档/schema 修订：owner/access、tick 顺序、节拍、同协议驱动、Modbus block、时钟/seed、Lua 沙箱、bindings 合并。
- 完成执行控制面：`AGENTS.md`、`docs/implementation-plan.md`、`docs/decisions.md`、`docs/verification.md`、`docs/status.md`。
- 初始化本地 git（`main`，无 remote）。

## 5. 更新规则

- 开始 task：把状态改为 `in_progress`，写当前动作。
- 完成 task：改为 `done`，在 `verification.md` 追加证据。
- 阻塞：改为 `blocked`，写 `BLOCKED.md` 路径与影响。
- 跳过：改为 `skipped`，写原因和影响；不得把 skip 当 pass。
- 每个 milestone 完成：更新里程碑表，记录提交 hash。
