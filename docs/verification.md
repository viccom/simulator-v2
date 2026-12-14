# simulator-v2 验收账本

> 用途：记录每个 milestone/task 的“命令 + 真实输出 + 结论”，作为完成证据和压缩后的重定位锚点。
> 规则：没有记录 = 未验证；不把“应该可以/理论上”写成已验证。

## 1. 证据三态

- **已验证**：实际命令 + 真实输出。
- **未验证**：仅阅读/推断，写明依据。
- **不可达**：缺什么、影响哪些验收、如何补。

## 2. 环境事实（2026-12-14）

| 项 | 值 |
|---|---|
| OS | Linux 6.8.0-147-generic，x86_64 |
| CPU / RAM / Disk | 16 核 / 31 GiB / 根盘约 195 GiB 可用 |
| Rust | `rustc 1.100.1` / `cargo 1.100.1` |
| Git | 2.43.0 |
| 串口 | 无物理 RTU/101 环回；`socat 1.8` 可用，pty 自动化 |
| 辅助 | `python3` + `pyyaml` + `jsonschema`，`jq` |
| 参考仓库 | `../simulator`、`../rs-iot`、`../IEC60870-5-104-Simulator` 存在 |

## 3. 门禁矩阵

| 阶段 | 命令 | 通过标准 |
|---|---|---|
| M0 | Python schema 校验 + 负例 + 链接/重复键 | schema Draft 2020-12；示例通过；负例 reject；链接可解析 |
| M1 | `just gate`、`cargo test -j 2 -p sim-core` | fmt/clippy/test/schema 全绿；无协议确定性测试通过 |
| M2 | `just gate`、`cargo test -j 2 -p sim-lua`、确定性测试 | 同 seed/dt 两次一致；沙箱限额/degraded 生效 |
| M3 | `cargo test -j 2 -p simulator --test modbus_e2e/opcua_e2e/rest_e2e/cross_protocol` | 多 unit、地址空间、写回、跨协议同值 |
| M4 | `cargo build -j 2 -p simulator --no-default-features --features rest`、默认、`full`；lifecycle/IEC104 e2e | 三档构建；启停/重配/重叠拒绝；104 GI/COT3/控制 |
| M5 | `just gate-full`；十协议 e2e；migration/differential | 全部通过；v1/v2 重叠场景一致或差异有白名单 |

## 4. 记录格式

每条记录至少包含：日期 / milestone / task、命令、真实输出、结论（pass/fail/skip）、备注。

## 5. M0 记录

### 2026-12-14 / M0 / schema + example

命令（在 `simulator-v2/` 下执行）：

    python3 - <<'PY'
    import yaml
    from jsonschema import Draft202012Validator
    schema = yaml.safe_load(open("schema/plant.schema.yaml", encoding="utf-8"))
    Draft202012Validator.check_schema(schema)
    config = yaml.safe_load(open("examples/plant.example.yaml", encoding="utf-8"))
    Draft202012Validator(schema).validate(config)
    print("schema + example: ok")
    PY

输出：

    schema + example: ok

结论：pass

### 2026-12-14 / M0 / 负例

命令：Python `Draft202012Validator.iter_errors` 对示例做变异。

输出（摘要）：

    owner=client + access=R: reject
    owner=source + access=RW: reject
    script_override on client: reject
    modbus block missing size: reject
    modbus f64 mapping: reject

结论：pass

### 2026-12-14 / M0 / YAML 与链接

命令：重复键检测 + Markdown 相对链接检查。

输出：

    yaml duplicate keys: none
    relative links: ok

结论：pass

### 2026-12-14 / M0 / git 初始化与基线提交

命令：`git init -b main`；`git log --oneline -2`

输出：

    060a4a7 docs: add implementation plan and execution guardrails
    a0bf80a chore: bootstrap simulator-v2 M0 design and schema

结论：pass（本地 `main`；无 remote）

### 2026-12-14 / M1 / sim-core

命令：`cargo test -j 2 -p sim-core`

输出（摘要）：

    running 11 tests ... test result: ok. 11 passed
    Running tests/m1.rs ... running 13 tests ... test result: ok. 13 passed

结论：pass

### 2026-12-14 / M1 / simulator check

命令：`cargo run -j 2 -p simulator -- check examples/plant.example.yaml`

输出：

    ok: plant=demo types=1 devices=2 drivers=2 modbus_points=8

结论：pass

### 2026-12-14 / M2 / sim-lua

命令：`cargo test -j 2 -p sim-lua`

输出（摘要）：

    unittests: 4 passed
    tests/ctx.rs: 5 passed
    tests/scripts.rs: 4 passed

结论：pass

### 2026-12-14 / M2 / simulator deterministic + degraded

命令：`cargo test -j 2 -p simulator`

输出（摘要）：

    tests/cli_check.rs: 2 passed
    tests/degraded.rs: 1 passed
    tests/deterministic_tank.rs: 5 passed

结论：pass

### 2026-12-14 / M1-M2 / just gate

命令：`just gate`

输出（摘要）：

    cargo fmt --all -- --check
    cargo clippy -j 2 --workspace --all-targets -- -D warnings
    cargo test -j 2 --workspace
    python3 tools/check_schema.py
    schema-check: ok (1 example(s))

结论：pass

代码提交：`4e42bb7` feat: implement M1-M2 core model and Lua runtime。

### 2026-12-14 / M1-M2 前置修复（M3 review P0）

命令：`just gate`

输出（摘要）：

    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test -j 2 --workspace
    schema-check: ok (1 example(s))

关键新增测试：

    real_clock_step_advances_lua_runtime ... ok
    modbus_projection_is_per_driver_instance ... ok
    check_rejects_lua_syntax_errors ... ok
    dry_run_with_roots_matches_runtime_require_behavior ... ok
    write_with_ack_reports_accept_and_reject ... ok

测试总数：45（sim-core 24、sim-lua 13、simulator 8）。

代码提交：`b9426e6` fix: harden M1-M2 preflight for M3。

### 2026-12-15 / M3 / full gate

命令（在 `simulator-v2/` 下执行）：

    just gate-full

真实输出摘要：

    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test -j 2 --workspace
    schema-check: ok (1 example(s))
    cargo test -j 2 -p simulator --test modbus_e2e     # 5 passed
    cargo test -j 2 -p simulator --test opcua_e2e      # 3 passed
    cargo test -j 2 -p simulator --test rest_e2e       # 2 passed
    cargo test -j 2 -p simulator --test cross_protocol # 2 passed
    cargo test -j 2 -p simulator --test run_smoke      # 1 passed

结论：pass。workspace 测试总数 60：sim-core 24、sim-lua 13、simulator 23。

代码提交：`7378e1e` feat: implement M3 Modbus OPC UA REST runtime；后续 `2b3c888` chore: cap clippy parallel jobs、`88c7a8e` test: smoke simulator run across all protocols、`fd0f9e1` test: cover Modbus projection rebuild。

### 2026-12-15 / M3 / 协议 e2e 明细

    modbus_reads_all_function_codes_and_multiple_units ... ok
    modbus_writes_flow_through_the_model_and_32bit_word_order_roundtrips ... ok
    modbus_maps_unknown_address_and_rejected_write_to_exceptions ... ok
    modbus_connection_limit_closes_extra_connections ... ok
    modbus_rebuild_replaces_projection_and_reports_new_model_version ... ok
    opcua_browses_reads_writes_and_projects_quality ... ok
    opcua_rejects_write_to_read_only_node ... ok
    opcua_rebuild_uses_new_model_version_and_invalidates_old_session ... ok
    rest_exposes_features_model_devices_values_and_health ... ok
    rest_write_uses_model_validation_and_sse_is_live ... ok
    same_variable_is_consistent_across_three_protocols ... ok
    cross_protocol_quality_and_timestamps_are_the_same_datavalue ... ok
    simulator_run_smoke_covers_all_three_protocols ... ok

结论：pass。所有协议 e2e 使用动态端口；`run_smoke` 启动真实 CLI 子进程并从启动日志读取实际端口，未使用固定端口表。

### 2026-12-15 / M3 / `simulator run` smoke

命令：

    target/debug/simulator run examples/plant.example.yaml
    # 等启动日志出现 ready 后发送 SIGTERM

真实输出：

    [simulator] modbus modbus_gw1 listening on 0.0.0.0:1502 (2 devices, 8 points)
    [simulator] opcua opcua_main listening on 0.0.0.0:4840 (2 devices, 8 points)
    [simulator] rest listening on 127.0.0.1:28080
    [simulator] ready: plant=demo model_version=1 drivers=2
    [simulator] shutdown requested
    [simulator] stopped

退出码：0（优雅停止）。结论：pass。

补充：`tests/run_smoke.rs` 进一步启动真实 `simulator run` 子进程，从启动日志读取
Modbus/OPC UA/REST 实际动态端口；依次用 Modbus 写 50、REST 写 25、OPC UA 写 75，
另两协议读回均一致。测试 `simulator_run_smoke_covers_all_three_protocols ... ok`。

## 6. 已知不可达 / 待验证

- M1–M3 已实现；M4/M5 尚未开始，不能把 DriverManager/IEC104/其余协议门禁视为通过。
- 物理 RTU/101 串口环回不存在：协议串口 e2e 用 `socat` pty；Windows COM 测试为可选/SKIP。
- `PmuSim` 未在本工作区：`SIM_PMUSIM_DIR` 未设置时 PMU 互操作 e2e SKIP。
- M3 的示例使用非特权端口 `1502/4840/28080`；协议 e2e 仍全部动态端口。
