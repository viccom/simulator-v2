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
| D28 | ~~不在 REST 做模型 CRUD；模型变更走配置 reload~~ **已被 D89 取代**（2026-12-16）：`/api/v1/config/*` 做持久化模型 CRUD，`/config/reload` 保留为外部编辑入口 | 值写入一直走 `PUT /values`/协议写，这部分不变 |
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
| D62 | 文档以代码现状为准修订：`architecture.md` §7.3 拆成「已实现」与「计划未实现」两组；`rest.enable_web` 标注为**保留字段**（当前实现不读取，无效果），不删除。**「页面不做」这半句已被 D90 取代**（2026-12-16），字段本身在 M7 被真正读取 | M5 收口审查发现架构文档列了 `GET /metrics`、`GET /api/v1/drivers`、`GET /api/v1/devices/{id}`、`POST /api/v1/drivers/{id}/start|stop|reload`、`POST /api/v1/devices/{id}/reload`，实际 REST 只有 13 条路由。保留未实现的承诺会让下一轮把它当成既有能力。删除 `enable_web` 反而会让旧配置报 unknown field（schema `additionalProperties: false`），故只标注不生效。这些端点转为 M6 条目。 |
| D63 | D37 在无质量协议上的落地形态：投影**继续返回最后值**（不改 wire 语义、不伪造 quality 字段），但当被读点的 `quality != Good` 时按「每个点每次劣化只告警一次，恢复 Good 后再次劣化重新计一次」上报；实现放在 `SimulationState::project` / `observe_projected`（`crates/simulator/src/projection.rs` 的 `QualityWatcher` 持有 episode 状态） | D37 只写了「有失败响应则用失败响应，否则最后值 + 一次性 warn」，没定义去重粒度。逐次 warn 会在 200 ms tick 下刷满日志；永不去重会掩盖「恢复后再次故障」这类真实事件。按点 + 按事件去重最小且可测试。放在 `SimulationState` 而非各驱动自有字段：7 个无质量面（Modbus TCP/RTU、S7、EIP、MELSEC、FINS、PMU、DLMS）已经统一经它取值，一处接线即无遗漏，也让告警计数成为可断言的观测面。 |
| D64 | T5.9 的「同场景 v1/v2 双跑响应差分」**未实现**，正式记为偏差并转为 M6 条目；v2 内的差分基线固定为：按 v1 `src/model.rs` 源码语义钉死的首拍值 + 迁移后映射投影逐点比对 + 显式白名单 | v1 是 bin-only crate（无 lib target），跨仓库双跑要 `cargo run` 起进程再比响应，属独立工作量；把它写成「逐值一致」会掩盖线格式级差异（如 v1 Modbus 独立线程刷存储、比 REST 滞后一拍）实际未被覆盖。诚实标注比措辞美化重要。 |
| D65 | manager 层**不提供**单实例 stop：`apply_driver_cfg`（含 `enabled: false`）经 `apply_model` 整套 stop + 整套重新 bind（D50），所以它不是隔离操作。单实例生命周期断言放在 `ProtocolDriver` 层（bind 两个实例、stop 其一、验证邻居在 wire 上仍可服务、用 D48 `rebuild` 单独复活）。`DriverManager::stop()` 必须把每个 driver 的最终 `status()` 回写 registry | T6.8 要求「A stop 后 B 仍 Running」。若照字面在 manager 层用 `enabled:false` 实现，测到的是整套重绑（B 会换端口），断言必然失真——实测先取的 bind 地址直接 `ConnectionRefused`。回写 registry 是配套修正：否则 `stop()` 期间 `config/status` 继续报 running，supervisor 轮询会误判。T6.2 若要真做单实例端点，需要新增 manager 方法而不是复用 `apply_driver_cfg`。 |
| D66 | **业务功能的衡量尺度是「协议面覆盖度 + 规范正确性」，裁判是标准第三方客户端；v1 只是覆盖度基线，不是正确性裁判**。「行为与 v1 逐字节一致」不是目标，v1 的实现副作用不进基线 | v1 是 bin-only 单体点表实现，其若干行为是实现副产物而非规范要求的正确性：例如 Modbus 由独立线程刷存储、比 REST 滞后一个 `update_ms`；v2 单线程共享同一份 truth 快照，因此**不存在**该滞后，这是设计优势。若把 v1 行为当裁判，这类差异要逐条写进白名单，产出大量「v2 更好」的噪音，反而稀释真正需要修的协议正确性缺口。裁判换成 UaExpert / snap7 / plc-comm-slmp / omron-fins / ethernetip / dlms-cosem-kit / iec104sim-core master 这类**独立实现**，才能证明语义正确而不是自证。 |
| D67 | **作废 T6.1「v1/v2 双进程响应差分」**，改为交付 `docs/coverage-matrix.md`（协议能力覆盖度对照表：v1 有 / v2 有 / 状态） | 依 D66，双进程差分的裁判方向不对。替代物要回答的是同一个问题——「v2 是否覆盖了 v1」——但用能力清单而非字节比对：只读代码与测试断言，不起进程、不动实现，且能直接产出 backlog（缺口 → T6.3/T6.4/T6.11…）。表内明确声明**不声称等价**，避免被误读成 v1 兼容性保证。 |
| D68 | 覆盖度对照表的「v2 有」一列**只允许逐条读 v2 测试断言得出**，禁止引用 `docs/status.md` 的状态位；「实现有但无断言」判 `部分`，「代码路径不存在」判 `缺口` | M5 收口两轮审查的实际教训：按状态位打勾漏掉了 `word_order: high_low` 配置存在但全仓零断言（T5.12）、D37 写进决策但无质量面未落地（T5.13）两个 P0。区分 `部分`/`缺口` 是因为二者工作量与风险完全不同：前者补测即可（S7 9 条里 8 条属此类），后者要动实现（IEC104 链路监督、OPC UA 安全面）。 |
| D69 | IEC104 的 `t1`/`t2`/`t3` 用**毫秒**键名 `options.{t1_ms,t2_ms,t3_ms}`（默认 15000/10000/20000，与 v1 的秒制默认值等值），校验规则照抄 v1：`t2 < t1 < t3`、`k >= 1`、`w <= floor(2*k/3)`、`push_ms >= 10` | v2 已有 `push_ms`、`tick_ms` 毫秒惯例，混用秒/毫秒会让同一 options 块出现两种单位。默认值仍与 v1 一致，迁移时只做单位换算。约束本身是规范性的：k=0 会让 `in_flight() < k` 永假而把发送门在出生时锁死；`w > 2k/3` 会让确认永远追不上发送窗口。 |
| D70 | IEC104 发送侧节流改为「**每连接一条 FIFO 出向队列 + 单个 writer 任务作为唯一盖戳者**」：reader 只收帧/执行/入队**未盖戳**的 `OutItem`，writer 独占地等窗口 + 盖戳 + 合并 `write_all`；U/S 帧走 `OutItem::Raw`，**不过窗口门**（它们没有序列号）。变化上送的「不重复」仍由 reader 侧的 `last_sent` 在**入队时**判定，不做队列内合并 | 不能在原 `serve_connection` 单任务里对窗口 `sleep`：重新打开窗口的 N(R) 正是从读方向进来的 S/I 帧，停住读方向等于自锁（v1 头注释点名此点，且它就是这么拆的）。单盖戳者同时保证 N(S) 只在一处推进，echo 严格排在其后续数据帧之前。窗口内的重复帧不做合并是可以的：`last_sent` 在入队时就把该点标记为已送，一轮最多贡献每点一帧，队列长度由 `push_ms` 与点数界定，而 t1 转义给连接寿命定了上界——「有界」来自协议而非缓存策略。代价：writer 因窗口挂起期间，自己欠的 S 确认也会被推迟；但对端**不需要**我们的确认就会确认我们的帧（两个方向独立），只有不合规的 master 会撞上，而它最迟在 t1 后被断开。已用变异测试验证两条不变量都会咬：去掉窗口门 → k 用例红；去掉主动 TESTFR → t3/t1 两个用例红。 |
| D71 | k 窗口满持续 `t1` 即**断开该连接**（其他连接不受影响）；`t3` 空闲**主动发 TESTFR ACT**，发出后 `t1` 内只接受 TESTFR CON 解挂；`t2` 为收方向延迟确认上限，累计 `2*w` 时立即回 S 帧 | 照 v1 语义，不自己发明。IEC 60870-5-104 里 t1 超时后唯一协议正确的动作就是关链路；「只清计数器继续发」会把不可靠链路伪装成健康。TESTFR CON 才算心跳应答：一个只顾发 I 帧却不回心跳的 master 不应能把链路永久挂着。 |
| D72 | IEC104 未识别 TI 回 `COT 44\|P/N=1`、foreign CA 回 `COT 46\|P/N=1`（v1 `PSEUDO_UNKNOWN_TYPE`/`PSEUDO_UNKNOWN_CA`），并**改写 `iec104_e2e.rs` 的两条既有断言**；其余负确认（只读点/未映射 IOA/类型不匹配/未定义 DCS\|RCS）保持 `7\|NEG` 不变 | 不是两种设计的取舍：v2 的 IEC101 面早就按标准回 `46\|NEG`（`iec101/session.rs` 的 `PSEUDO_UNKNOWN_CA` + `known_cas` 门），104 面只是漏了对齐，同一套伪码在两个 companion 里语义相同。master 靠 NEG 位仍能判失败，但按 cause 码分类告警的上位机会把「未知类型/未知 CA」误归为普通拒绝。因此这是**规范正确性修复**，同步改写断言是修复的一部分，而不是放宽测试。 |
| D73 | OPC UA 安全面配置形态：`drivers.{id}.options.security_policies`（`none \| basic128rsa15 \| basic256 \| basic256sha256`，可多条、按声明顺序展开成端点、拒绝重复）、`anonymous`（默认 **true**）、`users: [{username,password}]`、`certificate`/`private_key`（必须成对、必须存在）、`trust_client_certs`（默认 false）。secured 策略一律 `SignAndEncrypt`（不提供只签名）。解析与校验放 `sim-core::opcua_security`，因此 `simulator check` 就会拒绝 | 默认保持 `none` + anonymous，现网已有配置行为不变（可逆）。默认值即安全性：`trust_client_certs` 打开等于「接受任何客户端证书」，只该在测试/开发里显式写。禁止 `users` + 只有 `none`——口令会在 NoSecurity 通道上明文过线，这条 v1 已在 load 时拒绝，属必须继承的门禁。放 sim-core 而不是 driver：M6-A 要求「非法组合在 check 阶段拒绝」，而 `Registry::validate_all` 只做 feature/bind 检查，driver 的 `bind()` 要到 start 才跑。async-opcua 已带全部能力，**不新增依赖**（D42 满足）。 |
| D74 | 每个 OPC UA **实例**（不是 driver id）独占自己的 pki 目录：`simulator-v2-pki-<pid>-<driver_id>-<instance_seq>` | 实测定案，非推测：目录名原本只到 `pid + driver_id`，同进程内多个实例（`simulator run` 起两个 opcua、或测试并行）共用一个 `pki/own/cert.der`。把序号固定回 0 复现同一形状——**只有两个加密会话失败并卡在握手上，其余 5 例全绿**（未加密路径不碰证书所以不受影响），恢复隔离后 7 例连跑三次全绿。现象之所以在 M3–M5 从未出现：那时每个进程只有一个 opcua 实例，且端点固定 `None`。修法选「每实例一个目录」而不是加进程级锁：无共享状态、可被 e2e 直接验证，并且顺带覆盖 rebuild 产生第二实例的情形。 |
| D75 | T6.11a 判定：**订阅无需新代码即可工作**，记为「覆盖」并补 e2e 断言（`opcua_security_e2e::subscriptions_stream_model_changes_without_polling`） | 实测证据：monitored item 返回 `Good`、初值正确；100 ms 采样下 0.2 s 正弦在 ~1.1 s 内产出 ≥3 个**互不相同**的样本；客户端写静态点会作为 data-change 再次上报。机制见 async-opcua 0.19 `node_manager/memory/simple.rs:187`——节点已注册 read callback 时，`create_value_monitored_items` 直接把该 callback 装成 sampler，因此订阅读到的是**活的模型**而不是地址空间里的缓存属性（v2 每个变量都有 read callback，`driver_opcua.rs:375`）。断言特意要求「样本互不相同」，否则单次初值回显也能骗过这条测试。 |
| D76 | IEC104 flow 测试只断言与调度无关的性质：在途帧数上限、是否完成（无 ACTTERM）、链路是否关闭； 不断言 GI 回答必须是线上第一个 I 帧。窗口等待的总预算必须包住循环的每个分支，Quiet 不能直接判失败。 | 实测踩到的 flake（gate-full 首跑失败，8 次重跑里又中 1 次）：STARTDT 之后 slave 会把所有点当 初次变化推一轮 COT=3（M4 起就有的行为，last_sent 初始为空），这些 push 与 GI 回答抢同一个 k 窗口， 谁先上线取决于调度，所以断言 echoes[0].ti == TI_C_IC 会偶发失败（实测收到 TI 13 的 push）。 同理 out_of_order 用例原先把「收到任何帧」当成「确认了坏帧」，也会被这轮 push 误判。 两处都改成只断言必然成立的性质，正向路径（ActCon → 数据 → ACTTERM）交给不需要抢窗口的 acknowledging_reopens 用例，那条是确定性的。**没有靠重跑掩盖**：先用变异（关掉窗口门）确认 改后的断言仍会失败（报出 slave sent 8 I-frames with k=2），再 8 连跑全绿。 |
| D77 | 订阅遇到「模型不服务的节点」时**不会有任何通知**（item 建立返回 Good，之后静默），不为其编造断言。「删点不投 Good/陈旧值」由直接 read 与 rebuild 使旧会话失效两处已有断言承担 | 任务书原要求「删点后订阅应带 BadNodeIdUnknown」。实测：对未注册节点建 monitored item，create_monitored_items 返回 Good 但 3 s 内零通知——async-opcua 0.19 的 node_manager/memory/simple.rs:212 只在节点已注册 read callback 时才装 sampler，未注册节点没有采样源，无从投状态码。另测：把 driver callback 改成「点缺失就返回 Good 默认值」，未注册节点的 read 结果不变（仍是 BadNodeIdUnknown，来自 async-opcua 地址空间查找），证明该状态不出自我们的 callback。结论：该断言在当前架构下不可观测，写出来只会是永真测试，故删除。真正的「删点不投陈旧值」由更强的机制承担：模型变更必经 rebuild，rebuild 拆服务器并让旧会话整体失效（opcua_e2e 已断言）。若将来改为自维护 sampler 以显式投状态码，再补这条。 |
| D78 | IEC104/101 非数值投影与 SQ 打包（T6.4）：①`bytes` → `m_bo_na_1`(7)，按小端零扩展到 32 位 BSI（≤4 字节；长度信息不保留，104 线级无长度字段）；>4 字节不截断，发 BSI=0 且 QDS 置 IV(0x80) 表示无效；②`string`/`timestamp` 在 101/104 变量绑定上**加载期拒绝**（`simulator check` 失败），错误信息说明该协议无字符串监视类型、也无独立时间值监视类型；③SQ=1 仅用于监视方向：同一 `(CA, TI)` 且 IOA 连续的点打包为一帧，`VSQ=0x80\|N`、首 IOA + N 个元素，单元素仍用 SQ=0，`N ≤ 127` 且 `15 + N*elem_len ≤ 255`；GI(COT=20) 与变化上送(COT=3) 共用同一打包器；④变化去抖从 `(f64, QDS)` 改为**编码后的信息元素字节**比较 | 规范事实：IEC 60870-5-101/104 监视方向没有字符串类型，也没有独立时间值类型（CP56Time2a 只作为时标类型的元数据，类型 30–40 未实现）。把 String/Timestamp 硬塞进 M_ME/M_BO 会伪造语义；v1 的 `DataType` 根本没有这三种类型，因此拒绝它们不降低覆盖度，只是把「静默 0.0」变成可定位的配置错误。`m_bo_na_1` 是标准里唯一的 32 位不透明容器，≤4 字节零扩展是常见位串约定且数值可逆；超长用 QDS IV 明示无效比截断诚实。SQ 是标准的多信息对象形式，限定同 CA/TI 连续 IOA 才不会把不同语义对象拼错。按编码字节去抖使投影与线级一致（也解决 bytes 无法用 f64 精确比较的问题）。 |
| D79 | S7 的 **TIMER/COUNTER 区不做模型映射**（`S7Area` 保持 db/mk/pe/pa），但保留 vendored store 的裸读写并补 e2e 断言（`T5` 不 alias `T0`） | 裁决 T6.12 的实现缺口之一。理由：①v1 的 `S7Area` 与 v2 完全相同（`../simulator/src/s7/config.rs:182-190`），加 T/C **不提高对 v1 的覆盖度**，而 D66 把覆盖度定为尺度；②T/C 是 PLC 的执行状态（当前值/预设值 + 时基），不是测量值——把它接到模型点等于让仿真器假装拥有一个它没有的定时器语义，违反 §1「协议驱动只做模型投影」；③真实采集端读 T/C 是为了看**它的**定时器，模拟器只要按元素索引如实存取即可，这已由 store 提供。因此补的是断言而不是实现；若将来有真实需求（例如要仿真 T/C 的走时），必须另立任务并先定义走时语义。顺带修掉真实缺陷：`cpu_state` 从 M5 起被解析后被丢弃（`let _ = cpu_state;`），服务器无论怎么配都只报 store 默认的 STOP——`s7/server.rs` 现在把它写进 store，run/stop 两臂都有断言 |
| D80 | S7 **跨 PDU 的多 Item 读不由我们实现**，改为断言「客户端分批 + 我们的服务器逐批正确应答」 | 裁决 T6.12 的另一条实现缺口。实测：`snap7-client 0.1.7` 的 `read_multi_vars` 自带 `MAX_ITEMS_PER_PDU = 20` 与按 PDU 大小的装箱（`src/client.rs:370-410`），25 项请求会被客户端切成两批发出；服务器一侧只需对每个 PDU 正确应答。所以"分片"发生在客户端，不是被仿真 PLC 的职责——真实 PLC 本来也不会接受一个装 25 项的 PDU——20 项是 Siemens 侧的上限，分批发出是客户端的职责。我们要证明的是反过来那个风险：服务器只答第一批、把 20..=24 项静默留零。`a_read_beyond_the_pdu_item_limit_is_batched_not_dropped` 用 25 个**互不相同**的 marker 点断言每项都拿到自己的值（变异：让服务器拒绝 `items.len() > 1` → 该用例变红）。未新增依赖，未改 vendor 代码语义（只在 vendor 侧做过变异实验，之后逐字节还原，`git diff vendor/` 为空） |
| D81 | T6.2 REST 产品面：新增 `GET /metrics`、`GET /api/v1/drivers`、`POST /api/v1/drivers/{id}/start`+`stop`+`reload`、`GET /api/v1/devices/{id}`、`.../values`、`POST .../reload`。**单实例生命周期走 manager 新方法**，绝不复用 `apply_driver_cfg`
（后者经 `apply_model` 整套 stop + 整套重绑，D50/D65，不是隔离操作）。`stop` 就地
`driver.stop()` 并回写 registry；`start`/`reload` **统一走 D48 `rebuild`**：实测各驱动对
「stop 之后再 start」的能力并不一致——modbus 在 `start` 里 `take()` 掉 bind 时创建的
listener，二次 `start` 直接 `NotRunning`；S7/EIP 在 `start` 内重新 bind。只有 `rebuild`
对全部 11 个驱动成立，代价是**动态端口重绑后地址会变**，所以响应体必须回 `bind`，
让调用方读实际地址而不是复用旧值。状态门：start 一个 Running、stop 一个非 Running 都回
409 且消息带当前状态；未声明的 id 回 404；`enabled: false` 回 409 disabled。
设备脚本 reload 经**新增的模拟线程控制通道** `SimulationRequest::ReloadDevice`：engine
只归模拟线程所有，REST 线程不得直接触碰；`reset_state` 默认 false 以保留 `ctx.state`。
`/metrics` 用 Prometheus 文本格式，HTTP RED **按 `MatchedPath` 路由模板**打标签而不是按
请求路径——否则任意设备名都能新造一条时间序列（由
`unknown_paths_cannot_mint_metric_series` 钉住）。故意**不**导出 D63 的
`degraded_points()`：它只统计「恰好被无质量面读到」的点，当健康度指标会随抓取时机失真；
引擎自己的 degraded 位在模拟线程内，需要独立查询通道，另立任务。
 | 覆盖表 §14 把这三条写成「v1 有」是**文档漂移**：v1 `src/rest.rs` 实际只有 8 条路由（`/`、`/api/status`、`/api/points` CRUD、`/api/values`、两个 stream），既无 metrics 也无实例/设备管理，v1 README 同样没有。因此 T6.2 是 v2 产品面补齐（依据 AGENTS.md §3 可观测性门禁），不是 v1 parity；本任务同步改写了那三行的 v1 列。
 |
| D82 | **v2 的 IEC101/104 一个 `(ca, ioa)` 只允许一个变量**（与 v1 的 `(ca, ioa, ti)` 不同），并让 `simulator migrate` 在**生成前**拒绝这类 v1 点表，而不是产出一份 `check` 拒收的 plant | 这是 T6.14 期间实测到的**用户可见破坏**：v1 允许同一 IOA 挂不同 ASDU 类型（`simulator/src/config.rs:1238` 的键含 ti，且有专门的 Windows 串口 e2e），v2 投影键是 `(ca, ioa)` 且加载期拒绝；于是 `migrate` 成功 → `check` 报 `duplicate iec101 ioa`。**不选**「把 v2 键扩成 `(ca, ioa, ti)`」：①无任何 v1 生产点表使用该形态（`configs/*.yaml` 扫描：101/104 全部 ioa 唯一，同 ioa 不同 ti = 0 例），扩键换不来真实覆盖；②它把「一个 IOA 到底是哪个对象」的不确定性推给上位机——同一个 IOA 既可能是 M_SP 又可能是 M_ME，GI 会回两条同址不同型的信息，工业现场把它当作点表错误更合适；③改动面远超测试收益：`iec101_map`/`iec104_map` 的 `reserve`/`index`、`iec104/server.rs` 的 `last_sent: BTreeMap<(u16,u32),Vec<u8>>` 与 `plan_changes` 去重键、101 `session.rs` 的同类键、SQ=1 打包的 `(CA,TI)` 连续段判定都要一起改。**选**「migrate 早失败 + 点名两点」：最小、可逆、可测试，且把 v2 规则写进错误信息而不是假装输入非法。检查键故意用 **ioa 单独**而非 v1 的 `(ioa, ti)`——否则恰好漏掉「v1 合法、v2 非法」这一唯一会破坏迁移的情形。`face_is_created` 镜像 migrate 自己的驱动生成条件，因此 104 `bind: off` 时不会误报（变异验证：去掉该门 → 对应用例红）。真正的双点同址需求若要支持，应作为独立设计项（含上位机侧语义确认），不在测试收尾任务里顺手做。 |

| D83 | DLMS **不实现 v1 的 `last_types` 类型记忆**：点被删除后该对象读 `Data::Null`（v1 读 typed zero），并把这条差异与「永不 serve 旧值」一起钉进 `dlms_lifecycle` | 裁决 T6.14 的实现差异。v1 能记住类型是因为它的点表在服务器运行期间**原地增删**（`SharedPoints` + REST CRUD），缓存与真相同源；v2 的 `Model` 不可变，模型变更是整体换一份 `Arc<Model>`，`DlmsStore` 手里只有「当前 model + 驱动自己的对象表」，点删除后**没有任何地方**还能推出它原来的类型。此时猜一个类型会在网线上谎报对象的形状（COSEM 类型是对象定义的一部分），而 `Null` 在 IEC 62056 里就是「本属性当前无值」。v1 那条测试真正守的性质是**删除后不得读到旧值**，v2 的 `Null` 同样满足并且更弱假设。附带更正：`dlms/store.rs` 与 `dlms/config.rs` 的文件头当时仍写着 v1 的「读到 zero / 若曾见过类型则读 typed zero」——那是移植时留下的**注释说谎**，已按实际行为改写（`mod.rs` 里同样残留的 `SharedPoints` 措辞一并改）。 |

| D84 | **`simulator check` 必须按 `run` 的同一条路径解析每个 enabled driver 的选项表**（**「只解析、不开 socket」的前提已被 D92 实测推翻**：Modbus/OPC UA/IEC104 的 `bind()` 会真的 `TcpListener::bind`）：`main.rs::load_and_validate` 在 `Registry::validate_all` 之后调用 `manager::validate_driver_configs`，后者对每个启用驱动执行一次 `build_driver`（即各面的 `bind` 构造器；监听器只在 `start` 里创建） | T6.9 实测到的**真实缺陷**：`check` 原先只验证「有 bind + 该面已编入」，从不解析 `options`。于是 S7 缺 `mappings`、DLMS 对象表非法、EIP assembly 重叠这类错误都能通过 `check`，直到 `run` 建驱动时才失败——`check` 的契约（"启动前把配置问题报出来"）被破坏。修法不是给每个面补一份校验副本（会与 `bind` 漂移），而是**复用同一个构造器**：`bind` 本就设计为纯配置解析（socket 在 `start` 开），因此 `check` 调它不会占用端口，也天然与 `run` 一致。变异验证：去掉这次调用 → `check_rejects_options_that_only_bind_would_catch` 红（`check` 又接受 run 拒收的配置）。注意这只收紧 `check`，不改 `run` 的语义；仓库内所有既有示例与夹具在新规则下仍全绿。 |
| D85 | rs-iot 互通三处最小修复：① IEC104/101 的 `m_dp_na_1` 允许 `bool` 或 `u16` 原始 DPI 0..3；② IEC104 控制写成功后不更新 `last_sent`，下一拍发 COT=3；③ S7 COTP CC 固定 18 字节（TPDU/TSAP 参数） | 2026-12-16 对 rs-iot 六个真 simulator e2e 实测：v1/rs-iot 用 `u16` 承载双点 DPI，v2 原先只收 `bool`，导致 IEC104/101 命令矩阵在 `simulator check` 就失败；`bool` 的 0/1 编码又无法表达标准 DPI 1/2，因此允许 `u16` 原始值是最小兼容面，`bool` 路径保持原语义。rs-iot `iec104Client` 依赖控制写后的 COT=3 刷新 rtdata；v2 原先把写结果写入 `last_sent`，变化扫描因此不发自发帧，写已生效但上位机看不到——改为不写 `last_sent`，让下一拍按统一变化路径发 COT=3（v1 同行为）。S7 的 `tokio-s7`（rs-iot 客户端）把所有非 Data COTP PDU 固定按 18 字节解析，而 v2 的 snap7-server 只回 7 字节 CC；snap7-client 两者都接受，因此把 CC 补成标准 18 字节参数化形态，不改 S7 业务层。三处均由 rs-iot 实测驱动，非推测；FINS TCP-only 的 `bind` 校验缺口仍只由测试桥接绕过，未在本决策内修。 |
| D86 | **S7-200 PPI 是独立协议 `s7ppi`，不是 `s7` 的一个 transport**；同时确立四条线级规则：应答的 transport size 不回显请求、多 item 请求**拒答**而非半答、未寻址自己的帧一律静默、`ai`/`aq` 窗口在 `check` 期强制 | rs-iot 侧要验证 S7-200 模拟量（AI/AQ）采集，而这两个区在 S7comm/TCP 上根本不存在（rs-iot ADR `2026-12-16-s7-ppi-mpi-separate-protocol.md`）。**不选**「给 `s7` 加 `transport: rtu`」：①区码表完全不相交（PPI 用 0x03/0x05/0x06/0x07/0x1E/0x1F 加 `V`→DB1，S7comm 用 db/mk/pe/pa），复用同一个 `S7Area` 只会造出一半地址非法的枚举；②链路层不同（SD1/SD2/SC + 模 256 和校验 + E5→轮询两步应答 vs TPKT/COTP 一步应答），vendor 的 `snap7-server` 自带 TCP socket，挂不到串口上，实现必然另起一套，那就不该共用协议名；③合并的改动面比看起来大：`protocol_key` / `Transport::default_for` / `Transport::supports` / `default_link` / `registry::protocol_name` / `face_compiled` 六处都要从「按协议」改成「按面」（`Transport` 已 derive `Hash`，`(protocol, transport)` 做键本身可行）。而且现有规则只按显式 `transport` 拦错面，不校验 option 键归属——实测 `s7`+tcp 上写 `link_addr: 3`、`iec101` 上写 `mappings` 都被 `check` **静默接受**（只有显式 `transport: rtu` 配到 `s7` 会被现有规则拦住）。合并后「给 300 系列配了串口点表」这一整类错误就落在无人拦截的空档里，要另写一批按面的键校验；换来的只是少一个 feature 名。依据：`feature_gates.rs` 双向断言 `s7`+rtu 与 `s7ppi`+tcp 都被拒。**应答 transport size** 一条由第三方互通实测得出：回显请求的 `0x02`(byte)/`0x01`(bit) 被 python-snap7 与 rs-snap7 同时判为 `Invalid read response transport size`；正确形态是字节读与字读统一回 `0x04`（按位计数）、位读回 `0x03`。该缺陷有变异验证证明两条测试都会红（见 `verification.md` T3.1c 变异表）。**多 item 拒答**：S7-200 在 PPI 上只协商 1 job/PDU，两个参考客户端也都只发单 item；只答第一项会让上位机把「缺数据」误读成「值为 0」，报错比静默半答安全。**静默**：PPI 是共享总线，抢在别人帧后面发东西会破坏同网其他节点，master 侧本就有超时兜底。`ai`/`aq` 窗口取 **S7-200 家族上限**（AIW0–62 / AQW0–30）而非某一颗 CPU 的上限——更小的 CPU 会在网线上自己拒绝，而在 `check` 期拦住 `AIW200` 这类明显写错的地址收益更大（rs-iot 侧同一问题记为其 TODO 文档的 R6）。**SD3 只解码不应答**：令牌/DL-MA 服务属多主环，本面明确不做多主；解码是为了在共享线上整帧消费掉，而不是把 14 字节当垃圾逐字节丢弃。诚实边界：pty 不承载校验位，8E1 只到配置/成帧层面，电气与时序仍需真机（rs-iot T3.1c 的剩余部分）。 |
| D87 | 第三方 PPI 客户端互通测试用 **`SIM_PYTHON_SNAP7_DIR` 定位**，缺依赖时**打印 SKIP 并通过**，不 fail 也不静默通过 | AGENTS.md §6 已为 PmuSim 立了同形态约定（`SIM_PMUSIM_DIR`，缺失则 SKIP 并在 `verification.md` 记原因），因此不另造机制。不选「把 python-snap7 源码放进仓库」：那是另一份实现的源码，入库带来许可与漂移负担，且会破坏 M6 起保持的零新增依赖；不选「缺依赖就 fail」：CI 与多数开发机没有 pyserial，硬失败会把协议面日常开发和互通验证绑死。可观测性由三处保证：SKIP 用 `eprintln!` 打得出来、`just s7ppi-e2e` 显式列出该用例、`verification.md` 记明本轮是 PASS 还是 SKIP。断言侧不只看退出码——脚本每条 `PASS <label>` 都必须出现，否则「客户端提前退出但返回 0」也会被当成通过 |
| D88 | **DL/T 645 是独立协议 `dlt645`，同时有 TCP 与串口两个面**：`transport` 缺省为 `tcp`，`transport: rtu` 时 `bind` 是串口路径、链路缺省 **2400 8E1**（协议缺省，区别于 Modbus RTU 的 8N1）；feature `dlt645` 拉起 `serialport`，**只进 `full`，不进 `default`**。从站只实现 **2007 版**、只答**单 DI 读 0x11 与写 0x14**，DI 表镜像 rs-iot `dlt645Client`（能量/最大需量/变量/常用参变量），不做 FF 数据块、0x12 后续帧、广播校时/冻结与 1997 版。**写路径**：密码不匹配回 `D4 ERR=0x04`；模型拒绝（owner/access/只读 DI）同样回 `ERR=0x04`；未映射/未知/长度错回 `ERR=0x02`。**未知控制码与未寻址到本站的帧一律静默**（645 是共享总线，抢答会破坏同网其他节点，master 侧本就有超时兜底）。 | rs-iot 侧 2026-12-16 落地了 `dlt645Client`（feature `dlt645`）但没有真对端，进程内 mock e2e 只能自证；T3.2f 的目标就是给 rs-iot 一个可对测的从站。**不选**「只在串口实现」：645 的 TCP 包装在集抄主站/网关上很常见（rs-iot 插件默认 `transport: serial` 但支持 `tcp`），且 TCP 面让 e2e/示例无需 socat 即可跑。**不选**「把 645 并进 DLMS 面」：两者帧结构、地址域、数据标识完全不相干，合并只会造出一个两不像的配置面。feature 拉起 `serialport` 与 `iec101`/`s7-ppi`/`modbus-rtu` 同理由（串口面不该让默认构建拖上 serialport）；与 `s7-ppi` 不同，本轮新增臂用全限定路径，`--no-default-features --features dlt645` **单档实测可编译**。**ERR 映射**：`0x04` 同时覆盖密码错与模型拒绝——两者对 master 的可观测结果都是「写入未被接受，需检查权限」，且标准没有为「模型 owner 拒绝」单独定义错误码；未映射用 `0x02`（无请求数据）。**TCP 默认端口**沿用 rs-iot 插件的 2404（`examples/faces/dlt645.yaml`），串口缺省 2400 8E1 与插件缺省一致。 |

## 6. M7 配置 API、内嵌控制台与校验边界

> 设计依据：`docs/designs/2026-12-16-frontend-console-design.md`（2026-12-16 深度审查修订稿）。
> D89–D94 逐条实现；实现与本文不一致时以代码事实为准并回来修正本文。

| ID | 决策 | 理由与边界 |
|---|---|---|
| D89 | 新增 `/api/v1/config/*` **持久化**模型配置 API：设备类型/类型变量/设备/驱动的 CRUD、整份 plant 的 JSON 导入导出、`persisted_plant` 持久化基线、`boot_id:model_version` 不透明 ETag 乐观锁、引用保护、秘密脱敏、纯候选校验、原子 YAML 落盘与事务式应用。**取代 D28 中「不在 REST 做模型 CRUD」的绝对禁止**；`POST /api/v1/config/reload` 保留为外部编辑 YAML 后的重载入口 | 只能手改 YAML 是设备模型管理的前置瓶颈（六个问题全部卡在这里）。现有 21 条运行期路由的语义与字段**不变**，新命名空间没有旧客户端包袱。边界：校验失败零副作用（磁盘/模型/版本都不动）；应用失败按 D91 报 `rollback` 而不是承诺零中断。`PUT /api/v1/drivers/{id}` 保持为**运行期 overlay**，不写 YAML、不进 `persisted_plant`，且实测可插入新 id（`manager.rs:219` 的 `file.drivers.insert`），因此不能作为配置真相 |
| D90 | 激活 `rest.enable_web`：`rest` feature 下用 `include_str!` 内嵌零构建控制台（`GET /`、`GET /assets/app.js`、`GET /assets/app.css`），`enable_web: false` 时页面 404 而 API 照常。**修订 D62 的「保留字段、无任何效果」** | 前端需要与仿真器同源部署，否则「设备模型 CRUD」没有可操作面。不新增 npm/打包器/CDN/运行时依赖（D42），`rest` 关闭时页面资源不参与编译，feature 裁剪不变。安全边界沿用 architecture §2.2：MVP **不做认证**，默认回环，非回环暴露必须由反向代理提供 TLS/鉴权，控制台对此常驻警告 |
| D91 | 从站四类动作分离：配置 `enabled` 持久化（`PATCH /api/v1/config/drivers/{id}`）；现有 `start`/`stop`/`reload` 是运行期且不写文件；`DELETE /api/v1/config/drivers/{id}` 停实例并移出配置；配置写统一走事务应用。MVP 配置应用复用现有 `apply_model`（**全量重建所有启用驱动**），响应必须回每个驱动的实际 `bind` 与 `rollback: "restored" \| "failed"`；按驱动增量重建列 Phase 2 | 把「暂停一次」和「永久禁用」混为一谈是 v1 遗留的常见误用（D65 已踩过：`apply_driver_cfg` 整套重绑会让邻居换端口）。同时**修正本设计早期版本的过度承诺**：`apply_model`（`manager.rs:415`）在启动新驱动集前已 stop 旧驱动，失败时 `start_driver_set(&old_model, ...)` 重建，`:0` 端口会换号、回滚失败会把 registry 标 `Failed`（`:445`、`:452`）——因此不能宣称「旧驱动继续按原地址服务」或「零部分状态」，只能把回滚结果如实报出来 |
| D92 | 驱动配置校验拆成**无副作用 `validate_config`** 与运行期 `bind`/`start`：`simulator check`、`POST /api/v1/config/validate` 与配置保存共用同一条纯校验路径，禁止在校验期创建 TCP listener 或打开串口；`GET /api/v1/config/protocols` 的能力元数据与解析器**同源**。修正 D84 中「`bind` 本就设计为纯配置解析、因此 check 调它不会占用端口」的表述 | D84 的前提与代码不符：`ModbusServer::bind`（`driver_modbus.rs:51`）、`OpcuaServer::bind`（`driver_opcua.rs:89`）、`Iec104Server::bind`（`iec104/server.rs:111`）都直接 `TcpListener::bind`。后果有两个：`simulator check` 会临时占端口；正在运行的实例占着端口时，配置 API 若复用 `validate_driver_configs`（`manager.rs:608`）会把**合法配置误报为端口冲突**。同时把静默默认改为显式拒绝：`cpu_state`/`frame`/`word_order`/`authentication`/`security` 现在把非法值折成默认值（如 `s7/server.rs:93` 的 `_ => Run`），前端表单无法知道自己提交了什么 |
| D93 | 设备 `enabled: false` 确立为**运行期语义**：不执行 source 更新、不执行 Lua `on_init`/`on_tick`、不进 snapshot、不进任何协议投影，写请求返回 `DeviceDisabled`。同时确立协议投影范围统一规则：`devices`/`filter` 得到配置选择范围 `selected_devices`（可含 disabled），运行时只投影其中 enabled 的 `active_devices`；映射型协议的 `mapping.point` 必须落在选择范围内且指向存在的变量，指向 disabled 设备的映射保留为**惰性引用**（不投影、阻止删除设备、启用后自动生效），越界/悬空在 `check` 与配置 API 一律 422。API 必须区分 `selected_devices`/`active_devices`/`projected_devices`/`projected_points` | 实测：`Runtime::new`（`runtime.rs:31`）、`LuaRuntime::new`（`sim-lua/runtime.rs:32`、`:71` 执行 `on_init`）、`run_due`（`:116`）、`Scheduler` 都遍历**全部**设备，只有 `apply_external_write`（`runtime.rs:118`）拒绝禁用设备——即「禁用」目前只挡写、不挡仿真；Modbus/104/101 的 map 过滤 `enabled`，OPC UA 走 `driver_device_set`，而 S7/EIP/MELSEC/FINS/DLMS 拿到 `selected` 后 `let _ =` 丢弃（`s7/server.rs:114` 等），PPI/DLT645 根本不调用。不修好这一点，前端的「禁用」就是骗人的，删除保护和投影 API 也都失真。不做「按 disabled 直接删映射」：那样每次启用/禁用设备都得重写驱动配置 |
| D94 | 配置校验与文件安全合并为一条**纯校验流水线**：schema 等价约束（`device_types` minProperties 1、`devices` minItems 1、类型 `variables` minItems 1、`precision` 0..=18、`lua` 上下限、`log.level/format` 枚举、`rest.bind` 语法）；未使用类型与 disabled 设备同样校验 owner/access/source/`default_script`；所有 `owner: source` 走纯 `CompiledSource::compile`；Lua 只 dry-run（不 `on_init`）。路径安全：`scripts_root`/`types_root` 必须相对、无 `..`、规范化后落在 plant 目录内并拒绝 symlink 逃逸；`copy_script`/`overwrite_script` 与 plant 写入纳入同一文件事务，失败恢复或删除，覆盖共享脚本返回 warning | 实测 `simulator check` 接受 `source.sine.period_s: 0`、`precision: 200`、`log.level: bogus`、空类型变量、空 plant、`rest.bind: not-a-host-port`、`scripts_root: /tmp`——前几类要到 `run` 才失败，而配置的契约是「启动前把问题报出来」（这正是 D84 的动机）。`validate_plant_file`（`validate.rs:10`）只查 `scripts_root` 非空、`Model::from_file`（`model.rs:89`）直接 `base_dir.join`，配上 `copy_script` 就是任意路径写文件的口子。校验也不能图省事拿 `Runtime::new`/`LuaRuntime::new` 当校验器：它们会执行 `on_init`（`sim-lua/runtime.rs:71`） |


## 7. 生命周期与端口释放（D95）

> 现场触发：2026-12-17 演示实例上 `PUT /api/v1/config/drivers/{id}` 报
> `reload failed: bind opcua …: Address already in use; rollback failed: bind modbus tcp …: Address already in use`，
> 之后每个面都停在 `failed`，只能重启进程。

| ID | 决策 | 理由与边界 |
|---|---|---|
| D95 | **凡 `stop()` 后还要在同一端口上 `start()` 的面，`stop()` 必须同步等到端口真正释放才返回**；`start_driver_set` 中途失败时必须先 `stop` 已经启动的面再返回错误；单面生命周期失败必须把结果写回 registry。实现方式：新增 `driver_shutdown`（guard/done 通道 + `drop_runtime_and_wait`），OPC UA / IEC104 用「accept 任务持有 listener ⇒ guard 随任务 drop」等待，S7 / PMU / MELSEC / FINS / DLMS 用「runtime drop 交给线程 ⇒ 等该线程结束」等待 | **两类异步拆法都会把一次编辑变成不可恢复事故**：① `JoinHandle::abort()` 只*安排*取消，listener 是任务被 drop 时才关的，所以紧接着 rebind 同一端口的 `rebuild` 必然偶发失败——现场实测连点 3 次 OPC UA reload 中 2 次（`#1 409 / #2 200 / #3 409`），而结构体自己持有 listener 的 Modbus 同法 4/4 全绿，证明差异在异步拆法而非 reload 管道；② `start_driver_set` 在循环里 `?` 直接返回，已 `start` 的面的 accept 线程仍持有端口，回滚再绑同一批端口**必然**也失败——这正是错误里成对出现的那两句，`rollback: failed` 之后 `apply_model` 只能把全部面标 `failed`。修复后同一序列 20 次 reload 全绿，`config/reload` 路径不再需要重试。**等待是有界的**（`GRACEFUL_TIMEOUT` 500 ms → `TEARDOWN_TIMEOUT` 5 s），超时不静默成功而是 `DriverError::Io`，因为此时端口*可能*真被占着；等待安全的前提是这些 runtime 全是 `new_multi_thread`（`runner.rs:28` 与各私有 runtime），任务能在别的 worker 上推进。**不改成「结构体持有 listener、任务只收连接」**：`Server::run_with`（async-opcua 0.19 `server.rs:305`）自己拥有 accept 循环，绕开它等于接管库的连接调度与 TLS 握手，代价远大于一个通道。**registry 回写**：`rebuild_driver` 原先用 `?` 提前返回，失败时 registry 里仍是*上一次*的状态，`config/status` 于是继续宣称这个面 `running`（实测：驱动报 `Failed` 而 API 回 `running`）——与 T6.8 从 `DriverManager::stop()` 删掉的是同一类谎报，只是发生在另一条路径；现在 `set_status` + `mark_failed` 在返回错误*之前*完成，并发 `config_rejected`。**已知残余**：async-opcua 的**首次** poll 会构建标准地址空间，debug 档实测约 5 s 且不让出执行器，期间任务不可取消，故进程刚启动就 reload 仍可能拿到一次可重试的 409（实测 50 次里 1 次，紧接着的下一次立即成功）；把预算放大到 30 s 只是把 409 换成 30 s 的 manager 锁独占（整个 REST 面停摆），因此**保留短预算 + 明确错误**，不假装零失败。**串口面不受影响**：Modbus RTU / IEC101 / PPI / DLT645 的 `stop()` 本来就 `join()` 持有端口的线程，EIP 用 `block_on(shutdown).join()`，与 Modbus TCP 同属已经确定性的一侧 |

| D96 | **驱动启用开关是单面生命周期，不是整厂重建**：`PATCH /api/v1/config/drivers/{id} {enabled}` 只 stop/start 目标面，邻居的 socket、状态与 runtime overlay 原样不动；YAML、`model_version`、ETag 与运行时同步提交，被拒绝时恢复旧文件并按 D91 报 `apply_failed` + `rollback`，响应 `apply.mode` 为 `driver-toggle`。**修订 D91**（「MVP 配置应用复用 `apply_model` 全量重建」）与 D95 的「已知残余」：async-opcua 首次 poll 期间 `stop()` 不再撞 5 s 预算，而是先等 server 发布实际端口（`initialize_node_managers` 之后才写入）再取消一个已停在 accept 循环上的任务 | 现场复现：演示实例上点 OPC UA 开关 → `apply_failed: bind opcua … Address already in use; rollback failed: bind modbus tcp …`，之后每个面停在 `failed`。两条独立根因：① `driver_enabled` 走 `save_plant` → `apply_model`，**整份配置所有面全部 stop 再全部 start**，因此点 A 面开关却会因 B 面端口报错，且一次冷面失败会把整厂拖进 `failed`；② OPC UA 的 accept 任务跑在进程 runtime 上，`stop()` 阻塞等待时该任务被 wake 后排在**正在阻塞的那个 worker 的本地队列**里，永远得不到 poll——加长超时无效，实测 `TEARDOWN_TIMEOUT=60s` 仍然等满。修复：`set_driver_enabled` 单面编排 + 写盘事务；OPC UA / IEC104 的 accept 任务迁到**私有 runtime**（与 S7/PMU/MELSEC/FINS/DLMS 同一模式），`stop()` 等 port 发布后 `cancel()` + `drop_runtime_and_wait`；OPC UA 另加 `INIT_TIMEOUT=30s` 等首次 poll 完成。回归 `tests/toggle_matrix.rs` 4 例（冷启动 3 面 × 3 轮开关 + 冷 enable→立即 disable + 生命周期端点 + 拒绝回滚），**修复前 4 例全红**，逐字复现现场 409/500。 |
## 8. 新歧义的默认裁决顺序

1. 保持 D1–D8 不变量。
2. 选最小、可逆、可测试的实现。
3. 不新增依赖；必须新增时先满足 D42。
4. 不引入历史/跨设备/61850/完整 OPC UA companion。
5. 记录到本文，再实现。
