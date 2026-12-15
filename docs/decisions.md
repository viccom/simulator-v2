# simulator-v2 决策记录

> 状态：M1–M2 完成。本文是自治执行的默认裁决表；实现前先读。
> 新歧义的处理：选“最简单、可逆、可测试、保持不变量”的方案，先追加一条决策，再实现。

## 1. 领域与运行时

| ID | 决策 | 说明 |
|---|---|---|
| D1 | 模型层级 `Plant → Device → Variable`，`group` 只是 Variable 的可选分组 | 不引入 IEC 61850 的 LD/LN/DO/DA 强制层级 |
| D2 | 每台设备一份 Lua、一个独立 VM、一份独立 `ctx.state` | 共享脚本文件可以，状态不共享 |
| D3 | 只做设备内因果，`ctx:get/set` 不跨设备 | Plant 级脚本留到未来版本 |
| D4 | IEC 61850 只作为设计参考 | schema 不出现 ld/ln/do/da/fc/cdc，不实现 MMS/GOOSE/SV |
| D5 | `DataValue { value, quality, source_ts, server_ts }`；时间戳是 Unix epoch 毫秒（i64） | 虚拟时钟用 `simulation.epoch_ms` 锚定 |
| D6 | 协议驱动 = 编译期 feature + 运行期命名实例 | “编进二进制”和“这次启动”是两件事 |
| D7 | 协议驱动是模型投影，不拥有独立 image/truth | 缓存按 `model_version` 失效 |
| D8 | 仿真默认单线程、两阶段 tick、设备 ID 稳定排序 | 并行不是默认；跨设备语义未定义 |

## 2. 所有权、节拍与值

| ID | 决策 | 说明 |
|---|---|---|
| D9 | owner/access 矩阵：`client → RW`，`source/script → R`；`script_override` 仅 source；`script_writable` 仅 client | 在 `device_type + overrides` 合并后校验；`W` 由 D10 移除 |
| D10 | v2.0 `access` 只允许 `R` 和 `RW` | `W` 在 Modbus 等协议上没有一致语义；M1 更新 schema，旧配置 `W` 拒绝 |
| D11 | 设备节拍 `device.tick_ms` 覆盖全局 `simulation.tick_ms`；`variable.interval_ms` 只用于 `owner: source` | 实际源间隔向上取整到设备 tick；缺省每个设备 tick |
| D12 | tick 顺序固定：源更新 → 冻结读快照 → `on_tick` → 原子提交 | `script_override` 覆盖同拍 source；source 默认 Good；脚本未设 quality 时继承上一拍 |
| D13 | `on_init` 的 `ctx:set` 首拍前提交；`on_start/on_stop` 不写模型 | `on_write` 只更新 `ctx.state`，不得调用 `ctx:set` |
| D14 | `on_write` 返回 `true` 接受；`false` 或 `nil` 拒绝 | 拒绝映射由协议驱动决定（Modbus 异常/OPC UA Bad/104 负确认等） |
| D15 | quality 字符串小写：`good/uncertain/bad`，可选 reason | 脚本主动越限用 `uncertain`，脚本异常用 `bad` |
| D16 | Lua 值映射：bool→boolean；整数类型→Lua 5.4 integer；f32/f64→number；string→string；bytes→binary string；timestamp→integer；null→nil | 类型不匹配 `ctx:set` 报 Lua error，可被 `pcall` 捕获 |
| D17 | `ctx:get` 未知 tag 返回 `nil`；`ctx:set` 未知 tag/错误 owner/类型不匹配报 Lua error | 同拍多次 `ctx:set` 同一 tag：last-write-wins |
| D18 | `simulation.seed` 是根种子；FNV-1a 64 派生设备/变量流；`source.random.seed` 覆盖变量 | 设备 seed = hash(seed, device.id)；变量 = hash(seed, device.id, variable.id) |
| D19 | real：`dt = min(actual_elapsed, 2*tick_ms/1000) * time_scale`；virtual：`dt = tick_ms/1000 * time_scale` 且不等待墙钟 | `ctx:now()` 返回仿真开始后的秒数；epoch 换算用 `epoch_ms/1000 + now` |

## 3. 配置与 schema

| ID | 决策 | 说明 |
|---|---|---|
| D20 | bindings 按协议块深合并：`device_type → device → variable`；对象递归，标量/数组替换，`null` 删除继承键 | 合并后再做协议校验 |
| D21 | Modbus 地址：设备/类型级 `unit_id + blocks`；变量 `address` 相对 `blocks[kind].base`，无 block 时绝对 | 未写 address 按声明顺序和类型宽度自动分配；`(driver, unit, kind, address)` 冲突拒绝 |
| D22 | `unit_id` 只允许在设备级 `bindings.modbus` | 设备类型级 `unit_id` 由语义校验拒绝；类型只保留相对布局 |
| D23 | 同一设备在同一 `protocol` 下最多被一个驱动实例选中 | 各实例有效设备集合按 protocol 两两求交，非空即错误 |
| D24 | `enum` 用数组 `[{ value, label }]`，不用 map | 避免 YAML int/bool 键在 JSON 中丢类型；M1 更新 schema/示例 |
| D25 | `access` 只保留 `R/RW`（见 D10） | M1 更新 schema；`W` 迁移提示改 `RW` 或 `R` |
| D26 | 不使用 `bind: "off"` 魔法；统一 `enabled: false` | M1 增加 `rest.enabled`、`device.enabled`；配置里出现字符串 `off` 报错并提示 |
| D27 | `filter.groups` 选设备：设备任一变量属于所列 group 即命中，投影包含该设备全部变量 | 不做变量级过滤；v2.0 保持简单 |
| D28 | 不在 REST 做模型 CRUD；模型变更走配置 reload | 值写入仍走 `PUT /values`/协议写；模型变更用 `POST /api/v1/config/reload` |
| D29 | `types/` 是模板库，不是运行时加载源 | 约定 `types/<type>/type.yaml` + `types/<type>/default.lua`；`device_types` 内联为权威；`new-device` 复制 |
| D30 | 配置引用未编译协议：enabled 时启动错误；disabled 时 warning | `GET /api/v1/features` 返回实际编入集合 |
| D31 | `/healthz` 只看进程；`/readyz` 要求模型已加载且所有 enabled driver Running | degraded device 不影响 ready；degraded driver 影响 ready |
| D32 | schema version 1 仍是 pre-release；M1 允许按 D24/D25/D26 调整，不 bump 到 2 | 首个正式发布后再冻结版本 |

## 4. Lua 与质量

| ID | 决策 | 说明 |
|---|---|---|
| D33 | 每设备一个 VM；sandbox `TABLE|STRING|MATH|COROUTINE`；禁 io/os/debug/package | `mlua 0.12`，lua54 + vendored |
| D34 | 沙箱参数：`mem_limit_mb=32`、`hook_instr_limit=1000000`、`callback_timeout_ms=1000`、`fail_threshold=3`、`watch=true` | 顶层 `lua` 默认，`device.lua` 覆盖 |
| D35 | 连续失败达到 `fail_threshold`：degraded，停止 `on_tick`，保持最后值 Bad，拒绝写；reload/restart 恢复 | 其他设备不受影响 |
| D36 | `depends_on` 只作诊断/文档，不参与执行；`simulator check` 校验引用存在 | 实际依赖由 Lua `ctx:get` 决定 |
| D37 | 质量投影：OPC UA → StatusCode + Source/ServerTimestamp；IEC104 → QDS/CP56Time2a；无质量协议（Modbus/S7/EIP/MELSEC/FINS/PMU）→ 有通用失败响应则用失败响应，否则返回最后值 + 一次性 warn | 不在无质量协议上伪造 quality 字段 |

## 5. 依赖、许可与测试

| ID | 决策 | 说明 |
|---|---|---|
| D38 | 仓库许可 `MIT OR Apache-2.0` | 与 v1 一致；第三方依赖保留各自许可声明 |
| D39 | `mlua = 0.12`（lua54 + vendored）；`evalexpr = "=11.3.1"`（MIT）如继续支持 expr | 不使用 AGPL 版本 |
| D40 | S7 继续 vendor `snap7-server 0.1.7` 的 v1 补丁，保留 LICENSE + PATCH.md | 不直接依赖上游未修版本 |
| D41 | EIP 用 `ethernetip-logix`/`ethernetip-connections 0.1.1`（Apache-2.0）；DLMS 用 `dlms-cosem-kit 0.4.0`（MIT/Apache-2.0） | 版本固定 |
| D42 | 禁止 AGPL/不明许可依赖；新增依赖必须记录理由/许可/版本 | `Cargo.lock` 入库 |
| D43 | Linux 是主测试环境；串口用 `socat` pty；Windows COM 测试可选/SKIP | e2e 动态端口，不新增固定端口表 |
| D44 | `iec104sim-core` 可用 sibling path dev-dep；`PmuSim` 用 `SIM_PMUSIM_DIR`，缺失 SKIP | 第三方对测优先于手写 mock |
| D45 | 允许 `simulator-v2` 内 `git init` 和本地原子 commit；禁止 push/force/改写历史 | 提交信息英文；`Cargo.lock` 入库 |
| D46 | M3 新增运行时依赖：`async-opcua 0.19`（MPL-2.0，server feature）、`axum 0.8`（MIT）、`tokio 1`（MIT）、`tokio-stream 0.1`（MIT）；测试端 `async-opcua-client 0.19` / `async-opcua-types 0.19` 同版本、MPL-2.0 | 协议服务、REST/SSE 与异步生命周期必需；版本用 `Cargo.lock` 固定。v1 已使用同版本 async-opcua，许可与 API 路径已验证。 |
| D47 | M3 Modbus TCP 使用自研帧解析，不引入 `rmodbus` 运行时依赖 | 需要同时覆盖多 unit、FC 1/2/3/4/5/6/15/16、32 位字序与写回 ack；自研帧层减少 rmodbus 地址/异常语义差异。RTU 再在 M4/M5 评估复用 v1。 |
| D48 | 单驱动 `rebuild(model, state)`：先取消旧 OPC UA 会话/线程，重新 bind 并重建投影；Modbus 重新 bind 并替换 `(unit,kind,address)` 映射 | M3 不暴露配置 reload API；先提供可测试的投影重建原语。OPC UA 旧会话必须在重建时失效，NodeId 字符串保持稳定。 |
| D49 | M4 feature 语义：default=`opcua+modbus+iec104+rest+lua`；minimal=`--no-default-features --features rest`；full 声明 M5 预留 feature 名但不注册未实现驱动 | 关闭 lua 时只允许 source/内置源设备，配置含 script 明确拒绝；关闭协议时对应模块/依赖不编译；未实现协议启用必须 Unsupported。 |
| D50 | 配置 reload 采用候选模型先校验、成功启动新 Simulation + driver set 后再替换；失败重建旧 driver set并保留旧 Snapshot | 成功 reload 只递增一次 model_version；兼容变量值从旧 Snapshot 迁移；`PUT /drivers/{id}` 的 bind/protocol/options 变化返回 restart-required。 |
| D51 | IEC104 设备级 `ca/ioa_base`，变量级 `ioa/asdu_type/access`；缺省 CA=1、IOA 从 1 自动分配；QDS 映射 Good/Uncertain/Bad | 同一驱动实例 `(ca,ioa)` 冲突拒绝；控制方向只对 `read_write` 执行，写经统一 ack；不维护独立 image。 |
| D52 | `iec104sim-core` 作为 sibling path dev-dep（MIT）做第三方 IEC104 master 对测 | 仅用于测试，不进入运行时依赖；复用 v1 `link/asdu` codec 时保留 MIT 归属与许可说明。 |
| D53 | M4 起每个集成测试在 `crates/simulator/Cargo.toml` 用显式 `[[test]] required-features` 声明依赖的 feature，`feature-matrix` 门禁增加 minimal 档 `clippy --all-targets` 与 `cargo test` | `cargo build` 三档不编译测试目标，因此未裁剪的测试会让 minimal 档留下"构建绿、测试编不过"的假绿。代价是新增测试必须同步声明 required-features。 |
| D54 | 两个配置入口（`reload_config` / `apply_driver_cfg`）的**所有**失败路径统一经 `DriverManager::reject` 发布 `config_rejected` 事件；回滚也失败时把 enabled 驱动标为 Failed 并写入 last_error | 先前只在 `apply_model` 失败时发布，候选模型连解析都失败（如 YAML 截断）时 REST 返回 400 但事件流静默，不满足 T4.2「SSE 报告 config applied/rejected」。状态上报不能残留旧的 Running。 |
| D55 | 断言跨协议 `source_ts/server_ts` 严格相等的用例，必须把被测点用 `interval_ms` 冻结成一次采样 | `constant` 源默认每个 `tick_ms` 重新产生值并刷新两个时标（架构定义 server_ts=快照提交时间，非缺陷）；两次网络读跨一拍就必然不等，严格相等断言会变成竞态。修法是冻结采样，**不是**放宽断言或加容差。 |
| D56 | Modbus 是**协议族**：`drivers.{id}.options.transport: tcp \| rtu`（缺省 `tcp`）；`rtu` 时 `bind` 是串口路径而非 `host:port`，串口参数（`baud`/`data_bits`/`stop_bits`/`parity`）放 `options` 并在 `simulator check` 阶段校验；驱动重叠判定改为按 `(protocol, transport)` 分组 | v1 允许 TCP 与 RTU 同时服务同一份点表，而 `validate_drivers` 原先只按 `Protocol` 分组，会把这种共存误判为重叠拒绝。同 transport 内仍拒绝重叠，保持「一个协议面只有一个 owner」不变量。 |
| D57 | RTU 复用 v2 自研的 Modbus **PDU 处理器**（FC 1/2/3/4/5/6/15/16 已按 `&pdu` 入参 / 返回 response PDU 实现），只在外面加 RTU 成帧与 CRC16；串口用 `serialport 4.9`（MPL-2.0，v1 同源同用途），置于 `modbus-rtu` feature，**不进 default**，只进 `full` | v47 已经为了「写回语义 + 异常码可控」自研 TCP 帧层而不引 `rmodbus`；若 RTU 改走 rmodbus，同一套写回/异常映射要维护两份真值。TCP 与 RTU 共用 PDU 层正是「一份点表、两个面」的最小实现。`GET /api/v1/features` 编入时增加 `modbus-rtu`，未编入时 `transport: rtu` 明确 `Unsupported`（延续 D49）。 |
| D58 | RTU 从站寻址：只对出现在该驱动实例 `ModbusMap` 里的 unit_id 应答，不支持广播地址 0；帧边界用「按功能码定长探测 + 50 ms 读超时」，不用严格 3.5 字符静默间隔 | v1 的 RTU 同样只有单 `default_unit_id` 且无广播；v2 的 map 是按驱动实例的多 unit 表，直接拿 map 的 unit 集合作为应答条件，保持「一个驱动实例一套地址空间」不变量。pty 环回上 3.5t 计时不可靠（虚拟串口不遵守波特率线速），长度探测 + 读超时与 v1 行为一致且可自动化测试。 |
| D59 | 串口协议（IEC101、Modbus RTU）的 `transport` 由协议缺省决定：缺省/`serial` 即串口；在 IEC101 上写 `transport: tcp` 明确拒绝。TCP-only 协议（OPC UA/104/PMU/S7/EIP/MELSEC/FINS/DLMS）写 `transport: rtu` 同样拒绝 | 复用 `sim_core::transport::parse_transport` 作为唯一判定点，避免每个驱动各写一份「这个协议能不能走串口」的分支；101 的 FT1.2 只有串口语义，接受 `transport: tcp` 会造出一个不存在的面。 |
| D60 | v1 迁移策略：每个 v1 point 变成一个 v2 device（类型同名），因为 v2 的 bindings 在类型级、共享类型会让所有设备投影同一组地址；无 source 的 point 一律 `owner: client`/`RW`（v1「无源点保留客户端最后写入值」）；v1 协议段缺省按 v1 自己的 default 补齐（Modbus 502、104 2404、REST 8080；OPC UA/101/PMU/PLC 面 opt-in） | 这是在不引入 v2 新语义的前提下能保持「地址/IOA/写权限/协议面」逐点对齐的最小映射。逐 point 建类型会产生较多类型，但迁移是一次性工具输出，可读性与可回滚性优先；后续若需要人工合并类型，可再编辑 `device_types`。 |
| D61 | M5 的 S7/EIP/MELSEC/FINS/DLMS 与 PMU 全部注册进 `Registry::face_compiled` 与 `DriverManager::build_driver`（TCP face）；异步实现驱动在同步 `start` 中统一用「专属 runtime + spawn + channel 回传」完成 setup，禁止在 tokio worker 里 `block_on`；runtime 的 drop 交给普通线程 | `simulator run` 在 tokio 运行时内启动 Manager，PMU 原先的 `runtime.block_on` 会 panic（smoke 实测）；改为 channel 后同步 trait 在 sync/async 两种调用环境都成立，stop 也不在 async 上下文析构 runtime。M5 驱动因此不只是 e2e 夹具，能被 `simulator run`/config 生命周期管理。 |
| D62 | 文档以代码现状为准修订：`architecture.md` §7.3 拆成「已实现」与「计划未实现」两组；`rest.enable_web` 标注为**保留字段**（当前实现不读取，无效果），不删除 | M5 收口审查发现架构文档列了 `GET /metrics`、`GET /api/v1/drivers`、`GET /api/v1/devices/{id}`、`POST /api/v1/drivers/{id}/start|stop|reload`、`POST /api/v1/devices/{id}/reload`，实际 REST 只有 13 条路由。保留未实现的承诺会让下一轮把它当成既有能力。删除 `enable_web` 反而会让旧配置报 unknown field（schema `additionalProperties: false`），故只标注不生效。这些端点转为 M6 条目。 |
| D63 | D37 在无质量协议上的落地形态：投影**继续返回最后值**（不改 wire 语义、不伪造 quality 字段），但当被读点的 `quality != Good` 时按「每个点每次劣化只告警一次，恢复 Good 后再次劣化重新计一次」上报；实现放在 `SimulationState::project` / `observe_projected`（`crates/simulator/src/projection.rs` 的 `QualityWatcher` 持有 episode 状态） | D37 只写了「有失败响应则用失败响应，否则最后值 + 一次性 warn」，没定义去重粒度。逐次 warn 会在 200 ms tick 下刷满日志；永不去重会掩盖「恢复后再次故障」这类真实事件。按点 + 按事件去重最小且可测试。放在 `SimulationState` 而非各驱动自有字段：7 个无质量面（Modbus TCP/RTU、S7、EIP、MELSEC、FINS、PMU、DLMS）已经统一经它取值，一处接线即无遗漏，也让告警计数成为可断言的观测面。 |
| D64 | T5.9 的「同场景 v1/v2 双跑响应差分」**未实现**，正式记为偏差并转为 M6 条目；v2 内的差分基线固定为：按 v1 `src/model.rs` 源码语义钉死的首拍值 + 迁移后映射投影逐点比对 + 显式白名单 | v1 是 bin-only crate（无 lib target），跨仓库双跑要 `cargo run` 起进程再比响应，属独立工作量；把它写成「逐值一致」会掩盖线格式级差异（如 v1 Modbus 独立线程刷存储、比 REST 滞后一拍）实际未被覆盖。诚实标注比措辞美化重要。 |
| D65 | manager 层**不提供**单实例 stop：`apply_driver_cfg`（含 `enabled: false`）经 `apply_model` 整套 stop + 整套重新 bind（D50），所以它不是隔离操作。单实例生命周期断言放在 `ProtocolDriver` 层（bind 两个实例、stop 其一、验证邻居在 wire 上仍可服务、用 D48 `rebuild` 单独复活）。`DriverManager::stop()` 必须把每个 driver 的最终 `status()` 回写 registry | T6.8 要求「A stop 后 B 仍 Running」。若照字面在 manager 层用 `enabled:false` 实现，测到的是整套重绑（B 会换端口），断言必然失真——实测先取的 bind 地址直接 `ConnectionRefused`。回写 registry 是配套修正：否则 `stop()` 期间 `config/status` 继续报 running，supervisor 轮询会误判。T6.2 若要真做单实例端点，需要新增 manager 方法而不是复用 `apply_driver_cfg`。 |
| D66 | **业务功能的衡量尺度是「协议面覆盖度 + 规范正确性」，裁判是标准第三方客户端；v1 只是覆盖度基线，不是正确性裁判**。「行为与 v1 逐字节一致」不是目标，v1 的实现副作用不进基线 | v1 是 bin-only 单体点表实现，其若干行为是实现副产物而非规范要求的正确性：例如 Modbus 由独立线程刷存储、比 REST 滞后一个 `update_ms`；v2 单线程共享同一份 truth 快照，因此**不存在**该滞后，这是设计优势。若把 v1 行为当裁判，这类差异要逐条写进白名单，产出大量「v2 更好」的噪音，反而稀释真正需要修的协议正确性缺口。裁判换成 UaExpert / snap7 / plc-comm-slmp / omron-fins / ethernetip / dlms-cosem-kit / iec104sim-core master 这类**独立实现**，才能证明语义正确而不是自证。 |
| D67 | **作废 T6.1「v1/v2 双进程响应差分」**，改为交付 `docs/coverage-matrix.md`（协议能力覆盖度对照表：v1 有 / v2 有 / 状态） | 依 D66，双进程差分的裁判方向不对。替代物要回答的是同一个问题——「v2 是否覆盖了 v1」——但用能力清单而非字节比对：只读代码与测试断言，不起进程、不动实现，且能直接产出 backlog（缺口 → T6.3/T6.4/T6.11…）。表内明确声明**不声称等价**，避免被误读成 v1 兼容性保证。 |
| D68 | 覆盖度对照表的「v2 有」一列**只允许逐条读 v2 测试断言得出**，禁止引用 `docs/status.md` 的状态位；「实现有但无断言」判 `部分`，「代码路径不存在」判 `缺口` | M5 收口两轮审查的实际教训：按状态位打勾漏掉了 `word_order: high_low` 配置存在但全仓零断言（T5.12）、D37 写进决策但无质量面未落地（T5.13）两个 P0。区分 `部分`/`缺口` 是因为二者工作量与风险完全不同：前者补测即可（S7 9 条里 8 条属此类），后者要动实现（IEC104 链路监督、OPC UA 安全面）。 |

## 6. 新歧义的默认裁决顺序

1. 保持 D1–D8 不变量。
2. 选最小、可逆、可测试的实现。
3. 不新增依赖；必须新增时先满足 D42。
4. 不引入历史/跨设备/61850/完整 OPC UA companion。
5. 记录到本文，再实现。
