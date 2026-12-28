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
| M5 | `just gate-full`；协议面 e2e（含 Modbus TCP + RTU）；migration/differential | 全部通过；v1/v2 重叠场景一致或差异有白名单 |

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

### 2026-12-15 / M4 / full gate

命令（在 `simulator-v2/` 下执行）：

    just gate-full

真实输出摘要：

    cargo fmt --all -- --check
    cargo clippy -j 2 --workspace --all-targets -- -D warnings
    cargo test -j 2 --workspace
    schema-check: ok (1 example(s))
    driver_manager: 3 passed
    config_api: 1 passed
    iec104_e2e: 3 passed
    iec104_third_party: 1 passed
    feature_gates: 4 passed
    cargo clippy -j 2 -p simulator --no-default-features --features rest --all-targets -- -D warnings
    cargo build -j 2 -p simulator --no-default-features --features rest
    cargo test -j 2 -p simulator --no-default-features --features rest
    cargo build -j 2 -p simulator
    cargo build -j 2 -p simulator --features full

结论：pass。workspace 测试总数 115：sim-core 24、sim-lua 13、simulator 78。
`feature_gates` 在 default/minimal/full 三档各跑一次（每档 4 passed）。minimal 档
`cargo test` 为 8 passed（lib 2 + feature_gates 4 + rest_e2e 2），其余协议测试因
`[[test]] required-features` 未满足由 cargo 自动跳过；`feature-matrix` 因此不再出现
「三档 build 绿但 minimal 档测试编不过」的假绿（见 decisions.md D53）。
`iec104sim-core` 的 rustls deprecated 警告来自只读 sibling dev-dep，不影响本地 crate 的
`-D warnings` 门禁。

代码提交：`2bf6777` feat: add M4 feature matrix driver lifecycle and IEC104、`58b9446` test: cover IEC104 projection rebuild、`f0157a4` fix: report every rejected config change on the event stream、`afee556` test: freeze the sample before comparing cross-protocol timestamps。
最终 HEAD 复跑 `just gate-full` → EXIT=0（115 测试），四协议 `simulator run` smoke → EXIT=0。

### 2026-12-15 / M4 / IEC104 + manager evidence

    iec104_gi_cot3_quality_control_clock_and_reconnect ... ok
    iec104_select_execute_matrix_and_negative_confirms ... ok
    iec104_rebuild_replaces_projection_and_reports_new_model_version ... ok
    iec104_interops_with_independent_master ... ok
    manager_stats_and_apply_modes_cover_live_and_restart ... ok
    manager_rejects_overlap_and_failed_start_rolls_back ... ok
    failed_model_reload_keeps_old_model_and_snapshot ... ok
    config_api_applies_driver_and_reloads_transactionally ... ok

IEC104 e2e 覆盖 GI、COT3、QDS quality、时钟同步、动态端口与重连。控制矩阵另证：
select 只回 ActCon 且不改模型值；select→execute 才落值并追加 ActTerm；只读 IOA、
45–51 之外的 TI、错误 CA 三类非法控制都回 P/N=1 负确认且不写入模型（对常量源 `locked`
断言值不变）。第三方 `iec104sim-core` master 独立解析 GI 和时钟同步帧。

注意：控制方向帧必须沿用同一 `SeqState` —— 链路层按协议丢弃 N(S) 不同步的 I 帧，
只有新连接（重连用例）才重置序列号。

`iec104_rebuild_…` 覆盖生命周期里的投影重建：换成 IOA 布局不同的候选模型 rebuild 后，
status 报 `model_version=2` / 2 点、bind 地址刷新、GI 只出现新 IOA 777（旧 100 消失）、
且原先可写的控制在只读的新模型上被负确认。**该用例做过变异验证**：临时把 `rebuild`
改成保留旧映射后，它在大点序断言处 FAILED（`2 passed; 1 failed`），另外两例不受影响，
证明不是永远为真的测试；随后已把 `server.rs` 还原为提交版本（`git diff` 为空）。

### 2026-12-15 / M4 / four-protocol `simulator run` smoke

命令：

    target/debug/simulator run examples/plant.example.yaml
    # 等启动日志出现 ready 后发送 SIGTERM

真实输出：

    [simulator] iec104 iec104_main listening on 0.0.0.0:2404 (2 devices, 8 points)
    [simulator] modbus modbus_gw1 listening on 0.0.0.0:1502 (2 devices, 8 points)
    [simulator] opcua opcua_main listening on 0.0.0.0:4840 (2 devices, 8 points)
    [simulator] rest listening on 127.0.0.1:28080
    [simulator] ready: plant=demo model_version=1 drivers=3
    [simulator] shutdown requested
    [simulator] stopped

退出码：0（优雅停止）。`tests/run_smoke.rs` 另外从启动日志读取动态端口，依次用
Modbus 写 50、REST 写 25、OPC UA 写 75、IEC104 写 60，另外三协议读回一致；
测试 `simulator_run_smoke_covers_all_four_protocols ... ok`。

同一次 smoke 里对 REST 管理面的实测请求（地址取自启动日志，非固定表）：

    GET /healthz            -> 200 {"status":"ok"}
    GET /readyz             -> 200 {"model_version":1,"status":"ready"}
    GET /api/v1/features    -> 200 {"features":["modbus","opcua","iec104","rest","lua"],"model_version":1}
    GET /api/v1/config/status -> 200 drivers=[iec104_main 0.0.0.0:2404 running 2 devices/8 points,
                                              modbus_gw1 …, opcua_main …] apply_mode=null

四协议同时运行、`config/status` 的 state 全部 running、features 只报实际编入的 5 项，
均与 `just gate-full` 结果一致。

### 2026-12-15 / M4 / rejected-reload event 与 timestamp 竞态修复

`config_api` 增补断言后暴露真实缺陷：`reload_config` 在 `Model::load`
失败时提前 `return Err`，`config_rejected` 事件从未发布——REST 返回 400 但
SSE 静默，不满足 T4.2「SSE 报告 config applied/rejected」。两个配置入口现统一
经 `DriverManager::reject` 发布（D54），测试同时断言回滚后
`drivers[0].state == running` 且 `model_version` 不回退：

    cargo test -j 2 -p simulator --test config_api
    test result: ok. 1 passed

第二个缺陷：`cross_protocol_quality_and_timestamps_are_the_same_datavalue`
在完整门禁里偶发失败（`left: 6980, right: 6940`）。根因是 `constant` 源默认每个
`tick_ms`（20ms）重新产生值并刷新 `source_ts/server_ts`，REST 与 OPC UA 是两次
独立网络读，跨一拍就必然不等——断言本身是竞态，不是投影错误。修法是给被测点
`interval_ms: 60000` 冻结采样（D55），保持严格相等而不放宽：

    修复前（同一 loop 连续 6 次）：1 次 FAILED（/tmp/m4-gate-reject.log）
    修复后：run1..run6 全部 test result: ok
    just gate-full → EXIT=0

### 2026-12-15 / M4 / feature 裁剪错误路径

minimal 二进制（`--no-default-features --features rest`）：

    target/debug/simulator check <含 script 的配置>
    -> error: this binary was built without the `lua` feature; device scripts are unavailable   (exit=1)

    target/debug/simulator run <source-only 配置>
    -> [simulator] rest listening on 127.0.0.1:33563
    -> [simulator] ready: plant=minimal model_version=1 drivers=0
    -> SIGTERM -> [simulator] shutdown requested / [simulator] stopped   (EXIT: 0)

同一份含脚本配置切回 default 档即通过：

    cargo build -j 2 -p simulator
    target/debug/simulator check <同一配置>
    -> ok: plant=minimal-scripted types=1 devices=1 drivers=0 (exit=0)

`tests/feature_gates.rs`（4 例，三档各跑）另覆盖：source-only 恒通过；script 跟随 `lua`；
未编译协议与 iec101/pmu/s7/eip/melsec/fins/dlms 一律报 `not compiled in`；
`GET /api/v1/features` 只报实际编入档位且从不含 M5 预留协议。

结论：pass（含 script 的配置在无 `lua` 档明确拒绝并报出 feature 名；source-only 配置
可启动并可 SIGTERM 优雅停止，退出码 0）。

复现要点：`scripts_root` 相对**配置文件所在目录**解析，且脚本存在性在 `Model::load`
阶段就校验，早于 CLI 的 `lua` feature 判断。所以

    target/debug/simulator check examples/plant.example.yaml   # 仓库根执行

才会报「without the `lua` feature」；若把示例拷到 `examples/` 之外，会先报
`script not found: .../scripts/tank.lua`（路径效应，不是 feature 效应）。
上面 `<含 script 的配置>` 一节即用自包含临时项目验证 feature 路径；
`tests/feature_gates.rs` 同理，不依赖仓库示例的位置。

### 2026-12-15 / M5 / T5.8 Modbus RTU（串口从站）

重叠规则修正（功能前提）：`validate::validate_drivers` 改为按 `(protocol, transport)` 分组，
新增 `crates/sim-core/src/transport.rs`（transport/串口参数解析与校验，D56/D58）。

    cargo test -j 2 -p sim-core
    -> test driver_overlap_is_scoped_to_a_protocol_face ... ok
    -> test result: ok. 14 passed  (m1.rs；sim-core 合计 29：15 单元 + 14 集成)

该用例同时证明：TCP 面与 RTU 面可选同一设备且各自有一套投影（`modbus_points()==2`）；
两个同 transport 实例选同一设备仍被 `already selected by driver` 拒绝；8 组非法
transport/串口配置（`host:port` 当串口、空 bind、`baud: 100000`、`data_bits: 4`、
`stop_bits: 3`、`parity: mark`、`transport: ascii`、TCP 上带 `baud`）全部在 `check`
阶段按 `/drivers/d/...` 指针拒绝。

RTU 成帧/CRC 独立复核（`python3` 逐帧重算，与 `crc16` crate 交叉验证）：27 帧全部一致，
含 spec 样例 `11 03 00 6B 00 03 -> 76 87`（小端追加）。

e2e（`socat` pty 对，无物理环回口）：

    cargo test -j 2 -p simulator --features modbus-rtu --test modbus_rtu_e2e
    -> test modbus_rtu_projects_the_model_and_coexists_with_tcp ... ok
    -> test rtu_face_joins_the_driver_manager_and_requires_restart ... ok
    -> test result: ok. 2 passed

覆盖：FC1/3/4 读、FC6/FC16 写回模型（含 f32 双寄存器）、写只读点→`01 86 04`、
未映射地址→`01 83 02`、未映射 unit 静默、坏 CRC 静默丢弃且下一帧仍可用、
FC5 只读线圈拒绝 / 可写线圈成功、RTU 写在 TCP 面下一拍可见、REST 写在 RTU 面读回、
stop 后 restart 能重新打开串口（句柄确实释放）；DriverManager 侧：`config/status` 的
`bind` 显示串口路径 + `9600 8N1`、波特率改为 `restart-required` 且重启后按新链路运行、
纯描述改动是 `live`、指向不存在设备的变更被拒绝并回滚（`model_version` 不递增、
其余面保持 running、无残留 `last_error`）。

feature 三档（D57：RTU 不进 default）：

    cargo test -j 2 -p simulator --test feature_gates                      -> 5 passed
    cargo test -j 2 -p simulator --no-default-features --features rest \
        --test feature_gates                                               -> 5 passed
    cargo test -j 2 -p simulator --features modbus-rtu --test feature_gates -> 5 passed

default/minimal 档 `transport: rtu` 报 `not compiled in: modbus-rtu`，full/rtu 档报
`modbus-rtu` 已进入 `available_features()`；`just feature-matrix` 还断言
`! cargo tree -p simulator -i serialport`（default 档不含串口依赖）且
`cargo tree --features modbus-rtu -i serialport` 能查到。

真实进程 smoke（`target/debug/simulator run`，示例 + 追加 RTU 面，非测试夹具）：

    [simulator] modbus-rtu modbus_rtu1 listening on /tmp/rtusmoke-U5kq/slave 9600 8N1 (1 devices, 4 points)
    [simulator] ready: plant=demo model_version=1 drivers=4

    FC3 valve_cmd      req 01 03 00 06 00 02 24 0A -> resp 01 03 04 00 00 00 00 FA 33
    FC16 write 44.0    req 01 10 00 06 00 02 04 42 30 00 00 67 F2 -> resp 01 10 00 06 00 02 A1 C9
    FC3 read back      -> 42 30 00 00 (= 44.0)
    FC3 unmapped addr  -> 01 83 02 C0 F1
    FC3 unit 9         -> (none)   # 未映射 unit 静默
    GET /api/v1/values/tank1/valve_cmd -> {"value":44.0,...}   # RTU 写经统一路径进模型
    TCP face FC3 addr6 -> 00 01 00 00 00 07 01 03 04 42 30 00 00 (= 44.0)  # 跨面可见
    GET /api/v1/features -> ["modbus","modbus-rtu","opcua","iec104","rest","lua"]
    SIGTERM -> [simulator] shutdown requested / [simulator] stopped（进程消失，串口释放）

`tests/run_smoke.rs` 在 `modbus-rtu` 档同覆盖 RTU 面（写 33 → Modbus TCP/REST/OPC UA 三处读回，
REST 写 44 → RTU 读回），并断言退出码 0：

    cargo test -j 2 -p simulator --features modbus-rtu --test run_smoke
    -> test simulator_run_smoke_covers_every_protocol_face ... ok

门禁（T5.8 收尾，全量）：

    just gate-full   -> 全绿（fmt / clippy -D warnings / workspace test / schema-check /
                        m3-e2e / m4-e2e / m5-e2e / feature-matrix，含 serialport 归属断言）
    cargo test -j 2 --workspace
    -> 121 passed（sim-core 29、sim-lua 13、simulator 79）；RTU 档 simulator 84（总计 126）
    just schema-check -> schema-check: ok (1 example(s))
    cargo clippy -j 2 --workspace --all-targets --features full -- -D warnings -> Finished

结论：pass。唯一 SKIP 项是物理串口环回（本机不存在），已用 `socat` pty 实跑替代，未记为伪通过。

## 6. 已知不可达 / 待验证

- M1–M5 已完成；M5 final gate 通过。后续候选（IEC104 发送窗口/超时、历史、跨设备、完整 61850/companion、Web/云/多租户/认证）未实现，另行立项。
- 物理 RTU/101 串口环回不存在：串口 e2e 用 `socat` pty（T5.8 已实跑）；Windows COM 测试为可选/SKIP。
- RTU 的 3.5 字符静默间隔在 pty 上不可靠（虚拟串口不遵守波特率线速），因此帧边界用「按功能码定长探测 + 50 ms 读超时」（D58）。真机上若出现粘帧/半帧，需要换回间隔计时，这一条只在 pty 上验证过。
- `PmuSim` 未在本工作区：`SIM_PMUSIM_DIR` 未设置时 PMU 互操作 e2e SKIP。
- M4 的示例使用非特权端口 `1502/4840/2404/28080`；协议 e2e 仍全部动态端口。

### 2026-12-15 / M5 / T5.9 v1 migration + differential

真实 v1 100 点 fixture（只读引用 `../simulator/configs/config-100.yaml` + `points-100.yaml`）：

    cargo test -j 2 -p simulator --test migration
    -> real_v1_fixture_migrates_and_keeps_every_mapping ... ok
    -> opt_in_sections_become_driver_options_with_rewritten_refs ... ok
    -> test result: ok. 2 passed

覆盖：100 个 point → 100 个 device；50 个 Modbus kind/address、20 个 IEC104 IOA、
显式 `asdu_type`、16 个 PMU 通道引用（`device.variable`）、脚本源、`interval_ms`
逐点保留；无源点成 `owner: client`/`RW`（v1 客户端最后写入语义，D60）；
S7/MELSEC/FINS/EIP/DLMS/RTU opt-in 段的 `point:` 引用改写为 `device.variable`。

差分（**未做 v1/v2 双进程响应比对**：v1 无 lib target，曾记为偏差 D64；该项原拟转 T6.1，
现依 D66/D67 **作废而非欠账**——对齐尺度是协议覆盖度而非逐字节等价，v1 的实现副作用不进基线。
此处的基线是按 v1 `src/model.rs` 源码语义钉死的首拍值 + 迁移投影逐点比对；
线格式级差异由 `docs/coverage-matrix.md` 按能力清单回答）：

    cargo test -j 2 -p simulator --test differential
    -> source_values_match_v1_first_tick ... ok
    -> mapping_projection_matches_v1_point_table ... ok
    -> whitelist_documents_every_known_difference ... ok
    -> per_point_opcua_off_becomes_a_device_filter ... ok
    -> test result: ok. 4 passed

钉值样例：`freq_hz=50.02`、`mb_h06=123456`、`mb_h10=25.0`、`mb_i04=-123`、
`mb_i08=-45678`、ramp 首拍 `-495000`/`-999`、step 首拍 `false`、sine 首拍 `220.0`、
`script 311*cos(t*pi)` 首拍 `311.0`。差异白名单：`update_ms→tick_ms`、random
（v1 thread_rng vs v2 种子流）、104 timing、OPC UA URL/auth、101 dormant。

差分同时暴露并修复真实缺陷：v2 `source.expr` 原先缺 v1 的 `sin/cos/tan/sqrt/abs/ln/exp/
floor/ceil/min/max/pow` 与 `pi/e`，而架构文档承诺兼容 v1；`sim-core` 现用 `ExprContext`
补齐，新增 `expr_context_supports_v1_math_functions_and_constants` 单测。

CLI：

    cargo test -j 2 -p simulator --test cli_check
    -> migrate_rewrites_a_v1_pair_into_a_loadable_plant ... ok
    -> test result: ok. 3 passed

`simulator migrate config.yaml [points.yaml] [--out plant.yaml]` 可从 v1 配置的
`points_file` 自动定位点表；无 `--out` 时输出到 stdout。

结论：pass。

### 2026-12-15 / M5 / T5.10 设备类型库 + new-device

类型库（8 类，每类 `type.yaml` + `default.lua`）：

    water_meter / gas_meter / power_meter / env_sensor / pressure / pump / valve / tank

schema 与模板同校验：

    just schema-check
    -> schema-check: ok (1 example(s), 8 type template(s))

`tests/examples.rs`：

    cargo test -j 2 -p simulator --test examples
    -> every_example_passes_simulator_check ... ok
    -> every_type_template_loads_and_dry_runs ... ok
    -> new_device_copies_templates_and_allocates_unit_and_ca ... ok
    -> test result: ok. 3 passed

`new-device` 实测（临时副本，不修改仓库示例）：

    simulator new-device plant.yaml --type water_meter --id wm1 --types-root <repo>/types
    -> added device wm1 (type water_meter); unit=3 ca=3
    simulator new-device plant.yaml --type water_meter --id wm2 --copy-script --types-root <repo>/types
    -> added device wm2 (type water_meter); unit=4 ca=4
    simulator check plant.yaml
    -> ok: plant=demo types=2 devices=4 drivers=3 modbus_points=8 iec104_points=8

生成脚本：`scripts/water_meter.lua`（共享）与 `scripts/wm2.lua`（设备私有）；
plant 在写入前通过 Model/Lua dry-run/Registry 校验，失败会回滚并删除新建脚本。
显式 `devices: [...]` 的驱动不会自动追加新设备（文档已说明；用 `"*"` 或手工追加）。

结论：pass。

### 2026-12-15 / M5 / T5.1–T5.7 协议面

七协议 e2e 一次运行（`--features full`，均动态端口；串口用 socat pty）：

    cargo test -j 2 -p simulator --features full \
        --test iec101_e2e --test pmu_e2e --test s7_e2e --test eip_e2e \
        --test melsec_e2e --test fins_e2e --test dlms_e2e
    -> iec101_unbalanced_slave_serves_the_model_over_pty ... ok          (1 passed)
    -> pmu_substation_serves_cfg_data_and_rate_download ... ok             (1 passed)
    -> s7_server_serves_the_model_over_snap7_client ... ok                 (1 passed)
    -> eip_explicit_and_class1_serve_the_model ... ok                      (1 passed)
    -> melsec_3e_4e_words_bits_and_writeback ... ok                        (1 passed)
    -> fins_udp_and_tcp_words_bits_and_writeback ... ok                    (1 passed)
    -> plain_association_services_and_writeback ... ok
    -> low_level_password_authentication ... ok
    -> hls_gmac_aes_gcm_association ... ok                                 (3 passed)

覆盖要点：

- T5.1 IEC101：FT1.2 非平衡从站，reset/FCB/总召/变化上送/控制方向/负确认；串口端是真
  pty（`socat`），不是 mock。
- T5.2 PMU：CFG-1/CFG-2/DATA、management+data 双管道、fps/CFG-2 速率下载、单位/通道；
  第三方 PmuSim 不在工作区（`SIM_PMUSIM_DIR` 未设置），互操作用例 SKIP，自构帧 e2e 真跑。
- T5.3 S7：DB/MK/PE/PA、bit/word/dword、统一写回、SZL/clock；使用 vendored 补丁。
- T5.4 EIP：显式 tag + Class 1 assembly、写回、TCP/UDP 三端口均动态分配。
- T5.5 MELSEC：3E/4E、D/W/M/X/Y/B/F、32 位字序、错误码。
- T5.6 FINS：UDP+TCP、0101/0102/0104、区域/bit、错误码。
- T5.7 DLMS：TCP wrapper、GET/SET/with-list、LOW、HLS-GMAC + suite0。

真实进程 smoke（`tests/run_smoke.rs` 扩展，`--features full`）：

    cargo test -j 2 -p simulator --features full --test run_smoke
    -> simulator_run_smoke_covers_every_protocol_face ... ok

同一进程同时启动 REST/Modbus/OPC UA/IEC104/IEC101/PMU/S7/EIP/MELSEC/FINS/DLMS/RTU；
启动日志打印实际 TCP 地址与 pty 路径；`GET /api/v1/features` 与实际编入集合一致；
`GET /api/v1/config/status` 中所有 enabled driver 均为 running；原有四协议 + RTU
读写链路仍通过；SIGTERM 后退出码 0。

结论：pass。SKIP 项仅为 PmuSim 第三方互操作（不在工作区）；其余协议均实跑。

### 2026-12-15 / M5 / T5.11 final gate

完整门禁：

    just gate-full
    -> 全绿，EXIT=0

包含：

- `cargo fmt --all -- --check`
- `cargo clippy -j 2 --workspace --all-targets -- -D warnings`
- `cargo test -j 2 --workspace`（141 例：sim-core 36、sim-lua 13、simulator 92；
  其中 core lib 22 + m1 14，simulator lib 47 + 集成测试）
- `just schema-check`（1 example + 8 type templates）
- `m3-e2e`：Modbus/OPC UA/REST/cross_protocol/run_smoke
- `m4-e2e`：driver_manager/config_api/iec104_e2e/iec104_third_party/feature_gates
- `m5-e2e`：iec101/pmu/s7/eip/melsec/fins/dlms（full）+ modbus_rtu（pty）+
  migration/differential/examples + full `run_smoke`
- `feature-matrix`：minimal（build+test+clippy）、default、full、`--no-default-features
  --features modbus-rtu`；default 档 `cargo tree -i serialport` 必须失败、RTU 档必须命中
  `serialport 4.10.1`

gate 日志统计：56 个 `test result: ok`，合计 208 次测试执行（同一用例在不同 feature 档重复运行）。

full smoke（`simulator run`，动态端口 + pty）：

    cargo test -j 2 -p simulator --features full --test run_smoke
    -> simulator_run_smoke_covers_every_protocol_face ... ok

同一进程实际启动：REST、Modbus TCP、Modbus RTU（pty）、OPC UA、IEC104、IEC101（pty）、
PMU（mgmt+data）、S7、EtherNet/IP（explicit + Class 1）、MELSEC、FINS（UDP+TCP）、DLMS。
启动日志打印实际地址/串口路径；`/api/v1/features` 与实际编入集合一致；
`/api/v1/config/status` 所有 enabled driver 为 `running`；跨协议写回链路通过；
SIGTERM 后退出码 0。

结论：M5 gate pass。停止于 T5.11，不进入后续版本。

### 2026-12-16 / M5 收口 / T5.12 MELSEC+FINS 字序 high_low

image 层单测（此前两文件无测试模块，HighLow 分支全仓零断言）：

    cargo test -j 2 -p simulator --features full --lib melsec::image
    -> high_low_word_order_is_the_inverse_of_low_high ... ok
    -> high_low_round_trips_every_32_bit_type ... ok
    -> decoding_with_the_wrong_order_yields_a_different_value ... ok
    -> sixteen_bit_types_ignore_word_order ... ok            (4 passed)

    cargo test -j 2 -p simulator --features full --lib fins::image  -> 同上 4 passed

e2e 用第三方客户端读**原始字序列**，让线序本身可断言：

    cargo test -j 2 -p simulator --features melsec --test melsec_e2e
    -> melsec_3e_4e_words_bits_and_writeback ... ok
    -> melsec_high_low_word_order_reverses_32bit_values ... ok   (2 passed)

    cargo test -j 2 -p simulator --features fins --test fins_e2e
    -> fins_udp_and_tcp_words_bits_and_writeback ... ok
    -> fins_high_low_word_order_reverses_32bit_values ... ok     (2 passed)

关键断言：`D120`/`DM120`（u32 = 0xEE6B_2800）在 high_low 下是 `[0xEE6B, 0x2800]`，
而 low_high 用例断言 `[0x2800, 0xEE6B]`——两者互为逆序；i32 0xFFFE_1DC0、f32 0x3FC0_0000
同样翻转；写回 `[0x4000, 0x0000]` 只在高字在前时才等于 2.0f32，模型确实收到 2.0，
证明读写两侧共用同一规则。「字序配错必然可观测」由 image 单测
`decoding_with_the_wrong_order_yields_a_different_value` 覆盖：同一组线字用另一种字序解码
得到 `0x1234_ABCD`（对 `0xABCD_1234`），两分支不会静默等价。

顺带修复（HEAD 遗留缺陷，非本轮引入）：
`cargo test -j 2 -p simulator --features full --lib` 在 `git stash` 回到 HEAD 同样失败：

    registry::tests::registry_rejects_protocols_that_are_not_compiled_in
    -> panicked at crates/simulator/src/registry.rs:244: unimplemented protocol must be rejected: ()

根因：D61 把 M5 七协议注册进 `Registry::face_compiled` 后，该测试仍按 M4 前提断言
「这七协议永远必须 Unsupported」。`gate-full` 的 lib 测试只跑 default 档，所以漏网——
这就是 T6.7 的实际后果。测试改为按 `cfg!(feature = …)` 双向断言：

    cargo test -j 2 -p simulator --lib                                  -> 47 passed (default，七面未编入 → Unsupported)
    cargo test -j 2 -p simulator --no-default-features --features rest --lib -> 4 passed  (minimal → Unsupported)
    cargo test -j 2 -p simulator --features full --lib registry         -> 3 passed  (full → validate 通过)

    cargo clippy -j 2 -p simulator --features full --all-targets -- -D warnings -> Finished

结论：pass。

### 2026-12-16 / M5 收口 / T5.13 D37 无质量协议质量告警

`QualityWatcher` 契约（episode 去重）：

    cargo test -j 2 -p simulator --lib projection
    -> projection::tests::a_degradation_episode_is_reported_once ... ok
    -> projection::tests::episodes_are_tracked_per_point ... ok
    -> projection::tests::check_shares_state_with_observe ... ok
    -> projection::tests::the_fast_path_reopens_after_every_point_recovers ... ok
    -> test result: ok. 4 passed

真实链路（真让 Lua 每拍 error → 达到 fail_threshold → degraded → 值置 Bad 冻结，
再经真实 Modbus TCP 服务读回）：

    cargo test -j 2 -p simulator --test quality_projection -- --nocapture
    -> warning: [modbus] point bad1.value is bad and has no quality field on this protocol; serving the last value
    -> degraded_points_are_still_served_but_reported_once ... ok
    -> test result: ok. 1 passed

上面整轮只出现**一条** warning，而用例在判定 episode 时又读了该点 20+ 次——
这就是 D63 的去重效果（未去重时会是 20+ 条）。同一用例还断言：
坏点仍返回冻结的最后值 33.0（脚本先成功 3 拍出 33.0 才开始 error；若断言写成 0.0
  就分不清「返回冻结值」和「从没写过值」，所以特意让故障前先产出一个非零好值）、
同服务上的健康点 `ok1.value` 不受影响仍读到 42.0、
`degraded_points()` 恒为 `["bad1.value"]` 单条。

接线覆盖（7 个无质量面，逐点读走 `SimulationState::project`；Modbus 走批量快照，
在 `snapshot_value` 内调 `observe_projected`，并用 `dispatch_pdu` 新增的 `face` 形参
把 `modbus` 与 `modbus-rtu` 分开上报）：

    s7/image.rs:248  .project("s7", …)
    eip/image.rs:261 .project("eip", …)
    melsec/image.rs:356 .project("melsec", …)
    fins/image.rs:338 .project("fins", …)
    dlms/store.rs:100 .project("dlms", …)
    pmu/server.rs:237 .project("pmu", …)
    driver_modbus.rs:388,436 snapshot_value(…, face) → observe_projected(face, …)
    driver_rtu.rs:299 dispatch_pdu(…, "modbus-rtu")

回归（接线动了所有驱动的读路径，故跑全量门禁）：

    just gate-full -> EXIT=0，58 个 test result: ok（workspace 146 例）
    cargo clippy -j 2 -p simulator --features full --all-targets -- -D warnings -> 干净
    cargo clippy -j 2 -p simulator --no-default-features --features rest --all-targets -- -D warnings -> 干净
    cargo test -j 2 -p simulator --no-default-features --features rest -> 全绿

`quality_projection` 已加入 `just m5-e2e`（`required-features = ["modbus", "lua"]`，D53），
`just gate-full` 日志中该用例出现两次（workspace 档 + 单独入闸档），均 ok。

结论：pass。wire 语义未改，只增加可观测性。

### 2026-12-16 / T6.7 + T6.8 提前收口

**T6.7 full 档单元测试入闸**（`just feature-matrix` 新增一行）

    cargo test -j 2 -p simulator --features full --lib
    -> test result: ok. 162 passed

反向验证（证明这行不是装饰）：把 `registry.rs` 回退到 T5.12 修复**之前**的版本：

    # full 档（新加的门禁行）
    cargo test -j 2 -p simulator --features full --lib registry
    -> registry_rejects_protocols_that_are_not_compiled_in ... FAILED
    -> panicked at crates/simulator/src/registry.rs:244
    -> test result: FAILED. 2 passed; 1 failed

    # default 档（gate 原本唯一跑的 lib 测试）
    cargo test -j 2 -p simulator --lib registry
    -> test result: ok. 3 passed

同一份坏代码：full 红、default 绿——精确复现了 M5 期间该断言混过 `gate-full` 的机理。
回退已还原（`git checkout -- crates/simulator/src/registry.rs`）。

**T6.8 单实例 stop 隔离**

    cargo test -j 2 -p simulator --test driver_manager
    -> manager_stats_and_apply_modes_cover_live_and_restart ... ok
    -> manager_rejects_overlap_and_failed_start_rolls_back ... ok
    -> failed_model_reload_keeps_old_model_and_snapshot ... ok
    -> one_face_can_be_stopped_without_disturbing_the_other ... ok
    -> disabling_a_face_applies_live ... ok
    -> shutdown_reports_running_faces_as_stopped ... ok
    -> test result: ok. 6 passed

事实修正（D65）：原打算用 `apply_driver_cfg(enabled:false)` 当单实例停止，实测它走
`apply_model` → 整套 stop + 整套重新 bind，邻居 mb2 被重绑到新的动态端口（先取的
bind 地址连不上，`ConnectionRefused`）。因此隔离断言下沉到 `ProtocolDriver` 层：

- stop mb1 后 `TcpStream::connect(first_bind)` 返回 `Err`（监听 socket 确实释放）；
- 邻居 mb2 仍 `DriverState::Running`，且经真实 FC3 读到模型值 7（不只看状态字段）；
- 用 D48 `rebuild` 单独复活 mb1，之后两个面同时可服务。

顺带修的真实缺陷：`DriverManager::stop()` 逐个 `driver.stop()` 却不回写 registry，
导致进程退出期间 `GET /api/v1/config/status` 仍把每面报成 `running`。修复前该用例红：

    assertion `left == right` failed: a stopped manager must not report the face
    as running
      left: Running
     right: Stopped

补 `self.registry.set_status(driver.status())` 后 ok。该用例在 `stop()` **之前**先断言
该面确实 `Running`——最初把这条写在禁用用例里是**空转**的（被禁用的面永远不会
Running），已拆成独立用例，避免永远为真的断言。

回归：

    cargo test -j 2 --workspace -> 149 passed（较上轮 +3：driver_manager 新增 3 例）
    cargo clippy -j 2 --workspace --all-targets -- -D warnings -> 0 error
    cargo clippy -j 2 -p simulator --features full --all-targets -- -D warnings -> 0 error
    cargo test -j 2 -p simulator --test config_api -> 1 passed（停机改动未破坏 config 面）
    cargo test -j 2 -p simulator --features modbus-rtu --test modbus_rtu_e2e -> 2 passed

结论：pass。

### 2026-12-16 / T6.5 + T6.6 + T6.10 补清

**T6.5 — S7 PE/PA 区域 e2e**（此前只测 DB/MK）

`tests/s7_e2e.rs` 的映射表新增 4 个点（pe_input/pe_cmd 走 `area: pe`，
pa_output/pa_cmd 走 `area: pa`），并在原有用例中加两段断言：

    # 读：过程映像镜像路径（v1 integration_s7.rs 的同款语义）
    Area::ProcessInput  read  -> [0x00, 0x6F]   (pe_input = 111)
    Area::ProcessOutput read  -> [0x00, 0xDE]   (pa_output = 222)
    # 写：非 DB 区走统一写回路径
    Area::ProcessInput  write 0x2222 -> model pe_cmd = 0x2222
    Area::ProcessOutput write 0x3333 -> model pa_cmd = 0x3333

    cargo test -j 2 -p simulator --features full --test s7_e2e
    -> s7_server_serves_the_model_over_snap7_client ... ok
    -> test result: ok. 1 passed

**T6.6 — PMU CFG 单位字断言**（T5.2 计划里的「单位」此前只写没断）

`tests/pmu_e2e.rs` 在 CFG-1 布局校验后按字节偏移断言（1 phasor + 1 analog +
4 digitals → DGNMR=1 的夹具布局：header 20 + TIME_BASE 4 + NUM_PMU 2 + STN 16 +
IDCODE 8 + FORMAT/PHNMR/ANNMR/DGNMR 8 + CHNAM 18×16 = 346 起）：

    PHUNIT @346 = 1        (V)
    ANUNIT @350 = 100_000
    DIGUNIT @354 = 0       (packed flags)
    FNOM   @358 = 0x0001   (50 Hz)

第一版我用「从尾部反推」的偏移算错 2 字节（把 8 字节 IDCODE 记成 6），测试立即
`left: 0, right: 1` 抓住，改为正向布局算术后通过——这正是这类断言的价值。

    cargo test -j 2 -p simulator --features full --test pmu_e2e
    -> pmu_substation_serves_cfg_data_and_rate_download ... ok
    -> test result: ok. 1 passed

**T6.10 — 测试专用依赖移入 dev-dependencies**

`omron-fins`/`plc-comm-slmp`（以及同为 test-only 的 `snap7-client`）从
`[dependencies]` 移到 `[dev-dependencies]`；`melsec`/`fins` feature 不再需要
`dep:` 声明（改为空 feature），`s7` 只留 `dep:snap7-server`。三者引用面事先核对过：
`crates/simulator/src` 下零引用，仅测试使用。Cargo 1.100 的
`warning: unused dependency omron-fins/plc-comm-slmp` 清零：

    cargo clippy -j 2 -p simulator --features full --all-targets 2>&1 | grep -c "manifest.*warning"
    -> 0

裁剪档不受影响（client 不再挂 feature，dev-deps 不进运行时树）：

    cargo build -j 2 -p simulator --no-default-features --features rest        -> 0 error
    cargo test  -j 2 -p simulator --no-default-features --features rest        -> 22 passed
    cargo build -j 2 -p simulator --no-default-features --features modbus-rtu  -> 0 error
    ! cargo tree -p simulator -i serialport                                    -> 仍成立
    melsec/fins e2e（full 档）                                                  -> 2 + 2 passed

回归：

    cargo test -j 2 --workspace -> 149 passed
    cargo clippy -j 2 --workspace --all-targets -- -D warnings -> 0 error
    cargo test -j 2 -p simulator --features full --lib -> 162 passed

结论：pass。

### 2026-12-16 / 覆盖度对照表 + M6 backlog 重排（docs-only）

**交付**：`docs/coverage-matrix.md`（377 行，逐协议三列 + v2 超出项 + 缺口→backlog 映射）。
**性质**：纯文档，未改任何实现或测试。

方法（D68）：「v2 有」一列一律读 `crates/simulator/tests/*.rs` 的实际断言得出，**不引用
`docs/status.md` 状态位**；「实现有但无断言」判 `部分`，「代码路径不存在」判 `缺口`——
后者靠读 `crates/simulator/src/<proto>/` 确认。

已验证（读码定位，含 `file:line` 证据）：

- IEC104 **实现缺口**三条：`k` 被解析并可由 `options.k` 配置，但 `push_changes` 形参写的是
  `_k`（`iec104/server.rs:517`）→ 发送侧不节流；`SeqState::in_flight` 存在（`link.rs:235`）
  却不被 server 使用；server 循环（`server.rs:316` 起）只有 `push` interval，无 `Instant`
  超时 → 无 t1/t2/t3、不主动发 TESTFR（只应答对端 ACT）。
- IEC104 非数值类型：`value_as_f64`（`server.rs:543`）把非数值折叠成 `0.0`，无 String/Bytes/
  Timestamp 的 TI 编码路径；每帧单信息对象，无 SQ 打包。
- IEC104 **伪确认码与 v1/标准不符**（写表过程中纠正了我最初的误判）：
  v1 `src/iec104/server.rs:1304-1306` 定义 `PSEUDO_UNKNOWN_TYPE=44` / `PSEUDO_UNKNOWN_COT=45` /
  `PSEUDO_UNKNOWN_CA=46`，unknown TI 走 `754`、foreign CA 走 `764`，且
  `../simulator/tests/integration_iec104.rs:507-515` 断言 `44|0x40`。
  v2 `asdu.rs` 只有 45/47 且仅 clock-sync 路径使用；未识别 TI 与 foreign CA 都落到
  `server.rs:507` 的 `_ => COT_ACTCON | pn::NEG`（`7|0x40`）。
  **同时纠正**：strict-GI reject v2 是**已实现**的（`asdu.rs:342` `check_gi` →
  `GiVerdict::{RejectNotIc,RejectBadVsq,RejectBadQoi}`，`server.rs:422-431` 非 Accept 不应 GI），
  只是 e2e 无这三例断言 → 判「部分」并归入 T6.14，不算缺口。
- S7 属**测试债**而非缺口的证据：`S7Type::U8/I8` 变体与 `NumType` 宽度映射在 `s7/config.rs:67-68`；
  `max_connections`/`idle_timeout_s` 从解析到使用全接线（`s7/server.rs:29,30,86,87,116,117,166,167`）；
  `validate_maps`（`s7/config.rs:183`）存在——而 `s7_e2e.rs` 全文无对应断言。
  同时确认**真缺口**：`S7Area` 只有 `Db/Mk/Pe/Pa`（`s7/config.rs:31-38`），TIMER/COUNTER 区不可映射。
- EIP 属测试债：`EipTagType` 11 个变体 + `cip_type()` 全映射（`eip/config.rs:70-82`），
  但 `eip_e2e.rs` 只断言 Real/Uint/Bool 三种（读 1 写 3）。
- OPC UA 属真缺口：端点构造固定 `SecurityPolicy::None` + `MessageSecurityMode::None` +
  `ANONYMOUS_USER_TOKEN_ID`（`driver_opcua.rs:139-141`），另有 `create_sample_keypair(true)`
  自签样例但无证书配置路径；schema 无 `security_policies`/`users` 字段。
- OPC UA subscription **判定为「部分」而非「缺口」**：v2 每个变量都 `add_read_callback`
  （`driver_opcua.rs:375`），而 async-opcua 0.19 的
  `SimpleNodeManagerImpl::create_value_monitored_items`
  （`~/.cargo/registry/.../async-opcua-server-0.19.0/src/node_manager/memory/simple.rs:187`）
  在存在 read callback 时把它 `add_sampler` 装成周期采样源。即能力很可能已具备，但 v2 零测试
  → 立 T6.11a 先证实，不通再升级为缺口。
- 101 未知 FC 属测试债：`session.rs:308` `_ => vec![self.fixed(FC_RESP_NOT_IMPL)]` 已实现，
  e2e 无该用例。
- DLMS ACTION / selective-access 经核对**已覆盖**（此前疑似缺口不成立）：
  `store.rs:145-147`（selective access 显式拒绝）、`store.rs:247-250`（ACTION → `ObjectUndefined`）、
  `dlms_e2e.rs:216-223` 有对应断言。
- RTU 8E1：参数校验有（`schema` baud/data/stop/parity 域 + check 拒绝），但当时 `modbus_rtu_e2e`
  夹具固定 `parity: none`，**无偶校验实际流量**（v1 `integration_rtu.rs` 有第二阶段 8E1 复放）。
  ——**T6.14 已补**（夹具参数化 + `modbus_rtu_serves_traffic_over_an_8e1_frame`），见下文该节。

回归（本轮无代码改动，仅确认文档编辑未影响门禁）：

    cargo test -j 2 --workspace -> 149 passed; 0 failed
    just schema-check           -> ok

同步修改：`docs/decisions.md` 追加 D66/D67/D68；`docs/implementation-plan.md` §9 改为
P0/P1/P2/P3 四档重排（T6.1 作废，新增 T6.11/T6.11a/T6.12/T6.13/T6.14），并修正 T5.9 段口径；
`docs/status.md` §1/§6 与 `docs/verification.md` T5.9 段同步；`README.md` 挂上覆盖度表链接、
限制段补 OPC UA 与 IEC104 缺口。

结论：pass（docs-only）。本表只回答覆盖度是否对齐，**不声称字节等价**（D66）。

#### 写表过程中的自查纠正（重要，避免把「缺 e2e」误报成「无断言」）

初稿有 6 条把状态写重了（判成 `缺口` / 「无断言」），逐条回读测试与源码后修正：

- **strict-GI reject**：v2 **已实现**（`asdu.rs:342` `check_gi` → `GiVerdict::{RejectNotIc,
  RejectBadVsq,RejectBadQoi}`，`server.rs:422-431` 非 Accept 只 echo 不做 GI），只是 e2e 无三例
  → 由 `缺口` 改判 `部分`（归 T6.14）。
- **unknown TI / unknown CA 伪确认码**：不是缺功能，而是**响应码与标准不符**——v1 回 `44|0x40` /
  `46|0x40`（`v1 iec104/server.rs:1304-1306,754,764` + `integration_iec104.rs:507-515` 断言），
  v2 一律回 `7|0x40`（`server.rs:507`）→ 保留为缺口但重述性质，**新增 T6.15（P0）**。
- **S7 / MELSEC / FINS / EIP 的「重叠映射拒绝启动」**：v2 **两层都有测试**，不是零断言：
  `sim-core/tests/m1.rs:205`（`model_rejects_driver_overlap_and_off`）与 `:250`
  （`driver_overlap_is_scoped_to_a_protocol_face`）覆盖驱动间重叠；协议内映射重叠各有单测
  `s7/config.rs:268,296`、`melsec/server.rs:656`、`fins/server.rs:838`、`eip/image.rs:446`。
  真正缺的是**本面 e2e**（真起 server 后验端口不监听）→ 改判 `覆盖（补 e2e → T6.14）`。
- **Modbus「地址 >9999 拒绝启动」**：v1 的 `0..=9999` 是它自己的 storage bank 大小
  （`v1 config.rs:1332`），**不是 Modbus 规范限制**；v2 校验到完整 16 位地址空间
  （`modbus_map.rs:205,224`：`0..=65535`）→ 改判 `不适用（v2 超出）`，按 D66 不进基线。
- **Modbus「数值型 coil 拒绝」**：v2 **两道校验都在**（`modbus_map.rs:172` 变量级、`:195`
  binding 级，消息 `coil/discrete_input ... must be bool`），但全仓**无一条断言这两条消息**
  → 维持 `部分`，归 T6.14（这条初稿方向对、措辞含糊，已写实）。
- **DLMS selective-access / ACTION**：疑似缺口**不成立**，v2 已实现且已测
  （`store.rs:145-147` / `:247-250` + `dlms_e2e.rs:216-223`）→ 判 `覆盖`。
- **运行时增删点**：`rebuild` 换投影机制本身**已在 Modbus / OPC UA / IEC104 三面 e2e 验证**
  （`modbus_e2e.rs:282`、`opcua_e2e.rs:315`、`iec104_e2e.rs:517`，后者断言旧 IOA 不残留）；
  M5 五个 PLC 面缺的是**本面** e2e，不是机制未证 → 措辞改为「机制已证，缺本面 e2e」。

教训与 D68 同源：判断「有没有覆盖」必须同时读 **e2e 测试**与 **`src/**/config.rs`、
`server.rs` 里的 `#[test]` 单测**，只看前者会把已闭合的能力报成缺口，只看后者会把
线上行为报成已验证。

### 2026-12-16 / M6-A / T6.3 + T6.15：IEC104 链路监督与伪确认码

命令与真实输出：

```text
cargo test -j 2 -p simulator --test iec104_flow         -> 10 passed
cargo test -j 2 -p simulator --test iec104_e2e          -> 3 passed
cargo test -j 2 -p simulator --test iec104_third_party  -> 1 passed
cargo test -j 2 -p sim-core iec104_flow                 -> 4 passed
```

实现要点（不变量保持：驱动只做投影，读 Snapshot、写走 WriteSource+ack）：

- 每连接拆成 reader + writer：reader 收帧/执行/入队**未盖戳**的出向项，writer 是唯一的
  盖戳者与唯一的窗口等待点。
- 不能在 reader 里等窗口：重新打开窗口的 N(R) 正是从读方向进来的 S/I 帧，停住读方向等于
  自锁（v1 头注释同一条结论）。
- U/S 帧走 Raw 通道，不过窗口门，所以 I 帧窗口饱和时 STARTDT CON 与 t2 确认仍能发出。
- flush-before-park：已盖戳的批次先写出，再把装不下的下一项留到下一轮。扣住已经
  分配了 N(S) 的帧不发，对端就无从确认，窗口永远开不了。
- t3 到期主动发 TESTFR ACT；只有 TESTFR CON 解挂；t1 内无应答即断链（只顾发 I 帧却不回
  心跳的 master 不能把链路永久挂着）。
- 窗口满持续 t1 同样断链，只断该连接，其他 master 不受影响。
- STARTDT 现在重置序列号纪元（旧的单任务实现漏了这步，v1 有）。
- 伪确认码：未识别 TI 回 `44|P/N`，非本实例映射的 CA 回 `46|P/N`（CA 集合取自该 driver 的
  投影，不是单一 default_ca）；只读点 / 未映射 IOA / 类型不匹配仍回 `7|P/N`。

生命周期接线（`flow_timings_go_through_the_lifecycle_and_apply_mode`）：校验放 sim-core 只保证
「能拒」，这条保证「拒得起」——把非法计时写进当前配置路径后 `reload_config` 必须失败，且
model_version 不变、face 仍 ready、**绑定地址不变**、原地址上仍能完成 STARTDT 握手（旧投影真的
还在服务，不只是状态字段写着 running）。合法计时变更必须报 `ApplyMode::Restart`。

这条用例自我验证过一次：最初写成 modbus 驱动时因协议作用域不符而失败，说明校验确实按协议
生效，而不是对所有驱动无条件套用。

配置与校验：`drivers.{id}.options.{t1_ms,t2_ms,t3_ms,k,w}` 由
`sim-core::iec104_flow::Iec104Flow` 解析并校验（`t2 < t1 < t3`、`k >= 1`、
`w <= floor(2k/3)`），`simulator check` 阶段即拒绝，错误信息带 options 指针。
IEC101 **不**套用这套校验：非平衡 101 从站按设计不实现链路计时（v1 把 t1/t2/t3 归给
master），强求会让合法的 101 面被拒。

迁移：v1 的 `iec104.timing`（秒、嵌套）现在会展平成 v2 的毫秒选项，
`tests/migration.rs::iec104_timing_seconds_become_millisecond_options` 覆盖，
并断言展平后的文件能真的 load（顺序约束 `t2 < t1 < t3` 在换算后仍成立）。


### 非虚实验证（变异测试）

新测试不能只是「跑过了」。逐个把实现改坏，确认对应用例真的会红：

| 变异 | 预期 | 实测 |
|---|---|---|
| `wait_window` 里把 `k` 变成未使用、直接 `return Open` | k 用例失败 | `k_window_stops_at_k_and_t1_cuts_a_silent_master` FAILED，报出 `slave sent 8 I-frames with k=2 and no acknowledgement`，其余 7 例仍绿 |
| 关掉主动 TESTFR 分支 | 两个 t3 用例失败 | `t3_idle_sends_testfr_...` 与 `unanswered_testfr_escalates_to_a_t1_disconnect` 双双 FAILED |
| N(S) 乱序时「确认坏帧」（不 close 也不 return） | out_of_order 失败 | FAILED，报 `slave confirmed a frame whose N(S) was out of order` |
| N(S) 乱序时忽略该帧但保持连接 | out_of_order 走另一条断言 | FAILED，报 `slave kept the link open across an N(S) gap` |
| 窗口满时把装不下的帧**丢弃**而不是留到下一轮 | frames_held 失败 | FAILED，报 `expected all four pushed points after the window reopened; stalled=[11, 12] resumed=[14]`——IOA 13 被丢掉，正是这条用例存在的理由 |
| driver callback 对缺失点返回 Good 默认值 | 期望订阅用例变红 | **没有变红**：未注册节点的 read 结果也不变，证明该状态出自库的地址空间查找，进而暴露我新写的订阅用例是**永真测试**，故删除（D77） |
| 迁移里停用 `timing` 展平 | 迁移用例失败 | `iec104_timing_seconds_become_millisecond_options` FAILED |

每次变异后都用备份文件恢复源码；恢复后 `iec104_flow` 10 例全绿，其中新增的 `frames_held` 因带时序另做了 6 连跑全绿。除上表七次外还做过两次：把 pki 实例序号钉回 0（精确复现 D74 的两条加密失败，见下文）、把 driver 读取配置证书对的分支改成忽略（`configured_certificate` 失败，见后文）。

### 修掉的一个 flake（不是靠重跑掩盖）

`just gate-full` 首跑失败在 `out_of_order_sequence_number_cuts_the_link`；随后 8 连跑里又中 1 次
（`k_window_stops_at_k_...`）。两处同一根因，**是测试断言过严而非实现有问题**：

- 服务端日志显示它确实按规范切断了链路（`I-frame N(S) out of order, cutting link`）。
- 误判来自 v2 既有行为：STARTDT 之后 slave 会把所有点当初次变化推一轮 COT=3
  （`last_sent` 初始为空，M4 起即如此，`iec104_e2e` 也依赖它）。这些 push 与 GI 回答
  **抢同一个 k 窗口**，谁先上线取决于调度。
- 因此断言 `echoes[0].ti == TI_C_IC`（收到 TI 13 的 push 时）与「收到任何帧＝确认了坏帧」
  都会偶发失败。

修法：只断言与调度必然成立的性质（在途帧数上限、未完成即无 ACTTERM、链路最终关闭），
把正向路径（ActCon → 数据 → ACTTERM 顺序）交给不需要抢窗口的
`acknowledging_reopens_the_window_and_the_stream_completes`；并给等待循环加总预算，
使「一直有流量但从不关闭」也会失败而不是空转（见 D76）。
改完**重跑上面的 N(S) 变异**确认两条断言仍各自会红，再 8 连跑全绿。


### 2026-12-16 / M6-A / T6.11 + T6.11a：OPC UA 安全面与订阅

命令与真实输出：

```text
cargo test -j 2 -p simulator --test opcua_security_e2e   -> 8 passed
cargo test -j 2 -p sim-core opcua_security               -> 8 passed
cargo test -j 2 -p simulator --test run_smoke            -> 1 passed
cargo test -j 2 -p simulator --test migration            -> 4 passed
```

依赖核查（D42）：**未新增任何依赖**，`Cargo.lock` 在本轮全部提交里零变动
（`git diff HEAD~3 -- Cargo.lock` 为空）。加密所需的 `async-opcua-crypto 0.19`
本来就在 `cargo tree -p simulator` 里，且是纯 Rust（aes/cbc/hmac/rsa/const-oid，
**不含 openssl、不含 ring**）。`crates/simulator/Cargo.toml` 只多了两个 `[[test]]` 条目。

配置形态见 `docs/config-reference.md` §2.3b 与 D73。要点：

- 端点矩阵由 `security_policies` 派生，顺序即声明顺序；secured 策略一律 SignAndEncrypt。
- **默认保持 `none` + anonymous**，已有配置行为不变（可逆）；要加密与账号必须显式写。
- `users` 与「只有 none」互斥并拒绝加载：口令会在 NoSecurity 通道上明文过线。这条继承自
  v1 的 H4 门禁，没有为了易用放宽。
- `trust_client_certs` 默认 false。

断言怎么写的（避免"看起来通过"）：

- **错密码**按「拿不到 Good 值」判定，而不是只看 `connect` 返不返回 Err——async-opcua
  可能交回一个未激活的 session 对象。同一用例再用**正确密码做正对照**，所以失败不可能
  是夹具坏了。
- **未预信任的客户端证书**在默认配置下被拒，单独一个用例。没有它，`trust_client_certs`
  这个默认值可以被实现完全忽略而其余测试照样全绿。
- **订阅**（T6.11a）断言 0.2 s 正弦在约 1.1 s 内产出 **≥3 个互不相同**的样本，
  单次初值回显骗不过这条；另外断言客户端写静态点会作为 data-change 再次上报，
  以及所有值都落在配置的幅值区间内。
- 结论：订阅**不需要新实现**即可工作——async-opcua 0.19
  `node_manager/memory/simple.rs:187` 在节点已注册 read callback 时把它装成 sampler，
  而 v2 每个变量都有 read callback（D75）。这条之前只是覆盖度表里的一个推测，现在是断言。

### 顺带修掉的真实缺陷：pki 目录冲突（D74）

现象：并行跑 security e2e 时，两条**加密**用例超时，未加密用例全绿。

根因：pki 目录名原先只到 `pid + driver_id`，同进程内两个 OPC UA 实例共用
`own/cert.der`，可能读到半写文件，于是该实例拿不到密钥对——**只有走证书的路径会挂**，
所以 M3–M5 从未暴露（那时每进程只有一个实例，且端点固定 none）。

证据（不是推测）：把实例序号钉回 0 重跑，精确复现同样的两条失败、其余 5 条全绿；
恢复隔离后全绿；加入证书用例后再 3 连跑，每次 8 passed（并行默认线程数，即竞争仍在，只是不再受影响）。修法选「每实例一个目录」而不是加进程级锁：无共享状态，
且能被 e2e 直接验证。`run_smoke` 现在特意再起第二个（secured）OPC UA 实例，
这条路径因此持续被覆盖。

`certificate` / `private_key` 也做了**黑盒**验证而不只是存在性检查：
`configured_certificate_is_the_one_advertised` 先让服务端用自签样例起一次，
把生成的密钥对复制出来，再用显式配置起第二次，比较两次 `GetEndpoints` 广告出的
`server_certificate` 必须一致。变异验证：把 driver 里读取配置对的分支改成忽略，
该用例失败并报出两份不同的 base64 证书，说明断言真的在检查配置生效。

### 迁移不得降级

`simulator migrate` 原先**完全丢弃** v1 的 OPC UA 安全配置，会把一台带认证的服务器
迁移成匿名明文（安全降级）。现已搬运 `security_policies` / `anonymous` / `users` 并重命名
证书键；v1 的 `max_sessions` / `max_subscriptions` / `max_monitored_items` **故意不搬**，
因为 v2 驱动不实现这些上限，搬过去只会变成无人读取的配置项。
`tests/migration.rs::opcua_security_carries_over_without_downgrading` 覆盖，
并断言迁移产物能真的 load（v2 会校验这组矩阵）。

### M6-A gate

```text
just gate-full   -> EXIT=0（65 个 test result: ok 块）
cargo test -j 2 --workspace                -> 181 passed / 0 failed
cargo test -j 2 -p simulator --features full --lib -> 162 passed
cargo test -j 2 -p simulator --no-default-features --features rest -> 通过
```

feature 矩阵未破功：`opcua` 关掉时 `opcua_security_e2e` 因 `required-features` 不参与编译，
minimal 档测试仍可编可跑（D53）。新增 recipe `m6a-e2e` 已并入 `gate-full`。


### T6.4 — IEC104 非数值映射与 SQ 打包（M6-B）

```text
cargo test -j 2 -p sim-core iec104_map           -> 5 passed
cargo test -j 2 -p sim-core iec101_map           -> 7 passed（含新增 2 例）
cargo test -j 2 -p simulator --lib asdu          -> 26 passed（含新增 2 例）
cargo test -j 2 -p simulator --test iec104_types -> 3 passed
cargo test -j 2 --workspace                      -> 193 passed / 0 failed（30 个 result 块求和）
cargo test -j 2 -p simulator --features full --lib -> 164 passed
just gate-full                                   -> EXIT=0（68 个 test result: ok 块，0 FAILED）
```

断言覆盖：

- **映射**：`bytes` 缺省 TI 7；显式 `m_bo_na_1` 对 bytes 合法、对 u16 仍拒绝；
  `string` 的加载错误含 “no string type”，`timestamp` 的错误指向 CP56Time2a；
  f32 仍缺省 13。101 面同样拒绝这两种类型并接受 bytes。
- **序列帧**：`sequence_frame_packs_elements_under_one_ioa` 逐字节断言
  `VSQ=0x80|3`、L=15+元素、只写首个 IOA、元素原样跟随；`sequence_capacity`
  为 1/5/4 字节元素分别给出 127/48/60。
- **e2e（`iec104_types`）**：
  - COT=3：IOA 10..=13 合成一帧（4 个 f32 = 1/2/3/4，QDS Good），IOA 14 未绑定 →
    15 单独成帧，IOA 20 单独成帧；bytes 点（IOA 40）走 TI 7，BSI=[1,2,3,4]。
  - GI：COT=20 的数据同样打包，bytes 点携带 [DE,AD,BE,EF]。
  - 超长：6 字节写入 → BSI=0 且 QDS=0x80（IV），没有截断。

变异验证（先确认会红，再恢复）：

| 变异 | 结果 |
|---|---|
| `send_monitored_set` 强制单元素帧 | 两条打包 e2e FAILED（找不到 SQ 帧） |
| `value_as_f64` 的 bytes 分支改成 0.0 | 两条 bytes 断言 FAILED（读回全 0） |
| 超长 bytes 不置 QDS IV | 超长用例 FAILED（QDS=0x00，期望 0x80） |
| `default_ti` 仍把 string/timestamp 映射到 13 | 两条映射单测 FAILED（未拒绝） |

`iec104_flow` 的四个点改为非连续 IOA（11/13/15/17）：SQ 后连续点会合成一帧，
k=2 的窗口测试将不再观察得到扣留；改夹具是为了让该测试继续测它声明的东西，
断言本身未放宽。打包行为由 `iec104_types` 独立覆盖。

### T6.12 — S7 测试债清账 + 两条裁决（M6-B）

`s7` 不在 default feature 里，所以这 13 条新测试**不进** `cargo test --workspace`
的默认档计数（仍是 193）；它们由 `m6b-e2e` 在 full 档跑，gate-full 的
`test result: ok` 块 68 → **70**。

```text
cargo test -j 2 -p simulator --features full --test s7_types      -> 6 passed / 0 failed
cargo test -j 2 -p simulator --features full --test s7_lifecycle  -> 7 passed / 0 failed
cargo test -j 2 -p simulator --features full --test s7_e2e        -> 1 passed（未改动）
cargo test -j 2 --workspace                                      -> 193 passed / 0 failed（默认档不变）
cargo test -j 2 -p simulator --features full --lib               -> 164 passed
just gate-full                                                   -> EXIT=0（70 个 ok 块，0 FAILED）
```

新增断言（逐条对应 `coverage-matrix.md` §8 原先的「部分 / 缺口」行）：

`s7_types.rs`
- `the_8_bit_mapping_types_round_trip`：模型 u16/i16 点经 `type: u8/i8` 映射成 1 字节线值
  （200 → `[200]`，-100 → `[0x9C]`）；写回后模型拿到 `Int(-100)`（符号扩展），
  两个 8 位单元格各自读回 `[0x2A]` / `[0x9C]` 互不污染。它们**故意不放在相邻地址**
  （12 与 16）：若哪天 `u8/i8` 又被加宽成 2 字节，相邻会先在**加载期**因重叠被拒，
  五例一起红、看不出是谁在起作用；拉开后只有这条断言变红。
- `length_is_an_element_count_per_transport`：同一地址按 WORD/INT/DWORD/REAL 读回 2/2/4/4
  字节；`length=2` 的 WORD 请求回 4 字节——`length` 是元素个数不是字节数。
- `one_pdu_can_write_several_items`：一次 `write_multi_vars` 写 f32 + u32，两者都进模型并可读回。
- `a_read_beyond_the_pdu_item_limit_is_batched_not_dropped`：25 个 marker 点各持不同值，
  跨 20 项上限分批后**每项拿到自己的值**（只答第一批会留下 20..=24 全零）。
- `the_real_time_clock_round_trips`：写固定 `PlcDateTime` 后逐项比对年月日时分秒。
- `timer_and_counter_addresses_are_element_indices`：T5 写 `[AA,BB]` 读回同值且 T0 仍是
  `[00,00]`；C3 同理——元素索引不被当成 `byte*8` 位地址。

`s7_lifecycle.rs`
- `the_cpu_state_option_reaches_the_plc_status`：`run` / `stop` **两臂**都断言（避免写死一边）。
- `an_excess_client_is_closed_and_the_slot_frees_up`：`max_connections: 1` 时第二个连接的
  COTP CR 得不到应答；第一个客户端断开后重新接受（裸 `Raw` 夹具用来区分「握手被拒」与「超时」）。
- `a_silent_connection_is_closed_on_the_idle_timeout`：`idle_timeout_s: 1`，静默连接被关闭，
  之后新客户端仍能读到模型值。
- `two_clients_read_the_same_truth_at_once`：A 写 → 模型 → B 读到 12.25。
- `pipelined_requests_are_answered_in_order`：两个**不同**请求在任何应答前发出，应答按
  pdu_ref 3/4 配对且载荷各自正确（含「第二个应答不得混进第一个的值」的反向断言）。
- `malformed_frames_are_refused_without_harming_the_neighbour`：半 TPKT 只杀自己；
  S7 magic 非 0x32 就地回 error_class/code `0x81/0x04` 且**同一连接随后仍可正常读**；
  已建立的客户端与新连接都不受影响。
- `plc_control_commands_move_the_reported_cpu_state`：`0x29` → STOP、`0x28` → RUN，
  且未发命令的另一条连接同样看得到（状态在共享 store 里）。

### 修掉的真实缺陷

`cpu_state` 自 M5 起在 `S7Server::bind` 里解析完就被 `let _ = cpu_state;` 丢弃，
`start()` 从不写进 `DataStore`。store 默认是 `CpuState::Stop`，而 async-opcua 之外的
S7 客户端 `get_plc_status()` / SZL 0x0424 读的就是它——于是**无论配置写什么，服务器都报
STOP**。这条不是测试债：`coverage-matrix.md` 原先记的是「配置存在，无该行为断言」，
补断言立刻暴露实现根本没接线。修法：`start()` 里按解析出的 `S7CpuState` 调
`store.set_cpu_state(...)`（与 v1 `../simulator/src/s7/server.rs:52-55` 同形态）。

### 变异验证（每条新断言都先证明会红）

| 变异 | 变红的用例 | 实测输出 |
|---|---|---|
| `S7Type::U8/I8` 的 `num_type()` 改成 U16/I16（宽度 1 → 2） | **只有** `the_8_bit_mapping_types_round_trip` | `left: [0] right: [200]`——其余 5 例仍绿，说明断言精确指向 8 位宽度 |
| `plc_common::decode_num` 的 I8 去掉符号扩展 | 同上 | `left: Some(Int(156)) right: Some(Int(-100))` |
| dispatch 的 `read_byte_count` 改按字节数 | `length_is_an_element_count_per_transport` | `WORD is 2 bytes: left: [18] right: [18, 52]` |
| dispatch 对 `items.len() > 1` 直接 `Err` | 25 项分批 + multi-item 写 | 两例 FAILED |
| clock handler 返回全零 | `the_real_time_clock_round_trips` | `left: 2000 right: 2026` |
| T/C 的 `effective_start` 丢掉 bit 偏移 | `timer_and_counter_addresses_are_element_indices` | `writing T5 must not alias T0: left: [170,187] right: [0,0]` |
| 我们这侧把 `max_connections` / `idle_timeout_s` 写死成默认值 | 连接数 + 空闲超时两例 | 两例 FAILED（其余 4 例仍绿，说明定位准确） |

vendor 侧的 5 项变异全部逐字节还原，`git diff vendor/` 为空；未新增依赖
（`Cargo.lock` 未变动）。

### 裁决记录

- **D79**：T/C 区**不做模型映射**。v1 的 `S7Area` 与 v2 完全相同（也只有 db/mk/pe/pa），
  加进去不提高对 v1 的覆盖度；T/C 是 PLC 执行状态，接进模型等于伪造走时语义。
  改为断言裸存取的元素索引行为。
- **D80**：跨 PDU 分片**不由我们实现**。`snap7-client 0.1.7` 自己按 20 项 + PDU 大小装箱
  （`src/client.rs:370-410`），服务器只负责逐批正确应答；20 项是 Siemens 侧上限，
  真实 PLC 不会接受一个装 25 项的 PDU。

### T6.13 — EIP 测试债清账（M6-B）

`s7`/`eip` 都不在 default feature 里，默认档 `cargo test --workspace` 计数保持 193；
4 条新 EIP 测试由 `m6b-e2e` 在 full 档执行，gate-full 的 `test result: ok` 块 70 → **73**。

```text
cargo test -j 2 -p simulator --features full --test eip_types   -> 1 passed / 0 failed
cargo test -j 2 -p simulator --features full --test eip_rebuild -> 1 passed / 0 failed
cargo test -j 2 -p simulator --features full --test eip_io      -> 2 passed / 0 failed
cargo test -j 2 --workspace                                     -> 193 passed / 0 failed（默认档不变）
cargo test -j 2 -p simulator --features full --lib              -> 164 passed
just gate-full                                                  -> EXIT=0（73 个 ok 块，0 FAILED）
just m6b-e2e                                                    -> EXIT=0（6 套全绿）
```

**`eip_types`**（11 种 CIP 原子类型「写→模型」断言）

方向说明（诚实边界）：本用例的所有点都是 `owner: client`，断言的是**客户端写 → 模型落库
→ 客户端读回**的闭环。其中「模型落库」依赖 `codec::decode`（tag→模型方向），
「客户端读回」依赖 tag registry 里客户端写入的字节 —— 即 **decode 方向被断言**，
「模型→tag」的 encode 方向在该用例里不生效（没有源在推值）。
- 写入→模型落库（映射类型决定符号与宽度，模型用 i64/u64/f64 承接）→ 客户端读回逐个比较：
  `Sint(-128)`、`Int(-30_000)`、`Dint(-2_000_000_000)`、`Lint(-8e12)`、`Usint(255)`、
  `Uint(65_000)`、`Udint(4_000_000_000)`、`Ulint(7e15)`、`Lreal(3.25)`；BOOL 由
  `eip_e2e` 已覆盖。
- 客户端侧解码覆盖面核实：`rust-ethernet-ip-protocol 1.2.1` 的 `decode_payload`
  对 SINT..LREAL 各有精确宽度的分支，写入侧 `write_data_type_bytes` 按值的类型
  带正确的 CIP type code —— 我们的 11 个 `EipTagType` 变体与其一一对应。

**`eip_io`**（run/idle header 是线级属性）
- `run_idle_header: true`：scanner 的 O→T 写进模型（setpoint=12.5），且 assembly 101
  的缓冲区恰好 8 字节 —— 32 位头在 wire 层被剥掉，**不**泄漏进共享数据。
- `run_idle_header: false`：同样写法成立（setpoint=9.5）。两态互证：只切换选项、
  不改断言，两条各自通过，说明选项真的改变了解码行为而不是装饰。
- T→O 方向：适配器的 producer 恒以 `run_idle: None` 发帧（`ethernetip-connections
  0.1.1/src/adapter.rs:543-548`，Generic Ethernet Module profile 注释明写 O→T only），
  该行为由既有 `eip_e2e` 的 T→O 数据断言与库源码共同覆盖。

**`eip_rebuild`**（空表 = 删点极限，覆盖「运行时新建/删点」）
- 初始表：Temp(REAL)/Word(UINT) 两个 tag + assembly 100 一个 REAL 点 → 客户端读回 1.5/4660。
- rebuild 到 `options: {}` 后：`status.points == 0`、`model_version == 2`、监听端口重绑；
  新连接读 `Temp`/`Word` **返回错误**（registry 里没有该 tag 实例可解析），不是返回 0 ——
  「删除点不再 serve 旧值」在 tag 面由「实例不存在」保证，比返回 typed zero 更强。
- assembly 面：`clear_input_assemblies` 在 rebuild 时清零输入缓冲（既有 image 单测 +
  该 e2e 共同覆盖）。

**变异验证**（先证明会红，再恢复）：

| 变异 | 变红的用例 |
|---|---|
| `codec::decode` 把 LINT 按 i32 解（截断） | `eip_types`（模型永远等不到 -8e12） |
| `codec::decode` 把 SINT 按无符号解 | `eip_types`（模型拿到 128 而不是 -128） |
| rebuild 时跳过 `sync_tags` | `eip_rebuild`（旧 tag 残留可读） |
| rebuild 时跳过 `clear_input_assemblies` | `eip_rebuild`（旧 assembly 字节残留） |
| `encode` 把 REAL 写成常数 | 未让 `eip_types` 变红：该用例的点都是 client-owned，走 decode 不走 encode（见本节开头的方向说明） |
| `encode` 把 LINT 写成 8 字节零 | 未让 `eip_types` 变红（同上，encode 是「模型→tag」方向） |

最后一行如实记录：REAL encode 的变异**没有**让 `eip_types` 变红，因为它只影响
「模型→tag」方向，而该用例所有点都是 `owner: client`（没有源在推值）。真正的
「模型→tag」方向由既有 `eip_e2e`（`Temp` 是 `owner: source`，读回 1.5）覆盖，
方向互补，故不为此重复加测试。

encode 方向（模型→tag）被既有 `eip_e2e` 的 `Temp`（`owner: source`，源推 1.5，客户端
读回 `Real(1.5)`）覆盖：REAL 的 encode 变异在那条路径上会红（它断言的是 wire 值）。
两个用例方向互补，合在一起才覆盖 11 种类型的双向。

vendor 未改动（`git diff vendor/` 为空），`Cargo.lock` 未变动（D42 满足）。

### T6.2 — REST 产品面（metrics / 单实例生命周期 / devices）（M6-B）

`instances_api` 在 **default 档**（modbus+rest+lua 都是默认 feature），所以
`cargo test --workspace` 计数 193 → **201**；gate-full ok 块 73 → **74**。

```text
cargo test -j 2 -p simulator --test instances_api -> 9 passed / 0 failed
cargo test -j 2 --workspace                       -> 201 passed / 0 failed
just gate                                         -> EXIT=0
just gate-full                                    -> EXIT=0（74 个 ok 块，0 FAILED）
```

新增端点（8 条，13 → 21）与钉住它们的用例：

| 端点 | 用例断言 |
|---|---|
| `GET /api/v1/drivers` | 与 `config/status` 的 drivers 数组逐字节同源；包含 `enabled:false` 的行（state=stopped、bind=null）；bind 是**实际**地址而非 `:0` |
| `POST /api/v1/drivers/{id}/stop` | 就地停：被停面不再应答（连接拒绝），**邻居仍服务**——这正是 D65 说 `apply_driver_cfg` 做不到的隔离；`readyz` 503；model_version 不变 |
| `POST /api/v1/drivers/{id}/start` | 走 rebuild 重绑，响应 `bind` 是新地址，用它 FC4 读回 7；`readyz` 恢复 200 |
| `POST /api/v1/drivers/{id}/reload` | 运行中/已停都可 reload，同样回实际 bind |
| 状态门 | 未声明 id 404；`enabled:false` 409（消息含 disabled）；start Running / stop 非Running 409（消息含当前状态） |
| `GET /api/v1/devices/{id}` | 定义 + 变量（含每变量 `bindings` 键名）；`GET .../values` 与 `/api/v1/values` 同一快照（value=7, quality=good）；未知设备 404 |
| `POST /api/v1/devices/{id}/reload` | `reset_state:false` 保留 `ctx.state`（计数器续走）；`reset_state:true` 重置（计数器回小值）；改脚本文件后 reload 生效（读回 4242）；坏脚本 400 且设备继续服务旧值 |
| degraded → reload | fail_threshold=2 让设备 degraded（quality=bad、值冻结）→ 修好文件再 reload → 响应 `recovered:true`，quality 回 good、值恢复 |
| `GET /metrics` | Prometheus 格式；`simulator_ticks_total` 随时间递增；`simulator_writes_total{result="ok|rejected"}` 精确 1/1；HTTP RED 按路由模板（`/api/v1/values/{device}/{variable}`），未匹配路径合并 `unmatched` 单桶（5 次探测 → 恰好 5） |
| `GET /metrics`（负向） | 首次抓取不统计自身（0→1 滞后被钉住）；探测路径不产生自己的序列 |

夹具要点：`lua.watch: false` + `fail_threshold: 2`。前者保证脚本 reload 测试**只能**
经过新端点通过（否则文件 watcher 会自己热加载、测试空转）；后者让 degraded→救回场景
能在毫秒级完成。

变异验证（5 项，先证明会红再恢复）：

| 变异 | 结果 |
|---|---|
| `stop_driver` 改成停整套 driver（模拟 `apply_driver_cfg` 的 D65 行为） | 邻居存活断言红 |
| reload 请求被 ack 但 engine 不动 | 脚本 reload 3 例红 |
| Lua `reload_device` 忽略 `reset_state` | reset 用例红（计数器没有回小值） |
| `recovered` 恒 false | 救回用例红（`recovered:false` vs 期望 true） |
| HTTP 标签改用请求路径 | cardinality 用例红（`/nope/1` 造出自己的序列） |

文档漂移更正：coverage-matrix §14 三行「v1 有 metrics / 实例管理 / devices 端点」经 v1
源码核对为不实（v1 `src/rest.rs` 8 条路由、零 metrics 命中），已改判 **v2 独有**；
`architecture.md` §7.3 重写为 21 条路由 + 诚实边界（无资源侧指标、无鉴权），
`README.md` 与 `config-reference.md` 的「13 条路由/尚未实现」同步更新。
### T6.9 — M5 协议面完整可跑示例（M6-B，收口）

**已验证**（2026-12-16）：

```
$ cargo test -j 2 -p simulator --features full --test examples_faces
-> 2 passed / 0 failed

$ cargo test -j 2 --workspace
-> 216 passed / 0 failed（默认档，与 T6.14 后一致）

$ python3 tools/check_schema.py
-> schema-check: ok (1 example(s), 8 face example(s), 8 type template(s))
```

启动证据（`--nocapture`，每份示例的驱动都在测试分配的空闲端口上真正监听）：

```
[dlms] TCP wrapper server listening on 127.0.0.1:41523 (4 objects, ...)
[eip] explicit tag server listening on 127.0.0.1:44649 (4 tags)
[eip] Class 1 adapter listening on 127.0.0.1:37007/127.0.0.1:49296 (2 assemblies)
[fins] UDP server listening on 127.0.0.1:45539
[fins] TCP server listening on 127.0.0.1:40853 (node 1)
[melsec] server listening on 127.0.0.1:36155
[pmu] server listening (mgmt 127.0.0.1:38303, data 127.0.0.1:38304, fps 25)
[s7] server listening on 127.0.0.1:36483
```

**顺带修掉的真实缺陷（D84）**：`simulator check` 原先只验证「enabled driver 有 bind + 面已编入」，
从不解析 `options`；S7 缺 `mappings` 的配置因此 `check` 通过、`run` 失败。修复后实测：

```
$ cargo run --features full --bin simulator -- check examples/faces/s7.yaml   # 缺 mappings 的变体
error: /drivers/s7_1/options/mappings is required
EXIT=1
```

同一条命令在良构示例上回 `ok: plant=s7-bench types=1 devices=1 drivers=1 ...`，可见拒绝针对选项表
而非夹具本身。修法复用 `run` 的 `build_driver`（只解析、不开 socket），不是复制校验逻辑。

**变异验证**：去掉 `check` 的 `validate_driver_configs` 调用 → `check_rejects_options_that_only_bind_would_catch`
红（`check` 又接受 run 拒收的配置）；示例丢整张 `mappings` → 修复前 run 红/check 绿、修复后两者都红；
MELSEC 改绑 `127.0.0.1:0`（忽略配置端口）→ `nothing is listening on <allocated>` 红。
**一项存活且应存活**：把 DLMS `status().bind` 改成 `None` 后用例仍绿——`Registry::status` 会回退到
配置地址且监听器确实还在服务，因此该变异不是缺陷；它促使把断言从「bind 字符串非空」升级为
「每个 TCP 地址真的 connect 上」，并记录原因。

**诚实边界**：`socat` pty 不承载校验位（8E1 与 8N1 的差异只在配置与帧层）；FINS 的 UDP 端口无法
用 connect 证明监听者（UDP connect 永远成功），其可达性由 `state=running`（`start` 绑定成功才置位）
与 TCP 侧 connect 共同覆盖；示例的固定端口只用于照文档运行，测试一律改写为空闲端口。

### T6.14 — 帧层/边界补测合集（M6-B）

**已验证**（默认档，2026-12-15）：

```
$ cargo test -j 2 --workspace
-> 216 passed / 0 failed，32 个 `test result: ok` 块
```

T6.14 新增 **24** 条用例（默认档 201 → 216 即 +15：`intervals` 7 + `modbus_e2e` 新增 3 +
`migration` 新增 5；另 9 条在 full / modbus-rtu 档：`dlms_lifecycle` 2、`mapping_guardrails` 4、
`melsec_e2e` 1、`fins_e2e` 1、`modbus_rtu_e2e` 1）。逐档实测：

```
$ cargo test -j 2 -p sim-core --test intervals                       -> 7 passed
$ cargo test -j 2 -p simulator --test modbus_e2e                     -> 8 passed（默认档，原 5）
$ cargo test -j 2 -p simulator --test migration                      -> 9 passed（原 4）
$ cargo test -j 2 -p simulator --features modbus-rtu --test modbus_rtu_e2e   -> 3 passed（原 2）
$ cargo test -j 2 -p simulator --features full --test dlms_lifecycle  -> 2 passed（新文件）
$ cargo test -j 2 -p simulator --features full --test mapping_guardrails -> 4 passed（新文件）
$ cargo test -j 2 -p simulator --features full --test melsec_e2e      -> 3 passed（原 2）
$ cargo test -j 2 -p simulator --features full --test fins_e2e        -> 3 passed（原 2）
```

新测试目标全部登记进 `just m6b-e2e`（`intervals`、`dlms_lifecycle`、`mapping_guardrails`，recipe 由 6 套增至 9 套）；
Modbus / MELSEC / FINS 的用例搭已有的 `m3-e2e` / `m5-e2e`，不重复列。

**AARQ 前的实测字节**（`--nocapture`，非推断）：

```
PROBE read:  reply [00, 01, 00, 01, 00, 10, 00, 03, d8, 01, 01]
PROBE write: reply [00, 01, 00, 01, 00, 10, 00, 03, d8, 01, 01]
```

`d8` = ExceptionResponse，`(01, 01)` = state-error *service-not-allowed* + service-error
*operation-not-possible*——与 v1 断言的 `operation-not-possible` 同义。**判别性**由对照证明：
把探针的 APDU tag 换成未知值后服务器回 `d8 02 02`（service-unknown），断言随即变红，
所以「拿到任何异常」不可能蒙过这条用例。

**migrate 的用户可见破坏与修复**（D82，先复现再修）：

```
# 修复前：migrate 成功，产物却过不了自己的校验
$ simulator migrate /tmp/mig101/v1.yaml /tmp/mig101/points.yaml --out v2.yaml   -> ok
$ simulator check v2.yaml
  error: /devices/word_at_10/variables/word_at_10: duplicate iec101 ioa

# 修复后：生成前失败，且不留半成品
$ cargo run --bin simulator -- migrate /tmp/mig101/v1.yaml /tmp/mig101/points.yaml --out /tmp/mig101/v2b.yaml
error: migrate: v2 maps at most one variable per (iec101 ca=1, ioa): point "bit_at_10" (m_sp_na_1)
and point "word_at_10" (m_me_nc_1) both claim iec101 ioa 10; v1 allows one IOA per ASDU type,
v2 does not. Give the two points different iec101 IOAs before migrating.
$ echo $?   -> 1        # 且 v2b.yaml 不存在（未写半成品）
```

扫描 v1 全部生产点表确认影响面：`configs/{points-100,config-100,iot-demo-config,iot-demo-points}.yaml`
里 101/104 的 IOA **全部唯一**（同 ioa 不同 ti = 0 例），因此该拒绝不会挡住任何真实迁移。

**覆盖表改判的证据来源**——本轮有 5 行的原判定是错的（能力早已断言，只是登记在单测里），
每条都重新读了源码位置而非沿用旧结论：

| 更正 | 实际断言位置 |
|---|---|
| §6 101 未知 FC → FC=15 | `iec101/session.rs:803-806`（M5 起，`376ffad`） |
| §7 PMU STAT=0 | `pmu_e2e.rs:343`，对窗口内**每帧**断言 + `:360-370` 断言触发帧**恰好 1** |
| §7 PMU SOC/FRACSEC 递增 | `pmu_e2e.rs:350-357`（25 fps → 严格 40 000 µs）与 `:427`（100 fps → 严格 10 000 µs） |
| §7 PMU 帧间变化率 / fps 生效 | 同一处：间隔不是墙钟计时，而是从帧内 `SOC/FRACSEC` 算出的**逐帧等值**断言（`:415-420` 另有 600 ms 窗口帧数 ≥ 40） |
| §10 MELSEC 畸形/半帧隔离 | `melsec_e2e.rs:318-334`（T6.14 补 `free_port` 后位移，已核） |

**修掉的文档/注释谎言（不是代码缺陷）**：`dlms/store.rs`、`dlms/config.rs` 的文件头仍写着 v1 的
「曾见过类型则读 typed zero」，而 v2 的 store **没有**那份 `last_types` 缓存；`dlms/mod.rs` 里还残留
v1 的 `SharedPoints` 措辞。三处已按实测行为改写，行为本身不变（裁决 D83）。

**变异验证**：21 项（20 项使红 + 1 项等价变异存活并已证明等价），逐项台账见 `implementation-plan.md` §11.5.4。含 S7/MELSEC/EIP 三处 `bind` 校验被忽略时各自单独变红、extent 不缩时
输出正是静默零值泄漏 `Ok([0])` / `(0,0)`、DLMS 猜类型时回 `DoubleLongUnsigned(0)`），
1 项**等价变异存活并已证明等价**（缺省 `interval_ms` 改成常量 10：`tick_ms` 亦被校验在
`10..=60000`，`ceil(10/tick)*tick == tick` 恒成立），1 项**判别性对照**（AARQ 前探针换未知 tag
→ 断言红）。`guardrails` 另附**正对照** `well_formed_tables_still_bind`，确保三例拒绝不是因为
夹具本身加载失败而蒙对。

**诚实边界**：pty 不承载串口校验位（8E1 只证能开/能宣告/能往返）；RTU 的 3.5 字符间隔维持 D58 的
定长探测；PmuSim 互操作仍 SKIP；`modbus_map.rs:195` 的 binding 级 bool 校验经单射性证明**不可达**，
未为它写永不为真的断言；SSE `?interval_ms=` 周期参数 v2 无（已核对本环境无消费者，记为已声明缺口）。

### 2026-12-16 / rs-iot 协议互通（D85）

**范围**：simulator-v2 当前工作树（HEAD `4e4ac76` + 本轮 D85 修复）；rs-iot 只读，
本轮未改其源码。桥接 `/tmp/sim-v2-bridge.py` 仅用于测试，不入库。

桥接做四件事：把 v1 单文件内嵌 `points:` 拆成 `migrate` 需要的两文件；在原 REST 端口
提供 v1 `/api/points/{name}` 只读兼容视图；把 v1 的 bool `0/1` 源归一化为 `true/false`，
并等 `sim_time_s > 0` 后再宣告就绪；FINS TCP-only 时补 `127.0.0.1:0` 的无害 UDP
占位 `bind`（v2 通用校验仍要求顶层 `bind`，本缺口未在产品内修）。

命令模板（在 `rs-iot/` 下执行）：

    SIMULATOR_BIN=/tmp/sim-v2-bridge.py \
    SIMULATOR_V2_BIN=/home/ncpe/iot-git/simulator-v2/target/debug/simulator \
    RS_IOT_REQUIRE_TEST_FIXTURE=1 \
    cargo test -j 2 --no-default-features --features "lua,proto-extra-all" \
      --test <suite> -- --nocapture --test-threads=1

**rs-iot 真 simulator e2e（实测输出摘要）**

| suite | 结果 |
|---|---|
| `iec104_client_sim_e2e` | `9 passed; 0 failed`（six-type 监视、C_SC/C_DC/C_RC/C_SE_NA/NB/NC/C_BO、SBO、GI、COT=3、负确认、重连） |
| `iec101_client_sim_e2e` | `9 passed; 0 failed`（GI golden、六类读写、SBO、时钟同步、负确认、重连、30s soak） |
| `pmu_client_sim_e2e` | `6 passed; 0 failed`（CFG-1/2、DATA 全通道、25/100 fps、坏帧、重连、30s soak；PMU 只读） |
| `melsec_client_sim_e2e` | `8 passed; 0 failed`（u16/i16/u32/i32/f32/bool 读写、3E/4E、未映射拒绝、重连） |
| `fins_client_sim_e2e` | `10 passed; 0 failed`（UDP/TCP、六类型读写、word_order 两档、未映射 Null、stop） |
| `dlms_client_sim_e2e` | `6 passed; 0 failed`（with-list、writable setpoint、只读拒绝、low auth、GBT、重关联） |

合计 **48/48**，无 SKIP（`RS_IOT_REQUIRE_TEST_FIXTURE=1`）。

**S7 插件级 harness（rs-iot `s7Client`，临时 crate）**

临时 crate：`/tmp/rsiot-s7-v2.oGvhyC`（源码在 `/tmp`，未入库；rs-iot 源码未改）。
测试使用 rs-iot `s7Client`（`tokio-s7`）对 v2 的 S7 面：

- 读：`DB1.DBD0=12.5`、`DB1.DBW4=32000`、`M10.0=true` 全部进入 rtdata。
- 写：`DB1.DBD8=42.5`、`DB1.DBD12=123456`、`DB1.DBX6.3=true`；v2 REST 与 rtdata
  均回读到新值。
- 只读点 `DB1.DBD0` 在写命令后仍为 `12.5`。
- 首次实测暴露真实差异：`tokio-s7` 报
  `Invalid CotpConnection frame length: expected 18, got 7`；把 v2 的 COTP CC 补成
  18 字节后，日志变为 `connected ... 协商 PDU 480B`，用例通过。

命令：

    cd /tmp/rsiot-s7-v2.oGvhyC
    CARGO_TARGET_DIR=/home/ncpe/iot-git/rs-iot/target \
      cargo test -j 2 --test s7_v2 -- --nocapture --test-threads=1

输出：`1 passed; 0 failed`。

**Modbus / OPC UA / EIP 插件级 harness（同一临时 crate）**

临时 crate：`/tmp/rsiot-v2-interop.tPjTPu`（源码在 `/tmp`，未入库；rs-iot 源码未改）。
三个用例分别启动 v2 的真实协议面，再由 rs-iot 对应插件采集/写入：

- `modbus_v2`：`modbusClient` 读 FC1/2/3/4（coil/discrete/input/holding），写 FC5 线圈
  与 FC6 holding setpoint；v2 REST 与 rtdata 均回读新值。`1 passed; 0 failed`。
- `opcua_v2`：`opcuaClient` 轮询读 `Devices/dev1/temp`、`count`，写 `setpoint`、`enabled`；
  写只读 `temp` 后 v2 值仍为 12.5。`1 passed; 0 failed`。
- `eip_v2`：`eipClient` 读显式 tag `Temp`/`Word`/`Pump`，写 `Setpoint`/`Pump`；
  写只读 `Temp` 后 v2 值仍为 40.0。`1 passed; 0 failed`。

命令：

    cd /tmp/rsiot-v2-interop.tPjTPu
    CARGO_TARGET_DIR=/home/ncpe/iot-git/rs-iot/target \
      cargo test -j 2 --test modbus_v2 -- --nocapture --test-threads=1
    CARGO_TARGET_DIR=/home/ncpe/iot-git/rs-iot/target \
      cargo test -j 2 --test opcua_v2 -- --nocapture --test-threads=1
    CARGO_TARGET_DIR=/home/ncpe/iot-git/rs-iot/target \
      cargo test -j 2 --test eip_v2 -- --nocapture --test-threads=1

harness 备注（不是 v2 缺陷）：Modbus 的 coil/discrete 地址必须写成 `coil:0:bool` /
`discrete:0:bool`，缺 `:bool` 时插件启动期丢点；EIP 用例前必须用
`cargo build -p simulator --features full` 重建 v2 二进制，因为 `just gate` 会把它
重建成默认特性（不含 eip）。

**v2 第三方客户端 e2e（rs-iot 这四个协议的现有测试是进程内 mock，不在真 simulator 上）**

| 协议 | 测试 | 结果 |
|---|---|---|
| Modbus TCP/RTU | `modbus_e2e` 8 + `modbus_rtu_e2e` 3 | `11 passed; 0 failed` |
| OPC UA | `opcua_e2e` 3 + `opcua_security_e2e` 8 | `11 passed; 0 failed` |
| S7 | `s7_e2e` 1 + `s7_lifecycle` 7 + `s7_types` 6 | `14 passed; 0 failed` |
| EIP | `eip_e2e` 1 + `eip_io` 2 + `eip_rebuild` 1 + `eip_types` 1 | `5 passed; 0 failed` |

命令（在 `simulator-v2/` 下）：

    cargo test -j 2 -p simulator --features full \
      --test modbus_e2e --test modbus_rtu_e2e \
      --test opcua_e2e --test opcua_security_e2e \
      --test s7_e2e --test s7_lifecycle --test s7_types \
      --test eip_e2e --test eip_io --test eip_rebuild --test eip_types

合计 **41/41**。Modbus/OPC UA/EIP 使用与 rs-iot 相同的客户端库
（`tokio-modbus` / `async-opcua` / `rust-ethernet-ip`）；rs-iot 插件级证据见上两节
（S7、Modbus、OPC UA、EIP 各 1 条）。

**门禁与 vendor 单测**

    just gate                         # EXIT=0；fmt/clippy/test/schema-check
    cargo test -j 2 --manifest-path <vendor-copy>/Cargo.toml
                                      # 17 passed; 0 failed

vendor 副本仅用于执行 `vendor/snap7-server` 自己的 17 条单测（该 crate 不在
workspace 内，`just gate` 不会跑它的测试）。18 字节 CC 的断言在
`handshake_completes_with_valid_client` 中。

**已验证 / 未覆盖**

- 已验证：上述 48 个 rs-iot 真 simulator e2e、4 个插件级 harness（S7 + Modbus +
  OPC UA + EIP）、41 个 v2 第三方客户端 e2e 均来自本轮真实执行；`just gate` 与
  vendor 单测均真实通过。
- 未覆盖/不可达：FINS TCP-only 顶层 `bind` 缺口仍由桥接绕过；v1 内嵌 `points:`、
  v1 `/api/points`、bool `0/1`、首 tick 由桥接兼容；S7 字符串/WSTRING/raw 不在 v2
  映射面；IEC104/101 时标 TI 30–40、101 SQ、bool DPI 0/1 语义未覆盖；EIP
  string/struct tag、OPC UA companion/History/Events/Methods/PubSub、DLMS
  HDLC/P1/ACTION 不在 v2 范围；Modbus RTU 的 t3.5 与真实线路校验位受 pty 限制；
  PMU 为只读协议，PmuSim 第三方主站本机不可达。

### 2026-12-16 / M6-B 收口复验（D85 之后，HEAD `d577da4`）

**为什么有这一节**：M6-B 六项（T6.4/T6.12/T6.13/T6.2/T6.14/T6.9）收口于 `0c54436` + `b7d49a4`，
但**收口之后**的 rs-iot 协议互通实测又落地了三处修复（`4e4ac76`）。账本里的门禁数值因此是
修复前测的，M6-B 的「done」需要按当前工作树重跑才能对上事实。本轮**未改代码**（纯复验 + 账本对齐）。

**真实命令与输出**

```
$ cargo test -j 2 --workspace
-> 218 passed / 0 failed，32 个 `test result: ok` 块（默认档）

$ cargo test -j 2 -p simulator --features full --lib
-> 164 passed

$ just gate-full > /tmp/m6b-gate-full.log 2>&1
-> EXIT=0；79 个 `test result: ok` 块 / 540 条通过 / 0 FAILED
   （口径核对：79 个 ok 块 = 75 个 `Running` 测试二进制块 + 4 个 doc-test 块；75 个二进制块
     只对应 **43 个不同测试目标**（`unittests src/lib.rs` 跑 5 次、`run_smoke` 4 次，
     `rest_e2e`/`opcua_e2e`/`iec104_e2e`/`iec104_third_party`/`migration`/`feature_gates` 各 3 次）——
     同一目标在不同 feature 档重跑。故 540 是**跨 recipe 累计**，不是唯一测试数；
     唯一口径见上面的默认档 218 与 full 档 `--lib` 164）
   （日志里的 `error: package ID specification 'serialport' did not match any packages`
     是 feature-matrix 的**预期负断言** `! cargo tree -p simulator -i serialport`，不是失败）

$ cp -r vendor/snap7-server /tmp/snap7-vendor-<ts> && printf '\n[workspace]\n' >> Cargo.toml && cargo test -j 2
-> 17 passed / 0 failed
```

**数值对齐（216 → 218 的来源）**

D85 在 104/101 两个映射里各加一条单测 `double_point_accepts_bool_and_raw_u16_dpi`
（`crates/sim-core/src/iec104_map.rs`、`iec101_map.rs`），故默认档 216 → **218**；
full 档 `--lib` 164 不变（该两条不在 simulator 的 lib 目标）；gate-full 的 ok 块数不变
（79，两条新测试落在已有块内，未新增测试目标）。逐条核对：`git diff 4e4ac76^ HEAD --stat -- crates/`
= 3 文件 / +37 / −28，其中新增函数只有这两条测试。

**改掉的账本谎言（`vendor/` 未变动）**

§1「门禁」行、§2「M6-B 收口」行与 `implementation-plan.md` §11 收口段原写
「`Cargo.lock` 与 `vendor/` 全程未变动」。实测：

```
$ git show --stat 4e4ac76 -- vendor/
 vendor/snap7-server/src/handshake.rs | 62 ++++++++++++++++++++++++++++++++++-----
$ git show --stat 4e4ac76 -- Cargo.lock
（空 → Cargo.lock 确实全程未变）
```

即 **`vendor/` 已被 D85 改动**（7 字节 COTP CC → 标准 18 字节参数化 CC，让 rs-iot 的
`tokio-s7` 能解析），`Cargo.lock` 未变动仍成立。处置：§1/§2/§11 的当前状态行按事实改写并标出
失效边界；§11.1–§11.6 与 M6-B 各历史条目里的「vendor 未动」经核对**对当时为止的工作成立**
（M6-B 六项本身确实没碰 vendor），故保留原文不追改，只在 §11 收口段与本节登记例外。

**跑法约束（既有，非本轮引入）**

`vendor/snap7-server` 既不在 workspace `members` 也不在 `exclude` 中，因此
`cargo test --manifest-path vendor/snap7-server/Cargo.toml` 会被 cargo 直接拒绝
（`current package believes it's in a workspace when it's not`）。跑它的 17 条单测必须用
workspace 外的副本并补空 `[workspace]` 表——`docs/verification.md` 前文「vendor 副本」即此意，
本节把命令写全以免下次再踩。

**已验证 / 未覆盖**

- 已验证：上述 218 / 164 / 540 / 17 四个数均来自本轮真实执行（命令与输出如上）；
  gate-full 覆盖 `gate` + m3/m4/m5/m6a/m6b/examples-e2e + feature-matrix，minimal 档与
  serialport 归属断言在其中。
- 未覆盖：本轮不改代码，故未新增断言；D85 互通本身的证据见上一节（48/48、插件级 4/4、41/41）。
### T3.1c — S7-200 PPI 从站（rs-iot AI/AQ 验证的 simulator 侧前置）

rs-iot 的 S7 模拟量调研需要一个 PPI 对端才能验证：本机两个仿真器的 S7 都只实现
`Db/Mk/Pe/Pa` 四区（S7comm/TCP），而 `AI`/`AQ`/`SM`/`V` 只存在于 PPI（RS-485）。
本轮新增 `s7-ppi` feature 与 `protocol: s7ppi` 面（D86）：SD1/SD2/SC 成帧 +
PPI 承载的 S7 PDU 子集（Setup/Read/Write）+ 从站会话 + 模型投影影像。

**测试分三层，各证一件事**

| 层 | 命令 | 结果 |
|---|---|---|
| 单元：帧/PDU/影像/会话（含 E5→轮询时序，无需串口） | `cargo test -j 2 -p simulator --features s7-ppi --lib s7ppi` | **38 passed / 0 failed** |
| 自建 master 打真线（`socat` pty 对；帧逐字节手算，**不走本仓库编码器**） | `cargo test -j 2 -p simulator --features s7-ppi --test s7ppi_e2e` | **2 passed / 0 failed** |
| **第三方客户端互通**（python-snap7 自己的 `PPIClient`） | `SIM_PYTHON_SNAP7_DIR=… cargo test -j 2 -p simulator --features s7-ppi --test s7ppi_interop` | **3 passed / 0 failed** |
| 8E1 缺省（配置解析事实，pty 测不出来） | `cargo test -j 2 -p sim-core --lib ppi_defaults_to_the_line_at_8e1` | **1 passed** |

第三方那层不只看退出码，`-- --nocapture` 的两条路径都实测过：

```text
### env UNSET ###  SKIP: SIM_PYTHON_SNAP7_DIR is unset or not a python-snap7 checkout …
### env SET ###    PASS pdu_length: 240
                   RESULT: ALL PASS
```

互通矩阵（python-snap7 3.8.0，station=2 / 19200 8E1，逐项断言）：`pdu_length=240`、
`AI hex=03e8f830`、`AIW0=1000`、`AIW2=-2000`（负值走符号路径）、`V0=7`、`SM0=0`、
`V0 after write=4660`、`AQ`（未映射）回 **S7 条目错误 0x0A** 而不是挂死或回零。

第二个第三方实现 **rs-snap7（Rust）** 的 `PpiClient` 手工跑同一套矩阵：**7/7 PASS**，
两个客户端读到的字节完全一致。这是无真机条件下能拿到的最强证据——两份互不相干的
实现 + 本仓库自研从站三方咬合（复现见下）。

**复现（手工，两台第三方客户端）**

```bash
socat -d -d pty,raw,echo=0,link=/tmp/ttyP0 pty,raw,echo=0,link=/tmp/ttyP1 &
# 把 examples/faces/s7ppi.yaml 的 bind 改成 /tmp/ttyP0
cargo run -j 2 -p simulator --features s7-ppi -- run examples/faces/s7ppi.yaml
# 客户端一：python-snap7（>= 3.2）
python3 -c 'import sys; sys.path.insert(0,"/path/python-snap7")
from s7 import PPIClient, PPIArea
with PPIClient("/tmp/ttyP1", station=2, baudrate=19200) as c:
    print(c.pdu_length, bytes(c.read_area(PPIArea.AI,0,2)).hex())'
# 客户端二：rs-snap7（Rust）。它需要 rustc >= 1.95 且 edition 2024，不能作为本工作区的
# dev-dependency（rust-version = 1.85 会被整体抬高），因此在工作区**外**建一个临时 crate：
#   rs-snap7 = { path = "../Protocol-Research/rs-snap7", features = ["ppi"] }
# 然后用 rs_snap7::ppi::{PpiClient, PpiTransport, Serial} 跑与上面相同的矩阵。
cargo run -q   # 在该临时 crate 目录内
```

⚠ `socat` 在任一端关闭后**整条通道即失效**（pty 语义，非驱动缺陷），因此每个场景都要
新建一对——`a_stopped_slave_releases_the_line_for_the_next_start` 正是按这个事实写成
「每轮一对」的，它测的是**驱动有没有释放设备句柄**，不是 socat 能不能重连。

### 修掉的真实缺陷（不是测试债）

**应答的 transport size 回显了请求。** `session::item_width` 原先对非索引区直接回
`spec.transport`。S7 的规则是**应答描述从站发什么**：字节读与字读统一回 `0x04`(WORD)、
按位计数，位读回 `0x03`。后果不是不优雅，而是第三方客户端直接判协议错误——首轮手工
互通就撞在 `V` 区上：

```text
snap7.error.S7ProtocolError: Invalid read response transport size
```

`rs-snap7` 与 `python-snap7` 的解析器对同一形态都给同样的拒绝（前者
`parse_read` 的 transport 臂只收 3/4/5/6/7/9，`0x02` 落到通配臂直接报同一句协议错误）。修法：按响应侧规则
映射 transport，并按 `WORD/INT/BYTE → 位数`、`位值 → 1`、`octet/BCD → 字节数` 写 length。

### 变异验证（每条新断言都先证明会红）

| # | 变异 | 变红的用例 | 实测输出 |
|---|---|---|---|
| 1 | `item_width` 非索引区改回 `spec.transport`（**复现上面已修的缺陷**） | `s7ppi_interop` 2 条 + `s7ppi_e2e` 位读断言 | python 端 `Invalid read response transport size`；Rust 端 `bit value transport size: left: 1 right: 3` |
| 2 | 只变异**字节**路径（位路径保持正确） | `s7ppi_e2e::ppi_slave_serves_the_model_over_pty` | `byte read is answered as WORD, not echoed 0x02: left: 2 right: 4`——证明新加的这条不是第 1 条的重复 |
| 3 | `poll()` 用 `pending.take()`（首次轮询消费掉答案） | 单元 `a_repeat_poll_gets_the_same_reply_again` + e2e | 单元 FAILED；e2e `timed out waiting for a complete PPI frame, have []` |
| 4 | `wire_span` 对 C/T 不再 ×2 | 单元 3 条（`wire_span_scales_item_indexed_areas`、`overlapping_and_malformed_claims_are_rejected`、`item_indexed_areas_address_two_bytes_per_item`） | `left: (3,2) right: (6,2)`，且影像读出 `[0,0]` |
| 5 | 去掉 `ai` 窗口上界（`max_byte → u32::MAX`） | **只有** `analog_windows_are_enforced` | `AIW64` 被接受，不再报 `max byte 63` |
| 6 | 区内越界改为零填充 | 单元 2 条 + （补测后）e2e W8a | e2e `address invalid, not a zeroed item: left: 255 right: 10` |
| 7 | `S7Ppi` 缺省校验位 `Even → None` | `sim-core` 的 `ppi_defaults_to_the_line_at_8e1` | `left: "9600 8N1" right: "9600 8E1"` |

**两条变异暴露的覆盖缺口（已补）**：
- 变异 6 第一次跑时 **互通层全绿**——原来只有单测覆盖区内越界，e2e 的 W9 只测「整区未映射」。
  补 W8a（AI 映 2 字、请求 3 字）后重跑变异 6，e2e 才变红。
- 变异 7 第一次跑时 **所有 pty 套件全绿**（pty 不承载校验位，8E1/8N1 在虚拟线上等价）。
  这条不该由串口测试负责，改为在 `sim-core` 断言配置解析结果（第 4 层那 1 条）。

变异 1–7 全部逐字节还原；还原后 `session.rs`/`config.rs`/`store.rs`/`transport.rs`
与变异前 `diff` 为空，38 / 2 / 3 / 1 四条命令复跑全绿。

### 已知边界（诚实记录）

- **pty 不承载校验位**：8E1 在虚拟线上只到配置/成帧层面；真实 RS-485 的位时序、碰撞、
  方向切换与电气兼容**仍未验证**（rs-iot 侧 T3.1c 的剩余部分，需要 USB-PPI 适配器 + 真机）。
  与 101 面同一限制、同一理由（AGENTS.md §6）。
- **不做多主令牌环、不做 PPI over TCP、不实现 SD3 服务**（只解码不应答）：见 D86。
- **单 item/PDU**：多 item 读被拒而非半答。真实 PPI master 与两个参考客户端都只发单 item，
  但这是**已知收窄**，不是完整 PPI 读面。
- **单协议 feature 档编不过**（**既有形状，非本轮引入**）：
  `--no-default-features --features s7-ppi` 报 `manager.rs:6` 的
  `use sim_core::config::Protocol` 未引入——该 import 只在 modbus/opcua/iec104 下启用。
  实测 `--features s7`、`iec101`、`pmu` 单独开**同样红**（s7 是同一个 `Protocol` 错误，
  iec101/pmu 是另外的）。仓库门禁只跑 minimal / default / full / modbus-rtu 四档，
  **不含**任何单协议档，因此不影响 `just gate-full`；要支持单协议档需先修那条 import 门，
  属独立清理项，不在本任务顺手做（AGENTS.md §2 最小 diff）。

#### 深度审查（2026-12-16 第三轮，rs-iot master 开工前）：三处协议缺陷

在给 rs-iot 写 PPI master 之前，先对从站做一轮源码级审查。**查出三处真缺陷**，共同点是
「两个参考客户端恰好都不发这种帧」，所以此前的三方互认没有暴露它们——这也说明互认通过
不等于协议面完整。

| # | 缺陷 | 根因 | 后果 | 修法 |
|---|---|---|---|---|
| A | **写载荷被截断成 1 字节** | `Job::request` 用 `(declared / 8).max(1)` 一刀切。但数据段的 length 只在 `0x04/0x05` 时按**位**计数，`0x07`(REAL)/`0x09`(OCTET) 按**字节** | f32 写只落 1 字节、计数器写只落 1 字节，且**返回成功** | 按 `data[1]` 分派：`0x04/0x05 → /8`，其余按字节，未知码 `Malformed` |
| B | **C/T 区读写打偏** | `Spec::byte_start()` 对元素索引区直接返回索引，而 `config::wire_span` 建影像时按 `索引×2` 摆放 | 读元素 3 拿到的是 wire byte 3..5 的零，写元素 4 写到 4..6；模型侧看似成功 | `byte_start()` 对索引区 `×2`，与 `wire_span` 对齐 |
| C | **REAL 读被当成 2 字节** | 请求侧 S7-ANY 里 `REAL=0x08`、`DINT=0x07`；常量却把 `T_REAL=0x07` 当请求码用，`0x08` 落进 `_ => Some(2)` 兜底 | 客户端要 4 字节只拿到 2 字节，报 size mismatch | 拆成 `W_*`（请求侧）与 `T_*`（数据/响应侧）两套常量；`transport_width` 改为穷举，未知码返回 `None` 而不是猜 2 |

顺带修掉两处同源小问题：多位读只回 1 位（现按 `count` 逐位回）、未知 transport 宽度被猜成 2
（现拒绝）。

**为什么三方互认没抓到**（这是本次审查最有价值的部分）
- 两个客户端读 V/SM 都用 BYTE(`0x02`)、读 AI/AQ 用 WORD(`0x04`)，**从不发 `0x08`** ⇒ 缺陷 C 不可达。
- python-snap7 的写 transport 映射表**没有 `COUNTER_200`**，落到默认 `0x04`（按位计数）⇒ 它的计数器写
  走不到 `0x09`，缺陷 A 的 OCTET 分支不可达；只有 rs-snap7 与手算 master 会发 `0x09`。
- 此前根本没有 C/T 的线上用例（只有单测直接读 `store`）⇒ 缺陷 B 不可达。

**补的覆盖**
- 互通（真实 python-snap7）：计数器读 `C3=77` + 写 `C5` 后回读 `1234` + 模型侧断言。
- e2e（手算 master）：`W3b` REAL 读 `0x08` → 4 字节 `f32 2.5`；`W3c` 计数器 `0x09` 写 → 回读整 2 字节。
- 单测：`write_payload_length_follows_the_data_transport`（REAL/OCTET/WORD 三形态）、
  `request_widths_follow_the_s7_any_word_lengths`、`reads_and_writes_counters_at_their_wire_offset`、
  `reads_a_real_as_four_bytes`、`reads_several_bits_in_one_item`。

**变异验证（每条新覆盖都先证明会红）**

| 变异 | 变红处 | 实测输出 |
|---|---|---|
| `byte_start()` 去掉 `×2`（复现 B） | 单测 2 条 + 互通 2 条 | 互通 `a_python_snap7_write_reaches_the_model` 与主用例同时 FAILED |
| 写长度改回 `declared/8`（复现 A） | 单测 2 条 + **e2e W3c** | e2e `the whole 2-byte value landed… left: [18, 77] right: [18, 52]`——第一字节落了、第二字节还是旧值 |
| `transport_width` 去掉 `W_REAL`（复现 C） | **e2e W3b** | `left: 16 right: 32`——REAL 被当成 2 字节 |

三处变异全部逐字节还原（`diff /tmp/pdu.good` 为空）。还原后：单元 **43 passed**、
e2e **2 passed**、互通 **3 passed**、`cargo clippy --features full --all-targets -- -D warnings` 干净。

**审查发现但未改（设计层，记录待裁决）**
- **E5 被模型写阻塞**：`serve()` 里的 `store.writeback()` 同步调 `SimulationState::write`（ack 超时 2s），
  而 `E5` 要等它返回才发出。模拟线程卡住时 master 会先超时，而 python-snap7 的写**会重试**
  （rs-snap7 已修掉这点）⇒ 存在重复写的窗口。建议：先回 `E5` 再做写回，或把写回交给独立线程。
- **串口出错后状态仍报 running**：`run()` 的 `Err(_) => break` 只退出 worker，`driver_state` 不变。
  与 `iec101` 面同形状（既有模式），非本轮引入。

#### 插件级互通（2026-12-16，rs-iot `s7ppiClient` 落地时）：位写写回缺陷

rs-iot 的 `tests/s7ppi_sim_e2e.rs` 让 `s7ppiClient` 经 socat PTY 对接本仓库 `s7ppi` 从站，
读 `AI/AQ/V/SM/M/C/T/I` 全区并写回 RW 点位。第一次真跑时读到/写到 `SM0.0` 的写后回读失败：
写 `false` 后立刻读回仍是 `true`。

- **根因**：`session.rs` 的写分支只在**字节写**路径调 `store.writeback(...)`；位写只改影像
  （`store.write_bit`），模型仍保留旧值，下一拍 `sync_once()` 又把模型旧值刷回影像。
- **修复**：位写成功后按覆盖字节范围（`(address % 8 + count).div_ceil(8)`）调
  `store.writeback(area, address / 8, span)`。
- **回归**：单元 `bit_write_pushes_back_to_the_model`（写 `SM0.0=false` 后 `sync_once()==0`
  且读回仍 `false`）；`s7ppi_sim_e2e` 写 `SM0.0=false` 后 rtdata 读回 `false`。
- **复验**：`s7ppi` 单元 **44 passed**、`s7ppi_e2e` **2 passed**、`s7ppi_interop` **3 passed**；
  `s7ppi_sim_e2e`（跨仓插件级）**1 passed**；`cargo clippy -p simulator --features s7-ppi --all-targets -- -D warnings` 干净。

#### 跨仓 e2e 矩阵扩展（2026-12-16）：越界写返回读形态条目错误

rs-iot 的 `tests/s7ppi_sim_e2e.rs` 扩成 **10 区 × 合法类型 × 读写完整矩阵**（56 组区域×类型组合），
并补未映射读、越界写、从站重启、从站暂停等异常路径。越界写用例首次真跑时发现从站响应形状错误：

- **现象**：rs-iot 向未映射地址写 `VW200`，期待写回执为条目码 `0x0A`，实际被客户端判为协议错误并丢弃会话。
- **根因**：`crates/simulator/src/s7ppi/session.rs` 的 `Request::Write` 失败分支误调
  `item_error(...)`——该函数生成 Read 响应参数 `[0x04, 0x01]` + 4 字节读条目头；
  Write 响应的参数段应为 `[0x05, 0x01]`，data 段只有单字节返回码。
- **修复**：新增 `write_item_error(reference, code)` 生成写响应形状，`Request::Write` 失败分支改用它。
- **回归**：单元 `write_out_of_range_answers_a_write_shaped_item_error`；跨仓
  `s7ppi_sim_item_error_and_write_reject_keep_session`（越界写被拒后同会话正常写 `VW0` 成功）。
- **复验**：`s7ppi` 单元 **45 passed**、`s7ppi_e2e` **2 passed**、`s7ppi_interop` **3 passed**；
  rs-iot `s7ppi_client` 单元 **22 passed**、进程内 `s7ppi_e2e` **8 passed**、跨仓 `s7ppi_sim_e2e` **5 passed**；
  两侧 `cargo clippy ... --all-targets -- -D warnings` 干净；`tools/check_schema.py` 通过。


### T3.2f — DL/T 645-2007 从站（rs-iot `dlt645Client` 真对端，2026-12-16）

**交付**：`protocol: dlt645`（feature `dlt645`，D88）。`crates/simulator/src/dlt645/`：
`frame.rs`（`68 A0..A5 68 C L DATA CS 16`、地址低字节在前 BCD、数据域 `+0x33`、模 256
和校验、FE 前导跳过/坏帧重同步）、`di.rs`（附录 A 单 DI 表 + 压缩 BCD 双向编解码，
镜像 rs-iot `dlt645Client`）、`config.rs`（station/password/映射表校验）、`server.rs`
（TCP 包装 + `transport: rtu` 串口 2400 8E1；模型投影读、`WriteSource::Protocol` 写）。
`examples/faces/dlt645.yaml` 为第 10 份协议面示例。

**测试三层**

| 层 | 命令 | 结果 |
|---|---|---|
| 单元：帧 golden / 重同步 / DI 表 / BCD 边界 | `cargo test -j 2 -p simulator --features full --lib dlt645` | **14 passed / 0 failed** |
| 配置缺省：645 的 TCP 缺省与 2400 8E1 串口缺省 | `cargo test -j 2 -p sim-core transport` | **7 passed / 0 failed**（含 `dlt645_has_tcp_default_and_2400_8e1_serial_face`） |
| e2e：独立手写 master 打 TCP 从站 + socat pty 串口 + `check` 期配置错误 | `cargo test -j 2 -p simulator --features dlt645 --test dlt645_e2e` | **4 passed / 0 failed**（TCP 11 DI 读 + 参数写回读 + 错误密码/只读/未映射/长度/坏校验码/错误 station 与未知控制码静默 + stop 释放监听 + rebuild 重开 + PTY 读写） |
| 示例面：`simulator check` + 真启动 | `cargo test -j 2 -p simulator --features full --test examples_faces` | **2 passed / 0 failed**（10 份示例，含 `dlt645.yaml` 的端口改写与 TCP 可达探测） |
| 全家桶 smoke | `cargo test -j 2 -p simulator --features full --test run_smoke` | **1 passed / 0 failed**（`dlt645_main` 与其它面同时启动、`/api/v1/features` 报告 `dlt645`） |
| feature 裁剪 | `cargo test -j 2 -p simulator --features dlt645 --test feature_gates` | **8 passed / 0 failed**（`dlt645_face_follows_the_feature`：TCP/串口两形态 check 通过、缺 mappings 与 TCP 面误写 baud 被拒） |
| **rs-iot 跨仓插件级**（对真从站，`RS_IOT_REQUIRE_TEST_FIXTURE=1`） | `cd ../rs-iot && RS_IOT_REQUIRE_TEST_FIXTURE=1 cargo test -j 2 --no-default-features --features "lua,dlt645" --test dlt645_sim_e2e -- --test-threads=1` | **5 passed / 0 failed** |

**rs-iot 跨仓 5 例逐条**

- `dlt645_sim_full_di_matrix_read_write`：**33 个点位**（`matrix_points()`）先全量读入
  rtdata，再对 3 个可写参数写后回读。格式覆盖：Bcd 1/2/3/4/5 字节 × 有/无符号 ×
  0..4 位小数（含 `00600000` 5 字节 4 位小数、`0280000A/0B/03/0C/07/20/22/23/24` 扩展族）、
  BCD 数字串 3/4/5/6/7 字节（`04000102/0101/0106/0402/010C`）、ASCII 4/6/10/16/32 字节
  （`04000407/0404/040B/040D/0403`）、最大需量 `01010000` 的 str 与 f32 双解码、
  可写参数 `04000103`（1B）/`04000205`（2B）/`04000306`（3B）。
- `dlt645_sim_wrong_password_and_unmapped_di_keep_session`：客户端密码 `00000000`
  对从站 `04000000` → 写回执 `ERR=0x04 密码错/未授权`；未映射 DI `02010200` 投 Null
  且会话保留，后续采集仍读到 220.5。
- `dlt645_sim_rejected_write_keeps_session_and_next_write_works`：DI `04000103` 映射到
  `owner: source` 的只读模型点 → 从站回 `ERR=0x04`；同会话下一笔写 `04000205`
  （`owner: client`）成功并读回 1234。
- `dlt645_sim_reconnects_after_slave_restart`：杀从站进程 → 用同一 endpoint 重起 →
  插件自动重连，写 `04000103` 成功并读回 15。
- `dlt645_sim_serial_pty_end_to_end`（unix）：simulator-v2 `transport: rtu` 从站绑
  socat pty slave 端，rs-iot 插件以串口模式（2400 8E1）连 master 端，读写全通。

**证据三态**

- **已验证**：上表 14 + 7 + 4 + 2 + 1 + 8 + 5 条全部在本机真跑，输出见各命令；
  `tools/check_schema.py` → `schema-check: ok (1 example(s), 10 face example(s), 8 type template(s))`；
  `cargo clippy -j 2 -p simulator --features full --all-targets -- -D warnings` 干净；
  `--no-default-features --features dlt645` 单档 `cargo check` 通过。整仓门禁：
  `just gate-full` **EXIT=0**（**84** 个 ok 块 / **675** 条通过跨 recipe 累计 / 0 FAILED），
  `cargo test -j 2 --workspace` 默认档 **222 passed / 0 failed**。
- **未验证（推断）**：无。
- **不可达**：真机 DL/T 645 表计（密码/权限层级、表厂 DI 差异）与真实 RS-485 位时序
  ——pty 不承载校验位，8E1 只到配置/成帧层；与 S7-200 PPI（D86）同一限制。

**修掉的真实缺陷**：无（新面首次实现即按 D88 的 ERR 映射与静默规则落地，
未出现 T3.1c 那种「三方互认后才暴露」的返工）。


### T7.1 — C1 设备 `enabled` 运行期语义 + C5 统一选择范围（M7，2026-12-17）

**交付**

- C1：`Runtime::new` 跳过 `!device.enabled`（无 values/sources/snapshot 条目）；
  `apply_external_write` 对 disabled 设备返回 `DeviceDisabled`；`LuaRuntime::new`
  不为 disabled 设备建 VM、不执行 `on_init`；scheduler 因而不推进 disabled 设备。
- C5：`select_devices` 区分运行期范围（enabled）与声明范围（含 disabled）；
  `driver_point_scope` 校验每条 mapping 的 `device.variable` 形状、声明范围与变量存在性，
  返回运行时活点集合。S7/S7PPI/MELSEC/FINS/EIP/DLMS/DLT645/PMU 八面接入，
  disabled 设备映射保留但惰性、不进入 `projected`；各面 `status()` 报活投影数。
  `SimulationState::absence_reason` 区分 device 不存在 / disabled / variable 不存在，
  八面缺失告警统一为 “is not projected (reason); reads 0 until it is”。

**命令与真实输出**

| 命令 | 结果 |
|---|---|
| `cargo fmt --all` | 无输出（格式化完成） |
| `just gate` | **EXIT=0**：`cargo fmt --all -- --check` 通过；`cargo clippy -j 2 --workspace --all-targets -- -D warnings` 通过（仅外部 `iec104sim-core` 2 条 deprecated 警告）；`cargo test -j 2 --workspace` 全部 ok；`schema-check: ok (1 example(s), 10 face example(s), 8 type template(s))` |

新测试：`sim-core/tests/device_enabled.rs`（4）、`sim-core/tests/driver_point_scope.rs`（6）、
`sim-lua/tests/disabled_device.rs`（2）、`simulator/tests/disabled_projection.rs`（3）。
既有测试按 D93 诚实改写：`dlms_lifecycle.rs` 把「悬空点读 Null」拆为 absent/unmappable/mapped
三态并新增 bind 期拒绝悬空点的用例；`feature_gates.rs` 修正 fixture 的悬空映射。

**变异验证（均已还原）**：删除 runtime 的 enabled 跳过 → 2 红；删除 sim-lua 跳过 → 1 红；
把声明范围判断改回运行期范围 → `driver_point_scope` + DLMS 红；DLT645 跳过 scope → e2e 红。

**证据三态**：已验证（上述命令与新测试）；未验证（推断）：无；不可达：无。


### T7.2 — C2 纯校验流水线 + C3 驱动纯校验/能力表 + C6 路径与脚本事务（M7，2026-12-17）

**交付**

- C2：`validate_plant_file` 补齐 schema 等价约束（device_types/devices 非空、类型变量非空、
  precision 0..=18、lua 上下限、log 枚举、rest `host:port`、epoch/interval 范围）；
  `validate_model` 对所有 `device_types`（含未被实例化）执行 owner/access/source、range、
  interval、depends_on、默认脚本存在性检查，并对全部 source（含 disabled 设备）调用
  `CompiledSource::compile`；`sim_lua::validate_model` 追加未使用类型默认脚本的 dry-run。
- C3：新增 `simulator/capability.rs` 能力表（12 协议 × transport × options 类型/范围/枚举/
  secret/mapping point paths）；`validate_driver_configs_report` 校验 enabled+disabled 驱动，
  disabled 未编入协议返回 `protocol_not_compiled` warning；Modbus/OPC UA/IEC104 新增纯
  `validate_config`，校验期不创建 listener；非法枚举在解析器内也直接拒绝。
- C6：`validate::resolve_root` 拒绝绝对路径、`..`、symlink 越界；`ScriptTxn` 对
  `copy_script` 的创建/覆盖做内存备份与自动回滚。

**命令与真实输出**

| 命令 | 结果 |
|---|---|
| `just gate` | **EXIT=0**：fmt/clippy/test/schema-check 全绿；默认档 workspace 全 ok |
| `cargo test -j 2 -p sim-core --test config_validation` | **4 passed**（schema 约束、未使用类型、disabled source、路径/symlink） |
| `cargo test -j 2 -p simulator --test driver_validation` | **3 passed**（占用端口下纯校验仍通过、disabled 驱动校验/可省略 bind、未编入协议 warning） |
| `cargo test -j 2 -p simulator --lib capability` | **4 passed**（未知键、严格枚举、serial 键面、类型/范围） |
| `cargo test -j 2 -p simulator --lib script_txn` | **4 passed**（新建/覆盖回滚、commit、路径穿越拒绝） |
| `cargo test -j 2 -p simulator --all-features --test examples --test run_smoke --test feature_gates` | 全 ok（12 协议示例/冒烟、feature 门禁） |

**兼容性说明**：`scripts_root`/`types_root` 的绝对路径此前可加载，现按 D94 拒绝；
`examples/plant.example.yaml` 中 OPC UA 的未实现 `options.url` 已删除（此前被静默忽略，
现按能力表拒绝）。`simulator check` 对未编入协议的 disabled 驱动输出 warning，不影响退出码。

**证据三态**：已验证（上述命令与输出）；未验证（推断）：无；不可达：无。


### T7.3 — C4 持久化基线/ETag + C7 回滚可观测性（M7，2026-12-17）

**交付**

- `DriverManager` 新增 `persisted_plant`、启动时读取的精确磁盘字节指纹、per-process `boot_id`；
  `current_etag()` 为 `<boot_id>:<model_version>`。`GET /api/v1/config/status` 返回 `etag`、
  `boot_id`、`runtime_overlays`，并设置带引号的 `ETag` 响应头。
- `PUT /api/v1/drivers/{id}` 成功后只把 driver 记入运行期 overlay，不更新持久化基线；
  响应保留旧字段 `driver`（字符串），新增 `etag` 与 `status`（实际 bind/state/points）。
- `POST /api/v1/config/reload` 读取并解析磁盘字节，成功后更新 `persisted_plant` 与指纹、
  清空 overlay，返回 `{model_version, etag, warnings}`；overlay 丢弃时为
  `runtime_overlay_discarded`。
- `apply_model` 失败返回 `ApplyFailure`（`rollback: restored|failed`）；REST 映射为
  HTTP 500 `{code:"apply_failed", rollback, error}`。回滚失败时沿用既有 `mark_failed` 路径。
  `disk_changed()` 暴露外部编辑，供 T7.4 写前返回 409。

**命令与真实输出**

| 命令 | 结果 |
|---|---|
| `cargo test -j 2 -p simulator --test config_api` | **4 passed**：ETag 头/版本递增；占用端口导致 apply 失败返回 `apply_failed`+`restored` 且版本不变；reload 丢弃 overlay、刷新基线/指纹；两个 manager 的 boot_id 不同 |
| `cargo test -j 2 -p simulator --test driver_manager --test iec104_flow` | **6 + 10 passed**（reload 返回结构变化后的既有行为） |
| `cargo test -j 2 -p simulator --features "modbus,s7,rest" --test disabled_projection` | **3 passed** |
| `just gate` | **EXIT=0**（fmt/clippy/workspace test/schema-check） |

**证据三态**：已验证（上述命令）；未验证（推断）：回滚失败分支难以在单测中稳定制造，
代码路径已实现但未做故障注入；不可达：无。


### T7.4–T7.6 — C8 配置 CRUD + 内嵌控制台（M7，2026-12-17）

**交付**

- `/api/v1/config/*`：protocols、scripts、plant GET/PUT、validate；device-types 及 variables
  CRUD；devices CRUD + PATCH enabled + copy_script 事务；drivers CRUD + PATCH enabled；
  所有写请求 `If-Match`，GET 带 `ETag` 头，错误包带 `code/details/references/current_etag/rollback`。
- 保存事务：候选从 `persisted_plant` 克隆，脚本与 YAML 同事务（`ScriptTxn`），临时文件回读
  校验后原子替换；应用失败恢复 plant/脚本并返回 `apply_failed` + `rollback`。
- 脱敏：plant/驱动响应对 DLMS/DLT645 密钥与 OPC UA users password 返回 `"***"`；
  写回 `"***"` 从持久化基线恢复，无法唯一匹配返回 422 `secret_placeholder_unresolved`。
- 引用保护：设备显式 driver/mapping、类型 device/filter.types、变量 override/depends_on/mapping；
  通配/过滤删除给 `device_unselected` warning。
- 控制台：`crates/simulator/web/{index.html,app.css,app.js}` 由 `include_str!` 内嵌；
  hash 路由总览/设备/类型/驱动/实时/配置事件；SSE values/runtime；写值；JSON 资源编辑器；
  If-Match/409/422 pointer/rollback/secret placeholder 展示；CSP 无外链。

**命令与真实输出**

| 命令 | 结果 |
|---|---|
| `cargo test -j 2 -p simulator --test config_crud_e2e` | **18 passed**（If-Match 428/409、类型/变量/设备/驱动的 GET/POST/PUT/PATCH/DELETE、`/config/validate` 纯校验、copy_script、引用保护、secrets、external edit、web enable、unsupported_feature、invalid_script；JSON 契约夹具与类型整体替换/设备删除的悬空组 409；duplicate_id/overlap_conflict/invalid_bind/invalid_transport/driver_state_conflict/script_exists/shared_script_overwritten/mapping_device_disabled 分支） |
| `cargo test -j 2 -p simulator --test web_e2e` | **1 passed**（内嵌 HTML/JS/CSS、CSP、无外链，JS 含 If-Match/EventSource） |
| `node --check crates/simulator/web/app.js` | 通过（`js-ok`） |
| `cargo test -j 2 -p simulator --test config_api` | **4 passed**（T7.3 回归） |
| `cargo clippy -j 2 -p simulator --all-targets -- -D warnings` | 通过 |
| Chromium headless + CDP（`/tmp/ui-cdp3.mjs`，调试端口 9224；`simulator run /tmp/simulator-v2-ui-check/plant.yaml`，REST 28880，虚拟时钟） | **12/12 通过**：启动、SSE `connected`、总览、设备列表、编辑器回填、编辑持久化、UI 禁用/启用驱动、写值=42、新建设备、删除设备；`Page.captureScreenshot` 截图 `/tmp/ui-check.png` 渲染正常 |

**浏览器验收发现并修复的两个真实缺陷**

- `scripts_root` 目录尚不存在时 `GET /config/scripts` 返回 503；改为返回空列表。
- 设备编辑器把 `DeviceSummary` 的 `variable_count`/`selected_by_drivers`/`mapped_by_drivers` 原样 PUT 回 `/config/devices/{id}`，被 `deny_unknown_fields` 拒绝；前端保存前剥离只读字段。

**契约收口（C8 第 7/8 项）**

- 新增 `crates/simulator/tests/fixtures/config_api_contract.json`：逐 DTO 声明必填键、可选键与字段类型；
  `json_contract_fixture_matches_live_api` 对 status/devices/device-types/drivers/protocols/plant/scripts
  的 GET 形状、写响应 `apply`、应用报告、`device_unselected` warning 与 404/422/428 错误包逐项断言。
- 错误 `details[]` 补上文档承诺的 `message`；`effective_variables` 补齐 `VariableCfg` 的 `enum` 与
  `bindings`；`filter.groups` 悬空在变量更新/删除、类型整体替换、设备删除四条路径统一返回
  409 `reference_conflict` 并带 driver pointer。
- 方法级覆盖补齐：`POST /config/validate`（有效 200、`precision:200` 422、无版本/磁盘副作用）、
  `PUT /config/devices/{id}`（保存成功、id/type 不可变、拒绝 copy_script）、
  `PUT /config/drivers/{id}`（保存成功 + resolved）、`PUT /config/device-types/{type}`（保存成功 + 实例重校验）。
- 错误分支补齐：`duplicate_id`、`overlap_conflict`、`invalid_bind`、`invalid_transport`、运行时
  `driver_state_conflict`、`script_exists` + `overwrite_script` + `shared_script_overwritten`、
  `mapping_device_disabled`（disabled 设备映射不投影、启用后恢复）。

**未注入的故障**：`503 persistence_unavailable`（需制造目录不可写）与 `rollback: "failed"`
（需在应用失败后让旧文件恢复也失败）代码路径存在，但本轮未做 OS 级故障注入；其余错误码均有 e2e。

**证据三态**：已验证（上述命令与真实输出；真实 Chromium 交互 12/12，截图已人工查看）；
未验证：无；不可达：无。


### T7.7 — M7 收口与 feature matrix（2026-12-17）

**命令与真实输出**

| 命令 | 结果 |
|---|---|
| `just gate-full` | **EXIT=0**：`gate`（fmt/clippy/workspace test/schema-check）+ m3/m4/m5/m6a/m6b/**m7**/s7ppi/dlt645/examples e2e + feature-matrix 全部通过 |
| `cargo test -j 2 -p simulator --features full --lib`（gate-full 内） | **231 passed / 0 failed** |
| `cargo clippy -j 2 -p simulator --no-default-features --features rest --all-targets -- -D warnings`（gate-full 内） | 通过；minimal `--features rest` 测试通过（含 `web_e2e`） |
| `cargo tree -p simulator -i serialport` | 预期失败（default 不含 RTU）；`--features modbus-rtu` 时命中 `serialport v4.10.1` |

**测试竞态修复**：首次 `gate-full` 在 `pmu_e2e` 报 `Address already in use`。根因是测试只挑了一个
临时空闲 mgmt 端口，协议要求 data=mgmt+1，二者并非原子预留。修复为 `pick_free_pair()`：
在释放前同时成功绑定 mgmt 与 mgmt+1；单独复跑与第二次 `gate-full` 均通过。

**收口复审（同日）**：契约夹具、错误 `details[].message`、`effective_variables` 补字段与悬空组
409 修复后再次执行 `just gate-full`，**EXIT=0**；`config_crud_e2e` 增至 **11 passed**。
真实浏览器交互由 Chromium headless + CDP 完成 12/12（证据见 T7.4–T7.6 补充节），不再是未验证项。

**证据三态**：已验证（上述命令与 EXIT=0；浏览器 12/12）；未验证：无；不可达：无。


### M7 控制台视觉稿落地（2026-12-17，`44b944f`）

**依据**：用户批准的静态视觉稿 `docs/designs/2026-12-17-console-ui-mockup.html`，以及
`docs/designs/2026-12-16-frontend-console-design.md` §5–§6。零构建嵌入不变，仍由
`include_str!` 内嵌 `index.html` / `app.css` / `app.js`，无 npm、CDN、外链或内联脚本。

**交付**

- 控制台按视觉稿重写：深色侧栏、吸顶顶栏、响应式栅格、抽屉/模态/Toast、空态与告警/错误条；
  总览、设备（表格/卡片/详情）、设备类型与变量、协议从站、实时数据、配置与事件全部接真实 REST/SSE。
- 脚本下拉：按当前类型的 `default_script`、`used_by_types` 与同类型设备在用的脚本置顶并标 `★`；
  设备表单选择本类型未关联脚本时显示 `data-script-warning` 警告；新建类型不产生误报。
- 设备编辑/克隆：克隆清空 `modbus.unit_id` 与 `iec104.ca/ioa_base` 交由服务端重新分配；勾选
  `copy_script` 后禁用脚本下拉并启用 `overwrite_script`，目标路径随设备 id 更新。
- 变量编辑：数据类型/kind 枚举与 `schema/plant.schema.yaml` 对齐（含 `timestamp`、
  `setpoint/configuration/diagnostic`，去掉不存在的 `u8`/`parameter`）；补齐 `precision`、
  `enum`、`depends_on`、`bindings`，更新时保留未改字段。
- 驱动编辑：由 `/config/protocols` 能力表驱动；映射表按全部 `item_fields` 渲染（`mappings` 9 列，
  不再截断 `byte/bit/di/type`），数值/字符串按字段类型转换，`point` 带设备点位 datalist；
  DLMS `objects` / PMU `channels` 保持 JSON 编辑器；修复串口字段与 EIP/FINS 地址字段重复渲染。
- 运行态修正：`modbus-rtu` 显示归一化为 `modbus · RTU`；设备详情按 SSE 增量更新值/质量；
  tick 显示有效值，`source` 只列非空源类型，quality 文案统一首字母大写；驱动停止后按钮切为启动。
- CSP：HTML/JS 中不再有内联 `style=`；进度条宽度由 `setBarWidths()` 通过 CSSOM
  `element.style.width` 设置；`favicon` 使用 `data:,` 避免 404。

**浏览器验收（Chromium headless + CDP）**

临时夹具 `/tmp/simui6-*`：4 个类型、5 台设备、4 个驱动（Modbus TCP、S7、DL/T645 与一个禁用
Modbus RTU 面，REST `127.0.0.1:28883`）；脚本文件位于 `/tmp`，未进入仓库。

| 项 | 结果 |
|---|---|
| `node /tmp/accept3-devices.mjs` | **63/63 passed**：总览 KPI/驱动表/进度条；设备表格/卡片/过滤/搜索（含空态恢复）；脚本重载；写值校验与成功回读；设备启停；删除 409 引用列表；克隆 + `copy_script` + 自动 `unit_id=3`；变量枚举/高级字段保留/增删；类型新建/删除；脚本置顶与 `data-script-warning` |
| `node /tmp/accept3-runtime.mjs` | **68/68 passed**：驱动表头/搜索/状态计数；S7 映射表 9 列编辑与保存（`bit=1` 且其余字段不丢）；DL/T645 `station` JSON 默认值与 `di`；RTU 串口字段无重复、face/protocol 切换保留草稿；驱动停止/启动/重载/校验/启停开关；临时从站创建与删除；实时过滤/暂停/写值 55/SSE 单元格更新；配置事件/导入 422/非法 JSON/重载/清空 |
| CSP / console | 两个脚本均收集 CDP `Log.entryAdded` 与 `Runtime` 异常/console error：**CSP 违规 0**；故意触发 409/422 路径后清空预期错误，最终**非预期 console error 0** |
| 响应式探针 | 1440/1024/900/860/560 五档宽度 × 总览/设备/驱动/驱动详情/实时：`document.documentElement.scrollWidth <= window.innerWidth` 全 true；宽表仅在 `.table-wrap` 内横向滚动 |
| 截图人工检查 | `/tmp/accept2-overview-wide.png`、`/tmp/accept2-device-detail.png`、`/tmp/accept2-device-clone-detail.png`、`/tmp/accept3-drivers-list.png`、`/tmp/accept3-driver-detail-s7.png`、`/tmp/accept3-live.png`、`/tmp/accept3-config.png` |

**浏览器验收发现并修复的真实缺陷**

1. **CSP 内联样式**：初版 HTML/JS 含大量 `style="..."`，在 `style-src 'self'` 下被拦截；全部改为
   CSS 类/属性，动态宽度改走 CSSOM，实测样式生效且零 CSP 违规。
2. **设备详情不刷新**：SSE 只更新实时页，设备详情值停留在加载时；新增 `updateDeviceValueCells()`，
   写值 42/55 后详情与实时页同步闪更。
3. **表头被拆字**：`dataTable` 把字符串表头当 `[label, cls]` 解构，显示成单字（`从`/`协`）；
   修正为字符串/元组兼容，验收断言 9 列表头完整。
4. **映射字段静默丢失**：编辑器只渲染前 5 个 `item_fields`，保存会丢 `byte/bit/di/type`；改为全量
   渲染并按能力表类型回写，S7 保存后 API 校验 9 字段完整保留。
5. **变量保存丢高级字段**：初版表单未覆盖 `precision/enum/depends_on/bindings`；补齐编辑控件并保留
   原始未改字段，`mode` 变量保存后六项字段逐项核对通过。
6. **串口字段重复**：RTU 编辑器手工 baud/parity 与能力表字段重名；移除手工字段，`baud/data_bits/stop_bits/parity` 各仅 1 个。
7. **克隆地址冲突**：克隆保留源设备 `unit_id` 会与源设备重叠；克隆时清空自动地址，实测新设备获 `unit_id=3`。
8. **协议名/窄屏显示**：运行态 `modbus-rtu` 被误显示为 TCP；900px 顶栏和表格撑破页面；已归一化协议名、
   在 `<=1180px` 隐藏次要顶栏芯片并为网格子项加 `min-width: 0`。

**质量门禁（全部真实执行）**

| 命令 | 结果 |
|---|---|
| `node --check crates/simulator/web/app.js` | 通过（无输出） |
| `cargo test -j 2 -p simulator --test web_e2e` | **1 passed**（严格 CSP 无 `unsafe-inline`、HTML/JS 无 `style=`、无外链；JS 含脚本置顶/warning、映射字段、`data-width`、克隆入口） |
| `cargo build -j 2 -p simulator --features full` | 通过 |
| `just gate` | **EXIT=0**：fmt / clippy / workspace tests / schema-check 全绿 |
| `just gate-full` | **EXIT=0**：gate + m3/m4/m5/m6a/m6b/m7/s7ppi/dlt645/examples e2e + feature-matrix；full 档 `--lib` **231 passed / 0 failed**；minimal `--features rest` 与 `serialport` 归属断言通过 |

**证据三态**：已验证（上述命令与真实输出；Chromium CDP 63/63 + 68/68；五档视口无页面级溢出；
截图已人工查看）；未验证（推断）：真实 Windows/macOS 与移动浏览器上的像素级回归（本轮仅在 Linux
Chromium headless 五档视口验证）；不可达：无。

### D95 — 同端口 reload 的端口释放竞态与回滚泄漏（M7 后缺陷修复，2026-12-17）

现场报告：演示实例（`192.168.123.1:28080`）上一次驱动配置编辑返回

```
apply_failed
reload failed: bind opcua 192.168.123.1:4840: Address already in use (os error 98);
rollback failed: bind modbus tcp 192.168.123.1:1502: Address already in use (os error 98)
rollback: failed
```

之后 `config/status` 里 modbus/opcua 两面 `state: failed`，进程不自愈。

**复现（修复前，真实输出）**

同一序列在演示进程上直接打端点，无需改代码：

```
reload opcua #1: HTTP 200
reload opcua #2: HTTP 409 {"code":"driver_state_conflict","error":"driver opcua_main I/O error: Address already in use (os error 98)"}
reload opcua #3: HTTP 409
reload modbus  #1..#4: 全 HTTP 200      ← 结构体自持 listener 的面不复现
```

`ss -ltnp` 显示失败后进程仍持有 `192.168.123.1:1502`（fd=11），线程表里残留 `modbus-modbus_g`——
即被丢弃的候选集里那个已 `start` 的 accept 线程；`config/status` 报 `failed` 而端口没放。

新增回归 `crates/simulator/tests/reload_cycle.rs`（`cargo test -j 2 -p simulator --test reload_cycle`），
修复前 **3 例红**并逐字复现现场错误：

```
config reload #1 failed: reload failed: bind opcua 127.0.0.1:38029: Address already in use (os error 98); rollback failed: bind modbus tcp 127.0.0.1:43761: Address already in use (os error 98)
opcua reload #1 failed: driver ua1 I/O error: Address already in use (os error 98)
the rollback must restore a serving plant: [ … state: Failed … ]
test result: FAILED. 1 passed; 3 failed
```

**修复**

1. `crates/simulator/src/driver_shutdown.rs`（新增）：guard/done 通道 + `drop_runtime_and_wait`。
   guard 随任务/线程 drop 才放行等待者，因此「等待返回」等价于「listener 已被 drop」。
2. OPC UA / IEC104（`driver_opcua.rs:300`、`iec104/server.rs:236`）：accept 任务持有 listener，
   `stop()` 先请求优雅取消、等 `GRACEFUL_TIMEOUT`，再 `abort()` 兜底并等 `TEARDOWN_TIMEOUT`；
   等不到就返回 `DriverError::Io` 并把面标 `Failed`，不放行一次可能撞端的 rebind。
3. S7 / PMU / MELSEC / FINS / DLMS：原先 `std::thread::spawn(move || drop(runtime))` 不等，
   改 `drop_runtime_and_wait`，等端口真正关闭。这同时是 `status.md` 记录的
   `pmu_e2e` 偶发 `Address already in use`（`status.md:362`，2026-12-15 实测 1/3）的**同形态**竞态，
   因此一并收紧。**该用例是否就是这条历史偶发，未实证**：把 `pmu/server.rs` 临时回退成修复前的
   `thread::spawn(move || drop(runtime))` 后连跑 8 次仍 **8/8 全绿**（`PMU_PRE_FIX_FAILS=0/8`），
   即这一轮没能复现出那条偶发，不能把它记成本次修复的已验证成果。改动依据是它与
   OPC UA/IEC104 属同一类**已实证**的缺陷形态（stop 返回时端口不保证释放），不是「修好了这条 flaky」。
4. `manager.rs::start_driver_set`：循环内失败先 `stop_driver_set` 已启动的面再返回错误，
   回滚不再被自己的残留 socket 挡住。
5. `manager.rs::rebuild_driver` / `stop_driver`：`set_status`（失败时另加 `mark_failed`）
   在返回错误**之前**完成，并发 `config_rejected`。修复前该路径 `?` 提前返回，registry 留着
   上一次状态，`config/status` 会继续谎报 `running`（实测：驱动 `Failed`、API `running`）。

**验证（修复后，真实输出）**

| 命令 | 结果 |
|---|---|
| `cargo test -j 2 -p simulator --test reload_cycle` | **5 passed / 0 failed**（26–34 s） |
| `cargo test -j 2 -p simulator --lib driver_shutdown` | **3 passed**（guard 未 drop 不得放行；被 abort 的任务仍在其状态释放后发信号；等完 runtime 才能重绑同一端口） |
| 三档编译 `--no-default-features --features rest` / default / `--features full` | 全部 **无 error / 无 warning**（helper 按 s7\|pmu\|melsec\|fins\|dlms 门控，模块按七个异步面门控） |
| `just gate` | **EXIT=0**（fmt / clippy -D warnings / workspace tests / schema-check） |
| `just gate-full` | **EXIT=0**：101 个测试目标、**796 passed / 0 failed / 0 ignored**；full 档 `--lib` **234 passed**（+3 为本轮单测）；`reload_cycle` 5 例在其中 |

演示进程上的端到端复测（`target/debug/simulator`，含修复，绑定 `192.168.123.1`）：

```
=== opcua reload x50: failed=1 max=5.51s avg=0.212s ===
ready: True
  iec104_main stopped None
  modbus_gw1  running None
  opcua_main  running None
```

那 1 次失败固定发生在**进程启动后的第一次** reload：async-opcua 在首次 poll 内构建标准地址空间
（实测 OPC UA 面的 `DriverManager::start` = 5.05 s，Modbus-only = 0.6 ms），这段不协作让出执行器，
任务因此不可取消，5 s 强制预算到点。紧接着的第 2..50 次全部 200，平均 0.21 s。
不放大预算：30 s 只是把一次可重试的 409 换成 30 s 的 manager 锁独占（整个 REST 面停摆）。

**证据三态**：已验证（上述命令与真实输出、修复前后双向、50 次 soak、三档编译、两个完整门禁）；
未验证（推断）：release 档下 OPC UA 首次 poll 的耗时（debug 档 5 s 是冷路径绝对值，release 预计显著更短，
但同一竞态形态不变，故残余结论按 debug 档给出）；不可达：真机多进程并发 reload（单进程内已覆盖生命周期路径）。

---

## D96 单面驱动开关修复（2026-12-17）

**现象 → 复现**：演示实例 `http://192.168.123.1:28080/#/drivers` 的协议从站页开关无响应，数秒后 `apply_failed: bind opcua 192.168.123.1:4840: Address already in use; rollback failed: bind modbus tcp 192.168.123.1:1502: Address already in use`，之后每个面停在 `failed`。

**根因（两条独立缺陷）**

1. `PATCH /api/v1/config/drivers/{id}` 走 `save_plant` → `apply_model`，**整份配置所有面全部 stop 再全部 start**。点 A 面开关会因 B 面端口报错，且一次冷面失败会把整厂拖进 `failed`。
2. OPC UA 的 accept 任务跑在进程 runtime 上。`stop()` 阻塞等待时，该任务被 wake 后排在**正在阻塞的那个 worker 的本地队列**里，永远得不到 poll。加长超时无效：临时把 `TEARDOWN_TIMEOUT` 调到 60 s，仍等满 60.5 s 才返回；把测试 worker 加到 8 个也不解决。
3. 叠加效应：async-opcua 首次 poll 构建标准地址空间（debug 档实测 2–11 s，不让出执行器），`stop()` 的 500 ms + 5 s 预算在冷窗口内必超时。

**修复**

1. `manager.rs` 新增 `set_driver_enabled`：单面启停 + 写盘事务；`apply.mode = "driver-toggle"`；失败恢复旧 YAML、不推进 model_version，按 D91 报 `apply_failed` + `rollback: restored`。`registry.rs` 新增 `mark_disabled`/`set_enabled`。
2. OPC UA / IEC104 的 accept 任务迁到**私有 runtime**（2 worker），与 S7/PMU/MELSEC/FINS/DLMS 同一模式；`stop()` 先 `cancel()` + `abort()`，再 `drop_runtime_and_wait`。`driver_shutdown.rs` 去掉已无调用方的 `GRACEFUL_TIMEOUT`/`teardown_channel` 遗留说明，模块头注释改写为私有 runtime 模型。
3. OPC UA 另加 `INIT_TIMEOUT = 30s`：`stop()` 先轮询 `ServerHandle::info().port`（库在 `initialize_node_managers` 之后才写入），确认首次 poll 已结束再取消。IEC104 无冷 poll 问题，不需要。
4. 前端开关提示改为「仅操作该从站，其他从站不受影响」。

**验证（真实输出）**

| 命令 | 结果 |
|---|---|
| `cargo test -j 2 -p simulator --test toggle_matrix` | **4 passed / 0 failed**（53.64 s）。修复前同命令 **0 passed / 4 failed**，逐字复现现场错误：`round 1 opcua off: {"code":"apply_failed","error":"driver ua1 I/O error: timed out waiting for the opcua accept task to stop","rollback":"restored"}` 与 `opcua stop: {"code":"driver_state_conflict","error":"driver ua1 I/O error: timed out waiting for the opcua accept task to stop"}` |
| `cargo test -j 2 -p simulator --test reload_cycle --test config_crud_e2e --test instances_api` | **5 + 18 + 8 passed / 0 failed** |
| `just gate` | **EXIT=0**（fmt / clippy -D warnings / workspace tests / web-test 13 passed / schema-check ok） |
| 演示实机 `PATCH /api/v1/config/drivers/{id}`（debug 二进制，绑定 `192.168.123.1`） | 冷启动首 toggle `opcua_main off` **0.04 s / 200**，两轮矩阵 3 面 × 2 轮 = **14/14 全 200**（OPC UA 冷 enable 4.2–8.5 s，为库首次地址空间构建，在 `INIT_TIMEOUT` 内；Modbus/IEC104 均 0.02–0.03 s）；`POST /api/v1/drivers/opcua_main/reload` ×3 **全 200**（0.08–0.12 s）；最终 `ready: true`，三面 `running` |

**证据三态**：已验证（上述命令与真实输出、修复前后双向）；未验证（推断）：release 档 OPC UA 首次 poll 的绝对耗时（debug 档 2–11 s，release 预计显著更短，但同一机制不变）；不可达：无——本次改动全部在单进程内完成闭环验证。

---

---

## D97 绑定型投影地址回填（2026-12-17）

**现象**：演示页「协议从站 → iec104_main / modbus_gw1」的**投影点位**表格，「地址 / 标识」「type」「pointer」三列全是 `—`。用户疑问：这是未投影还是自动投影？

**事实核清**（投影一直在生效）：
- 后端 `GET /api/v1/config/drivers/{iec104_main,modbus_gw1}` 的 `resolved` 返回 `selected/active/projected_devices = [tank1, tank2]`、`projected_points` **8 条**。
- 线上实证：`Modbus TCP holding[0..1]` 读回 `41ebdbea` = **29.482**（f32）；IEC104 发 `C_IC_NA_1`（QOI=2）收到 **8 个 M_ME_NC_1 短帧**（`…8403 0001 0001 …`）。
- 即 tank 类型变量自带 `bindings.modbus`（`kind: holding_register, address: 0/2/4/6`）与 `bindings.iec104`，走的是**绑定驱动的自动投影**（D93 规则），不是未投影，也不需要手工映射。

**显示空白的根因**：
1. `config_service.rs::projected()` 四个绑定型分支把 `"pointer": Value::Null` 写死（Modbus/IEC104/IEC101/OPC UA），且没有地址/线型字段——`ModbusMap::build` 解析出的 `ModbusPoint{kind,address,unit_id,data_type,byte_order}` 与 `Iec104Point{ca,ioa,ti,data_type,writable}` 被丢弃。
2. `app.js::mappingInfo()` 第一行 `if (point.source !== 'mapping' …) return {address:'—', type:'—'}`，绑定型直接早退。
3. M7 冻结契约原文即「自动/绑定投影协议 `source:"variable"`、`pointer: null`」，所以这是**设计一致的已知空白**，非回归。

**修复**（地址必须由后端给：块基址、自动分配 IOA、unit_id/byte_order 缺省链只在编译后的 map 里）：
- `config_service.rs`：新增 `variable_pointer()`/`wire_name()`/`iec_address()`；Modbus `address = "unit {u} · {kind}@{addr}[ · {byte_order}]"`、IEC104/101 `address = "CA c · IOA i · TI t[ · RW]"`、OPC UA `address = "Devices/{dev}/{var}"`；`type` 取 map 解析出的**线型**；`pointer` 改为 `/devices/{id}/variables/{var}`（与各 map 自身校验错误同形）。映射型分支不变。
- `app.js`：`mappingInfo()` 优先用后端 `address`/`type`；映射型仍按 options pointer 解析；两者皆缺时退回类型库 `type`。
- 契约：`projected_point` 增 `optional: [address, type]`；夹具新增 `/api/v1/config/drivers/mb1` 的 `resolved/projected_points/0` 路径；`config_crud_e2e` 加逐字断言。

**验证（真实输出）**

| 命令 | 结果 |
|---|---|
| `cargo test -j 2 -p simulator --test config_crud_e2e` | **18 passed / 0 failed**（含新逐字断言 + 契约 DTO 校验） |
| `cargo test -j 2 -p simulator --test web_e2e`（+ `disabled_projection --features "modbus,s7,rest"`） | **3 passed** / **1 passed** |
| `just gate` | **EXIT=0**（fmt / clippy -D warnings / workspace tests / web-test 13 / schema-check） |
| 演示实机 API（新二进制） | `modbus_gw1`：`{"address":"unit 1 · holding_register@0 · ab_cd","pointer":"/devices/tank1/variables/inflow","type":"f32"}`；`iec104_main`：`{"address":"CA 1 · IOA 1 · TI 13", …}`；`opcua_main`：`{"address":"Devices/tank1/inflow", …}` |
| 演示实机 Chromium CDP（`proj3.mjs`） | **12/12 检查通过**：三面各 8 行，地址/type/pointer 三列非 `—`，console error 0 |

**证据三态**：已验证（上表全部命令与真实输出；映射型分支由 `config_crud_e2e` 既有 8 条断言覆盖，未退化）。未验证：S7/PPI/EIP/MELSEC/FINS/DLMS/PMU/DLT645 等映射型面的前端地址列渲染（演示配置未启这些面；逻辑与修复前一致，且契约已覆盖 `s7_contract`）。

---
---

## D98 实时页改版 + 4 位小数（2026-12-17）

**需求**：① 实时值小数最多 4 位；② `/live` 按 `/types` 的左右分栏改版（左设备卡片、右选中设备实时数据），保留表头与全部过滤，并处理「设备点位过多」（每页 ≤100 + 表格最大高度内滚动）。

**实现**
1. `app.js` `fmt()` 收敛小数位：非零四舍五入 4 位、整数原样、接近 0 退化 3 位有效数字（不把实时读数显示成假 0）。`sim_time`（3 位）与 `last frame`（1 位）等统计量不是点位值，保持原样。
2. `/live` 重写为 `grid side-main`：左栏 `.live-device-list`（`全部设备` + 每设备卡片：类型/变量数/匹配数/质量徽标/禁用提示），右栏保留原 8 列表头 + 搜索 + 质量 + `仅 client / RW`，去掉与左栏重复的设备 `<select>`。
3. 分页 `LIVE_PAGE_SIZE = 100`：**先展平点位再分页、然后重新分组**，单设备跨页时组头显示「本页 100 点 / 共 250 匹配」；分页条 `#live-pager` 上/下页 + 页码；筛选/换设备/换质量都回到第 1 页。
4. 滚动：`.live-table-wrap { max-height: 560px; overflow: auto }` + `.live-table thead th { position: sticky }`，左栏同样 `max-height: 560px` 独立滚动。
5. 左栏匹配计数走 `matchesLiveFilter(..., { ignoreDevice: true })`：否则选中一台设备后其余设备在左栏全显示 0 匹配。
6. 保留 SSE 就地更新（`updateValueCells` 只写 `[data-value-cell]`/`[data-quality-cell]`），分页与筛选不打断 200 ms 刷新。

**过程中发现并修复的真实缺陷**（已验证）
- 首轮 CDP 验收 32/33，唯一失败项是「SSE 值未推进」。**根因**：重写时替换区间覆盖了 `liveRows()` 到 `renderLive()` 之间的 `updateValueCells()` / `updateDeviceValueCells()` 两个函数定义，调用点仍在 → `sse_parse: updateValueCells is not defined`，异常被 `startSse` 的 `try/catch` 吞成告警条，帧照常到达而表格冻结。
- **为什么没被既有门禁拦住**：`node --check` 只查语法；`web_e2e` 的符号清单里没有这两个名字。已从 `git show HEAD` 精确恢复函数，并在 `web_e2e` 增加必需符号/样式守卫：`function updateValueCells`、`function updateDeviceValueCells`、`LIVE_PAGE_SIZE`、`live-device-item`、`live-pager`、`.live-device-list`、`.live-table-wrap`、`.pager`。
- **守卫双向验证**：`sed` 移除 `function updateValueCells() {` → `app.js must contain function updateValueCells` **FAILED**；恢复 → **1 passed**。

**验证（真实输出）**

| 命令 / 探针 | 结果 |
|---|---|
| `just gate` | **EXIT=0**（fmt / clippy `-D warnings` / workspace tests / web-test 13 / schema-check ok） |
| `cargo test -j 2 -p simulator --test web_e2e` | **1 passed**（含上述 8 个新守卫） |
| 演示实机 CDP `live.mjs` | **pass=33 fail=0**，console error `none` |
| — 分栏/小数（demo plant） | `grid.side-main` ✓、左栏 3 项（全部 + tank1 + tank2）✓、右栏头「全部设备」✓、8 行 + 2 组头 ✓、8 列表头保留 ✓、搜索/质量/RW 保留 ✓、旧 `<select>` 移除 ✓、`max-height 560px + overflow auto` ✓、`thead position: sticky` ✓、值形如 `28.1182 / 5.3554`（≤4 位）✓ |
| — 设备选择 | 选 `tank1` → 头切 `tank1`、`4 匹配点位`、仅 tank1 组、左栏高亮 ✓ |
| — 过滤 | 搜索 `level` → 2 行且首行 `level` ✓；质量 `bad` → 1 行且按钮 active ✓ |
| — SSE | `28.0018,0,5.3772,…` → 2.2 s 后 `28.0316,0,5.3943,…`（就地更新，行数稳定）✓ |
| — 500 点分页（`page-bench`：250 变量 × 2 设备） | 第 1 页 100 行、`第 1 / 5 页 · 每页 100 · 共 500 匹配点位`、首页「上一页」禁用/「下一页」可点 ✓；第 2 页 100 行且 `v100..v199` 连续 ✓；组头 `本页 100 点 / 共 250 匹配` ✓；切到 `small1` 回到第 1 页（`1 / 3 页 · 共 250`）✓ |
| — `EventSource` 注入探针 | 8 s 内 `frames.values=40`、`errs=[]`、告警条 `class="alert-banner hidden"`、DOM `28.0437` 与最新帧 `v=28.04370843913708` 一致 |

**证据三态**：已验证（上表全部命令与真实输出；含 500 点实例的分页实证与守卫双向验证）。未验证：窄屏（≤900px）下 `side-main` 折叠为单列后的观感——既有响应式规则会把两栏堆叠，本轮未做五档视口复测；写值后 `notifySave` 在分页表中的定位。不可达：无。

---
---

---

## D99 实时页单设备化（2026-12-17）

**需求**：去掉「全部设备」聚合选项——几百设备 × 每台上百变量时聚合表视觉不可用。

**实现**
1. `liveSelectedDevice()` 成为单一裁决：`state.liveFilter.device` 有效则用它，否则回落到第一台有匹配点位的设备（首次进入/设备被删/筛选无匹配时页面始终显示一台设备，不再渲染跨设备混合表）。
2. `liveGroups()` 恒返回 0 或 1 组；分组表头行（`.group-row`）与其 CSS 全部删除（单设备视图下是冗余）。
3. `matchesLiveFilter()` 删除设备谓词：作用域已由 `liveGroups()` 判定，重复判会在存 id 失效时把右栏清空；左栏计数走 `liveMatchCount()`（不含设备条件）。
4. 分页文案：`第 x / y 页 · 每页 100 · 本设备 N 个匹配点位`，单页为 `本设备共 N 个匹配点位`。
5. 配套：设备数 ≥10 时左栏加独立设备搜索框（`state.liveDeviceQuery`，匹配 id/type/name）；点位搜索优先匹配裸变量名，仍兼容 `dev.var`。空搜索结果保留带 `id="live-devices"` 的容器，否则清空搜索框无法恢复列表。
6. `web_e2e` 守卫清单加 `liveSelectedDevice`。

**验证（真实输出）**

| 场景 | 结果 |
|---|---|
| 规模实例（151 设备 / 850 点，含一台 250 点宽设备）CDP | **23 passed / 0 failed**：无「全部设备」项与空 id 按钮；默认选中 `dev_000` 且右栏只有该设备 4 点；rail 搜索 `dev_12` → 精确过滤到 `dev_120..dev_129` 且选中设备/表格不变；搜索无匹配 → 容器保留、清空恢复 151 项；选 `wide1` → 100 行/页、`第 1/3 页 · 本设备 250`，尾页 50 行从 `v200` 起、下一页禁用；点位搜索 `v201` 命中 1 行、`p0` 在 wide1 下 0 行（无跨设备泄漏）；console error `none` |
| 演示实机（2 设备）CDP | rail 仅 `tank1`/`tank2`（无聚合项）、无设备搜索框（<10 台）、默认 `tank1` 4 点、值 ≤4 位小数、SSE 2.2 s 内 `31.8355,0,5.6649 → 31.5543,0,5.6878` 就地更新 |
| 写值链路复验 | 表内 `写值` 按钮 `tank1.valve_cmd` 存在，点击打开 `写值 · tank1.valve_cmd` 弹窗（`#write-input` / `提交写值` 就位） |
| 守卫 | `cargo test -j 2 -p simulator --test web_e2e` **1 passed**（`liveSelectedDevice` 入符号清单） |
| `just gate` | **EXIT=0** |

**证据三态**：已验证（上表全部命令与真实输出）。未验证：>1000 台设备时左栏渲染性能（151 台实测流畅，未做更大规模压测）。不可达：无。

---

## D100 总览页删除快捷入口并重排（2026-12-17）

**需求**：总览页「快捷入口」卡片没有意义，删除；删除后的区域重排，不得出现空白、不对齐。

**实现**
1. `renderOverview` 删除 `panelHead('快捷入口')` + `.quick-list` 整段，`app.css` 删除全部 `.quick-*` 规则（8 行）。入口无损失：页头「新建从站」保留，三个面板页眉各带「全部从站 ›」「实时数据 ›」「配置与事件 ›」。
2. 结构由 `grid main-side`（左：驱动运行 + 运行事件；右：实时质量 + 快捷入口）改为 `stack`：驱动运行表整宽在上，`.overview-pair` 两列（实时质量 / 运行事件）在下。
3. 等高对齐：`.overview-pair { align-items: stretch }` + `> .panel { display: flex; flex-direction: column }` + 内容区 `flex: 1`（`.panel-body`、`.event-list`）。事件栏内容比质量栏少一截时底部仍齐平，不留参差空白。
4. 响应式：≤1180px 两列退化单列（复用既有断点）。

**验证（真实输出）**

| 场景 | 结果 |
|---|---|
| 演示实机 28080（2 设备 / 8 点 / 3 从站）CDP | @1920 与 @1440：驱动运行 266px 整宽，实时质量 **186px / bottom 874** = 运行事件 **186px / bottom 874**（等高且底边对齐）✓；`quickLeft: false`（页面不再含「快捷入口」）✓ |
| 规模实机 28098（151 设备 / 850 点 / 1 从站）CDP | @1920 / @1440 两栏 **186/186**，bottom **764/764** ✓ |
| 单列退化 | 断点 ≤1180px 生效：两实例在 @1180 / @1024 / @860 / @560 均为堆叠（实时质量 186 + 运行事件 141，bottom 依次相接、`gapBelowPair: 0`，不留缝）✓ |
| 横向溢出 | 规模实例六档（1920/1440/1180/1024/860/560）与演示实例四档（1920/1440/1180/560）全部 `overflowX: false`，`body.scrollWidth ≤ innerWidth`（1920→1920、1440→1440、1180→1165、1024→1009、860→845、560→545）✓ |
| 空态不塌陷 | 演示实机 DOM 注入「暂无事件」/「全部点位 Good。」并反证生效（`evRows: 0`、`qItems: 0`、`event-list` 确为 empty markup）：@1440 两栏仍 **186/186**、bottom **874/874**；@860 堆叠仍 186/141；两者 `gapBelowPair: 0`（面板不塌陷、底部不留白）✓ |
| console | 两实例全部视口档位 `CONSOLE_ERRORS []` ✓ |
| 视觉复核 | 1440×950 整页截图（demo + bench）：四张 KPI、meta 条、整宽驱动运行表、等高两栏，无空白块、无错位 |
| 服务一致性 | `curl /assets/app.js`、`/assets/app.css` 与磁盘 `diff` **MATCHES**（`include_str!` 内嵌，演示二进制即当前源码） |
| 守卫 | `web_e2e` 新增 3 条：`app.css` 含 `.overview-pair`、`app.js` 含 `overview-pair`、`app.js` **禁止**出现「快捷入口」。三条逐一反证：CSS 改名 → `panicked … app.css must contain .overview-pair`；JS 改名 → `app.js must contain overview-pair`；注入「快捷入口」→ `app.js must not resurrect the overview quick-links panel`；恢复后 **1 passed** |
| `just gate` | **EXIT=0**（fmt / clippy `-D warnings` / workspace tests / web-test 13 / schema-check ok） |

**证据三态**：已验证（上表全部命令与真实输出，含 151 设备规模实例、空态反证、三条守卫的反向验证）。未验证：驱动数很多时整宽表变长后两栏被推入首屏以下（属正常页面滚动，本轮只看对齐与空白）。不可达：无。

---

## D101 快照共享与协议面读路径修复（2026-12-17）

**触发**：容量评估显示 100K 点（1000 设备 × 100 点）下 OPC UA 地址空间构建 O(N²)（10K=10.2s、20K=34.5s、40K=129.8s、100K>183s）、
IEC 104 每 push 周期逐点 `state.value()`、Modbus 每请求全量克隆 + 全表扫描。根因是 `SimulationState::value()` 调 `snapshot()` 深拷贝整张 `Snapshot`。

**实现**
1. `sim-core/src/snapshot.rs`：`DeviceSnapshot.variable_ids` 改 `Arc<Vec<String>>`，加 `pub(crate) index: Arc<HashMap<String, usize>>`，`get()` 改为 HashMap 查表（O(1)）。
2. `sim-core/src/runtime.rs`：`DeviceRuntime` 在 `Runtime::new()` 按模型版本缓存 `variable_ids` + 索引两个 Arc；`snapshot()`/`snapshot_device()` 只克隆 Arc（不再每 tick 重建 100K 变量名 String）。
3. `simulator/src/simulation.rs`：`SimulationState.snapshot` 改 `RwLock<Arc<Snapshot>>`；`snapshot()` 返回 `Arc<Snapshot>`（O(1)），`publish()` 包 `Arc::new`；`new_with_snapshot` 接收 `Option<Arc<Snapshot>>`；`manager.rs`、`rest.rs` 随之适配。
4. `driver_opcua.rs`：`SimNodeManager::build` 开头取一次快照供所有初始值；`nodes` 存 `var_index` 不再 clone `VariableDef`。
5. `iec104/server.rs`：GI 与 `plan_changes` 循环外取一次快照；`ConnShared.window_open`（`Notify`）——S 帧/I 帧 ack、STARTDT/STOPDT、close 唤醒 writer，`wait_window` 用 `select!(notify, closed, deadline)` 取代 5ms 轮询，保留 t1 超时语义。
6. `iec101/session.rs`：变化推送与 GI 循环外取一次快照。
7. `driver_modbus.rs` + `sim-core/src/modbus_map.rs`：新增 `ModbusMap::overlapping(unit, kind, start, end)`（按 `(unit, kind)` 地址排序 + 二分），`read_registers` 不再 `points.iter().filter(...)` 全表扫。
8. `eip/fins/melsec/image.rs`：`Arc::new(self.state.snapshot())` → `self.state.snapshot()`（修复 `Arc::ptr_eq` 恒 false 导致每轮重建）。

**TDD 红→绿**
- 先写 `crates/sim-core/tests/snapshot_share.rs`（共享变量表 + get 首/中/末/未知）→ 编译失败 `expected &Arc<_,_>, found &Vec<String>`；实现后 2 passed。
- 先写 `crates/sim-core/tests/modbus_range.rs` → `no method named overlapping`；实现后 1 passed。
- `crates/simulator/tests/snapshot_shared.rs`（两次 `snapshot()` `Arc::ptr_eq`；tick 后换新分配；`value()` 可读）→ 2 passed。

**基准（release，实测）**

| 项 | 修复前 | 修复后 |
|---|---|---|
| 内核 100K @ 1000ms | ratio 1.00, 2.5% CPU | ratio 1.00, 2.0% |
| 内核 100K @ 100ms | ratio 1.00, 17.9% | ratio 1.00, 9.1% |
| 内核 100K @ 20ms | ratio 1.00, 87.8% | ratio 1.00, 37.6% |
| 内核 100K @ 10ms | ratio 0.545, 99.8% | **ratio 0.999, 70.6%** |
| 单点读 100K（HTTP 含开销） | 9.51 ms | **0.38 ms**（10K: 1.01→0.27ms） |
| OPC UA 就绪 10K / 40K / 100K | 10.2s / 129.8s / >183s | **0.3s / 0.83s / 1.38s** |
| OPC UA 100K 全扫（1000/批） | —（起不来） | **100,000 节点 / 240ms = 415,858 reads/s** |
| OPC UA 热批（1000 节点 ×50） | — | **545,903 reads/s**（1.83ms/批） |
| IEC104 GI 100K（3002 I 帧） | O(N²)≈950s（推算） | **69.96ms → 1,429,336 obj/s** |
| IEC104 自发变化（100K，push=200ms） | — | **491,356 obj/s**（100 万对象 / 2.04s，跟上 500K/s 供给） |
| Modbus 100K 单请求 125 寄存器 | 8.4 ms / 114 req/s | **0.041 ms / 23,675 req/s** |
| Modbus 10K 单请求 | 0.818 ms | 0.042 ms |

**验证命令**
| 命令 | 结果 |
|---|---|
| `cargo test -j 2 -p sim-core` | 全部 passed（含 snapshot_share 2、modbus_range 1） |
| `cargo test -j 2 -p simulator --lib` | 64 passed |
| `cargo test -j 2 -p simulator --test modbus_e2e --test iec104_e2e` | 3 + 8 passed |
| `cargo test -j 2 -p simulator --test opcua_e2e` | 3 passed |
| `cargo test -j 2 -p simulator --test iec104_flow` | 10 passed |
| `cargo test -j 2 -p simulator --features full --test eip_io --test eip_rebuild --test eip_types` | 2/1/1 passed |
| `just gate` | **EXIT=0** |
| `just gate-full` | **EXIT=0**（107 个测试目标合计 812 passed / 0 failed；含 full 特性 e2e 与 feature-matrix） |

**证据三态**：已验证（上表实测数字；临时 scale 探针在 release 下运行后已删除，未入库；基准机 16 核 / 31 GB，单进程）。已验证（追加，2026-12-17 晚）：**Lua 因果 1000 设备 × 100 变量 = 100K 点**，release、simulation tick 100ms、每设备 Lua `on_tick` 写 98 个 script 变量（因果链）+ 1 个 client RW + 1 个 sine source：60s 实测 tick 4.949/10（**494,885 点·更新/s**，单 sim 线程 99.6%），RSS 932.9MB 恒定，threads 18 / fds 10，0 脚本失败，无泄漏。同配置 tick 500ms 满速 1.999/2（199,916 点·更新/s，CPU 37.4%）——**Lua 因果的单线程容量边界 ≈49.5 万点·更新/s**，100K 点要跑满 10Hz 需要把它提到工程目标里的下一项（Lua VM 并行/分片）。**【订正：此结论作废——它测的是 `tick_ms: 100` 的压力档（要求 10 轮/秒，= 目标 10 倍），不是 100K 点·变化/秒的目标档；目标档实测 1.000 轮/秒、sim 线程 20.1% CPU 达成，且上限与脚本写入量无关，根因见 D103 四档对照】**注意：默认 `lua.hook_instr_limit=1,000,000` 会让 100 变量脚本每 tick 超限并停摆（D102 后的实测发现，见 implementation-plan T8.2 记录）；本次压测用 `hook_instr_limit: 10_000_000`。

未验证：其余协议从站（S7/EIP/MELSEC/FINS/DLMS/PMU/IEC101/PPI/DLT645）的 100K 量级（见 implementation-plan §13 T8.2）；100K 点 + 多个协议面同时在线。不可达：无。


## D102 OPC UA 订阅上限与 100K monitored items 压测（2026-12-17）

**触发**：D101 只验证了 OPC UA 批量读（415K–546K reads/s），订阅（monitored items）未压测。先跑 10 订阅 × 1000 项 = 10K 项 10 分钟基线，再向 100K 点推进时发现两层缺口。

**现象 → 根因**
- 单订阅 1200 项（或 100K 项）创建时返回 `BadTooManyMonitoredItems`。根因：async-opcua 默认 `Limits.subscriptions.max_monitored_items_per_sub = 1000`，乘 `max_subscriptions_per_session = 10` 后单会话只有 10K 点；simulator-v2 从未给 `ServerBuilder` 配 `Limits`。
- 放开 monitored items 后：`SUB_ITEMS=10000, SUB_MAX_NOTIF=1000` → 9,333 条/s；把 `SUB_MAX_NOTIF` 改为 `1200/2000/3000/4000/0` 全部 0 条/s，但同一 session 的 read 正常、服务端 CPU 仍约 29%。打开探针的客户端 debug 日志得到决定性报错：
  `Cannot decode message PublishResponse_Encoding_DefaultBinary, err = Error { status: BadDecodingError, context: "Array length 1200 exceeds decoding limit 1000" }` → `Failed to handle incoming message, closing transport`。根因：async-opcua 客户端默认 `DecodingOptions.max_array_length = 1000`；客户端请求 `max_notifications_per_publish = 0`（不限）时，服务端把 >1000 条通知放进同一个 `DataChangeNotification.monitored_items` 数组，默认客户端直接解码失败断链（且无 tracing subscriber 时两端都看不到这条 error）。
- 服务端 `max_queued_notifications` 默认 20（消息数）。100K 点 @ 1000 条/消息 = 100 条消息/拍，默认队列会丢弃最旧的 80 条。

**实现**（`crates/simulator/src/driver_opcua.rs` 构建 `ServerBuilder` 时）：
1. `limits.subscriptions.max_monitored_items_per_sub = 0`（不限；单次 create 1000 批上限保留）。
2. `limits.subscriptions.max_notifications_per_publish = 1000`（匹配默认客户端数组解码上限；请求 0/>1000 被修订为 1000 并拆成多条 publish）。
3. `limits.subscriptions.max_queued_notifications = 256`（覆盖 100K 点每拍 100 条消息；0 在该库实现中会退化为只留 1 条，因此给显式值）。
4. `crates/simulator/Cargo.toml` 为 `tests/opcua_subscription_limits.rs` 声明 `required-features = ["opcua"]`，保证 `--no-default-features --features rest` 的 feature-matrix 不被该测试阻断。

**TDD 红→绿**（`crates/simulator/tests/opcua_subscription_limits.rs`：单订阅 1200 项、默认 decode 限客户端、`max_notifications_per_publish = 0`）
- 修复前：8s 等待后收到 **0/1200**（客户端解码失败断链）。
- 加 `max_notifications_per_publish=1000` + `max_queued_notifications=256` 后：**1.22s 收到 1200/1200**，passed。
- 临时把 `SUB_MAX_NOTIF` 改为 0 的跨进程 10K/100K 探针也验证 100K 项全部创建成功并持续收到通知（探针为临时文件，压测后已删除未入库）。

**10 分钟 100K monitored items 压测**（release，1000 设备 × 100 点，simulation tick 100ms，sampling 1000ms，publishing 1000ms；1 session × 1 subscription × 100,000 项；客户端请求 `max_notifications_per_publish = 0` 由服务端修订到 1000）
- 创建：`100000 monitored items ok, 0 failed, in 1.273963827s (78495 items/s)`
- 运行 600s：`SUB total notifications in 600s: 56362300 (~93937/s)`，测试 `1 passed ... finished in 601.41s`
- 每 30s 采样（共 20 次）：
  | 指标 | 最小 | 最大 | 说明 |
  |---|---|---|---|
  | 服务端 CPU | 37.4% | 40.2% | 单核归一化 |
  | 服务端 RSS | 594 MB | 594 MB | 20 次采样全程不变 |
  | 服务端 threads / fds | 20 / 16 | 20 / 16 | 无增长 |
  | 客户端 CPU | 6.8% | 7.7% | 单核归一化 |
  | 客户端 RSS | 38 MB | 38 MB | 无增长 |
  | 通知速率 | 86,129/s | 96,663/s | 平均 93,937/s |
  | MemAvailable | 26,602 MB | 26,741 MB | 整机余量稳定 |
- 此前 10K 基线（10 订阅 × 1000 项，10 分钟）：9,333/s，共 5,610,000 条；服务端 CPU 11.5%，RSS 387–388MB，threads 7，fds 17。

**验证命令**
| 命令 | 结果 |
|---|---|
| `cargo test -j 2 --release -p simulator --features opcua --test opcua_subscription_limits -- --nocapture` | **1 passed**（1.22s） |
| `cargo test -j 2 -p simulator --no-default-features --features rest --no-run` | 编译通过（required-features 生效） |
| `just gate` | **EXIT=0**（workspace 测试 289 passed / 0 failed，含 `opcua_subscription_limits`） |
| `just gate-full` | **EXIT=0**（108 个测试目标合计 813 passed / 0 failed / 0 ignored，含 `opcua_subscription_limits`） |

**证据三态**：已验证（上表均为 release 实测；压测服务 PID 与临时探针已清理，demo/bench 实例未动）。未验证：高 RTT/公网环境、多会话并发订阅、非 async-opcua 客户端栈（如 open62541）默认数组上限。不可达：无。

## D103 100K 变化/秒目标口径复核 + Lua 每设备固定开销定位（2026-12-17）

> **【D105 更新】** 本节的 20.1% CPU / 863 MB / 68 µs 是 T8.4 优化前的历史实测；
> D105 实施后同一目标档为约 **10.4% CPU / 293 MB**、固定开销 **14.4 µs/设备·轮**。
> 当前容量数字以 D105 与 `architecture.md` §7.5 为准，本节保留为口径订正与剖析依据。

**触发**：D101/D102 落表后用户指出两点：① 「100K 订阅 × 600s」这类写法普通用户读不懂；
② 真正的目标口径是 **1000 设备 × 每设备 100 点、每秒每个点都必须变化 = 100,000 点·变化/秒**，
而容量表按 `tick_ms=100`（= 100 轮/秒 = 1000 万变化/秒，目标的 100 倍）去测并宣称瓶颈，口径错位。
复核后确认第二点是**我的归因错误**，不是性能回退：目标只需 1 轮/秒，实测轻松达成。

**口径定义**（写死，防止再次混用）：**轮/秒** = 每秒把全厂点表刷新几遍；**点·变化/秒** = 轮/秒 × 100,000。
目标 = 1 轮/秒 = 100,000 点·变化/秒。D101 表里的 `@10ms` 是「超出目标 100 倍的压力档」，不是目标。

**目标档实测**（release，1000 设备 × 100 点，`tick_ms: 1000`，60s 窗口）
夹具 `/tmp/capbench-lua100full`：每设备 1 个正弦源 `inflow` + 99 个 `owner: script` 变量，
`on_tick` 每轮写满 99 个 ⇒ **100 个点每秒全部产生新值**（严格的 100K 变化/秒）。
先跑过一版含 `valve_cmd`（client 写入、模拟器不会自己改）的夹具，那个口径下每秒只有 99 点在变
（98,996/秒），已换成 100 点全变的严格口径重测。

| 项 | 纯仿真内核 | Lua 因果（100 点全变） |
|---|---|---|
| 轮/秒（目标 1.000） | **1.000**（ratio 1.00） | **1.000**（ratio 1.00） |
| 点·变化/秒 | 100,000 | **99,997**（1.000 × 1000 设备 × 100 点） |
| 逐点是否真的变了 | 内置源逐轮刷新 | 单设备 100 个点位跨 60s 逐点比对：**100/100 全部变化**，`unchanged points: NONE` |
| CPU（口径见下方说明） | 2.0% | **20.1%** |
| RSS / threads / fds | 206 MB / 18 / 10 | 863 MB / 18 / 10（60s + 30s 两次窗口零增长） |
| 脚本失败 | 不适用 | **0** |
| 脚本写入量（`ctx:set` 自增计数器，非推算） | 不适用 | 单设备 **99 次/轮**，经 `/api/v1/devices/dev_00000/values` 读出 |

**结论：1000 设备 × 100 点、每点每秒都变化 = 100K 点·变化/秒的目标已达成**，
Lua 因果链路只用掉单核的 20.1%，余量约 5 倍。
CPU 口径说明：表中内核档的 2.0% 取自进程级 ps pcpu（纯仿真时其余线程空闲，可与线程级互比），Lua 档的 20.1% 取自 simulant-tick 线程级 utime+stime 增量。

**四档对照（定位「Lua 上限」的真实来源，`tick_ms: 100` = 要求 10 轮/秒）**

| 档位 | 脚本每轮行为 | 轮/秒（目标 10） | 仿真线程 CPU | 实测 `ctx:set`/秒（1000 设备） |
|---|---|---|---|---|
| A | 写 98 个变量（重因果链） | **5.01** | 99.6%（打满） | 492,961 |
| B | 写 2 个变量（同 `examples/scripts/tank.lua` 形态） | **7.83** | 64.7% | 15,656 |
| C | **`on_tick` 空函数体**（只调不改） | **7.83** | 60.0% | 0 |
| D | 空函数体，但**只 200 设备** | **10.00** | 13.9% | 0 |

**结论（推翻 D101 追加段的说法）**：C 与 B 同为 7.83 轮/秒 ⇒ **1000 设备下的上限与脚本写多少基本无关**，
瓶颈是**每设备每轮调用一次 Lua 的固定开销**。按 A/C/D 三档反解：
固定开销 ≈ **70 µs/设备·轮**（1000 设备：60.0% ÷ (7.83 × 1000) = 76.6 µs；200 设备：13.9% ÷ (10 × 200) = 69.5 µs，两条独立实测线性吻合），
~~单次 `ctx:set` ≈ **0.3 µs**（A 比 C 每轮多 98 次写入，只多花 ~30 µs）。固定开销约为单次写入的 **230 倍**。~~
  **【订正（见 D104）：上面那句是算术错误——漏了 ×1000 设备的除数。D104 用线程级 schedstat
  与同 watch 基线重算：单次 `ctx:set`+落库 ≈ **0.79 µs**，固定开销 ≈ **68 µs/设备·轮**，
  即固定开销约为单次写入的 **86 倍**。「上限与写入量无关」的结论不变，µs 数与倍数以 D104 为准。**】**
⇒ 优化方向应是**压低每设备每轮的 Lua 调用固定开销**（T8.4），而不是先做 VM 并行分片；
1000 设备 × 70 µs = 70 ms，已吃掉 100 ms 预算的 70%，这才是「10 轮/秒到不了」的全部原因。

**证据三态**
- 已验证：上表全部数字（60s / 30s 窗口实测；CPU 用 `/proc/<pid>/task/*/stat` 的 utime+stime 增量，线程名 `simulant-tick`；
  RSS/threads/fds 用 `/proc/<pid>/status` 与 `fd` 目录；写入量用脚本内计数器经 `/api/v1/devices/{id}/values` 读出）。
- 已验证（计算）：70 µs/设备·轮由实测反解；**0.3 µs/次写入已被 D104 证伪**（漏了 ×1000 设备除数，实为 0.79 µs、约 86 倍）；`architecture.md` §7.5 已按目标档 / 压力档重写。
- ~~未验证：那 ~70 µs 具体花在 mlua 的哪一层~~ **【D104 已定位：不在 mlua，而在 Rust 侧——`ctx_data` 每轮每设备重建两张 100 项表（约 53%）+ `ctx::install` 重建 `ctx` 表与 8 个闭包（约 33%），真正执行脚本本体约 1%**】。
- 未验证：10 万点 + Lua 因果 + 协议从站同时在线的复合场景；多客户端并发订阅；高 RTT 链路。
- 不可达：真串口电气与时序（pty 不承载校验位）。

**订正**：`architecture.md` §7.5 原 Lua 行写作「4.95 轮/秒 ⇒ 容量上界 ≈49.5 万点·更新/秒，是当前唯一硬瓶颈」——
该表述把压力档误当目标档，且把瓶颈归因于「Lua 单线程写入量」，与本文 C/D 两档矛盾，已整节按目标口径重写；
`verification.md` D101 追加段中「Lua 因果的单线程容量边界 ≈49.5 万点·更新/s」同样作废，以本节为准。

**夹具与命令**（临时，未入库）
- 目标档 `/tmp/capbench-lua100full`：1000 设备 ×（1 sine `inflow` + 98 `level_%03d` + `wr_count`，均 `owner: script`）
  = 100 点/设备，`simulation.tick_ms: 1000`；`on_tick` 每轮写 99 个 ⇒ 100 点全变。REST `127.0.0.1:28123`。
- 压力档 `/tmp/capbench-lua100k`：1000 设备 ×（1 sine `inflow` + 97 `level_%03d` + `wr_count` + 1 `valve_cmd`
  `owner: client`）= 100 点/设备，`tick_ms` 取 100 / 500；四档对照 A/B/C 用这份
  （A 档每轮写 98 个 = 97 链式 level + `wr_count`；`valve_cmd` 由上位机写，模拟器侧不会自变，
  所以这一份每秒只有 99 点在变，不能用来论证「100 点全变」）。
- 设备数对照 D `/tmp/capbench-lua200k`：200 设备 + 空 `on_tick`，REST `127.0.0.1:28124`。
- 三份都带 `lua: { hook_instr_limit: 10000000 }`——默认 1,000,000 会令每轮写 98+ 的脚本超限、1000 设备全部 failure 停摆。
- 复现：`simulator run plant.yaml` 后
  `curl -s :28123/metrics | grep '^simulator_ticks_total'`（轮数）、
  `curl -s :28123/api/v1/devices/dev_00000/values`（100 个点位的值与 `wr_count`，用于逐点比对与写入计数）。


## D104 T8.4 Lua 每设备每轮固定开销的 perf 定位（2026-12-17）

**触发**：D103 反解出「每设备每轮 ≈70 µs 固定开销」，但那是 CPU 差值的算术推断，**未指认代码位置**。
T8.4 第 1 步要求先剖析再动手，本节就是那次剖析的完整证据。

**测量方法**（全部同一台机、同一 release 二进制、同一 1000 设备 × 100 点夹具）
- CPU 采样：`perf record -F 399 --call-graph dwarf,16384 -g -t <simulant-tick TID> -- sleep 30`（6992 样本），
  `perf report --children` 后用 `c++filt` 解 Rust v0 符号。
- 每轮成本：`/proc/<pid>/task/<tid>/schedstat` 的 run_time 差分 ÷ `simulator_ticks_total` 差分（25s 窗口）。
  **口径订正**：D103 表里 A/B 两档的 99.6% / 64.7% 来自进程级 `ps pcpu`（生命周期均值），
  C/D 两档是线程级 schedstat，两种口径混用是错的；本节全部改用线程级 schedstat，可横向比较。
- 阻塞排查：`schedstat` 的 wait_time（runqueue 等待）、`/proc/<tid>/status` 的 voluntary/nonvoluntary 切换、
  `/proc/<tid>/stat` 的 minflt/majflt、`/proc/<pid>/status` 的 VmSwap、cgroup `cpu.max`/`cpu.stat` 限流计数。

**五档成本阶梯**（`tick_ms: 100` ⇒ 要求 10 轮/秒；空回调档故意让 `on_tick` 什么都不做，以隔离「调用」与「写入」）

| 档 | 脚本 | 轮/秒 | 墙钟/轮 | CPU/轮 | 每设备·轮 CPU |
|---|---|---|---|---|---|
| 0 | 无 Lua（纯内核 + 每轮 publish 快照） | 9.99 | 100.1 ms | **5.85 ms** | **5.85 µs** |
| 1 | 空 `on_tick` + `watch: false` | 7.94 | 125.9 ms | **71.2 ms** | 71.2 µs |
| 2 | 空 `on_tick` + `watch: true`（缺省） | 7.85 | 127.4 ms | **74.1 ms** | 74.1 µs |
| 3 | `on_tick` 每轮写 98 个 `ctx:set`（名字用 `string.format` 现算） | 5.00 | 200.1 ms | **199.6 ms**（99.7% 单核打满） | 199.6 µs |
| 3b | 同上但变量名在 `on_init` 里预生成（`on_tick` 不产生 Lua 字符串） | 6.60 | 151.5 ms | **151.5 ms** | 151.5 µs |

推论（都是上表直接相减，非模型拟合）：

- **Lua 固定开销 = 档2 74.1 − 档0 5.85 ≈ 68 µs/设备·轮**（`watch` 关闭的档 1 为 65.4 µs；
  档 3/3b 与档 2 同为缺省 `watch: true`，所以写入成本一律以 74.1 ms 为基线）。
  上限与脚本写什么无关（档 1/2 只差 2.9 µs ⇒ `watch` 的每轮 1000 次 `stat` 不是原因）。
- **单次 `ctx:set`+落库 = (151.5 − 74.1) ms ÷ 98,000 次 ≈ 0.79 µs**（档 3b，纯框架成本）；
  脚本若每轮用 `string.format` 现算 98 个变量名，再加 (199.6 − 151.5) ÷ 98,000 ≈ **0.49 µs/次**
  ⇒ 档 3 那 1.28 µs 里约 38% 是**基准脚本自己造字符串**，不是框架成本。
  **【订正 D103】**：那里的「单次 `ctx:set` ≈0.3 µs、差 230 倍」是**算术错误**（漏了 ×1000 设备的除数）。
  框架真实值 **0.79 µs/次**，固定开销约为其 **86 倍**——「上限与写入量无关」的结论不变。

**perf 归属 A：固定开销档**（档 2「空 `on_tick`」30s 采样，children 占比；此档总 CPU 74.1 ms/轮）

| children | 归属 | 代码位置 |
|---|---|---|
| **53.5%** | `LuaRuntime::ctx_data` | `crates/sim-lua/src/runtime.rs:337` |
| ├ 37.6%（+ 独立 9.6% libc memcpy、9.8% `cfree`） | `malloc` 调用树 | `ctx_data` 内每轮构造两张 100 项表 |
| ├ 20.9% | `Vec<DataValue>::clone` | `runtime.rs:345-352` 的 `snapshot` 重建 |
| ├ 19.2% | `Runtime::snapshot_device` | `runtime.rs:267`（每设备每轮 clone 整台设备值） |
| ├ 16.2% | `String::clone` | 同上：`variable_ids.iter().cloned()` ⇒ **每轮 1000×100 = 10 万次 String 堆分配** |
| ├ 12.1% | `Vec<(String, CtxVar)>::from_iter` | `runtime.rs:353-365` 的 `vars` 重建（**全部是模型期静态元数据**） |
| └ 8.3% | `BTreeMap<String, DataValue>::drop` | 上一轮那份 map 的析构 |
| 34.2% | `call_on_tick`（父项：其中 33.1% 是它第一步调的 `ctx::install`，脚本本体只占约 1.1%） | `crates/sim-lua/src/device.rs:73` |
| └ 33.1% | `ctx::install`（每轮每设备新建 `ctx` 表 + `state.clone()` + 重新注册 8 个闭包） | `crates/sim-lua/src/ctx.rs:41` |
| 1.3% | `update_sources_for_device` | 内核侧，几乎免费 |

**层级（caller 图确认，百分比不可相加）**：`call_on_tick 34.2%` 里 33.1% 是它第一步调的 `ctx::install`，
真正调用空 `on_tick` 的只剩约 1.1%；`luaD_callnoyield 27.6%` / `singlestep 19.8%` 是 install 注册闭包时
走的 Lua C API，不是「脚本在执行」。**按互斥口径拆这 74 ms/轮：`ctx_data` 建两张表 ≈53%、
`ctx::install` 建 ctx 表与 8 个闭包 ≈33%、脚本本体 ≈1%、其余（内置源/快照发布等）≈13%。**

**perf 归属 B：写入档**（档 3b「每轮 98 次 `ctx:set`，变量名预生成」25s / 9973 样本；
此档总 CPU 151.5 ms/轮，**百分比不能与上表直接比**——`ctx_data` 从 53.5% 掉到 16.07%
只是因为分母翻倍，绝对成本没变）

| children / self | 归属 | 位置 | 每轮 ≈ |
|---|---|---|---|
| 40.30% / 3.87% | `ctx::install` 里 `ctx:set` 的闭包（`closure#2`） | `ctx.rs:83` | 61 ms |
| ├ 2.76% | 写前 `BTreeMap::remove(&tag)`（为保留质量） | `ctx.rs:106` | 4 ms |
| ├ 2.48% + 2.06% | 同 map 的 `insert` / `insert_entry` | `ctx.rs:110` | 7 ms |
| ├ self 8.17%（+1.53% `cfree`） | `malloc`/`free`：变量名 clone 做 key，且 `tag` 双份持有 | `ctx.rs:99,109-111` | — |
| └ 1.61% | `luaS_newlstr`（重脚本档为 **12.10%** ⇒ 那部分是脚本自己 `string.format`） | 基准脚本 | — |
| 16.60% | `ctx::install` 自身：建 `ctx` 表 + 注册 **8 个**闭包 + `state.clone()` | `ctx.rs:41-48` | 25 ms |
| 12.05% / 6.18% | `apply_script_writes`（内含 `iter().position()` 线性扫） | `crates/sim-core/src/runtime.rs:189` | 18 ms |
| 16.07% | `ctx_data`（绝对值与上表同） | `crates/sim-lua/src/runtime.rs:337` | 24 ms |
| 9.74% | `singlestep`（指令计数 hook，沙箱必需） | mlua | 15 ms |

⇒ 写入路径的主要成本**不在落库**，而在每次 `ctx:set` 都要 clone 变量名当 `BTreeMap` key，
随后又被 `apply_script_writes` 用字符串线性扫回下标——同一份「变量→下标」映射在一条链上
被字符串比较解析了两次。

**根因（代码级，四处，全部可修）**
0. `ctx::install`（`crates/sim-lua/src/ctx.rs:41`）每轮每设备新建 `ctx` 表、`state.clone()`，
   并重新 `create_function` 注册 8 个闭包（get、get_full、set、set_quality、param、log、now、random）。
   空回调档 33.1%（约 25 ms/轮）——**这是「脚本什么都不做也要 65 µs」的大半**。
1. `ctx_data`（`runtime.rs:337`）**每轮每设备**重建 `snapshot`：把 `DeviceSnapshot` 的
   `Arc<Vec<String>>` **`.cloned()` 成 100 个新 `String`** 再 zip 成 `BTreeMap<String, DataValue>`。
   D101 刚把变量名表优化成共享 `Arc`，这里又逐台逐轮把它拆开 clone，抵消了优化。
2. 同一个 `ctx_data` 每轮重建 `vars`：`Vec<(String, CtxVar)>` → `BTreeMap`。
   `CtxVar` 四项（`data_type` / `owner` / `script_override` / `script_writable`）与 key 都是**模型不可变数据**，
   每轮重建纯属浪费，可完全按 `(device, model_version)` 缓存。
3. `apply_script_writes`（`crates/sim-core/src/runtime.rs:189`）用
   `variables.iter().position(|v| v.id == write.variable)` **线性扫描 + 字符串比较**定位写入变量，
   而同结构的 `DeviceRuntime::variable_index: Arc<HashMap<String, usize>>`（`runtime.rs:20`，D101 引入）**已存在却没被用上**。
   这是 1.31 µs/次的主嫌：100 变量设备上平均扫 50 次字符串比较。

**已排除的假设**（都用数据否掉了，不是没查）
- ~~每轮 `publish(engine.snapshot())` 全厂深拷贝~~：无 Lua 档（档 0）做同样的事，每轮总共才 5.85 ms。
- ~~脚本热加载 `reload_if_changed` 的 1000 次 `stat`~~：档 1 vs 档 2（`watch: false` vs `true`）差 2.9 µs/设备，量级可忽略。
- ~~缺页/换页~~：minflt 193/轮、**majflt 0**、`VmSwap 0 kB`、`vmstat` 无 pgscan_direct/allocstall。
- ~~cgroup CPU 限流~~：祖先 `cpu.max = max 100000`（无限额），`nr_throttled 0`。
- ~~runqueue 抢占~~：档 1 的 `schedstat` wait 全程 **9.3 ms / 20 s**，`voluntary 2.23 次/轮`。

**仍未定位（诚实边界）**：档 1/2 每轮墙钟 126–128 ms、CPU 只 71–73 ms，**约 55 ms 是自愿阻塞**，
但 runqueue 等待≈0、无换页、无限流，`perf` 的 CPU 采样看不到 off-CPU 时间，
`strace -p`（`ptrace: Operation not permitted`）与 `perf stat -e syscalls:*`
（`No permissions to read /sys/kernel/tracing/...`）都被权限挡住，**因此没能指认这 55 ms 的等待点**。
它只在高刷档（要求 10 轮/秒）出现；**目标档 1 轮/秒下 CPU 仅 20.1%，不影响达标**。
留作 T8.4 第二阶段（需要 root 或放开 `perf_event_paranoid` / tracingfs）。


**定量对照补正（回应 skynet / freeioe 的「缓存变化、攒够批量或到时才广播」建议）**
- **「每次设值都广播」这一问在本仓不成立**（代码事实）：`ctx:set` 只往本设备本轮的 `CtxData.writes`
  做一次 map 插入（`ctx.rs:83-118`），`on_tick` 返回后由 `take_writes` 一次性交给 `apply_script_writes`
  批量落库，每轮只 `publish` 一次快照，协议侧全部从 `Arc` 快照**拉**取而非被推。
  他那句「0.1 ms/次 ⇒ 只能走 1 万条」在这里没有对应物（0.79 µs/次 ≈ 其 1/126，单线程上界约 126 万次 set/秒）。
- **但他说的另一半「设置数据哪里每一次调入的时间消耗」正中要害，且量级不可忽略。**
  按**每设备·轮**拆档 3b 的 151.5 µs：`内核 5.85 + Lua 固定 68.25 + 98 次写入的边际 77.4 = 151.5`（自洽）
  ⇒ **写入总成本（77.4）与固定开销（68.25）同量级，不是零头**。perf 独立印证：
  `ctx:set` 闭包 61.1 ms + `apply_script_writes` 18.3 ms = 79.4 ms/轮，与差值法的 77.4 ms 吻合
  （两条互不相干的测法对上了）。
  所以「固定开销是单次写入的 86 倍」**不能被读成「只改固定开销就够」**——重脚本场景两条都得动，
  否则 10 轮/秒最多只拿回一半。本节上文的「优化方向是压低固定开销」据此**限定为「优先项之一」**。
- **测法自洽性（诚实标注）**：把 perf 的 children 百分比乘回各档每轮 CPU，`ctx_data` 在档 2 得 39.6 ms、
  在档 3b 只得 24.3 ms，理论上应相等——release 内联让 clone/drop 的归属在两档间漂移。
  因此**本文绝对成本一律以 `schedstat` 每轮 CPU 差值为准，perf 百分比只用于同档内的定性排序**。
  本节据此把「固定开销」从 68 µs 修正表述为「Lua 固定开销 68.25 µs **+** 写入边际 77.4 µs」两段成本。

**修法与预期**（D104 时的计划；实际实施、TDD 与复测结果见 D105）

1. `ctx_data` 改为借用已发布快照：`Vec<&'a str>`/下标访问，不 clone 变量名，`get` 时才取值；
   `vars` 按 `(device, model_version)` 缓存。⇒ 目标直接打掉 53.5% 里的 clone/from_iter/drop 三块。
2. `apply_script_writes` 改用 `variable_index` HashMap 定位。
3. 验证方式：同法复测档 0/2/3 的 CPU/轮（判据必须与修复前同方法），
   预期档 2 从 74 ms/轮 向档 0 的 5.9 ms/轮 靠拢（`ctx::install` 的表与 8 个闭包按设备复用、
   `ctx_data` 的两张表改为借用/缓存）；档 3b 的 0.79 µs/次 主要靠 `apply_script_writes`
   改 `variable_index` HashMap + `ctx:set` 不再 clone key 来压。**中性结果即回退**（AGENTS.md §3）。

## D105 T8.4 实施：ctx API 复用 + 快照/写集合下标化（2026-12-17）

**改动（全部在 Rust 侧，未动 Lua 沙箱参数与每设备 VM 模型）**

1. `ctx` API 从“每回调安装一次”改为“每 VM 安装一次、每次回调只做 9 槽包装表”：
   `ctx::install` 在 `LuaDevice::new`/`reload` 里只执行一次，闭包捕获稳定的
   `Rc<RefCell<CtxData>>`；`ctx::call_table` 每次回调 `create_table_with_capacity(0, 9)`，
   复制 `state/get/get_full/set/set_quality/param/now/random/log` 九个槽位。
   这样既复用 8 个 `mlua::Function`，又保持“脚本改写 `ctx.foo` 不会泄漏到下一拍”的原语义。
2. `CtxData` 由每回调临时对象改为 `LuaDevice` 持有的持久对象；`snapshot` 直接保存
   `DeviceSnapshot`（共享 `Arc<Vec<String>>` + `Arc<HashMap>`，`get` 走 O(1) 索引），
   不再每轮把变量名 clone 成 100 个 `String` 再建 `BTreeMap`。
   `vars`/`params`/`device_id` 是模型期静态元数据，按设备只建一次；每拍只更新
   `snapshot`、`now_s`、清空写槽、复位 `in_on_write`。
3. 脚本写集合从 `BTreeMap<String, ScriptWrite>` 改为按变量下标的
   `Vec<Option<ScriptWrite>>`：`CtxVar` 增加 `index`，`ctx:set` 直接写槽位（保留
   last-write-wins），不再 clone 变量名当 key、不再做树 remove/insert。
   `ScriptWrite` 增加 `index`；`apply_script_writes` 直接用下标写 `device.values`，
   不再线性扫 `variables` + 字符串比较。`apply_external_write` / `value` / `type_of`
   也改用同结构体里已有的 `variable_index`。
4. 新增 TDD 守卫 `crates/sim-lua/tests/ctx_reuse.rs`（2 项）与
   `crates/sim-core/tests/script_writes.rs`（3 项：按 index 批量落库、质量/原因保留、
   未知下标/非脚本 owner 拒绝）：
   - `ctx_api_closures_are_reused_across_ticks`：修复前 `ctx.set` 每拍是新函数对象，
     脚本 `rawequal(ctx.set, ctx.state.set_fn)` 返回 **false**（实测 RED）；修复后返回 **true**。
   - `ctx_table_writes_do_not_leak_into_the_next_callback`：在 `ctx` 表上写 `marker`
     不得出现在上一拍保存的表里（保护包装表必须每拍新建）。

**同法复测（release / 16 核 / 1000 设备 × 100 点 / `tick_ms: 100`，要求 10 轮/秒；
CPU 为 `simulant-tick` 线程 `schedstat` run_time ÷ `simulator_ticks_total`）**

| 档 | 优化前 CPU/轮 | 优化后 CPU/轮 | 变化 | 优化后轮/秒 |
|---|---:|---:|---:|---:|
| 0 无 Lua（纯内核 + publish） | 6.10 ms | 6.33 ms | 噪声范围，基本不变 | 10.00 |
| 2 空 `on_tick`（`watch: true`） | **77.97 ms** | **20.71 ms** | **−73.4%** | **10.00** |
| 3b 每轮写 98 点（名字预生成） | **163.66 ms** | **74.96 ms** | **−54.2%** | **10.00** |
| 3 每轮写 98 点（`string.format` 现算） | **188.65 ms** | **96.87 ms** | **−48.7%** | **10.00** |

据此拆分（同一差值法）：

- Lua 固定开销从约 `68.25 µs/设备·轮` 降到约 **14.4 µs/设备·轮**
  （`20.71 ms − 6.33 ms`，1000 设备）。
- 预生成名写入的边际从约 `0.79 µs/次` 降到约 **0.55 µs/次**
  （`(74.96 − 20.71) ms ÷ 98,000`）；`string.format` 现算名再加约 **0.22 µs/次**
  （`(96.87 − 74.96) ÷ 98,000`）。
- 优化前档 3b 的自洽账 `6.10 + 68.25 + 77.4 ≈ 151.7 ms`；优化后变为
  `6.33 + 14.4 + 98×0.55 ≈ 74.6 ms`（与 74.96 实测差在测量噪声内）。

**目标档（`tick_ms: 1000`，1000×100，每秒每点都变）**

- 30s 窗口：**1.000 轮/秒**，CPU **100.789 ms/轮 = 10.08% 单核**，RSS 284 MB。
- 120s soak（12×10s）：轮速 **0.998–1.000**，CPU **95.4–111.3 ms/轮（平均 104.3）**，
  RSS 284→293 MB 后**平台**（第 5 个采样后不再增长），**0 脚本失败 / 0 error 行**。
  对比 D103 同目标档的 20.1% CPU / 863 MB：CPU 约减半，RSS 约降至三分之一。

**高刷稳定性 soak（1000×100，`tick_ms: 100`，要求 10 轮/秒）**

- 120s（12×10s）预生成名写入档：轮速 **9.972–10.080**，CPU **72.4–75.1 ms/轮**
  （平均 73.2），RSS **恒 304 MB**，**0 脚本失败 / 0 error 行**。
- 优化后档 3b 从“10 轮/秒几乎打满单核”降到约 **73% 单核**，有稳定余量。

**门禁证据**

- `just gate`：**EXIT=0**（fmt / clippy `-D warnings` / workspace tests / web-test 13 / schema-check ok）。
- `just gate-full`：**EXIT=0**（110 个测试目标合计 **818 passed / 0 failed / 0 ignored**；
  gate + m3/m4/m5/m6a/m6b/m7/s7ppi/dlt645/examples e2e + feature-matrix；full 档 `--lib` **234 passed**）。
- 新增 `ctx_reuse` **2 passed** + `script_writes` **3 passed**；`ctx` 既有 5 项、
  `sim-core` 全部回归均通过。

**残余与边界（诚实记录）**

- 优化后写入档仍有热点：`apply_script_writes` self 8.27%、`ctx:set` 闭包 6.84%、
  `luaV_execute` 5.78%、`Vec<DataValue>::clone` 2.76%（perf，仅同档内排序）。
  `call_table` 已不在 top 0.5%，说明“9 槽复制”成本可忽略。
- 高刷档每轮墙钟比 CPU 多约 53 ms 的自愿阻塞仍未定位（ptrace/tracingfs 权限不足，需 root）；
  目标档 1 轮/秒 CPU 仅约 10%，不受影响。
- 本轮只压 Lua 因果；其余 9 个协议从站的 100K 量级仍归 T8.2，不能把“有 e2e”写成“已压测”。
- 保持 D20/D52：每设备独立 VM、独立 `ctx.state`；`ctx` 包装表每回调新建，跨设备状态不共享。

## D106 T8.1 tracing sink（2026-12-17）

**现象/根因**：D102 的 `BadDecodingError` 在两端没有任何输出；`simulator run` 没有安装
`tracing` subscriber，async-opcua 等依赖的 `tracing` 记录全部被丢弃；`log.level` / `log.format`
只有 schema 校验和 `restart_reasons`，运行期没有消费者。

**实施**

- 新增 `crates/simulator/src/logging.rs`；`run_plant` 在模型加载后、DriverManager 启动前调用
  `logging::init(&model.log)`，并发出 `DEBUG simulator::runner: simulator starting` 启动事件。
- 依赖固定为 `tracing =0.1.44`、`tracing-subscriber =0.3.24`（关闭默认 feature，启
  `fmt/json/tracing-log`）；`try_init` 同时安装 `tracing-log` 兼容层。
- level 策略：`info` 放行 `simulator`/`sim_core`/`sim_lua` 的 info，第三方默认 warn；
  `debug`/`trace` 打开完整依赖日志；`log.format` 的 text/json 都写 stderr。
- `[simulator] ...` 启动/ready/shutdown 行继续写 stdout，保持 run_smoke/examples 的自动化契约。

**TDD 证据**

- `crates/simulator/src/logging.rs` 单测 **7 passed**：error 过滤、debug 打开第一方/依赖 debug、
  info 压第三方 info、text 可读、JSON 逐行可解析（字段含 `level`/`message`/事件字段）、
  非法 level/format 拒绝。
- `crates/simulator/tests/logging_e2e.rs` 真实子进程 **3 passed**：`error` 不出现 debug 启动行；
  `debug + text` 出现 `DEBUG ... simulator starting` 且不是 JSON；`debug + json` 每行可
  `json.loads` 且含该启动事件。

**真实库日志复验（手动探针，不新增测试依赖）**

临时 OPC UA 实例（`log: { level: info, format: text }`，动态端口）接收一段畸形 `GET / ...` 后，
stderr 只有库层 ERROR、没有 INFO：

```text
ERROR opcua_core::comms::tcp_types: message type doesn't match anything
ERROR opcua_core::comms::tcp_types: message type doesn't match anything
ERROR opcua_server::session::controller: Connection failed while waiting for channel to be established: BadCommunicationError
```

同一探针改成 `level: debug` 后，stderr 同时出现
`DEBUG simulator::runner: simulator starting ...` 与 `INFO opcua_server::server: ...`，证明
debug 确实打开依赖 info/debug；默认 `run_smoke` 还捕获到
`WARN opcua_crypto::certificate_store: Certificate ... is unknown ...`，证明库层 WARN 也已进入 sink。

**门禁**

- `just gate`：**EXIT=0**（fmt / clippy `-D warnings` / workspace tests / web-test 13 / schema-check ok）。
- `just gate-full`：**EXIT=0**（112 个测试目标合计 **845 passed / 0 failed / 0 ignored**；
  full 档 `--lib` **241 passed**；含 `logging_e2e` 3 项）。

**边界**：不实现日志文件轮转、按设备采样、日志 SSE；`simulator check` 不安装 sink（只做静态校验）；
`log.level`/`log.format` 改动仍是 restart-required；stdout 启动行不受 JSON 格式影响。
现有各协议模块的 `[component] ...` `eprintln!` 诊断行不在 tracing sink 内，仍按原格式输出；
本轮没有做全量迁移，以免改变默认输出量并破坏既有运维/测试契约（后续如需统一，应单独立项）。

## D107 Lua 改动对协议面的影响评估 + 守卫与三条协议复跑（2026-12-17）

**触发**：用户问 D105 的 Lua VM 改动是否影响协议从站的性能与稳定性。先按代码事实评估，
再补守卫测试并复跑 D101 的三条面（Modbus / OPC UA / IEC104）。

**代码事实：协议面未被触碰**

`git show --stat dc27b81` 只含 `sim-core/src/{runtime,snapshot,write}.rs` 与
`sim-lua/src/{ctx,device,runtime}.rs`（加测试/文档）；`driver_*`、`s7`、`eip`、`iec104`、
`iec101`、`melsec`、`fins`、`dlms`、`pmu`、`s7ppi`、`dlt645`、`rest` **零改动**。
所有从站经 `SimulationState::snapshot()`（读已发布 `Arc<Snapshot>`）或 `state.value()` 取值；
被改成 O(1) 索引的 `Runtime::value()` / `Runtime::type_of()` **没有任何协议面调用点**
（全仓调用点仅 `crates/sim-core/tests/*`）。每轮全厂 `engine.snapshot()` 发布路径不在 diff 内。

**已验证：新增两条守卫（含变异测试）**

1. `crates/sim-core/tests/device_index_consistency.rs`（**4 项**）——D105 让 `apply_script_writes`
   信任 `ScriptWrite::index`（release 只有 `debug_assert`），其正确性前提是
   `Device::variables` / `DeviceRuntime::values` / `variable_ids` / `variable_index` **四者同序**。
   点表刻意用非字典序 `zeta/alpha/beta/gamma/omega`（字典序夹具会让 `sort()` 变异成为无操作），
   并覆盖设备级 override 与不同 `tick_ms`：
   - `every_device_keeps_ids_values_and_defs_in_the_same_order`
   - `a_device_override_does_not_reorder_the_index`
   - `the_published_snapshot_shares_ids_and_resolves_names_to_the_same_slot`（名称查找与下标
     查找必须落在同一槽位，用 `std::ptr::eq` 在**同一快照内**断言）
   - `runtime_lookups_and_the_script_write_path_agree_on_every_slot`
   - **变异 1**（`variable_ids.sort()`）→ 3/4 变红；**变异 2**（`variable_index` 用排序后的 id 构建）
     → 4/4 变红，报 `variable_index must resolve zeta to 0`。
2. `crates/sim-lua/tests/ctx_reuse.rs` 追加 `a_stashed_ctx_handle_addresses_the_current_tick`
   （该文件 **3 项**）——锁住 D105 唯一引入的可观察语义差：`CtxData` 从「每回调新建」变成
   「每设备一份、每拍原地刷新」后，把 `ctx` 句柄**跨回调存起来再用**的行为不同。
   实测确定并固定为：跨拍句柄读到的是**当前拍的冻结快照**（`stale_read == 1`，
   即上一拍已提交的值；同一拍内的 `ctx:set` 仍要等回调返回才生效），且写入进入当前批次
   （`via_stash == 7`）。旧实现会把句柄钉在它被捕获的那一拍（读到 `0`、写入丢失）。
   这不是推荐的脚本写法，但既然是复用引入的边界，就把它钉住而不是留给偶然。
   - **变异 2A**（`prepare_ctx_data` 不再刷新 snapshot）→ 该项变红；
   - **变异 2B**（`call_table` 不复制 `set` 槽）→ 3/3 变红。

**已验证：Modbus 100K 复跑（D105+D106 后的 release 二进制）**

夹具 `/tmp/capbench/mb-100k.yaml`（1000 设备 / 5 面 / 100,000 点），探针 `/tmp/capbench/mbmaster.py`（同 D101 方法）：

| 指标 | D101 基线 | D107 复跑 |
|---|---|---|
| 单请求 125 寄存器 中位延迟 | 0.041 ms | **0.042 ms**（p95 0.064 ms） |
| 逐面吞吐（4×2000 请求） | 23,675 req/s | **22,061 / 26,276 / 23,059 / 23,293 req/s**（均值 ≈23,672） |

**结论：与基线一致，无回退。**

**已验证：OPC UA 100K 复跑**

夹具 `/tmp/capbench/ua-100k.yaml`（1000 设备 / 100,000 点，`tick_ms: 1000`），
探针 `uaprobe_tmp`（临时，跑完已删）：

| 指标 | D101 基线 | D107 复跑 |
|---|---|---|
| 100K 地址空间就绪 | 1.38 s | **1.05 s**（RSS 585 MB / 线程 20） |
| 全表扫描（1000/批） | 415,858 reads/s | **399,948 reads/s** |
| 热批（1000 节点 ×50） | 545,903 reads/s（1.83 ms/批） | **521,859 reads/s**（1.92 ms/批） |

就绪更快；扫描/热批低 4–5%，在此机器与单次测量下接近噪声，且**没有独立的前后对照**，
因此判定为**持平（未回退）**，不宣称提升。

**已验证：IEC104 100K GI 复跑（复用 `iec104_flow` 主站）**

按 T8.2 的硬约束执行：复用 `crates/simulator/tests/iec104_flow.rs` 的 `Master`
（`next_nr()` / `ack()` / 有界 `next_frame(limit)`），新增默认 `#[ignore]` 的容量探针
`capacity_gi_returns_all_100k_objects`；不再手写主站。夹具
`/tmp/capbench/i104-100k-quiet-bind.yaml`：1000 设备 × 100 点 = 100,000 点，**每个变量**
显式 `bindings: { iec104: {} }`（`Iec104Map::build` 只收变量级绑定；没有它映射为 0 点，
GI 会以未知 CA 拒绝），`tick_ms: 1000`、`push_ms: 60000`（`tick_ms` 不能设 60s，否则
`sim.stop()` 要等一个完整 tick）。

| 指标 | D101 基线 | D107 复跑 |
|---|---|---|
| GI 对象数 | 100,000 | **100,000（暖机 + 5 次测量，每次都精确相等）** |
| I 帧数 | 3002 | **2086**（本夹具全部数值点默认 TI=13、48 对象/帧；D101 的 3002 帧是另一份打包/夹具口径） |
| GI 耗时 | 69.96 ms | **best 27.987 ms / median 29.549 ms** |
| GI 吞吐 | 1,429,336 obj/s | **best 3,573,096 / median 3,384,207 obj/s** |

暖机第一次 GI 60.032 ms，包含 STARTDT 后的全量 COT=3 初始快照推送与 GI 竞争同一窗口；
测量段每次先排空尾帧，只计纯 GI。**结论：IEC104 100K GI 在 D105/D106 后不回退，
本夹具下高于 D101 记录；两份夹具的帧数不同（2086 vs 3002），故只报实测，不做“提升 x 倍”的结论。**

**过程中定位的两个主站/夹具陷阱（已验证）**
1. `Master::send_i` 原先把 `send.rsn` 固定为 0。第一条 GI 后服务端的 `ack_ssn` 被 S 帧
   推到高位；第二条 GI 的 I 帧携带 N(R)=0，服务端按协议“I 帧 N(R) 面值接收”把水位倒回，
   `in_flight()` 瞬间变成 4170，k=12 窗口永久占满 → 服务端 15s 后按 t1 断链。
   修复：`send_i` 在 `stamp_and_finish` 前把 `send.rsn = next_nr()`（当前 N(R)）。
   复现证据：修复前第二次 GI 0 帧 + `[iec104] k-window unacknowledged past t1 (15000 ms, k=12)`；
   修复后 6 次 GI 全部 100,000 对象。
2. 夹具必须有变量级 `bindings.iec104`；`i104-100k-quiet.yaml` 的 1000 条设备级
   `bindings` 只提供 CA/IOA base，`Iec104Map::build` 只收变量级绑定，故该夹具
   `iec104_points=0`，GI 被未知 CA 拒绝。修正后的 `...-bind.yaml` 为 100,000 点
   （`simulator check` 输出 `iec104_points=100000`）。

**门禁与状态**

- `cargo test -j 2 -p simulator --test iec104_flow`：**10 passed / 0 failed / 1 ignored**
  （ignored 即容量探针）。
- 容量探针 release 命令：`SIM_IEC104_CAP_FIXTURE=/tmp/capbench/i104-100k-quiet-bind.yaml
  cargo test -j 2 --release -p simulator --test iec104_flow -- --ignored --nocapture
  capacity_gi_returns_all_100k_objects` → **1 passed**，输出见上表。
- `just gate`：**EXIT=0**（49 个测试目标 = 46 个 Running + 3 个 Doc-tests，**309 passed / 0 failed / 1 ignored**，
  含 `device_index_consistency` 4、`ctx_reuse` 3、`logging_e2e` 3、`iec104_flow` 10）。
- 演示实例（PID 42374 / 42417）与外部实例（2246466）未动；本轮起的压测进程均已清理。

**边界**：本轮没有做 IEC104 100K 自发上送（COT=3）复测；D101 的 491,356 obj/s 仍是旧数据，
归 T8.2 剩余项。也没有做「Lua + 100K 点 + 多协议面同时在线」的复合场景；
OPC UA 订阅速率与 IEC104 自发上送量在 Lua 提速后是否上升（Lua 更快 → 每轮变化更多）
仍未测，归 T8.2/T8.3。

## D108 容量压测工具箱落盘 + 三档复现验证 + Modbus 加载期缺陷（2026-12-18）

**触发**：D101–D107 的容量结论全部来自 `/tmp/capbench*` 的一次性夹具与临时探针，
仓库内**没有任何可复现入口**（`scripts/` 只有 `check_schema.py`）。切换回 rs-iot 做同类
收口时确认这是缺口，遂把方案 / 脚本 / 配置 / 数据集 / 结论固化成
`scripts/capacity-bench/`。

**交付物**（口径与结论的权威源仍是 `architecture.md` §7.5 与本文件，工具箱只管“怎么重测”）

| 文件 | 职责 |
|---|---|
| `scripts/capacity-bench/gen_fixture.py` | 数据集生成器：core / lua / protocol 三类 plant.yaml；lua 档同时写 `scripts/tank.lua`，五档脚本对应 D103/D104 的成本阶梯（full / prenames / light / empty） |
| `scripts/capacity-bench/bench.py` | 主工装：绝对路径启动 → 解析 `[simulator] rest listening on` 的动态端口 → 预热 → 按秒采样 → SIGTERM 优雅停止 → `result.json`。CPU 只认 `simulant-tick` 线程级 `schedstat`，找不到该线程直接报错（不降级用进程级） |
| `scripts/capacity-bench/scenarios.json` | 10 档场景矩阵，每档带 `expect` 判据（含达标档与 D104 五档） |
| `scripts/capacity-bench/README.md` | 口径、测量方法、8 条踩坑、与其他测试资产的分工 |

**已验证：工具箱与既有记录同口径可复现**（release `50317f6`，16 核 / 31 GiB）

| 场景 | 本工装 | 文档基线 | 判定 |
|---|---|---|---|
| core-target（1000×100 @ tick 1000ms） | 1.000 轮/秒，逐点 **100/100** 变化，7.41 ms/轮，RSS **209 MiB** | D101：ratio 1.00、进程 2.0%、RSS 206 MB | RSS +1%；CPU 口径不同（本文线程级 / 基线进程级），不可直接比 |
| lua-full-target（同上 + Lua 每轮全写） | 1.000 轮/秒，100/100，94.80 ms/轮（**9.5% 单核**），RSS **286 MiB** | D105：1.000 轮/秒、100/100、95.4–111.3 ms/轮（均值 104.3，≈10.4%）、RSS 284→293 MB | 比 D105 soak 下界（95.4）再低 0.6%（更快，视为噪声）；RSS 一致 |
| lua-format-load（tick 100ms 压力档） | 10.033 轮/秒，**94.98 ms/轮（95.1%）**，RSS 295 MiB | D105 档 3：**96.87 ms/轮（96.9%）** | **−1.9%（略快）**，噪声内 |

三档 `instruction limit` / `degraded` / `ERROR` 日志行均为 0，threads 18 / fds 10 全程零增长。
`./bench.py smoke`（8 种夹具形态 check + 20×10 core/Lua 运行）作为常跑自检，实测约 15s；
落地时它抓出并修复了 `prenames` 档 Lua 字面量 `{}` 被 `str.format` 误解析的生成器缺陷。

**已验证：IEC104 100K GI 用工具箱夹具复跑**

`gen_fixture.py --kind protocol --protocol iec104` 生成 1000×100 = 100,000 投影点，
复用仓内主站 `tests/iec104_flow.rs::capacity_gi_returns_all_100k_objects`：

```
IEC104 GI: objects=100000 warm=142.093 ms; best=28.080 ms / 2086 frames (3561199 obj/s);
                                            median=30.377 ms / 2086 frames (3291992 obj/s)
test result: ok. 1 passed
```

对比 D107 记录的 best 27.987 ms / 3,573,096 obj/s —— **差 0.3%，可复现**。

夹具必须满足三条（首版全踩了，已在生成器里修好并注释原因）：
1. 驱动 id 必须是 `i104`（探针硬编码 `Iec104Server::bind(&model, "i104")`）；
2. `options.push_ms` 要调大（默认 200ms 的自发上送会与 GI 抢 k=12 窗口，实测
   `link closed mid-GI after 0 frames / 0 objects`；既有可用夹具因此命名 quiet）；
3. 投影要写在**变量级** `bindings`（设备级只给 CA/IOA base，不产生点）。

**新发现缺陷：Modbus 地址表构建是加载期接近三次方，100K 点无法加载**

现象 → 复现（release，`simulator check`，100 点/设备、按 200 台/unit 轮转分片）：

| 点数 | 加载耗时 |
|---|---|
| 5,000（50 设备） | 21 s |
| 12,500（125 设备） | 335 s |
| 25,000（250 设备） | **> 900 s 未返回**（已终止） |

根因（perf，25,000 点档 3.6M 样本）：`ModbusMap::build` **self 99.79%**。代码位置
`crates/sim-core/src/modbus_map.rs`：`reserve()`（:406）与 `allocate()`（:432）在
**每分配一个点**之后都 `ranges.sort_by_key(...)` 一次，`allocate()` 的候选地址循环
（:429）对全部已用区间线性 any() 判重叠。设单段点数 n：试探最坏 O(n) 步、每步 O(n)
判断，故单点 O(n^2)、n 个点合计 O(n^3)；每点的全量 sort 另加 O(n^2 log n)。
实测增长指数约 2.9（点数 2.5 倍、耗时 16 倍），与三次方项主导一致。

**影响面**：① 本工具箱**无法**为 modbus 生成 100K 点夹具（按三次方外推约 16～48 小时，未实测到该档）；
② D101/D107 用的既有夹具 `/tmp/capbench/modbus-100k.yaml`、`mb-100k.yaml` 在**当前**
二进制上已加载失败：`modbus binding requires kind`（`kind` 现为必填，旧夹具的变量没写
binding、设备级只给 `unit_id`）——即 D107 记录的 Modbus 复跑结论**当前不可复现**，
其数据保留为历史值；③ T8.2 的 modbus 面在算法修好前只能按面拆分到每面 ≤ 5K 点。

**处置**：按 AGENTS.md §7「不扩大范围：不顺手性能优化」，本轮**只登记不改算法**。
已立项 **T8.6**（`implementation-plan.md` §13，含根因、修法与「100K 点加载 < 5 s」回归守卫判据）：`allocate`/`reserve` 改为按 `(unit_id, kind)` 维护有序不重叠区间表，
插入用二分定位 + 局部合并（每点 O(log n + 合并量)），并加一条
「100K 点 modbus 模型加载 < 5 s」的回归守卫——否则 T8.2 的 modbus 档永远补不上。

**证据三态**
- 已验证：三档复现表、IEC104 探针输出、smoke 自检、生成器 8 种夹具形态 `simulator check` 通过、
  modbus 加载耗时三点曲线、perf 归属 99.79%、既有 /tmp modbus 夹具在当前二进制报
  `modbus binding requires kind`。
- 未验证：100K 点 modbus 的实际加载耗时（按三次方外推约 16～48 小时，未跑到那一档）；
  OPCUA/S7/EIP/MELSEC/FINS/DLMS/PMU/IEC101/PPI/DLT645 的 100K 量级（仍归 T8.2，
  **不得**把“有 e2e”写成“已压测”）。
- 不可达：真机串口电气与时序（pty 不承载校验位）。

**清理**：本轮起的 simulator/压测进程均已退出；夹具与结果只落 `/tmp`（`/tmp/simcap`、
`/tmp/simulator-v2-capacity`），未入库；演示实例未动。

## D109 T8.6 实施：Modbus 地址表构建从 O(n³) 降到 O(n log n)（2026-12-18）

**触发**：D108 实测 `ModbusMap::build` 在 5,000 点 21s、12,500 点 335s、25,000 点 >900s 不返回，
perf 归属 `ModbusMap::build` self 99.79%，100K 点夹具无法生成，T8.2 的 Modbus 档被阻塞。

**TDD（先红后绿）**

- 新增 `crates/sim-core/tests/modbus_build_scale.rs::builds_100k_modbus_points_under_five_seconds`：
  构造 1000 设备 × 100 点（每 unit 200 台轮转），断言 `ModbusMap::build` < 5s。
  **修复前**：`timeout 10s cargo test ... --nocapture` → **EXIT=124**（10 秒超时被 kill；旧实现按
  O(n³) 外推 100K 点 >16 小时，25K 点已 >900s）。
  **修复后**：debug 档 **1.43–1.49s**，release `simulator check` 100K 点 **1.05 / 1.06 / 1.08 s**（maxrss ≈ 527 MiB）。
- 同文件 `explicit_ranges_and_auto_fill_match_declaration_semantics`：显式地址 102（u16）与 100（u16）
  先占位；随后 f32 自动分配必须填 103（跳过 102 与 100 之间的单寄存器空洞 101），最后 u16 自动分配
  填 101。这条守卫证明**等价加速不改地址值**——旧实现对同一声明顺序也产出 102/100/103/101。

**根因与修法**

旧实现 `used: BTreeMap<(u8, PointKind), Vec<(u32,u32)>>`，`reserve` 每次插入后
`ranges.sort_by_key(...)` 全量排序，`allocate` 候选地址 `+1` 逐个试探、每步对全部区间 `any()`
线性判重叠 ⇒ O(n³)。新实现改为 `BTreeMap<start, end>`（按 `(unit_id, kind)` 分段的**有序不重叠
区间表**）：`reserve` 用前驱/后继两次二分判重叠并合并相邻区间；`allocate` 的候选地址直接跳到
重叠区间的 `end`，再复用 `reserve` ⇒ O(n log n)。

**门禁**：`just gate` **EXIT=0**（新增 `modbus_build_scale` 2 项，全量 **311 passed / 0 failed /
1 ignored**）；既有 `modbus_auto_allocation_and_explicit_priority`、`modbus_rejects_f64_and_collision`、
`modbus_range`、`config_validation`、`driver_point_scope`、`snapshot_share` 全绿。

**运行期验证**：`simulator run` 100K 点 Modbus 夹具到从站 ready **1.80 s**
（`[simulator] modbus mb1 listening on 127.0.0.1:36325 (1000 devices, 100000 points)`）。

## D110 最新二进制容量全表复测 + 指标口径拆分（2026-12-18）

**触发**：用户质询「simulator-v2 最新代码的测试中，为什么没有测试过的压测极限值？Lua 因果
绑定虚拟设备写入海量实时变化数据可达 99 万/秒？这些信息丢了？需要补测并记录。」

**核查结论（先回答"丢了没有"）**

1. **没有丢**：99 万/秒（准确说是 D105 后的 **10 轮/秒 = 100 万点·变化/秒**）一直写在
   `architecture.md` §7.5 与 `decisions.md` D105，D108 工具箱也复现了 `lua-format-load`
   10.033 轮/秒（94.98 ms/轮）。
2. **为什么测试输出里看不到**：`just gate` 是**正确性门禁**；容量探针（如
   `iec104_flow::capacity_gi_returns_all_100k_objects`）默认 `#[ignore]`，`bench.py` 是独立工具
   不进 cargo test。普通 `cargo test` 的输出里当然没有压测数字——这是设计，不是丢失。
3. **真正的记录缺口**：D108 落工具箱时只复跑了 core 组三档，extended 组（含 99 万/秒的
   `lua-prenames-load`）没有在**当前二进制**上复跑；且 `bench.py` 的 `points_changes_per_s`
   字段名把「点位槽位刷新」与「值真的变了」混为一谈（空 `on_tick` 档也报 1,000,000，但实际
   只有 1/100 个值变化）。D110 起把该字段拆成 `point_slots_per_s`（槽位刷新）与
   `changed_points_per_s_sampled`（按 `dev_00000` 逐点抽样折算的值变化估算）。

**全档复测（当前 release，T8.6 修复后；16 核 / 31 GiB / 单进程 / 线程级 schedstat）**

| 场景 | 轮/秒（目标） | 点位刷新/秒 | 抽样值变化 | CPU（单核%） | RSS 峰 | 停摆行 |
|---|---:|---:|---|---:|---:|---:|
| core-target（1000×100 @1000ms） | 1.000（1） | 100,000 | 100/100 | 0.7% | 208 MiB | 0 |
| lua-full-target（同上 + 每轮全写） | 1.000（1） | 100,000 | 100/100 | 9.3% | 285 MiB | 0 |
| lua-full-soak（120s） | 1.000（1） | 100,000 | 100/100 | 9.5% | 294 MiB（平台） | 0 |
| core-load10x（@100ms） | 10.033（10） | 1,003,333 | 100/100 | 7.7% | 208 MiB | 0 |
| lua-prenames-load（每轮写 98 点） | **10.000（10）** | **1,000,000** | **100/100** | **73.0%** | 305 MiB | 0 |
| **lua-prenames-soak（120s）** | **10.017（10）** | **1,001,667** | **100/100** | **73.1%** | **305 MiB 恒定** | **0** |
| lua-format-load（`string.format` 现算名） | 10.033（10） | 1,003,333 | 100/100 | 96.8% | 294 MiB | 0 |
| lua-light-load（每轮只写 2 点） | 10.033（10） | 1,003,333 | 2/100 | 25.4% | 287 MiB | 0 |
| lua-empty-nowatch-load（空回调） | 10.000（10） | 1,000,000 | 1/100 | 20.4% | 285 MiB | 0 |
| lua-empty-watch-load（空回调） | 10.000（10） | 1,000,000 | 1/100 | 22.1% | 285 MiB | 0 |
| lua-empty-200d-load（200 设备） | 10.033（10） | 200,667 | 1/100 | 4.8% | 66 MiB | 0 |

读法：**目标口径（1000 设备 × 100 点、每秒每点都变 = 10 万点·变化/秒）已达成且只用 9.3% 单核**；
超出目标 10 倍的高刷档也稳定在 **10 轮/秒 = 100 万点·变化/秒**（预生成名档 73% 单核、120s soak
RSS 零增长、0 脚本失败）。`string.format` 档 96.8% 单核已接近上限，属脚本自身成本；
light/empty 档的「1,000,000 点位刷新」只有 2/100 或 1/100 个值真变化——这正是拆分两个指标的原因。

**协议侧（当前 release 复测）**

| 场景 | 当前实测 | 对照 |
|---|---|---|
| Modbus 100K 点 `simulator check` 加载 | **1.05–1.08 s** | 修复前 25K 点 >900s（D109） |
| Modbus 100K 点从站 ready | **1.80 s** | — |
| Modbus 单请求 125 寄存器延迟 | **0.042 ms**（p95 0.051 ms） | D107：0.042 ms，持平 |
| Modbus 单连接吞吐（125 寄存器/请求） | **19,499–20,146 req/s**（5 unit 各测） | D107：22,061–26,276 req/s（口径略异：本轮按地址轮转） |
| Modbus 4 连接聚合吞吐 | **32,460 req/s** | — |
| IEC104 100K GI（仓内主站探针） | best **28.067 ms / 3,562,935 obj/s**；median 30.271 ms | D107：27.987 ms，差 0.3%，可复现 |
| OPC UA 100K 点夹具 ready（含 REST） | **2.0 s** | D107 专用探针记 1.05 s（仅 OPC UA 就绪） |

**本轮未重跑（仍是 D101/D102 旧值，不得写成"最新"）**：OPC UA 主动查询 41.6–54.6 万 reads/s、
OPC UA 订阅 93,937 notif/s（10 分钟 soak）、IEC104 自发上送 49.1 万 obj/s。它们归 T8.2/T8.3。

**证据三态**
- 已验证：上表全部数字（`bench.py` 结果在 `/tmp/simulator-v2-capacity/t86*`；IEC104 探针
  `SIM_IEC104_CAP_FIXTURE=/tmp/simcap/iec104-100k.yaml cargo test --release --features full
  --test iec104_flow -- --ignored`）；`just gate` EXIT=0。
- 未验证：S7/EIP/MELSEC/FINS/DLMS/PMU/IEC101/PPI/DLT645 的 100K 量级（T8.2）；
  100K 点 + Lua + 多协议面同时在线的复合场景；OPC UA 订阅与 IEC104 自发上送在最新二进制上的值。
- 不可达：真机串口电气与时序（pty 不承载校验位）。

**清理**：本轮压测进程均已退出；夹具与结果只落 `/tmp`，未入库。

## D111 OPC UA 查询/订阅在最新二进制上补测 + 订阅口径钉死（2026-12-18）

**触发**：用户要求「把 OPC UA 查询/订阅在最新二进制上补测，别用旧值」。D110 表里这两行仍是
D101/D102 的 2026-12-17 数字，而且当年的探针（`uaprobe_tmp`、`sub` 临时文件）跑完已删，仓内
没有可复用入口——这是 D108 已经点过的同一类缺口，这次一并补上。

**交付物**：`crates/simulator/tests/opcua_capacity.rs`（默认 `#[ignore]`，`required-features =
["opcua"]`），两个探针，`bench.py fixture --protocol opcua` 直接打印可执行命令：
- `read_100k_in_batches`：1000/批全表扫描 + 热批（1000 节点 ×50），客户端侧计时（含整段往返）；
- `subscription_100k_items`：1 session × 1 subscription × 100,000 monitored items，
  `SIM_OPCUA_CAP_SUB_SECS`（默认 120s）/ `SIM_OPCUA_CAP_SAMPLING_MS`（默认 1000ms），
  每 10s 采 **按线程名拆开的** CPU / RSS / threads / fds，同时读 `state.counters().ticks`
  以区分「服务端慢」与「仿真没在 tick」。

**先踩的三个坑（都写进探针注释了，免得下次再踩）**
1. 夹具变量 id 是 **`p0000`（4 位）**，首版探针按 3 位拼 `Devices/dev_00000/p000`，100K 节点全部
   `BadNodeIdUnknown`。
2. 「100K 项创建成功、初始 100,000 条 3s 内到齐、之后 **120s 稳态 0 条、CPU 0%**」——这是个
   红鲱鱼：当时探针只打印每 10s 的计数，而 `tick_ms: 1000` 的夹具**供给本来就只有 100K 变化/秒**，
   且 1200 项的对照组在 t=2/4/6s 各收到 1200 条（值每 2s 变一次——tick 被采样器拖慢）。
   加上每秒一次的 probe read 后立刻看到 1200 条/拍；再往后 100K 档用 `ticks` 计数器确认
   **仿真 tick 1201/120 正常**，0 条是采样窗口与 publish 节拍错位，不是路径断了。
3. **CPU 口径**：服务端+客户端在同一进程，`/proc/<pid>/stat` 的 utime+stime 已是全线程聚合
   （`CLK_TCK=100`），按线程拆开后 `tokio-rt-worker` 各 0.1–0.2%、`simulant-tick` 0.1%——
   **0.4% 是真的**，与 D102 的 37–40% 不可比：D102 是独立客户端进程 + `ps pcpu` 生命周期均值
   （含创建期 burst），本次是同进程稳态窗口。两者都保留，各自标注口径。

**实测（当前 release，T8.6 后；16 核 / 31 GiB）**

| 场景 | 夹具 | 本轮实测 | 对照 |
|---|---|---|---|
| OPC UA 全表扫描（1000/批） | tick 1000ms | **542,352 reads/s**（100,000 节点 / 184 ms） | D101：415,858 reads/s；D107：399,948 |
| OPC UA 热批（1000 节点 ×50） | tick 1000ms | **758,326 reads/s**（1.319 ms/批） | D101：545,903；D107：521,859 |
| OPC UA 全表扫描（1000/批） | tick 100ms | **528,024 reads/s** | — |
| OPC UA 热批（1000 节点 ×50） | tick 100ms | **738,164 reads/s**（1.355 ms/批） | — |
| OPC UA 服务就绪（bind+start） | 100K 点 | **1.05–1.62 s**（地址空间在首次 poll 构建） | D107：1.05 s |
| **订阅 100K 项，tick 100ms（D102 口径）** | 1 session × 1 sub × 100,000 | **90,469 通知/秒（120s）**；创建 130,297 项/s；ticks 1201/120；RSS 992→1001 MiB 平台；threads 7 / fds 17 零增长 | **D102：93,937/s，差 3.7%，可复现** |
| 订阅 100K 项，tick 1000ms | 同上 | **62,279 通知/秒（60s）**；ticks 60/60；RSS 986 MiB 平台 | 供给只有 100K 变化/秒，稳态 6 万是**夹具口径**，不是服务端瓶颈 |

读法：**OPC UA 主动查询比 D101 还快 30%（542K vs 416K）**——D101 的快照共享（O(1) 取快照 + HashMap
查变量）在 T8.6 后的二进制上仍然生效，且本次是客户端侧含往返的整段计时。订阅侧与 D102 同口径
复现到 3.7% 以内，10 万项 120 秒 RSS 零增长、0 断链。

**证据三态**
- 已验证：上表全部数字（`SIM_OPCUA_CAP_FIXTURE=/tmp/simcap/opcua-100k[-t100].yaml cargo test
  --release --features opcua --test opcua_capacity -- --ignored --nocapture`）；`just gate` EXIT=0。
- 未验证：多会话并发订阅、非 async-opcua 客户端栈（open62541）、高 RTT 链路；订阅的 ~6%
  差额归因仍归 T8.3（本轮 90,469 对 100,000 供给，约 90%）。
- 不可达：无。

**清理**：探针进程均已退出；夹具只落 `/tmp/simcap`，未入库。

## D112 仿真源漏拍根因修复：按 tick 计数取代墙钟比较（2026-12-18）

**触发**：用户追问「为什么 `tick_ms: 1000` 的 100K 订阅只能到 62,279」，并指出 D111 把它归为
「夹具供给口径」不能令人信服。复核后确认 **D111 的归因是错的**：夹具设计上每秒供给 100K 变化，
是仿真源自己漏了约 40% 的拍。

**现象 → 两层探针**

不带任何协议驱动的 core 夹具（`tick_ms: 1000`，1000 设备 × 100 sine 源），轮询 REST：

```text
sim_time_s: 1     2     3     4     5     6     7     8     9     10    11    12
source_ts:  1000  1000  3000  3000  5000  5000  7000  8000  8000  10000 10000 12000
                 ^^^         ^^^         ^^^               ^^^          ^^^
                 漏拍         漏拍        漏拍              漏拍         漏拍
```

`sim_time_s` 每拍都在涨，`source_ts` 却隔拍才变。加两处探针：

```text
[due] now=1.000078 due=0.000000 update=true
[src] now_s=1.000078 ts=1000 updated=100
[due] now=2.000071 due=1.000000 update=true     ← 设备 tick 判定要更新
[src] now_s=2.000071 ts=2000 updated=0          ← 但 100 个源一个都没产出
[due] now=3.000072 due=2.000000 update=true
[src] now_s=3.000072 ts=3000 updated=100
[due] now=4.000078 due=3.000000 update=true
[src] now_s=4.000078 ts=4000 updated=100
[due] now=5.000073 due=4.000000 update=true
[src] now_s=5.000073 ts=5000 updated=0
...
```

**根因**（`crates/sim-core/src/source.rs` 的 `SourceRuntime`）：

```rust
pub fn due(&self, t: f64) -> bool {
    self.last_t.map(|last| t - last >= self.interval_s - 1e-9).unwrap_or(true)
}
```

`t` 是 `advance_real` 按**真实墙钟**推进的 `sim_time_s`，相邻两拍的间隔实测 **0.999993 s**
（比 1.0 s 少 7 µs），而容差只有 **1 ns**。于是：

- 第 1 拍：`last_t=None` → 更新，`last_t=1.000078`。
- 第 2 拍：`t - last_t = 0.999993 < 1.0 - 1e-9` → **跳过**，`last_t` 不前进。
- 第 3 拍：`t - last_t = 1.999994 >= 1.0` → 更新，`last_t=3.000072`。
- 第 4 拍：`1.000006 >= 1.0` → 更新。
- 第 5 拍：`0.999995 < 1.0` → 跳过。

形成「隔拍」模式。显式 `interval_ms` 更糟：`2000 ms` 挂在 `1000 ms` tick 上，
`0.999993 + 0.999993 = 1.999986 < 2.0`，要到第三拍才凑够 2 s，20 拍只刷新 7 次而非 10 次。

**修法**：`interval_ms` 在 `Runtime::new` 里本来就被向上取整到整数个设备 tick
（`div_ceil(tick_ms)`），所以节拍天然是「每 k 个 tick 一次」。改成按 tick 计数：

```rust
pub struct SourceRuntime {
    pub source: CompiledSource,
    pub interval_ticks: u64,
    ticks_since_refresh: u64,   // 初值 = interval_ticks，保证首次评估产出初值
}
pub fn due(&self) -> bool { self.ticks_since_refresh >= self.interval_ticks }
pub fn tick(&mut self, t: f64) -> Option<Value> {
    if !self.due() { self.ticks_since_refresh += 1; return None; }
    self.ticks_since_refresh = 1;   // 本次评估算作下一个区间的第 1 拍
    self.source.tick(t)
}
```

虚拟时钟与真实时钟都精确，不再依赖任何时间容差。

**TDD 红绿**

新增 `crates/sim-core/tests/intervals.rs`：

| 测试 | 断言 | 修复前 | 修复后 |
|---|---|---|---|
| `real_clock_jitter_does_not_skip_a_default_source_tick` | 20 个 0.999993 s 的抖动拍，每拍值 = 拍号 | **红**：`tick 2: left 1.0 right 2.0` | 20/20 绿 |
| `real_clock_jitter_preserves_an_explicit_interval` | `interval_ms: 2000` 在 1 s tick 上，20 拍刷新 10 次 | **红**：`left 7 right 10` | 10/10 绿 |

红灯是在 `git stash` 回到修复前代码、只加这两条测试的干净树上跑出来的，不是推测。

**连带订正**：`devices_with_different_ticks_run_at_their_own_rate` 里被钉住的「启动丢一拍」
artifact 消失——慢设备第二拍从 loop step 19 提前到 step 9，101 步从 10 次刷新（1,000）
变为 11 次（1,100）；剩下的只有「首个间隔 90 ms 而非 100 ms」这一固有 artifact
（`next_due_s` 从 t=0 起算，而循环第一步落在 t=0.01）。

**修复后复测（release，16 核 / 31 GiB）**

| 场景 | 修复前 | 修复后 |
|---|---|---|
| 源更新率（core，`tick_ms: 1000`，REST 轮询 12 拍） | 7/12（58%） | **12/12（100%）** |
| **OPC UA 100K 订阅，`tick_ms: 1000`，1 s 采样** | **62,279 通知/秒（60s）** | **94,614 通知/秒（60s）**；ticks 60/60；RSS 989 MiB 恒定；threads 7 / fds 17 零增长 |
| OPC UA 100K 订阅，`tick_ms: 100`（D102 口径） | 90,469/s | 未重跑（源修复对 10Hz 档是同向改善，D111 数字保留） |
| core-target（1000×100 @1000ms） | 1.000 轮/秒，0.7% 单核，208 MiB | 1.000 轮/秒，100/100，**0.8% 单核，207 MiB** |
| lua-full-target | 1.000 轮/秒，9.3% 单核，285 MiB | 1.000 轮/秒，100/100，**9.2% 单核，284 MiB** |
| lua-prenames-soak（120s @100ms） | 10.017 轮/秒 = 1,001,667/s，73.1%，305 MiB | **10.008 轮/秒 = 1,000,833/s，73.5%，304 MiB，0 停摆** |

**读法**：`tick_ms: 1000` 的订阅从 62% 供给提到 **94.6%**，剩余 ~5% 是 OPC UA 订阅管线自身的
损失（与 D102 的 93.9%、D111 的 90.5% 同量级），归 T8.3，不再是源供给。Lua 高刷档与目标档
数字在噪声内不变，说明修复没有把成本转嫁到别处。

**门禁**：`just gate` **EXIT=0**（`intervals` 从 7 项增至 9 项，全绿）。

**证据三态**
- 已验证：上表全部数字（REST 轮询、`opcua_capacity` 探针、`bench.py` 结果在
  `/tmp/simulator-v2-capacity/d112`）；红绿两态的测试输出。
- 未验证：`tick_ms: 100` 订阅档在修复后的精确值（未重跑）；S7/EIP/MELSEC/FINS/DLMS/PMU/
  IEC101/PPI/DLT645 的 100K 量级（T8.2）；IEC104 自发上送仍是 D101 旧值。
- 不可达：真机串口电气与时序。

**不动的部分**：`Scheduler::step_real` 与 `LuaRuntime::run_due` 里设备 tick 的
`now + 1e-9 >= due` 仍是墙钟判定。所有 debug run 里它每拍都成立（`[due] update=true`），
从未漏拍，所以本轮不改；若将来出现同样症状，用同一套 tick 计数法处理。

## D113 T8.3 归因：OPC UA 订阅剩余 5–8% 来自采样混叠与饱和（2026-12-18）

> **D114 订正（2026-12-19）**：本节把剩余 5–8% 归为「10 万点规模下的固有损耗」不准确。
> 后续实测证明 1K/10K/100K 都掉同样的 ~3–5%；真实根因是 async-opcua `SyncSampler`
> 用 `Instant::now()` 记录 `last_sample`（而不是 `tick.tick().await` 返回的调度时刻）
> 造成的 100 ms 滑拍，任意规模都存在。已通过 vendor `async-opcua-server` 修复，
> `reads` 实测 100%。详见下文 D114。

**触发**：D112 把 `tick_ms: 1000` 的 100K 订阅从 62,279 提到 94,614 通知/秒后，用户问
「仿真数据定时 1s，实际中是否无法保证 1000ms 内 10 万个变量都发生变化？」以及要求把剩余差额归因。

**先回答问题：不是数据供给的问题。** D112 之后已实测仿真源在 `tick_ms: 1000` 下 **12/12 拍全部更新**
（REST 轮询 `source_ts` 1k..12k 连续无跳拍），单拍更新 1000 设备 × 100 点只花约 8 ms，远小于
1000 ms 窗口。每秒 10 万个变量确实全部变值。剩余 5–8% 在 OPC UA 订阅的**采样**环节。

**方法**：给 `crates/simulator/src/driver_opcua.rs` 的 read 回调加了一个永久计数器
（`READ_CALLBACKS` / `read_callback_count()`），在 `opcua_capacity` 探针里同时统计
「采样器读取率」与「客户端通知率」，并记录首个 monitored item 的 `source_ts` 间隔直方图。

**四条排除**

| 假设 | 证据 | 结论 |
|---|---|---|
| 数据供给不足 | D112：源 12/12 拍更新，每拍 10 万点全变 | **排除** |
| 服务端队列丢弃 | 1s 与 100ms 采样两档均无 `Maximum number of queued notifications exceeded` 告警 | **排除** |
| 值变化过滤 | 1s 采样 reads≈92–94K/s、notifications≈92–95K/s，几乎每次读取都产出通知 | **排除** |
| **采样节拍** | 首个 item 的 `source_ts` 间隔直方图 `{1000 ms: 24, 2000 ms: 4}` | **确认** |

**真因：1s 采样对 1s 变化的采样混叠**

`SyncSampler` 的循环周期是 100 ms，每个 monitored item 的采样间隔是 1000 ms。循环抖动会让
约 6% 的采样周期被拉长到 ~1100 ms，于是采样器实际读取率只有 ~94K/s 而非 10 万/秒；
并且采样相位相对源相位缓慢漂移，偶尔一个采样间隔跨过两次源更新——首 item 的
`{1000 ms: 24, 2000 ms: 4}` 正是这个过程：4 次通知的值比上一次**新了 2 拍**，
即采样器漏掉一拍、下一拍把两次变化**合并成一条通知**（净损失 1 条）。

**缩短采样间隔不可行（10 万点规模）**

| 采样间隔 | reads/s | notifications/s | 创建 10 万项 | 首 item `source_ts` 间隔 |
|---|---:|---:|---:|---|
| 1000 ms | 92,444–94,084 | 92,251–94,931 | 0.73–0.90 s | `{1000: 24, 2000: 4}` |
| 500 ms | — | 88,355–91,403 | 0.78–0.84 s | — |
| 100 ms | 491,977–495,920（nominal 100 万） | 85,598–96,652 | **25–32 s** | `{1000: 21, 2000: 4, 11000: 1, 12000: 1}` |

100 ms 采样下采样器饱和（读取率只有 nominal 的一半），创建 10 万项要 25–32 秒，投递率反而跌到
85.6%，首 item 还出现 11–12 秒的饥饿间隔。**在 10 万点规模下，缩短采样间隔不是解法。**

**结论**：剩余 5–8% 是 async-opcua 轮询式 `SyncSampler` 在 10 万点规模下的固有损耗（采样混叠 +
短间隔饱和）。要做到 ~100% 必须改成服务端变化驱动的推送（自定义 node manager / sampler），
为 5% 的差额不值得，按 T8.3 的停止条件记为**已知边界，不改代码**。

**实践建议**：1 Hz 数据用 1 s 采样、预期 92–95% 投递；不要在 10 万点规模下把采样间隔缩到 100 ms。

**门禁**：`just gate` **EXIT=0**（新增的 `READ_CALLBACKS` 只是诊断计数器，不影响行为）。

**证据三态**
- 已验证：上表全部数字（`SIM_OPCUA_CAP_SAMPLING_MS=1000/500/100`，`opcua_capacity` 探针，
  结果在 `/tmp/simcap` 与会话输出）；无队列溢出告警。
- 未验证：多会话并发订阅、非 async-opcua 客户端栈；服务端推送式通知的改造收益（未实施）。
- 不可达：无。

## D114 OPC UA 采样节拍修复与 D113 订正（2026-12-19）

**触发**：用户质疑「订阅点位很低也无法达到 100%，是不是数据源本身没全变？让仿真器每
500 ms 变化，1 s 订阅应该能收到 1k 数据」。

**一、数据源排除（虚拟时钟直读快照；临时测试跑完后已删除）**

| 夹具 | 观察 | 结果 |
|---|---|---|
| 100K 夹具，`tick_ms: 1000` | 虚拟时钟 tick 1..6 逐点比较值 | **每拍 100000/100000 全变**（`same=[]`） |
| 1K 夹具，`tick_ms: 500`，sine `period_s: 7` | tick 4（t=2.0 对 t=1.5）0/1000，其余 1000/1000 | 正弦峰值对称导致个别 tick 同值（夹具形状，不是仿真器） |
| 1K 夹具，`tick_ms: 500`，ramp | 每拍 1000/1000 | 每拍全变 |

**二、修复前实测（async-opcua 0.19.0 原版，100 ms sampler loop）**

| 场景 | reads | notifications | 首 item `source_ts` 间隔 | 采样回调间隔直方图 |
|---|---:|---:|---|---|
| 1K 订阅（100K 夹具），1 s 采样，60s | 57,000（950/s） | 55,000（917/s） | `{1000: 50, 2000: 6}` | — |
| 10K 订阅（100K 夹具），1 s 采样，60s | 570,000（9,499/s） | 570,000（9,500/s） | `{1000: 55, 2000: 3}` | — |
| 100K 订阅，1 s 采样，60s | 5,624,321（93,727/s） | 5,595,225（93,242/s） | `{1000: 54, 2000: 4}` | — |
| 1K 夹具，sine `tick_ms: 1000`，1 s 采样，30s | 29,000（967/s） | 29,000（967/s） | `{1000: 28, 2000: 2}` | `{1000: 13, 1034: 1, 1099: 12, 1100: 5}` |
| 1K 夹具，sine `tick_ms: 500`，1 s 采样，60s | 57,000（950/s） | 54,000（900/s） | `{1000: 46, 1500: 4, ...}` | `{1000: 23, 1099: 20, 1100: 13, ...}` |
| 1K 夹具，ramp `tick_ms: 500`，1 s 采样，30s | 29,000（967/s） | 28,000（933/s） | `{1000: 26, 1500: 4}` | `{1000: 14, 1099: 11, 1100: 5, ...}` |

**三、根因：`SyncSampler::run_internal` 用唤醒时刻当采样时刻**

```rust
loop {
    tick.tick().await;          // 返回的是调度时刻，但被丢弃
    let now = Instant::now();   // 实际唤醒时刻，比调度时刻晚几微秒
    ...
    if sampler.last_sample.checked_add(sampler.sampling_interval).is_none_or(|v| v > now) {
        return None;
    }
    let value = (sampler.sampler)()?;
    sampler.last_sample = now;
}
```

- 1000 ms 采样 = 10 个 100 ms tick。10 个 tick 后若本次唤醒延迟比上次小几微秒，
  `last_sample + 1000ms > now`，就错过本 tick、再等 100 ms → 采样周期 1000/1100 ms 交替
  （实测 50–60% 的间隔落到 1099/1100 ms），平均 ~1035–1060 ms。
- `SimpleNodeManagerImpl::init` 把 sampler 循环硬夹到 `min_sampling_interval_ms.max(100.0)`；
  实测把 `min_sampling_interval_ms` 调到 10 ms 后，采样回调仍是 `{1000: 13, 1099: 16}`，无变化。
- 上游 `master`（2026-12-19 检查）同一段仍是 `let now = Instant::now(); ... sampler.last_sample = now;`
  （该文件最后一次提交 2025-09-10），0.19.0 是 crates.io 最新发布版本。

**四、修复与验证**

- `vendor/async-opcua-server`（0.19.0，commit `9ad28fc011002398f2e8a95696a50408a14531d9`）
  只改一行：`let now = tick.tick().await.into_std();`（到期判断与 `last_sample` 都用调度时刻）。
- 上游 PR：<https://github.com/FreeOpcUa/async-opcua/pull/336>（2026-12-19 提交，待合并/发版）。
- `async-opcua = "=0.19.0"`、dev-deps `async-opcua-client`/`async-opcua-types = "=0.19.0"`，
  vendored crate 的 `async-opcua-*` 依赖也 pin `=0.19.0`；根 `Cargo.toml` 加
  `[patch.crates-io] async-opcua-server = { path = "vendor/async-opcua-server" }`。
- 回归测试（先红后绿）：`crates/simulator/tests/opcua_sampler_cadence.rs`，200 ms 采样、10 项、5 s：
  - 未修：**180 reads**（期望 250，72%）→ FAIL；
  - 修复后：**250 reads**（期望 250，100%）→ PASS。
- 修复后容量探针（release，100K 项，`tick_ms: 1000`，1 s 采样，30 s）：
  - `queue_size=1`（默认）：reads **3,000,000（99,984/s，100%）**，notifications 2,799,609（93.3%）；
    首 item `{1000: 27, 2000: 3}`。剩余 6.7% 是 `queue_size=1, discard_oldest` 的客户端发布队列覆盖。
  - `queue_size=10`（`SIM_OPCUA_CAP_QUEUE_SIZE=10`）：reads **3,000,507（100,002/s，100%）**，
    notifications **2,995,000（99,819/s，99.8%）**，首 item `{1000: 32}` 全部 1000 ms；
    ticks 30/30，CPU 0.4%，RSS 990 MiB，threads 7 / fds 17 零增长。
  - 对照修复前：reads 93.7%、notifications 93.2%（同一探针 60 s）。
- 1K/500 ms ramp 修复后（PoC，同一行修复）：30 s reads 30,000（1000/s，100%），每拍都通知。

**门禁**：`just gate` EXIT=0（见 `docs/status.md`）。

**证据三态**
- 已验证：上表全部数字（`/tmp/simcap/sub-*.log`、`opcua_sampler_cadence`、`just gate`）。
- 未验证：多客户端并发订阅、真实 OPC UA 客户端栈（UaExpert 等）；上游 PR 合并/发版时间。
- 不可达：无。

## D115 T8.2 其余协议面的 100K 量级压测与加载期修复（2026-12-19）

**触发**：T8.2 自 D108 起一直 pending——九个面（S7 / EtherNet/IP / MELSEC / FINS / DLMS / PMU /
IEC 101 / S7-200 PPI / DL/T 645）只有功能 e2e，没有「1000 设备 × 100 点」下的 CPU/RSS/吞吐数字；
IEC104 自发上送也还是 D101 的旧值。

### 一、先修加载期：四个面的 100K 夹具根本加载不动

生成 1000×100 夹具后 `simulator check` 实测（release）：

| 面 | 修复前 | 根因 | 修复后 |
|---|---:|---|---:|
| S7comm | **13.43 s** | `validate_maps` 两两比较重叠 O(n²) | **1.92 s** |
| MELSEC MC | **10.75 s** | 同上 | **1.88 s** |
| IEC 101 | **20.58 s** | `Iec101Map::build` 每点对 `Vec<(start,end)>` 线性判重 + 全量 sort | **0.57 s** |
| IEC 104 | **19.20 s** | 同上（`Iec104Map`） | **0.56 s** |
| FINS（5 节点） | — | 校验原本就过（每节点 2 万点） | 2.79 s |
| EtherNet/IP / DLMS / PMU / DLT645 / PPI | — | 校验无两两扫描 | 1.47 / 1.33 / 0.21 / 0.29 / 0.49 s |

**修法（TDD，先红后绿）**
- `sim-core/src/interval_set.rs`：新增 `IntervalSet`（`BTreeMap<start, end>` 的合并半开区间，
  `reserve` / `overlaps` / `first_free` 二分），IEC 101/104 的 `reserve`/`allocate` 改用它：
  自动分配直接跳到首个空闲 IOA，不再逐个 +1 试探。
- S7 / MELSEC / FINS / S7-200 PPI 的 `validate_maps`：按 `(area, db)` / device / area 分桶，
  桶内按 `(start, bit)` 排序后只比较相邻两项；错误消息不变，同一字节的不同 bit 仍判不重叠。
- 守卫：`crates/sim-core/tests/iec_map_scale.rs`（100K 点 < 5 s）与
  `crates/simulator/tests/protocol_map_scale.rs`（100K S7 / 100K MELSEC / 5×20K FINS / 16K PPI
  各 < 5 s，并各自带「重叠必须拒绝」负例）。**红**：IEC 两档 20 s 超时被 kill；release 下
  S7 **12.04 s**、MELSEC 同样超 5 s。**绿**：S7/MELSEC/FINS/PPI 四项合计 0.04 s。

### 二、吞吐（release，15 s/面，客户端与服务端同进程，CPU 为**全进程线程 schedstat 求和**）

探针：`crates/simulator/tests/protocol_capacity.rs`（默认 `#[ignore]`），复用 e2e 同款第三方
客户端；夹具由 `scripts/capacity-bench/gen_fixture.py --kind protocol --protocol <面>` 生成。

| 面 | 客户端读法 | 读吞吐 | 10 万点全表 | 进程 CPU（单核%） | RSS | threads/fds |
|---|---|---:|---:|---:|---|---|
| S7comm | snap7-client `read_multi_vars`：每 PDU 20 个 DB × 400 B | **979,942 reads/s** | **102 ms** | 146% | 583→610 MiB* | 7 / 17 恒定 |
| MELSEC MC 3E | plc-comm-slmp `read_words` 960 字/请求 | **2,325,351 reads/s** | **43 ms** | 97% | 581→593 MiB | 8→7 / 17 |
| FINS（node 1，2 万点） | omron-fins `read_multiple` 每设备 100 项 | **3,236,624 reads/s** | 9.3 ms（2 万点） | 96% | 456→464 MiB | 7 / 16 |
| EtherNet/IP | rust-ethernet-ip `read_tag`（**无批量读 API**，一请求一点） | **15,634 reads/s** | 6.4 s | 176% | 431 MiB 恒定 | 7 / 17 |
| DLMS/COSEM | dlms-cosem-kit `get` 单寄存器 | **25,005 reads/s** | 4.0 s | 90% | 405 MiB 恒定 | 7 / 17 |
| DL/T 645-2007 | 自构 TCP 主站，读 9,152 个 DI | **29,841 reads/s** | 307 ms（9,152 DI） | 92% | 173 MiB 恒定 | 7 / 13 |
| PMU（2000 相量） | 自构主站，CFG-2 + OpenData，25 fps | **25.0 fps × 4019 值 = 100,604 值/s** | 固定流，8028 B/帧 | 3.4% | 149→157 MiB | 5 / 16 |

\* S7 的 RSS 在 15 s 内涨 27 MiB；120 s soak 为 **583→620 MiB**（后 105 s 只再涨 10 MiB，
  趋于分配器平台），reads 1,041,391/s、全表 96 ms、threads/fds 7/17 恒定——不是线性泄漏。

**读法**：EIP / DLMS / DLT645 的数字是**单请求一点**的请求率——受客户端 API 形态限制
（这三个客户端库没有批量读），不是服务端上限；S7/MELSEC/FINS 的批量读在 10 万点上
全表 9–102 ms，全部远低于 1 s 的目标节拍。PMU 是固定速率的流协议，容量由
`PMU_MAX_CHANNELS = 2000` 相量 × 25 fps 决定（≈10 万值/秒），3.4% CPU 说明余量很大。

### 三、IEC104 自发上送（D101 旧值的复测）

探针：`crates/simulator/tests/iec104_flow.rs::capacity_spontaneous_push_keeps_up_with_the_tick`
（复用同一文件已验证的 `Master`）。夹具 `tick_ms: 100`、`push_ms: 200`：

```
IEC104 spontaneous: objects=7200000 frames=431292 in 15.0s = 479575 obj/s;
  ticks=150 (tick 100 ms, push 200 ms => 75 pushes, ceiling 100k/push = 500000 obj/s) delivered 7500000 (96.0%)
```

**口径钉死**：diff 推送把两次 push 之间的所有变化**合并**成每点一个最新值，所以供给上限是
`100K / push_ms`（200 ms → 500K obj/s），与 tick 多快无关；实测 **479,575 obj/s = 上限的 96%**，
与 D101 的 491,356 obj/s 一致（同口径）。GI 仍是 D110 的 28.067 ms / 3,562,935 obj/s。

**顺带修掉一个测试主站 bug**：`Master::next_nr` 用 `ns * 2 + 2` 不取模，第 32,766 帧后 N(R)
溢出回绕，服务端窗口再也打不开——这正是首跑「drain 收到 754K 对象后归零」的原因，不是
从站问题。改为用 `link::SeqState` 的移位表示（`observe_recv_iframe` + `rsn`）后 43 万帧不断流。
既有 `iec104_flow` 11 项（k 窗口 / t1 / t3 / 乱序 / GI 容量）全部仍绿。

### 四、串口面（IEC 101 / S7-200 PPI / Modbus RTU / DLT645 RTU）

**不报 100K 吞吐**：pty 没有真实波特率，`socat` 的回环速度由内核决定，测出来的数字既不代表
9600/115200 的线速，也不代表真机 RS-485 的帧间隔与校验位——不可外推。已测的只有**加载期**
（IEC101 0.57 s / 100K 点，PPI 0.49 s / 16K 点，V 区 64 KiB 上限）。线速上限本身可以算：
115200 8E1 ≈ 11.5 KB/s，一帧 256 B 的 101 GI 要 ~20 分钟才能拉完 10 万点。

### 五、门禁与复现

- `just gate` **EXIT=0**（含 `iec_map_scale` 2 项、`protocol_map_scale` 4 项、`iec104_flow` 12 项）。
- `python3 scripts/capacity-bench/bench.py smoke` **18 种夹具 check 通过**（含 9 个新协议面）。
- 复现：
  ```bash
  ./bench.py fixture --protocol s7 --out /tmp/simcap/s7.yaml     # 打印探针命令
  SIM_CAP_FIXTURE=/tmp/simcap/s7.yaml SIM_CAP_SECONDS=15 cargo test -j 2 --release -p simulator \
    --features full --test protocol_capacity -- --ignored --nocapture s7_100k_sweep
  ./bench.py fixture --protocol iec104 --tick-ms 100 --push-ms 200 --out /tmp/simcap/104.yaml
  SIM_IEC104_CAP_FIXTURE=/tmp/simcap/104.yaml cargo test -j 2 --release -p simulator --features full \
    --test iec104_flow -- --ignored --nocapture capacity_spontaneous_push_keeps_up_with_the_tick
  ```

**证据三态**
- 已验证：上表全部数字（`/tmp/simcap/t82-probes.log` 与会话输出）；加载期修复前后的 check 时间；
  `just gate`、`bench.py smoke`；S7 120 s soak。
- 未验证：EIP / DLMS / DLT645 的**批量读**上限（客户端库无此 API）；多客户端并发；除 S7 外各面
  的 10 分钟 RSS soak；串口面真机线速。
- 不可达：物理串口电气与时序。

## D116 OPC UA 发布节拍修复：跨仓订阅守恒 100%（2026-12-19）

**触发**：用户质疑「rs-iot 的采集插件用了和 simulator 相同的上游库吧？是不是也有类似问题？
用 simulator 当从站、rs-iot 采集插件当主站，跟踪源头每秒数据变化到 rs-iot 后丢了多少？」

**一、同库确认**

- rs-iot `opcuaClient` 用 `async-opcua 0.19.0`（client，`rs-iot/Cargo.toml`），simulator-v2 用
  同版本 `async-opcua-server`（vendor）。rs-iot 侧的 `async-opcua-server` 只由 `opcua-e2e`
  测试 feature 引入，生产构建不编译、不引用；若日后 rs-iot 做 OPC UA 北向 Server 会踩同一个坑。

**二、修复前实测（跨仓 e2e：`rs-iot/tests/opcua_client_sim2_e2e.rs`，simulator-v2 作从站，
`tick_ms: 1000`，rs-iot `opcuaClient` 以生产默认 `publishing_interval_ms=1000`、`queue_size=1`
订阅，60 s）**

| 订阅规模 | 到达 / 预期 | 丢失 |
|---|---:|---:|
| 10 设备 / 1K 点 | 56,000 / 60,000 | **6.67%**（恰 4 拍） |
| 100 设备 / 10K 点 | 560,000 / 600,000 | **6.67%** |
| 1000 设备 / 100K 点 | 5,570,220 / 6,000,000 | **7.16%** |

排除项（均不影响 6.67%）：`queue_size` 1/10、`sampling_interval` 0/100/1000、hub 容量 8192/65536、
`max_notifications_per_publish` 100/0、服务端 `Maximum number of queued notifications exceeded` 告警
（未出现）。决定性对照：`publishing_interval=100 ms` 时 10K/100K 均 **100%**——丢失只随发布周期走。

**三、根因（与 D114 同源，但在订阅发布节拍层）**

- `vendor/async-opcua-server/src/server.rs` `run_subscription_ticks`：100 ms 轮询循环
  **丢弃 `tick.tick().await` 返回的调度时刻**；
- `src/subscriptions/mod.rs` `periodic_tick` 用唤醒时刻 `Instant::now()` 作 `now_instant`；
- `src/subscriptions/subscription.rs` `test_and_set_publishing_interval_elapsed`：
  `elapsed = now - last; if elapsed >= publishing_interval { last = now; true }`，
  字段初值也是 `Instant::now()`。
- 100 ms tick 偶发早醒几微秒 → `elapsed < 1000 ms` → 本拍跳过、延后一个 tick → 发布周期
  1000/1100 ms 交替（订阅侧首 item 到达间隔直方图 `{999: 4, 1000: 21, 1098: 2, 1099: 19, 1100: 10}`），
  60 s 只发 56 拍；`queue_size=1` 每拍只带最新值，被跳过那拍的源变化被覆盖 → 固定丢 4/60。
- rs-iot 本地链路不丢：回调 → 无界 channel → `aggregate_notifications` → hub → pipeline，
  100 ms 发布下 10K/100K 都 100% 送达。

**四、修复（vendor `async-opcua-server` 变更 2，见 `PATCH.md`）**

- `run_subscription_ticks`：`let now_instant = tick.tick().await.into_std();`
  → `periodic_tick(now_instant, &context)`；`periodic_tick` 删除内部 `Instant::now()`。
- 回归测试 `crates/simulator/tests/opcua_publish_cadence.rs`（200 ms 发布、100 ms 采样、
  `queue_size=1`、10 项、5 s；源每 50 ms 变，保证每次采样都是新值，计数只跟发布拍走）：
  - 未修：**190/250（76%）**，首 item 间隔 `{200: 7, 299: 9, 300: 2}`（200/300 ms 交替）→ FAIL；
  - 修复后：**250/250（100%）**，间隔 `{198: 1, 199: 10, 200: 12, 201: 1}` → PASS。
- 上游 PR #336 追加同一修复（`src/server.rs` + `src/subscriptions/mod.rs`）。

**五、修复后跨仓验证（同夹具同参数，60 s，守恒口径见测试注释）**

| 订阅规模 | delivered / expected | 比例 |
|---|---:|---:|
| 10 设备 / 1K 点 | 60,000 / 60,000 | **100.0000%** |
| 100 设备 / 10K 点 | 600,000 / 600,000 | **100.0000%** |
| 1000 设备 / 100K 点 | 6,000,000 / 6,000,000 | **100.0000%** |

守恒口径：`expected = 探针点（dev_00000.p0000）的值跨度 × 订阅点数`（ramp 每 tick +1），
不依赖墙钟窗口与 tick 边界对齐，边界误差为 0。

**六、订正 D114 的两处口径**

1. D114 把 `queue_size=1` 的 93.3% 归因为「客户端发布队列覆盖」——**错**。真因是本条的
   服务端发布节拍滑拍；修复后 `queue_size=1` 也 100%。
2. D114 的实践建议「需要每个变化都送达时客户端用 `queue_size>1`」只在**采样间隔 = 发布间隔**
   （每拍 1 个样本）时成立：此时滑拍只是把样本推到下一拍补发，值不丢。`sampling_interval=0`
   （最快采样，推断为 100 ms，未单独验证 revised 值）时一个滑拍周期会攒 11 个样本，
   `queue_size=10` 照样溢出丢 1 个——实测 560,001/600,000 = 93.33%，与 q=1 相同。
   **正确的做法是修发布节拍**（本条），`queue_size` 只用于吸收发布周期内的突发。

**门禁**：`just gate` EXIT=0（见 `docs/status.md`）。

**证据三态**
- 已验证：上表全部数字（`/tmp/sim2-loss-verify.log`、`opcua_publish_cadence`、跨仓 e2e）；
  修复前后直方图；排除项对照。
- 未验证：`sampling_interval=0` 的 revised 值（机制为推断）；多客户端并发订阅；真实 OPC UA
  客户端栈（UaExpert 等）；上游 PR 合并/发版时间。
- 不可达：无。


## 2026-12-19 hmi-studio-v2 数据面适配（D117）

**改动**：`crates/simulator/src/hmi_adapter.rs`、`hmi_adapter_e2e.rs`；`rest.rs` 合并
`/api/v1/hmi/*` 路由；`architecture.md` §7.3 与 `decisions.md` D117 记录接入代理示例与边界。

**验证**：

```text
cargo test -j 2 -p simulator --test hmi_adapter_e2e --no-default-features --features rest
running 3 tests
... ok
test result: ok. 3 passed; 0 failed; 0 ignored

just gate
cargo fmt --all -- --check
cargo clippy -j 2 --workspace --all-targets -- -D warnings
cargo test -j 2 --workspace
node --test crates/simulator/web/test/generation.test.mjs
python3 tools/check_schema.py
schema-check: ok (1 example(s), 10 face example(s), 8 type template(s))
```

结论：适配器 3/3 通过；`just gate` **EXIT=0**。未运行 `gate-full`（本改动不触碰协议驱动；
`gate-full` 已把 `hmi-e2e` 纳入，留待全量里程碑验收）。适配器只做数据面投影，不实现
screens/scenes/symbols、历史或告警生命周期；跨设备因果 demo 仍需另立项。


## 2026-12-20 demo-host 与 zip 演示包

> 本节为首次打包记录（28 个 seed / 6 个 Lua 脚本 / 旧哈希），最终产物与验证以下方
> 「演示包收敛为两幅完整因果画面」为准。

**产物**：`demo-output/simulator-demo.zip`（8.7 MB，SHA-256
`eb19137843f2056f4ef6a58527042d12aa3e462da5f29bb50bd74d2b8b2763bf`）。包内含 release
`bin/simulator`（`rest,lua`）、`bin/demo-host`、`web/hmi`（构建期 `hmi-studio-v2/dist`）、
`seed`（28 个资源）、`plant.yaml`、6 个 Lua 脚本、`run.sh`、`run.cmd`、`README.txt`。
另生成 Windows 包 `demo-output/simulator-demo-windows.zip`（8.1 MB，SHA-256
`af2598e5596c11045dd0f43d7305cbd70fd6557808ece67a3f21a2dd43454208`），`file` 校验两枚二进制为
PE32+ x86-64；Windows 实机未在当前 Linux 环境执行。

**构建/单元验证**：

```text
cargo test -j 2 -p demo-host --all-targets
running 4 tests ... test result: ok. 4 passed; 0 failed

cargo test -j 2 -p sim-core --test root_relative_plant
running 1 test ... test result: ok. 1 passed; 0 failed

cargo run -j 2 -p simulator --no-default-features --features "rest,lua" -- check examples/plant-demo.yaml
ok: plant=plant-demo types=6 devices=6 drivers=0 modbus_points=0 iec104_points=0
```

**解压后真实烟测**（在临时目录执行；用 `run.sh` 启动，随后 Ctrl-C 停止）：

- `GET /hmi/` → `200`；`GET /hmi/view/plant-demo` → `200 text/html`。
- `POST /api/gw/login` → `{"status":"ok","token":"demo-token",...}`。
- `GET /api/rsiot/api/v1/screens` → 27 个 seed，含 `plant-demo`；`GET /screens/plant-demo` → `version=1`。
- `GET /api/rsiot/api/v1/devices` → 6 个设备，`plant_pump.owner_inst="simulator-v2"`。
- SSE `rtdatas/subscribe?dev_id=plant_tank,plant_pump&interval=200` → `snapshot` + 持续
  `datachange`；写 `plant_pump.pump_run=1` 后收到 `plant_pump.flow`/`power_kw`/`energy_kwh` 变化。
- `POST /api/rsiot/api/v1/command/send`（`plant_pump.pump_run=1`、`plant_supply.speed=55`）均
  `{"acked":true,...}`；simulator 直读 `pump_run=1`、`flow≈59.8`、`speed=55`、`mode=1`。

- Chromium（Playwright）打开 `/hmi/` → 登录 → `/hmi/view/plant-demo`：页面显示“净水工艺演示”和实时数值；点击 `#pd-btn-run` 后，浏览器发出
  `POST /api/rsiot/api/v1/command/send`（200），`#pd-badge-pump` 的 `title` 变为 `状态 1`（运行）。

**边界**：demo-host 是演示用只读/内存 store，不做持久化、认证或 AI 服务；HMI 画面 seed
导出需要 Node，但运行演示包只需要两个 Rust 二进制。修改 `plant.yaml`/`scripts/*.lua` 或替换
`web/hmi` 不需要重编 Rust；重新导出 seed 不需要重编 Rust。


**最终门禁**：`just gate` **EXIT=0**（`cargo fmt --all -- --check`、`cargo clippy -j 2 --workspace --all-targets -- -D warnings`、`cargo test -j 2 --workspace`、web `node --test` 13/13、`schema-check: ok (2 example(s), 10 face example(s), 8 type template(s))`）。


## 2026-12-20 演示包收敛为两幅完整因果画面

**改动**：seed 白名单只导出 `plant-demo`、`solar-pv`；新增 `examples/plant-demo.yaml` 的
`water_plant`/`solar_pv` 两个设备类型与 `plant_demo.lua`/`pv_model.lua`；`plant-demo` 画面
绑定改为 `plant_demo.*`（六个位号保留为孪生投影 id），按钮 `devid` 指向 `plant_demo`。
净水模型（24 点位）用 `script_writable: true` 让 `pump_run` / `supply_speed` 在保持
`owner: client`/`RW` 的同时回写实际状态；需求曲线与光伏共用 `epoch_ms` 正午锚点，跨零点
泵/供水日电量归零；修复 `supply_speed` / `supply_setpoint` 写值未落到内部状态的问题。

**验证**：

```text
cargo test -j 2 -p simulator --no-default-features --features "rest,lua" --test hmi_causal_demo
running 7 tests ... test result: ok. 7 passed; 0 failed

python3 tools/check_schema.py
schema-check: ok (2 example(s), 10 face example(s), 8 type template(s))

hmi-studio-v2: npm test
Test Files 82 passed (82) / Tests 1224 passed (1224)

hmi-studio-v2: npm run typecheck
exit 0

hmi-studio-v2: npm run build
exit 0

hmi-studio-v2: npx playwright test --config=playwright.sim.config.ts \
  e2e/sim/plant-demo.spec.ts e2e/sim/solar-pv.spec.ts
4 passed (42.1s)

hmi-studio-v2: npx playwright test --config=playwright.sim.config.ts --grep-invert "阈值告警"
50 passed (8.3m)

simulator-v2: just gate
fmt + clippy + workspace test + web test + schema-check -> EXIT=0
```

未运行项：`e2e/sim/physics.spec.ts` 的「阈值告警」用例（`timeout: 420_000`，液位涨到高限并
等待 30s 去抖，已知超慢；本轮未改告警逻辑，未把它计作通过）。

**因果链实测**（simulator REST，`plant-demo`）：

| 操作 | 结果 |
|---|---|
| `pump_run=1` | `pump_run=1`、`pump_mode=1`、`pump_flow > 80`（趋近 120）、`pump_power_kw=2.2` |
| `tank_setpoint=80` | `pump_mode=0`（回 auto），`pump_run` 由 PI 回写为 1 |
| `filter_backwash=1` | `filter_backwashing=1`、`filter_flow=0.0`、`filter_dp` 回落（清洁下限 15） |
| `filter_backwash=0` + `dose_speed=100` | `dose_flow=0.5` |
| `supply_speed=55` | `supply_speed=55`、`supply_mode=1`、`supply_pressure=2.2` |
| `supply_setpoint=3.5` | `supply_mode=0`、压力/速度由 PI 接管 |

**光伏实测**：`irradiance=1000`、`ac_total_kw=819.8`（8×115 kW 削顶）、`station_kw=815.8`、
`inv1_kw=102.5`、`vdc=720`、`bat_state=1`（充电）、`soc≈60`、`pr≈88%`，全 100 点位 Good。

**浏览器实测**（演示包解压后 `run.sh` + Chromium）：画面列表仅 2 幅（`plant-demo`、`solar-pv`）；
`plant-demo` 经真实页面按钮完成停泵/启泵/反洗启停/加药 70%/回自动，状态徽标与 REST 权威值一致；
3D 孪生 6 台设备 / 5 条管线，点 P-101 铭牌操作面板「关」后权威 `pump_run=0` 通过（验证
`script_writable` 的控制链路）；`solar-pv` 4 张 KPI + 16 个逆变器节点，页面零异常。

**产物**：`demo-output/simulator-demo.zip`（8.6 MB，SHA-256
`714ebec9cf6c709f84b7513d0ecf19c5b5d575b1697bfac17789008d922da3a6`）；
`demo-output/simulator-demo-windows.zip`（8.0 MB，SHA-256
`0878efcf061f1c58926acd4811f3acdb947402fc17c9b90eb6d453a6fe6eb569`）。两包 seed 均只有
`plant-demo`、`solar-pv` 两个资源，脚本为最新的 `plant_demo.lua` + `pv_model.lua`。

> 上述产物已被下方「demo-host 统一 Web 入口」条目重建取代。


## 2026-12-20 demo-host 统一 Web 入口（D119）

**改动**：`crates/demo-host/src/main.rs` 新增 `/` 双入口页、`/simulator/` 控制台反代、
`/assets/*` 与 `/api/v1/*` 转发；保留 `/api/v1/user/*` 登录路由与 `/api/rsiot/api/v1/*`
HMI 数据面。`examples/plant-demo.yaml` 启用 `rest.enable_web: true`；`scripts/build-demo-package.sh`
的 `run.sh`/`run.cmd`/README 改为打开 `/`。新增 `crates/demo-host/tests/console_proxy.rs`。

**验证**：

```text
cargo test -j 2 -p demo-host --all-targets
running 5 tests ... ok
running 2 tests (tests/console_proxy.rs) ... ok
test result: ok. 7 passed; 0 failed

just gate
fmt + clippy + workspace test + web test + schema-check -> EXIT=0
```

**真实演示包烟测**（解压 `demo-output/simulator-demo.zip` 后 `./run.sh`）：

- `GET /` → 200，双入口页包含 `/hmi/` 与 `/simulator/`
- `GET /hmi/` → 200，HMI 页面可登录并显示 2 幅画面
- `GET /simulator/` → 200，simulator-v2 控制台加载；Chromium 中 `#plant-label = hmi-causal-demo`，
  点击「实时数据」可见 `plant_demo`
- `GET /assets/app.js` → 200；`GET /api/v1/model`、`GET /api/v1/config/plant` → 200
- `GET /api/v1/values/stream` → 200，SSE 首帧 `event: values` + `data:`
- `POST /api/v1/user/login` → 200 `demo-token`；`GET /api/rsiot/api/v1/devices` → 200 含 `plant_demo`
- 浏览器页面错误数 0

**产物**：`demo-output/simulator-demo.zip`（8.6 MB，SHA-256
`499ead6bccba5a92f47c348d4fbae2dc5a46e77a6da7558395e37587a33f678d`）；
`demo-output/simulator-demo-windows.zip`（8.0 MB，SHA-256
`477bdf0574a873bef6c33cdeb7b9966991ae6705ff7bcb97372aa2463b31e86e`）。

## 2026-12-20 双向顶部导航 + 通用桌面薄客户端（D120 / D121）

**改动一（D120）**：两套 Web 互为直达入口，入口由宿主声明。

- `demo-host` 在 `/hmi/index.html` 的 `</head>` 前注入
  `<meta name="simulator-console-url" content="/simulator/">`（`inject_demo_nav_meta`）。
- hmi-studio-v2 新增 `src/lib/demo-links.ts` + 单测；`ScreenListView.vue`、
  `ScreenList3DView.vue`、`TwinModelsView.vue` 三个顶栏页读 meta 才渲染
  `Simulator 控制台 ↗`；无 meta（真实 rs-iot 部署）保持原样。
- simulator-v2 内嵌控制台 `web/index.html` 顶部状态区新增
  `<a id="link-hmi" href="/hmi/" hidden>HMI 演示 ↗</a>`，`app.js` 的
  `syncDemoNavLinks()` 仅在 `location.pathname` 为 `/simulator` 或 `/simulator/...`
  时显示，standalone 控制台（`:28080`）不出现死链。

**改动二（D121）**：`apps/desktop-console/` 通用桌面薄客户端。

- `core/`：编排内核 + `consolectl` 二进制。TOML 配置校验（id 唯一、依赖存在、
  环检测、health 格式、最多一个 default web entry）、依赖拓扑排序、
  `tcp://` / `http://` 健康检查、PID 归属校验（防 PID 复用误判）、
  进程输出落文件、Windows `CREATE_NO_WINDOW`、状态文件与日志 tail。
- `src-tauri/`：Tauri 2 壳，全部 `#[tauri::command]` 为 `async fn`，阻塞工作走
  `spawn_blocking`；`single-instance` 最先注册、其次 `window-state`；
  `WebviewUrl::External` 打开配置里的 Web 入口；capabilities
  `["main", "web"]`；`bundle.active: false`。
- `console.demo.toml`：演示包配置，`auto_start`/`auto_open` = true，
  `close_behavior = "keep"`（关窗不停服务，UI 底部明写）。
- 根 `Cargo.toml` 增 `exclude = ["apps/desktop-console"]`，Tauri 依赖不进主锁文件。
- `scripts/build-demo-package.sh`：Windows 包带 `desktop-console.exe` +
  `bin/consolectl.exe` + `console.toml`；Linux 包带 `bin/consolectl` + `console.toml`
  （本机无 webkit2gtk-4.1，Linux 不出 GUI 壳）。

**验证**

```text
# 编排内核（含 CLI 二进制级测试）
cargo test -j 2 --manifest-path apps/desktop-console/core/Cargo.toml
test result: ok. 8 passed   (lib unit，含 name_matches 平台兼容)
test result: ok. 4 passed   (tests/cli_lifecycle.rs)
test result: ok. 3 passed   (tests/demo_config.rs)

cargo clippy -j 2 --all-targets -- -D warnings   # core：无输出
cargo fmt --check                                  # core + src-tauri：通过

# Windows 交叉编译（cargo-xwin）
cargo xwin build --release -j 2 --target x86_64-pc-windows-msvc
desktop-console.exe  PE32+ executable (GUI) x86-64  8.8 MB
consolectl.exe       PE32+ executable (console)     1.1 MB
# 仅 LNK4099（MSVC 系统 pdb 缺失的调试信息告警），非错误

# 真实演示包（Linux，consolectl 驱动）
./bin/consolectl start
starting  启动 Simulator 仿真内核…
ready     Simulator 仿真内核 已就绪（PID 453681）
starting  启动 统一 Web 入口…
ready     统一 Web 入口 已就绪（PID 453700）

./bin/consolectl start        # 幂等：不重启已就绪的进程
ready  Simulator 仿真内核 已在运行（PID 453681）
ready  统一 Web 入口 已在运行（PID 453700）

./bin/consolectl stop demo-host && ./bin/consolectl start demo-host
# 只停/只起 demo-host，simulator 的 PID 453681 全程不变

./bin/consolectl stop && ./bin/consolectl status
simulator  stopped  unhealthy  -
demo-host  stopped  unhealthy  -
```

**浏览器实测（Chromium headless，真实演示包）**

```text
HMI topnav link: /simulator/
Simulator topbar link: /hmi/
plant: hmi-causal-demo
Back to HMI: http://127.0.0.1:18080/hmi/
landing cards: 2
page errors: 0
```

**门禁**

```text
just gate        # fmt + clippy + workspace test + web test + schema-check -> EXIT=0
npm run typecheck                       # hmi-studio-v2，0 错误
npx vitest run src/lib/demo-links.test.ts       # 2 passed
npx playwright test --config=playwright.sim.config.ts e2e/sim/topnav-demo.spec.ts  # 2 passed
```

**产物**：`demo-output/simulator-demo.zip`（9.3 MB，SHA-256
`71053e3a0f7a893c77596b3759881b2d14e5d6e89a2cb3bdf88e80eb1c5fe31d`）；
`demo-output/simulator-demo-windows.zip`（12 MB，SHA-256
`a554f81188c1cc8a727d3138991f6034f72f43a9262aea0a10fefae543f28abb`）。
Windows 包根为 `desktop-console.exe` + `console.toml`，`bin/` 为
`simulator.exe` / `demo-host.exe` / `consolectl.exe`。

**未覆盖（诚实边界）**

- **Windows 真机未验收**：本机是 Linux，只做了交叉编译与 PE 头检查，没有跑
  tauri-thin-client §4 的 UIA 断言集（窗口渲染元素数、`IsHungAppWindow`、
  冷启动端到端、重复点击守卫）。这些必须在 Windows 上补。
- **Linux 无 GUI 壳**：缺 `webkit2gtk-4.1` 与 `glib-2.0`，Linux 包只带 `consolectl`。
- **`close_behavior = "stop"` 的关窗路径**只有代码审查，未在 Windows 真机验证。
- **第二个 WebviewWindow 的可靠性**（skill §6 生态分歧）未在 Windows 真机做
  10 次开/关 spike；`open_web_entry` 已按 label 复用窗口，但需真机确认。


## 2026-12-20 桌面薄客户端代码审查修复（D122）

**审查复现（修复前，真实输出）**

```text
# 并发 start 5 轮（3 个 sleep 服务，预期 3 个进程）
round 1: sleep-30 processes = 14 (expected 3)
round 5: sleep-30 processes = 50 (expected 3)

# state 目录只读
starting  启动 leaky…
创建状态目录 /tmp/ro-probe/ro/state 失败：Permission denied
start-exit=1
--- 进程实际还活着 --- 488132 sh -c sleep 30
--- status 却报 --- leaky  stopped  unhealthy  -

# 36000 字节中文日志，32 KiB 窗口起点切在多字节字符中间
log_tail lines = 0

# CWD 下有本地 console.toml
cd /tmp/review-probe && consolectl status
simulator  alive  healthy  486710     # 读的却是演示包配置
```

**修复后（同一场景）**

```text
# 并发 start 5 轮
round 1: sh-processes=3  rejected=1
round 2: sh-processes=3  rejected=1
round 3: sh-processes=3  rejected=1
round 4: sh-processes=3  rejected=1
round 5: sh-processes=3  rejected=1
leftover=0
另一个编排器正在运行（PID 521342），请等它结束或用 --config 指定另一份配置

# 中文日志 tail
log_tail lines = 1   first = '��中中中中中中中中中中'

# CWD 优先
cd /tmp/review-probe && consolectl status
big  stopped  unhealthy  -
```

**前端（mock Tauri + 注入与 tauri.conf.json 相同的 CSP）**

```text
open_web_entry calls = 1 (expected exactly 1)
enabled entry buttons = 2 (expected 2)
close note = "关闭本窗口会停止全部后台服务。"
page errors = 0
alert present = false

# 任务进行中提前解禁
entry enabled while task running = 1 (expected 1)
progress panel still visible = true
page errors = 0
```

**门禁**

```text
just gate   # fmt + clippy + workspace test + web-test + schema-check + desktop-console -> EXIT=0
desktop-console core: 8 lib + 11 cli_lifecycle + 3 demo_config = 22 passed
```

**产物**：`demo-output/simulator-demo.zip`（9.3 MB，SHA-256
`203fd27fcdba3e867cdfb47185dc070f14ce5919c25c422af5458e31405439fe`）；
`demo-output/simulator-demo-windows.zip`（12 MB，SHA-256
`7f269cf37d7766c1b67849725949ad3106940eb593c68cd772b0b84dfd7a0fb9`）。

**仍未验证**：Windows 真机 UIA（`close_behavior=stop` 关窗、`auto_open`、第二个
`WebviewWindow` 的 10 次开/关 spike）。本机为 Linux，只做了交叉编译与 mock 验证。


## 2026-12-20 Web 入口共用单一窗口（D123）

**改动**：`open_web_entry` 固定使用 label `web`。窗口已存在时
`window.navigate(url)` + `set_title(entry.title)` + 聚焦；不存在才新建。
`label_for_web_entry`（按 `web-{id}` 派生）删除；capabilities 改为
`["main", "web"]`；前端「Web 入口」标题加「· 共用一个窗口」提示。

**验证**

```text
cargo fmt --check / cargo xwin build --release --target x86_64-pc-windows-msvc
Finished `release` profile [optimized] target(s) in 1m 55s

just gate   # EXIT=0（含 desktop-console 22 测试）
```

**产物**：`demo-output/simulator-demo.zip`（9.3 MB，SHA-256
`0f0b98453791b2cd106fd8978e9315270ff6b5ffba5441f39db91137c1cc2065`）；
`demo-output/simulator-demo-windows.zip`（12 MB，SHA-256
`3ea837572fe0ded5fe3152810c47676b299a0b6241961e3541a4bf3d3d5c12bb`）。

**未验证（诚实边界）**：Windows 真机连续点击 3 个入口只出现 1 个窗口、
URL 与标题随之切换——需在 Windows 上补 UIA 用例。


## 2026-12-20 演示包 AGENTS.md：运行期 API 自发现

**动机**：目标机器上没有源码、没有 OpenAPI、没有 skill/MCP，Agent 不能依赖预置清单。
指南 §1 改为强制探测链，§9 速查表降级为非权威快照。

**11 步探测链实测（真实演示包，`B=http://127.0.0.1:18080`）**

```text
0) consolectl status            simulator alive/healthy 791286 · demo-host alive/healthy 791305
1) /api/v1/features             {"features":["rest","lua"],"model_version":2}
2) /api/v1/config/protocols     all compiled=false: True
3) /api/v1/model                hmi-causal-demo · plant_demo.lua · pv_model.lua
4) /api/v1/config/status        etag 18f2ed0a…:2 · model_version 2 · ready true
5) /api/v1/config/device-types  solar_pv(100) · water_plant(24)
6) /api/v1/config/devices       plant_demo · pv_model
7) /api/v1/config/devices/plant_demo   effective_variables 24 · first owner script
8) /api/v1/config/scripts       plant_demo.lua→water_plant · pv_model.lua→solar_pv
9) /api/v1/devices/plant_demo/values   tank_level 49.8 good
10) /api/v1/hmi/devices         plant_demo(24 children) · pv_model
11) /api/rsiot/api/v1/screens   plant-demo · solar-pv   | scenes [] | symbols []
```

**错误路径实测**

```text
PUT /api/v1/config/plant（无 If-Match）    428 precondition_required（带 current_etag）
PUT /api/v1/config/plant（过期 etag）      409 model_version_conflict
POST hmi/command/send 写 owner=script 变量  422 write rejected: on_write rejected the value
POST /api/rsiot/api/v1/history/batch       points [] count 0
GET  /api/agent/x                           503
GET  /healthz @18080                        404（仅 :28080 直连存在）
curl -N hmi/events（无超时）                 挂死；--max-time 2 正常返回
```

**产物**：`demo-output/simulator-demo.zip`（`636a3de0…`）、
`demo-output/simulator-demo-windows.zip`（`772346da…`），包根 `AGENTS.md` 588 行。

## 2026-12-20 PV / 净水昼夜相位取本机本地时间

**实现**：`ClockState.local_day_sec_at_start` 在 `ClockState::from_config` 用
`chrono::Local::now().time().num_seconds_from_midnight()` 写入（机器时区，不硬编码 +8）；
`ctx:local_day_sec()` 返回 `(start + sim_time_s) mod 86400`，随仿真时钟（含 `time_scale`）推进。
`LuaRuntime::new_with_local_day_sec` 为测试注入固定起点；`examples/plant-demo.yaml` 删除固定
`epoch_ms`，两份脚本共用同一相位，跨零点 `energy_today` 归零。

**注入测试**（可重复，不依赖真实墙钟）：

```text
$ cargo test -j 2 -p simulator --test demo_time_injection
running 5 tests
test pv_starts_dark_at_2100 ... ok
test pv_starts_generating_at_0900 ... ok
test pv_falls_back_to_noon_when_local_time_is_unavailable ... ok
test both_demo_scripts_share_the_injected_clock_phase ... ok
test energy_today_resets_when_the_shared_clock_crosses_midnight ... ok
test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.24s
```

**配置检查**：

```text
$ cargo run -j 2 -p simulator --no-default-features --features "rest,lua" -- check examples/plant-demo.yaml
ok: plant=hmi-causal-demo types=2 devices=2 drivers=0 modbus_points=0 iec104_points=0
```

**实机 30 s 采样**（本机 2026-12-20 21:39 CST，晚间；同一 debug 构建）：

```text
wall_start=2026-12-20 21:39:22 CST
{"sim_time_s":0.0,"epoch_ms":1797773962786,"irradiance":0.0,"ac_total_kw":0.0,"energy_today":6425.52,"soc":60.0}
wall_end=2026-12-20 21:39:52 CST
{"sim_time_s":30.200103849000012,"epoch_ms":1797773962786,"irradiance":0.0,"ac_total_kw":0.0,"energy_today":6425.52,"soc":59.94}
```

结论：晚间启动不再正午满发；本段 sim 30.2 s / 墙钟 30 s = 1.007:1，与协调方 1:1 实测一致
（未改速度）。`energy_today` 6425.52 kWh 是当日累计种子值，不是瞬时出力。

**完整门禁**：`just gate` **EXIT=0**（workspace 全测试 + web-test 13 + schema-check +
desktop-console 23）。**Windows 包**：`demo-output/simulator-demo-windows-pvclock.zip`，
新包不覆盖旧 zip；sha256 见包旁 `.sha256` 与最终汇报。

## 2026-12-21 Lua client 模式通讯（D124）

**改动**：新增 `crates/sim-lua/src/io.rs`；`ctx.rs`/`device.rs` 接线；`sim-core` 的
`IoCfg` + schema + validate；`sim-lua/io-serial` 与 `simulator/lua-io-serial` feature。

**定向测试**：

```text
$ cargo test -j 2 -p sim-lua --test io_tcp --test io_udp
running 6 tests
test the_io_namespace_is_absent_when_disabled ... ok
test the_io_namespace_is_rejected_from_on_write ... ok
test tcp_request_round_trips_bytes_and_parses_them ... ok
test the_connection_limit_is_enforced_per_device ... ok
test reload_keeps_named_connections ... ok
test tcp_request_returns_nil_and_an_error_when_the_peer_never_answers ... ok
test result: ok. 6 passed; 0 failed
running 1 test
test udp_request_round_trips_one_datagram ... ok
test result: ok. 1 passed; 0 failed

$ cargo test -j 2 -p sim-lua --features io-serial --test io_serial
running 1 test
test serial_request_round_trips_over_a_pty_pair ... ok
test result: ok. 1 passed; 0 failed

$ cargo test -j 2 -p sim-core --test config_validation
running 4 tests
test result: ok. 4 passed; 0 failed

$ cargo test -j 2 -p simulator --test cli_check
running 4 tests
test check_accepts_opt_in_lua_io_without_running_on_init ... ok
test result: ok. 4 passed; 0 failed
```

**feature 矩阵断言**（`lua-io-serial` 只在显式开启时拉入 `serialport`）：

```text
$ cargo tree -p simulator -i serialport            # default：命令失败 = 未编入
$ cargo tree -p simulator --features modbus-rtu -i serialport
serialport v4.10.1
└── simulator v0.1.0
$ cargo tree -p simulator --features lua-io-serial -i serialport
serialport v4.10.1
└── sim-lua v0.1.0
    └── simulator v0.1.0
$ cargo test -j 2 -p simulator --features full --lib
test result: ok. 242 passed; 0 failed
```

**完整门禁**：

```text
$ just gate
EXIT=0
passed=378 failed=0
```

日志 `/tmp/simv2-gate.log`；最终代码复跑 `/tmp/simv2-gate-final.log`，同为
**EXIT=0 / 378 passed / 0 failed**。`iec104sim-core` 的 2 条 rustls 弃用警告来自第三方
dev-dep，非本次改动。

**已知未通过（既有，非本次引入）**：`just feature-matrix` 在
`cargo clippy -p simulator --features full --all-targets -- -D warnings` 失败：

```text
crates/simulator/tests/protocol_capacity.rs:109  match_result_ok
crates/simulator/tests/protocol_capacity.rs:414  needless_borrows_for_generic_args
```

该文件最后由 `ec44527`（D115）引入，本次未修改（`git status` 不含该文件）；矩阵的其余
步骤（minimal/default/full/modbus-rtu 构建、full `--lib`、`cargo tree` 断言）已单独跑通。
**未修**，按「范围外只记录」处理。

**未验证**：真机串口（本机无物理 RTU，仅 socat pty）；`on_data` 被动帧、endpoint
allowlist、自动重连未实现（不在 D124 范围）。

## 2026-12-21 D124 审查修复（D125）

**改动**：`crates/sim-lua/src/io.rs` 重写超时/成帧/失效连接/多地址/allowlist/名字校验；
`sim-core` 新增 `IoOverrideCfg` 与 `idle_gap_ms`/`allow`；`device.rs` 调整 reload 清理顺序；
schema 与 `docs/architecture.md` 同步。

**回归测试**：

```text
$ cargo test -j 2 -p sim-lua --test io_tcp
running 13 tests
test result: ok. 13 passed; 0 failed

$ cargo test -j 2 -p sim-lua --test io_udp
running 3 tests
test result: ok. 3 passed; 0 failed

$ cargo test -j 2 -p sim-lua --features io-serial --test io_serial
running 2 tests
test result: ok. 2 passed; 0 failed

$ cargo test -j 2 -p sim-core --test config_validation
running 6 tests
test result: ok. 6 passed; 0 failed

$ cargo test -j 2 -p simulator --test cli_check
running 4 tests
test result: ok. 4 passed; 0 failed
```

**P0 复现与修复后**（`/tmp` 同构程序 + 回归用例）：

```text
修复前 trickle：50 bytes / 20ms 间隔 / 50ms 超时 -> elapsed 1006ms
修复后用例 trickle_peer_is_cut_off_by_the_total_deadline：
  120ms deadline，返回 timeout with partial response，elapsed < 600ms（实测 ~120ms）

修复前 idle 尾巴：4 bytes 立即回包 / 200ms 超时 -> elapsed 207ms
修复后用例 request_tail_is_the_idle_gap_not_the_total_timeout：
  断言 elapsed < 250ms（实测 ~20ms）

修复前迟到回包：request1 超时后 request2 返回 "OLD"
修复后用例 a_timed_out_request_drops_the_connection_and_never_reuses_a_late_reply：
  request2 返回 no connection named，重连后 request3 返回 "NEW"
```

**完整门禁**：

```text
$ just gate
EXIT=0
passed=392 failed=0

$ just lua-io-e2e
running 2 tests
test result: ok. 2 passed; 0 failed

$ cargo tree -p simulator -i serialport              # default：命令失败 = 未编入
$ cargo tree -p simulator --features lua-io-serial -i serialport
serialport v4.10.1
└── sim-lua v0.1.0
    └── simulator v0.1.0
```

`just gate` 日志 `/tmp/simv2-gate-d125.log`。`just feature-matrix` 仍受既有
`protocol_capacity.rs:109/414` clippy 阻塞（D115 引入，未修，见上条记录）；矩阵其余步骤
（含上述 `cargo tree` 断言）已跑通。

## 2026-12-21 dev profile 对齐（line-tables-only）

```text
$ grep -A 3 '^\[profile.dev\]' Cargo.toml
[profile.dev]
# 与工作区其他 Rust 仓库一致：保留 file:line 回溯，去掉变量/类型调试信息，
# 显著压低测试二进制与 target 占用；优化级别与测试行为不变。
debug = "line-tables-only"

$ just gate
EXIT=0
passed=392 failed=0

$ find target/debug/build/sim-lua -name 'io_tcp-*' -type f ! -name '*.d' -exec du -h {} \; | sort -h | tail -3
16M  .../io_tcp-c1f41ce6bfa32255      # 新：line-tables-only
33M  .../io_tcp-da561704133a4b63      # 旧：full debuginfo
35M  .../io_tcp-73010bea46b60206      # 旧：full debuginfo
```

结论：profile 生效，同一测试二进制约 **-55%**。target 56 GB → 62 GB 是**旧代产物仍在**
（cargo 不回收上一代），磁盘 131 GB → 125 GB 可用；清理旧代需 `cargo clean`，会触发重编。

## 2026-12-21 清理旧代 target（只清工作区包）

```text
$ pgrep -x cargo; pgrep -x rustc; pgrep -x rust-lld
（无输出 = 没有编译在跑）

$ cargo clean -p sim-core -p sim-lua -p simulator -p demo-host -n
     Summary 57431 files, 94.5GiB total
warning: no files deleted due to --dry-run

$ cargo clean -p sim-core -p sim-lua -p simulator -p demo-host
     Removed 51767 files, 52.7GiB total

$ du -sh target
9.3G    target        # 清理前 62G
$ df -h /home/ncpe | tail -1
... 177G 可用           # 清理前 125G

$ ls target/debug/build | wc -l
272                     # 第三方 build 目录保留
$ cargo build -j 2 --workspace
   Compiling async-opcua v0.19.0
   Compiling simulator v0.1.0
    Finished `dev` profile ... in 49.93s

$ just gate
EXIT=0
passed=392 failed=0
```

结论：只清工作区包，第三方依赖保留；`async-opcua` 因 fingerprint 重编一次，其余复用。
清理后 target 62 GB → 15 GB（gate 重编测试二进制后），磁盘可用 125 GB → 172 GB。

## 2026-12-21 examples/modbus-lua-io 实测（TCP / UDP / RTU over TCP）

参考从站 `192.168.123.2:2002`（mbslave.exe），同一套 Lua 脚本通过 `framing`/`transport`
参数切换三种链路。`examples/modbus-lua-io/` 含 `modbus.lua`（MBAP + RTU 成帧）、
`crc16.lua` 与 `retry.lua`（复制自 rs-iot `stdlib_seed`）。

**TCP**（`framing: tcp`）：

```text
u1 FC04 0..5: (0, 0, 24905, 0, 0, 11617)
u2 FC03 0..3: (13107, 17476, 24901, 11620)      # 00=0x3333, 01=0x4444
[info] u2 FC06 addr=0 value=13107 ok
[info] u2 FC06 addr=1 value=17476 ok
```

**UDP**（`framing: tcp` + `transport: udp`）：

```text
u1 FC04 0..5: (0, 0, 25370, 0, 0, 12082)
u2 FC03 0..3: (21845, 26214, 25366, 12085)      # 00=0x5555, 01=0x6666
[info] u2 FC06 addr=0 value=21845 ok
[info] u2 FC06 addr=1 value=26214 ok
```

**RTU over TCP**（`framing: rtu`）：

```text
u1 FC04 0..5: (0, 0, 26227, 0, 0, 12939)
u2 FC03 0..3: (30583, -30584, 26223, 12942)     # 00=0x7777, 01=0x8888
[info] u2 FC06 addr=0 value=30583 ok
[info] u2 FC06 addr=1 value=-30584 ok
```

停掉 simulator 后直读从站，写入值仍保留；unit1（FC04 输入寄存器）对 FC06/FC16
回 `illegal function (0x01)`，符合只读语义。REST 写入 `34952` 被 i16 范围拒绝
（`value Int(34952) is not valid for type i16`），改用 `-30584` 成功。

```text
$ just schema-check
schema-check: ok (2 example(s), 10 face example(s), 1 sub-example(s), 8 type template(s))
$ just gate
EXIT=0
passed=392 failed=0
```

## 2026-12-21 演示包编入 Lua TCP/UDP/串口 client

**构建改动**：`scripts/build-demo-package.sh` 的两种平台均以
`--no-default-features --features rest,lua,lua-io-serial` 构建 `bin/simulator`；
`docs/demo-agent-guide.md` 新增 §3.2.1，并随打包复制为包根 `AGENTS.md`。
脚本同时把相对 `OUT_ROOT`/`ZIP` 规范化为绝对路径，避免最终 `zip` 在错误目录创建文件。

**产物**（旧 `simulator-demo*` 包未改）：

```text
demo-output/simulator-demo-lua-io.zip         9.4 MB  e0bfcafdf21d5d8a866426f800c064e5b2ae1a339757c46bf2d50aa37a21b093
demo-output/simulator-demo-windows-lua-io.zip 12 MB   6c43da9c826d3f8911e13ee50f51181638241a1af89424aea25979cab533c5b7
```

两个 zip 的包根 `AGENTS.md` 都包含 `#### 3.2.1 客户端通讯：TCP / UDP / 串口（ctx.io）`；
Windows 包还包含 `desktop-console.exe`、`bin/consolectl.exe` 和 `bin/simulator.exe`。

**Linux 包烟测**（同一 shell 启动 `run.sh`，避免执行器回收后台子进程）：

```text
GET http://127.0.0.1:18080/                         -> 200，演示首页
GET http://127.0.0.1:28080/api/v1/features          -> {"features":["rest","lua"],...}
GET http://127.0.0.1:18080/api/v1/features          -> {"features":["rest","lua"],...}
GET http://127.0.0.1:18080/api/v1/devices/plant_demo/values -> 200，实时值
```

**串口 feature 探针**（包内 release 二进制，临时 plant）：

```text
$ timeout 3 demo-output/simulator-demo-lua-io/bin/simulator run /tmp/.../plant.yaml
[info] String("serial_probe ok=nil err=serial open /dev/simv2-no-such-serial: No such file or directory")
[simulator] ready: plant=serial-probe model_version=1 drivers=0
serial feature probe: PASS (ctx.io.serial reached the OS backend)
```

`timeout` 以 124 退出是探针预期的主动超时；关键证据是 `on_init` 已拿到串口后端的
`No such file or directory`，而不是 feature 缺失错误。

对比检查：Linux/Windows release 二进制都不再包含编译期分支字符串
``serial io requires the `io-serial` feature``。这只证明串口面已编入；Windows
未在 Windows 真机启动（本机为 Linux 交叉构建）。

**定向与完整门禁**：

```text
$ just lua-io-e2e
running 2 tests
test result: ok. 2 passed; 0 failed

$ just gate
EXIT=0
全部日志 test result: 0 failed（workspace 392 passed 基线）

$ cargo tree -p simulator --features lua-io-serial -i serialport
serialport v4.10.1
└── sim-lua v0.1.0
    └── simulator v0.1.0
```

源码 `default` 档仍不包含 `serialport`（`cargo tree -p simulator -i serialport` 报
`package ID specification serialport did not match`）；本次只改演示包的一键构建，不改
D124 的工作区 default feature 策略。

## 2026-12-21 desktop-console 单窗口导航拦截

**根因**：HMI 编辑器预览、2D/3D 列表浏览均使用 `window.open`
（`hmi-studio-v2/src/views/EditView.vue:384`、`ScreenListView.vue:89`、
`modules3d/views/ScreenList3DView.vue:140`）。Tauri 2.13.1 的新窗口默认策略是
`OnNewWindow::Deny`；桌面壳原来的 `open_web_entry` 只对启动器入口执行
`window.navigate`，没有处理页面内的新窗口请求，所以点击预览/浏览无可见结果。

**改动**：

- `apps/desktop-console/src-tauri/src/lib.rs` 创建 `web` 窗口时注册
  `on_new_window`。同源请求（由 `desktop_console_core::web_origin::same_web_origin`
  判定）调用已有 `web` 窗口的 `navigate`、`show`、`set_focus`，并始终返回
  `NewWindowResponse::Deny`；跨源请求直接拒绝，不产生额外 WebView。
- 新增 `apps/desktop-console/core/src/web_origin.rs`：只比较 HTTP(S) 的
  scheme/host/port，忽略 path/query/fragment；4 条单测覆盖同源、不同端口/scheme/host、
  userinfo、非 HTTP 和非法 URL。

**门禁**：

```text
$ cargo test -j 2 --manifest-path apps/desktop-console/core/Cargo.toml
13 unit passed; 11 cli_lifecycle passed; 3 demo_config passed

$ just gate
EXIT=0
全部 test result: 0 failed（396 passed 基线）

$ cargo xwin check --release --target x86_64-pc-windows-msvc \
    --manifest-path apps/desktop-console/src-tauri/Cargo.toml
Finished `release` profile ...（0 error）

$ cargo xwin build --release --target x86_64-pc-windows-msvc \
    --manifest-path apps/desktop-console/src-tauri/Cargo.toml
Finished `release` profile ...（仅第三方 LNK4099 告警）
desktop-console.exe  PE32+ executable (GUI) x86-64  8.8 MB
```

**带新壳的 Windows 包**（旧包未改）：

```text
demo-output/simulator-demo-windows-single-window.zip
12 MB  2c6bd77c99243327678db3f7a939a10d3e857650f94e5315426d042d3b352d51
包内 desktop-console.exe SHA-256 = 664fc407f966a2ea2b46e34dc1b8864c62731c32c1c51788da4b83dfaabd3f9e
与 target/x86_64-pc-windows-msvc/release/desktop-console.exe 一致
```

**Windows 真机回归确认（用户 2026-12-21）**：

1. 用新 `desktop-console.exe` 启动演示包，确认两个后台服务就绪。
2. 从 HMI 画面列表点击“浏览”，以及从 2D/3D 编辑器点击“预览”。
3. 断言始终只有一个 `web` 窗口，仍为同一 WebView，URL 切换到 `/hmi/view/...`
   或 `/hmi/view3d/...`，没有第二个 Tauri 窗口。
4. 点击跨源外链，确认不创建新 Tauri 窗口。

本次已用 origin 策略单测和 Windows 交叉编译覆盖代码路径；用户已在新 Windows 包中
确认同源预览/浏览保持在原有 `web` 窗口内，未产生第二个 Tauri 窗口。

## 2026-12-21 演示包 AGENTS 校正 + 内置 GLB 基路径

**代码修复**：`hmi-studio-v2/src/twin/glb-models.ts` 新增 `modelAssetUrl(file, baseUrl)`；
`custom-models.ts` 的 `forma-bracket` / `cabinet` 改用它。部署基路径为 `/hmi/` 时，
bundle 生成 `/hmi/models/bracket.glb` 与 `/hmi/models/cabinet.glb`，不再请求根 `/models`。
新增单测覆盖 `/`、`/hmi/`、`/hmi` 三种 base。

**HMI 门禁**：

```text
$ npx vitest run src/twin/custom-models.test.ts
4 passed

$ npm test
84 files / 1230 tests passed

$ npm run build
built successfully（仅有既有 chunk size 警告）
```

**包内冒烟**（Linux 包，demo-host `127.0.0.1:18080`）：

```text
GET /hmi/                              -> 200
GET /hmi/models/cabinet.glb            -> 200
GET /hmi/models/bracket.glb            -> 200
GET /api/v1/config/plant               -> 200
plant.lua.io.enable                    -> false
top-level lua                          -> null（正确：lua 在 plant.lua）
```

**产物**（两个平台同一 lua-io 功能包）：

```text
demo-output/simulator-demo-lua-io.zip
9.4 MB  SHA-256 784379455e862d2e19f75727b6638d694d949c8277e140a93cb131079882be82

demo-output/simulator-demo-windows-lua-io.zip
12 MB   SHA-256 3a32516e167b28f87e75cfc04214c418de3e1263a0abf5d38c539a1bd6054413
```

Windows 包完成交叉构建与哈希校验，未在 Windows 真机重新启动；Linux 包完成运行期烟测。

## 2026-12-21 Windows 停止后台服务加固（done，用户确认）

**代码路径**：`apps/desktop-console/core/src/lib.rs` 的 `terminate` 在 Windows 上不再只检查
`taskkill` 的 spawn 错误。新逻辑：

- 通过 `taskkill_path()` 优先调用 `%SystemRoot%\System32\taskkill.exe`（不依赖 PATH）；
- `/T /F` 返回非 0 时，立刻重试无 `/T`，再调用 Win32 `TerminateProcess`；
- 超时后再次无树 `taskkill` + `TerminateProcess`，最后才报错；
- 新增 `cli_force_kills_a_service_that_ignores_sigterm`，验证超时后的强制终止兜底。

**门禁**：

```text
$ cargo test -j 2 --manifest-path apps/desktop-console/core/Cargo.toml
13 + 12 + 3 passed; 0 failed

$ cargo clippy -j 2 --manifest-path apps/desktop-console/core/Cargo.toml --all-targets -- -D warnings
Finished successfully

$ cargo xwin check --release --target x86_64-pc-windows-msvc \
    --manifest-path apps/desktop-console/core/Cargo.toml
Finished successfully
```

**Windows 包**：`demo-output/simulator-demo-windows-lua-io.zip`（12 MB，SHA-256
`02cd88c960df716391361ffd102d5c39749b3e8ed90dd1ed18e0f555de50946a`）已重建，包内
`desktop-console.exe` / `consolectl.exe` 与交叉构建产物哈希一致。用户于 2026-12-21 在
Windows 真机确认“停止全部”成功；本轮不额外宣称重启流程已验证。

## 2026-12-22 Linux desktop-console 打包（D126）

**构建环境**：宿主机无 `webkit2gtk-4.1`/`glib-2.0` 开发库；新增
`scripts/docker/tauri-linux.Dockerfile`，在 Ubuntu 24.04 镜像中安装 Tauri 2.13.1 所需依赖
（WebKitGTK 4.1 / JavaScriptCoreGTK 4.1 / GTK3 / libsoup3）及 Xvfb/xauth/dbus-x11/xdotool，
使用宿主 Rust 1.100.1 工具链构建。镜像内实测：

```text
libwebkit2gtk-4.1-0=2.52.6-0ubuntu0.24.04.2
libjavascriptcoregtk-4.1-0=2.52.6-0ubuntu0.24.04.2
libgtk-3-0t64=3.24.41-4ubuntu1.3
libsoup-3.0-0=3.4.4-5ubuntu0.11
libglib2.0-0t64=2.80.0-6ubuntu3.10
```

**构建**：

```text
$ TAURI_TARGET_DIR=apps/desktop-console/src-tauri/target \
    ./scripts/build-tauri-linux.sh build --release -j 2 --locked
[tauri-linux] building image simulator-v2-tauri-linux:latest
[tauri-linux] cargo build --release -j 2 --locked (target: .../apps/desktop-console/src-tauri/target)
Finished `release` profile [optimized] target(s) in 5m 33s

$ OUT_ROOT=demo-output/simulator-demo-lua-io \
    ZIP=demo-output/simulator-demo-lua-io.zip PLATFORM=linux \
    ./scripts/build-demo-package.sh
[demo] build the Tauri desktop shell for linux (Ubuntu 24.04 container)
[demo] package: /home/ncpe/iot-git/simulator-v2/demo-output/simulator-demo-lua-io.zip
```

**产物**：

```text
desktop-console  ELF 64-bit LSB pie executable, x86-64, stripped  7.8 MB
包内 desktop-console SHA-256 =
40193c6df3dc6baa3f2b2dc914f9b782d798573a1e862a1d90b59e6596a635c5
与 apps/desktop-console/src-tauri/target/release/desktop-console 一致

demo-output/simulator-demo-lua-io.zip  13,082,691 bytes
SHA-256 d1d5d0375fe6ab4a594066b221995d78719729072ac8ad52e065bd2ab4d9d396
zip.sha256 校验：OK
```

包根现在含 `desktop-console`、`bin/consolectl`、`bin/simulator`、`bin/demo-host`、
`console.toml`、`README.txt`、`AGENTS.md`；解压后 `desktop-console` 可执行位保留。

**Linux 包烟测**（`cd demo-output/simulator-demo-lua-io`）：

```text
$ ./bin/consolectl start
ready  Simulator 仿真内核 已就绪（PID 575381）
ready  统一 Web 入口 已就绪（PID 575420）
simulator  alive  healthy  575381
demo-host  alive  healthy  575420

$ curl -fsS http://127.0.0.1:18080/                         -> demo-host 首页 HTML
$ curl -fsS http://127.0.0.1:28080/api/v1/features           -> {"features":["rest","lua"],"model_version":1}
$ curl -fsS http://127.0.0.1:18080/api/v1/devices/plant_demo/values -> 200 JSON 实时值
$ ./bin/consolectl stop
stopping/stopped 统一 Web 入口；stopping/stopped Simulator 仿真内核
simulator  stopped  unhealthy  -
demo-host  stopped  unhealthy  -
```

**桌面壳运行验证（Docker + Xvfb，解压 zip 后执行）**：

```text
window_search_found=1
all_window_names:
desktop-console
桌面控制台
演示首页
consolectl_status:
simulator	alive	healthy	113
demo-host	alive	healthy	148
```

桌面进程始终存活，Auto-start 拉起两个服务，Auto-open 创建默认 Web 窗口；测试结束由
`consolectl stop` 清理服务并终止壳。日志中的
`dbind-WARNING ... AT-SPI ... org.a11y.Bus ...` 是 Xvfb/无桌面辅助总线环境告警，不是启动失败。
本验证只能证明 ELF 依赖可加载、窗口可创建、进程不立即退出；真实 Linux 桌面的鼠标交互、
窗口管理器行为和不同发行版兼容性仍需目标机人工验收，未在本轮宣称已验证。

**门禁**：

```text
$ just gate
cargo fmt --all -- --check
cargo clippy -j 2 --workspace --all-targets -- -D warnings
cargo test -j 2 --workspace
node --test crates/simulator/web/test/generation.test.mjs  (13 passed)
python3 tools/check_schema.py  (ok: 2 example(s), 10 face example(s), 1 sub-example(s), 8 type template(s))
desktop-console: 13 + 12 + 3 passed; 0 failed
全部 test result: 0 failed（workspace 基线 392 passed；仅既有的 IEC104 dev-dependency
deprecated 告警，无新增失败）
```

### 2026-12-28 / LTM-1 日志配置 + 日志环（MVS）

**范围**：`LogCfg.ring_buffer_capacity`（默认 2000）、`LogEntry`/`LogQuery`/`LogRing`、
容量变更进入 `restart_reasons`；本任务不接 tracing/REST/SSE，不触碰协议从站。

**红灯**

```text
$ cargo test -j 2 -p sim-core --test config_validation log_ring
error[E0609]: no field `ring_buffer_capacity` on type `LogCfg`

$ cargo test -j 2 -p simulator --test observability_log
error[E0432]: unresolved import `simulator::observability`

$ cargo test -j 2 -p simulator --lib log_ring_capacity_change_requires_restart
assertion `left == right` failed
  left: []
 right: ["log.ring_buffer_capacity"]
```

**绿灯**

```text
$ cargo test -j 2 -p sim-core --test config_validation
running 7 tests ... test result: ok. 7 passed; 0 failed

$ cargo test -j 2 -p simulator --test observability_log
running 5 tests ... test result: ok. 5 passed; 0 failed

$ cargo test -j 2 -p simulator --no-default-features --features rest --test observability_log
running 5 tests ... test result: ok. 5 passed; 0 failed

$ cargo test -j 2 -p simulator --lib observability::log_ring
running 2 tests ... test result: ok. 2 passed; 0 failed

$ cargo test -j 2 -p simulator --lib log_ring_capacity_change_requires_restart
running 1 test ... test result: ok. 1 passed; 0 failed
```

**门禁**

```text
$ just gate
cargo fmt --all -- --check
cargo clippy -j 2 --workspace --all-targets -- -D warnings
cargo test -j 2 --workspace
node --test crates/simulator/web/test/generation.test.mjs  (13 passed)
python3 tools/check_schema.py  (ok: 2 example(s), 10 face example(s), 1 sub-example(s), 8 type template(s))
desktop-console: 13 + 12 + 3 passed; 0 failed
exit 0
```

结论：pass。已有 IEC104 dev-dependency 的 rustls deprecated 告警仍在，非本任务新增。
未覆盖：日志环尚未接入 tracing layer、`/logs/recent`、SSE 或控制台；这些属于 LTM-2 及后续任务。

### 2026-12-28 / LTM-2 日志环接入 tracing/REST/SSE（MVS）

**范围**：`RingBufferLayer`、`Observability`/`ObservabilityEvent` 有界总线、
`GET /api/v1/logs/recent`、`GET /api/v1/observability/stream`。不改变现有 runtime SSE。

**红灯**

```text
$ cargo test -j 2 -p simulator --test observability_e2e
error[E0432]: unresolved imports `simulator::observability::Observability`,
              `simulator::observability::RingBufferLayer`
error[E0599]: no method named `observability` found for struct MutexGuard<'_, DriverManager>
```

**绿灯**

```text
$ cargo test -j 2 -p simulator --test observability_e2e
running 6 tests ... test result: ok. 6 passed; 0 failed
# ltm_ring_layer_captures_info_and_io_trace / ignores_below_info /
# logs_recent_returns_newest_first / observability_stream_emits_log_frame /
# logs_recent_target_io_trace_returns_packet_entries / filtered_types_only_emit_requested

$ cargo test -j 2 -p simulator --lib observability
running 3 tests ... test result: ok. 3 passed; 0 failed

$ cargo test -j 2 -p simulator --test rest_e2e
running 2 tests ... test result: ok. 2 passed; 0 failed

$ cargo test -j 2 -p simulator --test web_e2e
running 1 test ... test result: ok. 1 passed; 0 failed
```

**门禁**

```text
$ cargo fmt --all -- --check
$ cargo clippy -j 2 --workspace --all-targets -- -D warnings
Finished `dev` profile ... (仅既有 iec104sim-core rustls deprecated 告警)
exit 0
```

结论：pass。日志环已由 tracing layer 接入，REST/SSE 可从同一 ring/总线读取。
未覆盖：loopback-only 防护、trace 控制、packet 的协议落点、控制台日志页（LTM-6/LTM-7–LTM-11）。

### 2026-12-28 / LTM-3 `ctx:log` 结构化（MVS）

**范围**：`ctx:log(level, ...)` 从 `eprintln!` 改为 `target=sim_lua` 的 tracing event，
带 `device_id`，由 LTM-2 的 ring layer 进入日志环；字符串参数按文本而非 Debug 包装输出。

**红灯**

```text
$ cargo test -j 2 -p simulator --test ctx_log_e2e
running 3 tests ... test result: FAILED. 0 passed; 3 failed
# 旧实现 stderr 仍有 [warn] String("warn line")；ring query 结果为空，device_id 断言失败
```

**绿灯**

```text
$ cargo test -j 2 -p simulator --test ctx_log_e2e
running 3 tests ... test result: ok. 3 passed; 0 failed
# carries_device_id / enters_ring_not_only_stderr / respects_requested_level

$ cargo test -j 2 -p sim-lua
7 + 5 + 3 + 2 + 2 + 13 + 3 + 4 tests ... 0 failed

$ cargo clippy -j 2 --workspace --all-targets -- -D warnings
Finished `dev` profile ... (仅既有 iec104sim-core rustls deprecated 告警)
exit 0
```

结论：pass。`ctx:log` 可经 `GET /api/v1/logs/recent?target=sim_lua` 与 SSE 观察，
`fields.device_id` 可用于按设备过滤。未覆盖：`ctx.io` 客户端报文 trace（本期非目标）。

### 2026-12-28 / LTM-4 高风险库管协议详细日志（MVS）

**范围**：OPC UA/S7/EIP 详细日志，RTU/IEC101/S7PPI/FINS/MELSEC/DLMS 生命周期/错误日志。
不承诺 OPC UA/S7/EIP 的 socket 裸字节，不伪造 EIP 上游连接回调。

**红灯（旧提交 `4b79170` 复现）**

为补足 TDD 证据，在 `/tmp/simulator-v2-ltm4-red` 临时 worktree 检出旧提交
`4b79170`，复制同一份 `driver_logs_e2e.rs` 与 Cargo test 条目后运行：

```text
$ cargo test -j 2 -p simulator --features "s7,eip,fins" --test driver_logs_e2e
running 4 tests ... test result: FAILED. 0 passed; 4 failed
# 旧实现仅输出 [s7] server listening / [eip] explicit tag server / [fins] UDP server；
# ring 查询为空：opcua write、s7 write、eip server_start、fins server_start 全部失败。
```

临时 worktree 已删除；该 RED 只验证“日志缺失时测试会失败”，不修改主工作区。

**绿灯**

```text
$ cargo test -j 2 -p simulator --features "s7,eip,fins" --test driver_logs_e2e
running 4 tests ... test result: ok. 4 passed; 0 failed
# opcua write / s7 area write / eip lifecycle+writeback / fins lifecycle+error

$ cargo test -j 2 -p simulator --features "s7" --test s7_e2e
1 passed
$ cargo test -j 2 -p simulator --features "eip" --test eip_e2e
1 passed
$ cargo test -j 2 -p simulator --features "fins" --test fins_e2e
3 passed
$ cargo test -j 2 -p simulator --test opcua_e2e
3 passed
$ cargo test -j 2 -p simulator --features "s7,eip" --lib s7::image
4 passed
$ cargo test -j 2 -p simulator --features "s7,eip" --lib eip::image
3 passed
```

**门禁**

```text
$ cargo clippy -j 2 -p simulator --all-targets --features full -- -D warnings
Finished `dev` profile ... (仅既有 iec104sim-core rustls deprecated 告警)
exit 0
```

结论：pass（TDD 先红后绿 + 功能回归）。旧提交 RED 4/4、修复提交绿 4/4；没有把绿灯冒充先红后绿。
未覆盖：OPC UA/S7/EIP raw hex；EIP 上游库无连接回调；DLMS/DLT645 口令完整 payload 不在本任务日志中输出。

### 2026-12-28 / LTM-5 Trace 核心（MVS）

**范围**：`TraceRegistry`/`TraceState`、`TraceKind`/`Dir`/`dump`/`hex`/`redact_bytes`、
Tokio `TraceIo`。不接 trace API，也不落任何协议从站。

**红灯**

```text
$ cargo test -j 2 -p simulator --test trace_core
error[E0432]: unresolved imports `simulator::observability::dump`, `...::TraceRegistry`
```

**绿灯**

```text
$ cargo test -j 2 -p simulator --test trace_core
running 7 tests ... test result: ok. 7 passed; 0 failed
# activates_and_expires_lazily / inactive_dump_is_noop / hex_is_space_separated_uppercase /
# caps_at_4096_and_keeps_total_len / redacts_dlt645_password_bytes /
# trace_kind_serializes_raw_none / trace_io_dumps_tx_and_rx
```

结论：pass。trace 关闭时 `dump` 只查一次 registry；4096 截断、`total_len` 与脱敏契约已 pin。
未覆盖：HTTP trace API、驱动 `trace_kind`、四从站接入（LTM-6/LTM-7–LTM-10）。

### 2026-12-28 / LTM-6 Trace API、状态与 loopback（MVS）

**范围**：trace 控制端点、`DriverStatus.trace_kind`、loopback-only、stop/reload/TTL 清理。

**红灯**

```text
$ cargo test -j 2 -p simulator --test trace_api_e2e
error[E0432]: unresolved import `simulator::rest::is_loopback`
```

**绿灯**

```text
$ cargo test -j 2 -p simulator --test trace_api_e2e
running 4 tests ... test result: ok. 4 passed; 0 failed
# lifecycle+status / unknown-stopped-unsupported / stop+lazy expiry / loopback predicate

$ cargo test -j 2 -p simulator --test observability_e2e
6 passed
$ cargo test -j 2 -p simulator --test rest_e2e
2 passed
$ cargo test -j 2 -p simulator --test web_e2e
1 passed
$ cargo clippy -j 2 -p simulator --all-targets --features full -- -D warnings
Finished `dev` profile ... exit 0
```

结论：pass。Loopback 以 `ConnectInfo` 对端判定，`0.0.0.0`/LAN 对端不视为 loopback；
纯谓词用单测覆盖，未在本机用非 loopback 地址做实际 HTTP 连接（未覆盖项）。

### 2026-12-28 / LTM-7 Modbus TCP raw trace（MVS）

**范围**：Modbus TCP `read`/`write_all` 边界的 RX/TX dump；关闭态不产生 packet。

**绿灯**

```text
$ cargo test -j 2 -p simulator --test trace_modbus_e2e
running 2 tests ... test result: ok. 2 passed; 0 failed
# FC3 exact RX/TX hex + total_len + peer/conn_id；inactive emits none
```

**TDD 诚实缺口**：本任务 hook 与 e2e 同批落地，未保留独立 RED；期间出现的失败是
fixture（unit binding/FC 类型）和 socket 读帧错误，不能算 TDD 证据。功能绿灯有效，
但不把该过程冒充先红后绿。

### 2026-12-28 / LTM-8 IEC104 raw trace（MVS → 复核后补真实 I-frame）

**首版的问题（复核发现，非自检）**：用例名写 `captures_startdt_and_i_frame`，实现只发
STARTDT U-frame，断言也只覆盖 U-frame。名称声称覆盖 I-frame 而证据没有，属过度声明。

**修正**：`interrogate()` 在**同一条连接**上完成 STARTDT 握手后再发 C_IC_NA_1(QOI=20)
GI I-frame（分两条连接无效：从站在链路未启动时忽略 I-frame），并把断言从「某条 dump 恰好
等于某帧」改成「按 dir 重组的字节流切回 APDU 后，与线上实际收发逐 APDU 相等」——写边界会
合并多个 APDU，只有重组后比较才成立。另加 `i_frames > 0`，直接钉住 I-frame 存在。

```text
$ cargo test -j 2 -p simulator --features "rest,modbus,iec104" --test trace_iec104_e2e
running 2 tests ... test result: ok. 2 passed; 0 failed
# rx == [STARTDT act, GI I-frame]；tx == 从站实际发送的每一 APDU（含编号 I-frame）
# 关闭态改为跑完整会话（含 GI），仍 0 packet
```

修正过程中的真实 RED（断言收紧后暴露的实现/期望差异，非 TDD 红）：
`every slave APDU must be traced, wanted 68 0B ... in [...]`（写合并）、
`left: [[104,4,11,...], ...] right: [[104,11,...], ...]`（ring 为 newest-first，重组前需
反序）。两条都是测试自身的口径错误，修的是测试而不是实现。

**TDD 诚实缺口**：hook 与 e2e 同批落地，未保留独立 RED；本轮补的是断言强度，不是先红后绿。

### 2026-12-28 / LTM-9 PMU raw trace（MVS）

```text
$ cargo test -j 2 -p simulator --features pmu --test trace_pmu_e2e
running 2 tests ... test result: ok. 2 passed; 0 failed
# mgmt rx/tx + data tx with pipe fields；inactive emits none
```

**TDD 诚实缺口**：hook 与 e2e 同批落地，未保留独立 RED；不把 fixture 调试失败冒充 TDD。

### 2026-12-28 / LTM-10 DLT645 raw trace（TCP + 串口，复核后补串口 e2e）

```text
$ cargo test -j 2 -p simulator --features dlt645 --test trace_dlt645_e2e
running 3 tests ... test result: ok. 3 passed; 0 failed
# tcp frame dump + write password/operator zeroed + inactive none
# serial (socat pty) frame dump + write password/operator zeroed
```

**首版缺口（复核点名）**：只有 TCP e2e，串口仅凭「与 TCP 共用 `Handler::handle`」推定可用，
而计划 DoD 明确要 TCP + 串口。共用 dump 函数不代表串口 worker 的接线正确，推定不能当验证。

**补齐**：`serial::ltm_dlt645_serial_trace_redacts_write_password_and_operator`——socat pty
对 + `transport: rtu` 从站，跑读→写→验证读三次交换，断言：
- 25 字节写帧的 dump 在 `14..22` 全零（口令 + 操作者码），`total_len` 仍为 25；
- `peer` 字段是串口设备路径（串口的“对端”就是那条线）；
- 线上真实帧仍带口令（`18..26 == 37 33 33 33 33 33 33 33`，即 +0x33 编码后的
  `04000000` + 全零操作者码）——若线上也归零，表计会直接拒写，脱敏就成了 bug 而非特性；
- 同一断言在 TCP 用例里也已存在。

写口径的两次失败是测试自己的偏移算错（忘了 `FE` 前导占 4 字节），修正的是测试。

### 2026-12-28 / LTM-11 最小控制台（MVS → 复核后补真实浏览器验收）

**红灯**

```text
$ cargo test -j 2 -p simulator --test web_e2e
app.js must contain renderLogs
```

**绿灯**

```text
$ cargo test -j 2 -p simulator --test web_e2e
running 1 test ... test result: ok. 1 passed; 0 failed
$ node --check crates/simulator/web/app.js
exit 0
```

**首版缺口（复核点名）**：只有 `web_e2e` 静态字符串守卫 + `node --check`，没有任何真实浏览器
执行。静态守卫能证明标识符存在，不能证明 DOM 代码跑起来。本机有 Chromium，属可补而非不可达。

**补齐——真实浏览器 e2e**：`crates/simulator/tests/web_console_cdp.rs` 启动真实
`simulator run` 进程（解析其自报 REST 地址），再用 `web/test/console-cdp.mjs` 通过 CDP
驱动 headless Chromium（`--remote-debugging-port=0` + `DevToolsActivePort`，Node 24 自带
`WebSocket`，不引入 Playwright/npm 依赖）。断言四步，全部走渲染后的 DOM：

1. `#/logs` 渲染出 `.log-row`（不是空态），并截图；
2. 驱动详情 `trace_kind` 单元格读出 `raw`；
3. 点 `[data-action="trace-start"]` → 面板带 `active`；跑一次真实 Modbus FC=04 →
   点「刷新报文」→ `.packet-row >= 2` 且同时含 `rx`/`tx`，再截图；
4. 点 `[data-action="trace-stop"]` → `active` 消失。

```text
$ cargo test -j 2 -p simulator --features "rest,modbus" --test web_console_cdp -- --nocapture
screenshot: /tmp/simulator-v2-console-cdp-<pid>-run/artifacts/logs.png
screenshot: /tmp/simulator-v2-console-cdp-<pid>-run/artifacts/trace-active.png
test the_console_logs_and_trace_panels_work_in_a_real_browser ... ok
test result: ok. 1 passed; 0 failed

$ node crates/simulator/web/test/console-cdp.mjs --base http://127.0.0.1:<port> \
    --chromium /home/ncpe/.local/bin/chromium --artifacts /tmp/ltm11-artifacts3
{"status":"ok","log_rows":1,"log_heading":"日志","trace_kind":"raw","packets":2, ...}
```

**真实浏览器验收暴露的三个缺陷（都不是推演，是截图/超时逼出来的）**：

1. **激活态样式挂钩从未生效**：`panelHead('报文 Trace', activeTrace ? 'active' : '', …)`
   把 `active` 传成了**计数徽标**参数，面板 class 始终是 `trace-panel`。CDP 等
   `.trace-panel.active` 直接超时才发现。改为 class 拼接，并补
   `.trace-panel.active { border-color: …; box-shadow: inset 3px 0 0 var(--accent); }`。
2. **日志行三列重叠溢出**：`.log-row` 时间列固定 76px，装不下 RFC3339 纳秒时间戳，
   截图里时间与 target 文字叠在一起。列宽改 186px + 溢出省略号 + `title` 提示。
3. **四个 trace 从站没有任何 lifecycle 日志**：Modbus TCP/IEC104/PMU/DLT645 只 `eprintln!`
   或不打印，ring 里没有 `simulator::driver` 事件。结果是日志页在最常见的
   Modbus-only plant 上整页空白。按既有约定（与 RTU/OPC UA 同 shape）补齐四面
   `server_start`/`server_stop`（DLT645 的 TCP 与串口两条 start 都覆盖）。

`web_e2e` 静态守卫同步钉住 `trace-refresh` 与 `.trace-panel.active`，避免这三个修复再退化。
未覆盖：SSE 实时**追加**（脚本只验证连接已建立与手动刷新后的列表，没断言不点刷新也会自动增长）。



### 2026-12-28 / LTM-12 trace 开销基线、串口/浏览器缺口收口与全量门禁（MVS 收口）

**执行方式**：LTM-2–LTM-11 由子 Agent 自主实现并提交；主线程逐段复核，
下列三处缺口是**复核发现的**，由主线程退回后补齐，不是 Agent 自检发现。

**复核发现并修正的三处过度声明**

| 编号 | Agent 原状态 | 事实 | 处置 |
|---|---|---|---|
| R1 | LTM-4 done | e2e 与实现同批落地，无 RED | 在旧提交 `4b79170` 的临时 worktree 复跑同一用例得 4/4 RED，修复后 4/4 绿（`589ce42` 记录） |
| R2 | LTM-10 done | 只有 TCP e2e，串口凭“与 TCP 共用 `Handler`”推定 | 补 socat pty 串口 trace 用例（3/3），并断言线上真实帧仍带口令 |
| R3 | LTM-11 done | 只有静态字符串守卫 + `node --check` | 补真实 Chromium/CDP 用例，暴露 3 个真缺陷（见 LTM-11 条目） |

LTM-8 另有一处名称与证据不符（`captures_startdt_and_i_frame` 实际只发 U-frame），
已改为在同一条连接上跑完整 GI 并按 APDU 重组逐帧比对。

**trace 关闭/开启吞吐基线（release，loopback，单客户端，`--test-threads=1`）**

命令：

```text
cargo test -j 2 --release -p simulator --features "modbus,pmu" --test trace_perf_probe \
  -- --ignored --nocapture --test-threads=1
```

跑了 **13 次**（Modbus 7 次 / PMU 6 次），每次 3 轮 off/on 交替。汇总（off→on，req/s）：

| 面 | off 范围 | on 范围 | 代价范围 | 代价均值 |
|---|---|---|---|---|
| Modbus TCP | 26632–30402 | 23902–25842 | **6.3–18.1%** | 11.5% |
| PMU mgmt | 24434–33325 | 22710–24511 | **4.5–26.4%** | 11.2% |

关键读法：**on 臂其实很稳**（Modbus 23.9k–25.8k、PMU 22.7k–24.5k，离散 8%），
摆动几乎全在 **off 臂**（PMU off 24434–33325，离散 33%）。因此百分比是被
off 臂噪声放大的，不能拿单次数字当结论。

延迟（同批运行的 p50/p99 均值差）：p50 稳定 **+2 至 +7 µs**（两侧均值约 +3.5 µs）；
**p99 无可测增量**——逐次差值落在 −22 至 +27 µs、均值约 0，即在本机噪声之内，
不声称 p99 变差，也不声称它没变（分辨率不够）。

结论（已验证）：

- arm trace 的吞吐代价**均值约 11%**，观测范围 4.5–26.4%；没有出现数量级塌陷。
- p50 延迟代价稳定在几微秒量级；p99 在本机噪声内，无法判定。
- 关闭态也不是零成本：每帧仍取一次 registry 读锁——这是所有操作员的常态基线。
- 未验证：精确百分比。本机噪声（off 臂 33% 离散）大于要测的效应本身，不硬造。

**更正**：提交 `1db09e7` 的提交信息写的是「single-digit to ~18%」，那是基于当时
3 次观测；随后的运行里 PMU 到过一次 **26.4%**（off 33325 的离群轮）。以本表为准。

**IEC104 吞吐未测（诚实边界）**：探针以「每请求一次完整 GI 事务」为口径，跑不通。
已验证的事实是：修好 GI 报文（见下）之后，**未 arm trace 的 off 臂**仍挂起 6 分 42 秒、
CPU 只用了 1 秒（`ps`：ELAPSED 06:42 / TIME 00:00:01 / %CPU 0.4），即阻塞在 socket 等待上，
而不是在 trace 代码上——所以这个探针测不到 trace 代价。已删除该探针，而不是留一个
会挂十几分钟的 landmine 或把无关数字写进结论。
推断（未验证，不写成结论）：等待点大概是监视方向的 `push_ms` 节拍 / k=12 窗口，
但本轮没有证据指认，不再深挖。
排查过程共改 4 处，前 3 处都没修到根因：① `#[test]` → `#[tokio::test]`（`start()` 里的
`TcpListener::from_std` 需要 reactor，这是真错但非卡点）；② 每臂新建连接 → 全程复用一条
（避免撞 `max_connections`）；③ 改为随收随 ack（避免塞满 k=12 窗口）；④ 才是根因——
GI 的 ASDU 少了 3 字节 IOA，`check_gi` 要求 body 恰为 IOA(3)+QOI(1)，所以从站按规范回了
`ACTCON|NEG`。根因是靠临时打印实际收到的帧（`68 0B ... 64 01 47 ...`，`0x47` = 7|0x40）
定位的，不是靠推演。调试用的 `eprintln!` 已从测试文件移除（`grep` 全仓 0 命中），
其余调试产物都在仓库外的 `/tmp`，未进入提交。
IEC104 的 raw trace 仍有行为级覆盖（`trace_iec104_e2e` 2/2，逐 APDU 比对），
**数值开销未测**。

**顺带修掉的真实缺陷**

- `apply_model` 重建的 `SimulationState` 没有带上进程级 trace registry：config apply
  之后**所有** raw trace 变成静默 no-op，直到重启。补 `set_trace` 注入，两级回归
  （`trace_survives_a_config_apply` 走 manager、`..._over_rest` 走 REST）。
  **发现方式更正**：先前把它记成「CDP 验收暴露」是错的——`console-cdp.mjs` 从不发
  config apply（全文无 `config/reload` / `PUT`），不可能触发这条路径。该修复由子 Agent
  在 LTM-12 补口子时加入，其实际发现途径我没有证据，故不写。
  缺陷本身已用变异测试证真（不是投机修复）：删掉 `set_trace` 那一行后
  `trace_api_e2e` 得 `4 passed; 2 failed`，两条 config-apply 用例各自 panic；恢复后全绿。
- 控制台 `panelHead` 的 `active` 被当成计数徽标传入，激活态样式从未生效
  （这条确由 CDP 等 `.trace-panel.active` 超时暴露）。
- `.log-row` 时间列 76px 装不下 RFC3339 时间戳，三列重叠溢出。
- 四个 trace 从站没有任何进 ring 的 lifecycle 日志，最常见的 Modbus-only plant
  日志页整页空白；补齐四面 `server_start`/`server_stop`（DLT645 TCP + 串口两条 start 都覆盖）。
- 两条 config-apply trace 断言在 `write_all` 与 Tx dump 之间竞态，全仓并行时读到
  `1 != 2`（单跑绿，掩盖了它）；改为 2s 有界轮询后 10/10 绿。见下「收口复跑」。

**feature-matrix 档的真实 lint 失败与修法**

`just gate-full` 首轮 **EXIT=101**：新增串口用例的 `spawn_pty_pair` 在超时 `panic!`
路径上丢弃了仍在运行的 `socat`，触发 `clippy::zombie_processes`（`-D warnings`）。
`PtyPair::drop` 只覆盖成功路径。修法是在 panic 前 `kill()` + `wait()`，
**不用** `#[allow]` 压掉（那会真的留僵尸）。

**全量门禁（真实输出）**

```text
$ cargo fmt --all -- --check        → EXIT=0
$ just gate                          → EXIT=0（434 passed / 0 failed / 4 ignored，76 个测试块）
$ just gate-full                     → EXIT=0（1015 passed / 0 failed / 6 ignored，145 个测试块）
$ cargo clippy -j 2 -p simulator --features full --all-targets -- -D warnings → EXIT=0
$ cargo clippy -j 2 -p simulator --no-default-features --features rest --all-targets -- -D warnings → EXIT=0
```

后两条 clippy 与首条 workspace clippy 都在 `just gate-full` 的 `feature-matrix` /
`gate` recipe 内执行（日志行 2 / 2542 / 2753），不是额外手跑的旁路。

`just gate` 已包含 `web_console_cdp`（真实浏览器用例进入常规门禁，不是手工一次性验收）。
既有 IEC104 dev-dependency 的 rustls deprecated 告警仍在，非本轮新增。

**收口复跑（`9afb5b6`）——上面两行数字曾经不可复现**

上述 EXIT=0 记录的是当时的树。收口阶段在**最终树**上复跑，`just gate` 连续两次红：

| 现象 | 真实输出 | 根因 | 修复 |
|---|---|---|---|
| clippy 失败 | `error: unnecessary use of \`get("peer").is_some()\``（`tests/trace_modbus_e2e.rs:161:23`、`:162:26`） | 主线程曾把 `contains_key` 版修复误判为 no-op 并用 `git checkout --` 丢弃，HEAD 变红 | `28fe08c`：改回 `contains_key`（值本就不读，`is_some()` 触发 `unnecessary_option` + `-D warnings`） |
| 用例失败 | `assertion left == right failed: trace must still capture after a REST config apply / left: 1 / right: 2`（`tests/trace_api_e2e.rs:356`，同文件 `:306` 同型）；5 passed / 1 failed | **不是随机 flaky，是测试侧竞态**：从站在 `write_all` **之后**才 dump Tx（`src/driver_modbus.rs:362-366`），客户端拿到应答即断言时调度器一推迟就只看到 Rx；单跑恰好绿，所以之前的「6 passed」掩盖了它 | `9afb5b6`：加 `wait_for_packets`（20ms 间隔、上限 2s 的有界轮询），两处断言改用；计数仍严格 `== 2`，registry 真没接上照样失败 |

Tx dump 放在 `write_all` 之后是**正确顺序**（先把字节交出去，再记账），故改测试不改实现。
其他 trace 用例（iec104/pmu/dlt645/modbus）在往返后都有 80–150ms 等待，因此不受该窗口影响
（逐个核对过 `grep sleep`）。

修复后的复跑证据（最终树，真实输出）：

```text
$ for i in 1..10: cargo test -j 2 -p simulator --test trace_api_e2e
  → 10/10 全部 "test result: ok. 6 passed; 0 failed"（7.84s–14.82s，无一次 FAILED）
$ just gate      → EXIT=0（434 passed / 0 failed / 4 ignored，76 块）
$ just gate-full → EXIT=0（1015 passed / 0 failed / 6 ignored，145 块）
```

即上文两行门禁数字在**最终树上重新成立**（此前是旧树上的读数，中间被我自己引入的
clippy 回归和这条竞态打断过）。

**LTM-2–LTM-12 定向测试（主线程独立复跑）**

```text
trace_api_e2e      6 passed   trace_modbus_e2e   2 passed   trace_iec104_e2e  2 passed
trace_pmu_e2e      2 passed   trace_dlt645_e2e   3 passed   trace_core        7 passed
observability_e2e  6 passed   ctx_log_e2e        3 passed   driver_logs_e2e   4 passed
web_e2e            1 passed   web_console_cdp    1 passed   trace_perf_probe  2 passed (ignored by default)
```

**未覆盖 / 未做（不为凑数冒充完成）**

- IEC104 / OPC UA / S7 / EIP 的 raw 报文 hex：非目标（库或 vendor 管 socket，无字节回调）。
- Modbus RTU、IEC101、S7PPI、FINS、MELSEC、DLMS 的 raw hex：非目标，只有结构化日志。
- IEC104 的 trace 数值开销：未测（见上）。
- 精确的 trace 开销百分比：机器噪声不支持，只给区间。
- 语义 trace、日志落盘/轮转、跨重启历史回放、报文持久化、JWT/RBAC、非 loopback 访问。
- 控制台 SSE 实时**自动追加**：只验证连接已建立与手动刷新后的列表，未断言不点刷新也会增长。
- EIP 上游库无连接级回调：只有生命周期与写回日志，未伪造 per-connection 事件。
