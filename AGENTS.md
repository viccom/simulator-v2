# simulator-v2 — 项目规则（Codex）

> 状态：M1–M6 完成（含 M6-A/M6-B 收口）；**M7 已完成**（T7.0–T7.7：D89–D94 配置 API + 内嵌零构建控制台）。当前已有 core 模型/调度、每设备 Lua、feature matrix、DriverManager/动态 config、Modbus TCP/RTU、OPC UA、IEC104/101、PMU、S7、**S7-200 PPI（s7ppi，串口）**、EtherNet/IP、MELSEC、FINS、DLMS、REST/SSE、`/api/v1/config/*` CRUD、内嵌控制台、**Lua 客户端通讯（`ctx.io`，opt-in，D124/D125）**、v1 迁移/差分（v2 内基线，非双跑）、设备类型库与 `simulator run`。
> 本文件是项目级硬约束；`docs/architecture.md` 是设计说明。冲突时以本文件、`docs/decisions.md` 和 `docs/implementation-plan.md` 为准。

## 1. 项目定位与不变量

simulator-v2 是工业协议仿真器：用 Device/Variable 表达物理设备，用每台设备一份 Lua 脚本表达设备内因果，实时数据 only，协议驱动是模型投影。

以下是不变量，任何任务都不得绕过：

- 领域模型是 `Plant → Device → Variable`；`group` 只是 Variable 的可选分组，不引入 IEC 61850 的 LD/LN/DO/DA 强制层级。
- 每台设备一份 Lua、一个独立 VM、一份独立 `ctx.state`；脚本只能访问本设备变量，禁止跨设备 get/set。
- Lua 出站通讯是**唯一的沙箱出网面**，且必须 opt-in：`lua.io.enable` 默认 `false`，`ctx.io` 只在启用时安装；同步 client + 绝对 deadline + 独立 `idle_gap_ms`，`request`/`send` 失败即丢弃该连接；串口面不进 `default` feature（D124/D125）。
- 只做实时数据：不实现历史库、回填、趋势、保留策略、TSDB。
- 不实现完整 IEC 61850（MMS/GOOSE/SV），不把 61850 字段写进 schema。
- 不实现完整 OPC UA companion spec、History、Events、Methods、PubSub。
- 协议驱动只做模型投影，不拥有独立 truth/image；缓存按 `model_version` 失效。
- 仿真默认单线程、确定性排序、两阶段 tick；并行不是默认。
- 不修改 `../simulator/`、`../rs-iot/` 或上级 `AGENTS.md`；它们只读参考。
- 不提交密钥、token、密码、私钥、`.env`；不把 secret 写进日志/错误信息/提交信息。

## 2. 必读顺序

每个新会话/每个 goal 开始，按顺序读：

1. `simulator-v2/AGENTS.md`（本文件）
2. `docs/implementation-plan.md`
3. `docs/architecture.md`
4. `docs/decisions.md`
5. `docs/status.md`
6. `docs/verification.md`
7. `schema/plant.schema.yaml`
8. `../simulator/AGENTS.md`、`../rs-iot/AGENTS.md`（只读参考，不照搬 IO/MQTT/北向能力；D124 的 opt-in Lua client 通讯是有意例外，不含 MQTT/HTTP/北向发布）

## 3. 目录

```text
simulator-v2/
  AGENTS.md
  README.md
  docs/architecture.md
  docs/implementation-plan.md
  docs/decisions.md
  docs/status.md
  docs/verification.md
  schema/plant.schema.yaml
  examples/
  types/                 # 设备类型模板（不是运行时加载源）
  scripts/               # 用户脚本
  crates/sim-core/       # M1：模型/值/质量/校验/调度
  crates/sim-lua/        # M2：mlua 沙箱/ctx/physics；D124：ctx.io 客户端
  crates/simulator/      # M3+：bin/DriverManager/REST/协议 feature；M4 起含 IEC104
```

## 4. 环境与资源

本机事实（2026-12-14 实测）：

- Linux x86_64，16 核，31 GiB RAM，根盘约 195 GiB 可用。
- `rustc`/`cargo` 1.100.1，`git` 2.43，`socat` 1.8，`python3` + `pyyaml` + `jsonschema` 可用。
- 没有物理 RTU/101 环回串口；优先用 `socat` pty 对做自动化，物理 COM 测试可 SKIP。
- `../simulator`、`../rs-iot`、`../IEC60870-5-104-Simulator` 均存在。
- Linux 桌面壳构建依赖不在宿主机：用 `scripts/build-tauri-linux.sh` 的 Ubuntu 24.04 Docker
  镜像构建 Tauri（镜像定义 `scripts/docker/tauri-linux.Dockerfile`）。桌面包运行还需要目标机
  安装 WebKitGTK 4.1/GTK3 系统库；`consolectl` 不需要 GUI 库，服务器可用它兜底。

资源规则：

- 所有 cargo 命令带 `-j 2`（上级工作区内存约束）。
- 清理 `target/` 前先确认没有编译在跑：`pgrep -x cargo; pgrep -x rustc; pgrep -x rust-lld`。
- 优先 `cargo clean -p <crate>`，不要删 `~/.cargo/registry`、`~/.cargo/git`、`data/`、测试结果目录。
- 长跑后汇报 target 占用与磁盘变化。
- workspace 根 `[profile.dev] debug = "line-tables-only"`（2026-12-21 补齐）：保留 file:line 回溯，测试二进制约 33 MB → 16 MB；优化级别与测试行为不变。
- 清旧代用 `cargo clean -p sim-core -p sim-lua -p simulator -p demo-host`（先加 `-n` 预览）；2026-12-21 实测回收 52.7 GiB，第三方 build 目录保留，工作区重编约 50 s，清理后 `just gate` 392 passed。

## 5. 命令与门禁

T1.0 已创建 `justfile` 与 `tools/check_schema.py`；之后统一走：

```bash
just fmt          # cargo fmt --check
just clippy       # cargo clippy --workspace --all-targets -- -D warnings
just test         # cargo test -j 2 --workspace
just schema-check # schema + examples validation
just gate         # fmt + clippy + test + schema-check
just gate-full    # default/minimal/full/modbus-rtu feature matrix + M3/M4/M5 protocol e2e + feature error paths
```

M0 阶段临时用 `README.md` 里的 schema 校验片段。任何任务完成前必须跑与改动范围匹配的最窄门禁；milestone 结束必须跑完整门禁。

Feature 档：

- `minimal`：`--no-default-features --features rest`
- `default`：`opcua + modbus + iec104 + rest + lua`
- `full`：全部协议 + `rest + lua`（M5 七协议与 RTU 均已注册驱动）
- `modbus-rtu`：`["modbus", "dep:serialport"]`，只进 `full`，不进 `default`；`just feature-matrix` 单独构建该档并断言 default 档查不到 `serialport`
- `s7-ppi`：`["dep:serialport"]`，只进 `full`，不进 `default`（与 `modbus-rtu`、`iec101` 同理由：串口面不该让默认构建拖上 serialport）。注意它**不是** `s7` 的第二面——见 D86
- `lua-io-serial`：`["lua", "sim-lua/io-serial"]`，只进 `full`，不进 `default`（D124：`ctx.io` 的串口面；TCP/UDP 无条件编入，运行时由 `lua.io.enable` 门控，默认关闭）
- `scripts/build-demo-package.sh` 的 Linux 分支调用 Docker 构建并打包根 `desktop-console`；
  Windows 分支继续用 `cargo xwin` 产出 `desktop-console.exe`。桌面壳不进主 workspace，
  不要求 `just gate` 在无 WebKit 的宿主上原生编译。

新增集成测试时必须同步在 `crates/simulator/Cargo.toml` 写 `[[test]] required-features`，
否则 minimal 档会出现「三档 build 全绿但测试目标编不过」的假绿（见 `decisions.md` D53）。

M4 已完成 feature matrix + DriverManager + 动态 config API + IEC104；M5 已完成 IEC101/PMU/S7/EIP/MELSEC/FINS/DLMS/Modbus RTU、迁移差分与类型库。Modbus 在 v2 是协议族：TCP 与 RTU 是两个 transport 面，设备重叠按 `(protocol, transport)` 判定（D56）。

## 6. 测试策略

- 任务级 TDD：先写能失败的测试，再实现；测试断言行为，不写永远为真的测试。
- 协议 e2e 使用动态端口：`127.0.0.1:0` 绑定后读实际端口；不引入新的全局固定端口表。
- 串口测试用 `socat` pty 对（T5.8 已验证：`pty,raw,echo=0,link=...` 两端 + 裸 `File` I/O 收发帧，测试端不需要串口 crate）；只有 pty 创建失败才 SKIP 并在 `docs/verification.md` 记录原因，不得记成 pass。
- `ctx.io`：TCP/UDP 用例（`io_tcp`/`io_udp`）跑在默认测试里；串口用 `just lua-io-e2e`（socat pty + `io-serial` feature）；`cli_check` 断言 `simulator check` 不执行 `on_init`（永不开 socket）。
- `ctx.io` 使用指南：`docs/lua-io.md`（API、时序、TCP/UDP/串口示例、排错）。
- 第三方客户端沿用 v1 dev-deps：`tokio-modbus`、`async-opcua-client`、`snap7-client`、`plc-comm-slmp`、`omron-fins`、`dlms-cosem-kit`、`iec104sim-core`；`PmuSim` 用 `SIM_PMUSIM_DIR`，缺失则 SKIP。
python-snap7 的 PPI 互通走 `SIM_PYTHON_SNAP7_DIR`（同上 SKIP 约定，D87）：它是外部
Python 客户端而非 Rust dev-dep，因为 python-snap7 需要 rustc ≥ 1.95 / edition 2024，
把工作区 MSRV（1.85）整体抬高不值当；`tests/s7ppi_interop.rs` 用 `python3` 子进程驱动它。
- flaky 测试必须报告并隔离，不靠重跑掩盖；连续两次同场景失败按阻塞处理。
- 每个 milestone 至少有一次“同一 seed/dt 两次运行输出一致”的确定性检查（M2 起）。

## 7. 自治执行规则

- 不请求人工确认；遇到未决项按 `docs/decisions.md` 的默认值自行裁决。
- 若出现 decisions 未覆盖的新歧义：选“最简单、可逆、可测试、保持不变量”的方案，先写入 `docs/decisions.md`，再实现。
- 同一问题连续 3 轮修复失败：停止改代码，写 `BLOCKED.md`（现象、复现命令、已尝试、缺什么、影响哪些任务），继续不依赖它的任务。
- 不得报告未验证的完成；跳过/不可达必须显式说明。
- 不扩大范围：不顺手加历史、跨设备、61850、Web 大屏、云、认证、性能优化；发现范围外问题只记录。

## 8. Git 与提交

- 允许在 `simulator-v2/` 内本地提交；禁止 push、force-push、改写历史。
- 不创建长期分支；在 `main` 上按任务/里程碑做原子提交。
- 提交信息用英文，说明“改了什么、为什么”；不提交 `target/`、日志、密钥、生成物（`Cargo.lock` 除外）。
- 每个里程碑至少一个提交；任务级提交可选，但必须保证工作区可回滚。

## 9. 完成定义

任务完成 = 代码 + 测试 + 相关文档/schema/示例 + `docs/status.md` 更新 + `docs/verification.md` 证据。

Milestone 完成 = 计划中该 milestone 全部任务关闭 + 对应门禁全绿 + 无无主 TODO + 无密钥 + 文档链接/示例可解析。

## 10. 当前下一步

M7 已收口（T7.0–T7.7，`just gate-full` EXIT=0）：配置 API + 内嵌控制台完成，M7 测试已进入
`gate-full`（`m7-e2e`）。2026-12-17 复审补齐 C8 第 7/8 项：可执行 JSON 契约夹具
`crates/simulator/tests/fixtures/config_api_contract.json`、错误 `details[].message`、
`effective_variables` 的 `enum`/`bindings`、悬空 `filter.groups` 四条路径统一 409；Chromium
CDP 真实浏览器验收 12/12。Phase 2 候选（未立项）：Lua 在线编辑、日志 SSE、degraded 查询、
按驱动增量应用、模板库管理。更远候选：跨设备因果、历史数据、完整 61850/OPC UA companion、
云/多租户/认证。协议 e2e 统一走 `just gate-full`，不得恢复固定端口表。

2026-12-16 计划 vs 代码审查：新增 T5.12（MELSEC/FINS `high_low` 字序测试，此前零断言）与
T5.13（D37 无质量协议质量告警，此前 degraded 的 Bad 静默返回）；其余缺项进 M6 backlog
（`implementation-plan.md` §9）。已把超前于实现的文档承诺按代码现状改写（D62/D63/D64）。

2026-12-15 M5 收口：D56–D61 记录 transport/RTU/串口协议缺省、迁移策略与 M5 驱动生命周期；
`schema/plant.schema.yaml`、`docs/config-reference.md`、`types/` 与 `m5-e2e` 同步。
