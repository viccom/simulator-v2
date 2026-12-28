# simulator-v2 最小日志环与四从站报文 Trace 实施方案

> 状态：实施中；LTM-1–LTM-6 已实施（2026-12-28），其余任务未实施
> 基线：`simulator-v2` HEAD `22285f2`
> 范围：最小可用（MVS），不是完整 `rs-iot` 可观测面等价物
> 参考：`rs-iot/src/log_ringbuffer.rs`、`rs-iot/src/io_trace.rs`、`rs-iot/docs/reference/rest-api.md` §4.10
> 本文是任务执行基线；状态与证据以 `docs/status.md`、`docs/verification.md` 回写为准。

## 0. 范围

### 0.1 本期做

| 能力 | 范围 |
|---|---|
| 结构化日志环 | 进程级有界 ring buffer、`LogEntry`、`GET /api/v1/logs/recent`、SSE `log` |
| Lua 日志 | `ctx:log` 进入 tracing，带 `device_id`，不再只写裸 stderr |
| 从站日志 | 四从站与高风险库管协议（OPC UA/S7/EIP）做详细结构化日志；其余非四从站至少补齐生命周期/错误日志 |
| 报文 trace | 仅四个从站：**Modbus TCP、IEC104、PMU、DL/T 645** |
| trace 控制 | 按 `driver_id` 激活 60s、查询、关闭、惰性超时 |
| trace 输出 | SSE `packet` + `GET /logs/recent?target=io_trace` 补拉；不落盘 |
| 安全 | 新可观测端点仅接受 loopback 对端；DL/T 645 凭据字节脱敏 |
| 控制台 | 最小日志页 + 驱动详情 trace 开关/报文列表；不做视觉重做 |

### 0.2 本期不做

- Modbus RTU、IEC101、S7 PPI、FINS、MELSEC、DLMS 的 raw 报文 trace；只做日志。
- OPC UA、S7、EtherNet/IP 的 raw 报文 trace；库/vendor 管理 socket，本期只做日志。
- 语义 trace（`semantic`）的完整实现；保留 `trace_kind` 字段，但本期只落地 `raw` 和 `none`。
- 日志文件轮转、日志持久化、报文持久化、历史回放、按设备 raw 报文归属。
- JWT/多用户/RBAC；不把 `rs-iot` 的 JWT 语义带进 simulator。
- `ctx.io` 出站客户端报文 trace；本期只保证 `ctx:log` 进入日志环。
- 新的 Playwright/Vitest 前端依赖；控制台沿用现有零构建 Web 与 `web_e2e`。

### 0.3 现状锚点（代码事实）

- `DriverCtx` 当前只有 `state`，`ProtocolDriver::status` 没有 trace 能力字段：`crates/simulator/src/driver.rs:67`、`crates/simulator/src/driver.rs:76`。
- 同步从站使用 `std::net`/`serialport`：`crates/simulator/src/driver_modbus.rs:290`、`crates/simulator/src/driver_rtu.rs:269`；IEC104 使用 tokio：`crates/simulator/src/iec104/server.rs:694`。
- `ctx:log` 当前直接 `eprintln!`，没有 device/target 字段：`crates/sim-lua/src/ctx.rs:237`。
- 现有 tracing 只写 stderr：`crates/simulator/src/logging.rs:28`。
- 现有 SSE 只有 `RuntimeEvent`，路由表没有 logs/trace：`crates/simulator/src/manager.rs:139`、`crates/simulator/src/rest.rs:160`。
- simulator-v2 明确无认证：`docs/architecture.md:649`；控制台对非回环 bind 只做提示。

## 1. 预裁决

| 编号 | 裁决 | 理由 |
|---|---|---|
| D-LTM1 | trace 主键是 `driver_id`，不是 `inst_id` | simulator-v2 的实例是协议驱动；一个驱动可服务多个设备，raw 报文无法天然按设备归属 |
| D-LTM2 | 本期 raw trace 只接 Modbus TCP、IEC104、PMU、DLT645 | 四个面吞吐/诊断价值最高，且 socket/串口在本仓控制内；其余面先日志 |
| D-LTM3 | 所有非四从站只承诺详尽日志，不承诺报文 hex | OPC UA/S7/EIP 由库/vendor 管 socket；其余面避免把 MVS 扩成全网协议改造 |
| D-LTM4 | 日志环容量配置为 `log.ring_buffer_capacity`，默认 2000 | 与 `rs-iot` 口径一致；进程级单池、重启清空 |
| D-LTM5 | packet 复用日志环，target 固定 `io_trace` | 复用补拉、过滤、容量与前端渲染；避免第二套存储 |
| D-LTM6 | 新可观测端点仅允许 loopback 对端 | simulator-v2 无认证；经 `demo-host`/反向代理回源是 loopback，直连 0.0.0.0 不开放 |
| D-LTM7 | trace 默认关闭，激活最长 60s，单条 4096 字节，惰性超时 | 防止高频 Modbus/PMU/IEC104 把内存和 SSE 灌满 |
| D-LTM8 | packet 不落盘；日志环也不落盘 | 本期只做“最近快照”；文件日志仍是独立的后续任务 |
| D-LTM9 | DLT645 的密码/操作者码在 trace 中置 0；所有日志不得输出 secret | 报文可能带凭据；simulator 的 REST 面没有认证 |
| D-LTM10 | 不改现有 `/api/v1/events/stream` 的 `runtime` 事件 | 避免破坏现有控制台/测试；新日志/报文走独立可观测流 |
| D-LTM11 | 控制台只加最小日志页与驱动详情 trace 面板 | 先保证 API/SSE 可验证，再做界面；不引入前端框架 |
| D-LTM12 | 第三方库日志可以没有 `driver_id` | 库内部 task 不保证继承 span；第一方事件必须带 `driver_id`，第三方仅按 target 可见 |

## 2. 目标架构

```text
simulator run
  ├─ Observability
  │   ├─ LogRing（进程级有界 VecDeque<LogEntry>）
  │   ├─ ObservabilityBus（log / packet 广播）
  │   └─ TraceRegistry（driver_id → TraceState）
  │
  ├─ logging::init(model.log, observability)
  │   ├─ 全局 tracing sink（现有 stderr text/json）
  │   └─ RingBufferLayer（独立过滤，截获 info + io_trace）
  │
  ├─ DriverManager::start_with_observability(model, observability)
  │   └─ DriverCtx { state, observability }
  │       ├─ 四从站：trace.dump(driver_id, ...)
  │       └─ 其他从站：tracing 结构化日志
  │
  └─ RestServer
      ├─ /api/v1/logs/recent
      ├─ /api/v1/observability/stream
      └─ /api/v1/drivers/{id}/trace
```

### 2.1 模块落点

- `crates/simulator/src/observability/mod.rs`：`Observability` 聚合、loopback 判定、事件总线。
- `crates/simulator/src/observability/log_ring.rs`：`LogEntry`、`LogRing`、`RingBufferLayer`、查询过滤。
- `crates/simulator/src/observability/trace.rs`：`TraceRegistry`、`TraceState`、`TraceKind`、`dump`、hex、脱敏。
- `crates/simulator/src/logging.rs`：现有 sink 安装；增加 ring layer 注入。
- `crates/simulator/src/driver.rs`：`DriverCtx` 增加 observability；`DriverStatus` 增加 `trace_kind`。
- `crates/simulator/src/manager.rs`：持有 `Observability`；驱动 start/stop/reload 时清理 trace。
- `crates/simulator/src/rest.rs` 或新 `routes_observability.rs`：日志/trace 端点；现有 runtime SSE 不动。
- `crates/sim-lua/src/ctx.rs`：`ctx:log` 改为 tracing event，带 `device_id`。
- `crates/simulator/web/{index.html,app.js,app.css}`：最小日志页与 trace 面板。

### 2.2 生命周期

1. `run_plant` 加载 model。
2. 创建 `Arc<Observability>`（ring/bus/trace 都在里面）。
3. 调用 `logging::init_with_observability(&model.log, observability)`。
4. 调用 `DriverManager::start_with_observability(model, observability)`；测试可继续用现有 `DriverManager::start(model)` 包装（创建默认 observability）。
5. `RestServer::start(manager)` 从 manager 取 observability 句柄，注入 `AppState`。
6. 驱动 stop/reload/整体 config apply 时 `trace.deactivate(driver_id)`；日志环跨 driver 生命周期保留，直到进程退出。

## 3. 契约

### 3.1 `LogEntry`

```json
{
  "ts": "2026-12-28T12:34:56.789+08:00",
  "level": "INFO",
  "target": "simulator::driver",
  "message": "modbus request",
  "fields": {
    "driver_id": "modbus_gw1",
    "protocol": "modbus",
    "peer": "127.0.0.1:54321",
    "event": "request",
    "unit": "1",
    "function": "3"
  }
}
```

- 字段名与 `rs-iot` 保持同构：`ts/level/target/message/fields`。
- `fields` 值统一为字符串，前端不猜类型。
- 允许的公共字段：`driver_id`、`device_id`、`protocol`、`peer`、`conn_id`、`pipe`、`event`、`result`、`error`。
- 日志不写密码、token、完整报文 hex；报文 hex 只在 `target=io_trace` 的条目中。
- 最大 message 建议 512 字符；超长截断并置 `truncated=true` 字段（后续可做，MVS 先限制调用方）。

### 3.2 日志查询

`GET /api/v1/logs/recent`

| 参数 | 语义 |
|---|---|
| `level` | 级别下限；`warn` = error + warn |
| `level_exact` | 精确级别；与 `level` 同给时优先 |
| `target` | 精确 target，如 `io_trace` |
| `driver_id` | 精确匹配 `fields.driver_id` |
| `device_id` | 精确匹配 `fields.device_id` |
| `limit` | 默认 200，最大 2000 |

- 必须**先过滤后 limit**，避免其他驱动占满窗口。
- `target=io_trace` 时返回报文条目；UI 用此补拉。
- 未知 `driver_id` 返回 `[]`，不是 404。
- 空串参数视为不过滤。

### 3.3 报文条目

packet 条目使用同一条 `LogEntry` 结构，`target` 固定 `io_trace`：

```json
{
  "ts": "2026-12-28T12:34:56.789+08:00",
  "level": "TRACE",
  "target": "io_trace",
  "message": "RX 12 B",
  "fields": {
    "driver_id": "modbus_gw1",
    "protocol": "modbus",
    "peer": "127.0.0.1:54321",
    "conn_id": "3",
    "dir": "rx",
    "hex": "00 01 00 00 00 06 01 03 00 00 00 02",
    "total_len": "12"
  }
}
```

- `hex` 始终是空格分隔大写字节对，不夹带截断文本。
- `total_len` 是原始字节数；超过 4096 时 `hex` 只含前 4096 字节。
- PMU 额外 `pipe=mgmt|data`；串口面 `peer` 使用串口路径。
- 报文 trace 只进 ring 和 SSE，不写文件。

### 3.4 可观测 SSE

`GET /api/v1/observability/stream?types=log,packet`

- `types` 逗号分隔，缺省 `log,packet`。
- 事件名 `log` 和 `packet`；`log` 的 JSON 与 `/logs/recent` 条目同构；`packet` 使用同一 `LogEntry`（target=`io_trace`）。
- 与现有 `/api/v1/events/stream` 的 `runtime` 事件完全分离，避免改变现有语义。
- 慢客户端由有界 broadcast 丢弃并计数；不阻塞协议线程。

### 3.5 Trace 控制

```text
POST   /api/v1/drivers/{id}/trace   { "duration_secs": 60 }
GET    /api/v1/trace
DELETE /api/v1/drivers/{id}/trace
```

- 只允许 `state=running` 且 `trace_kind=raw` 的驱动。
- 未知驱动 404；未运行 409 `driver_not_running`；不支持 409 `trace_unsupported`。
- 返回 `{"status":"ok","driver_id":"...","deadline_ms":...,"trace_kind":"raw"}`。
- `GET /api/v1/trace` 返回 `{"active":[{"driver_id":"...","deadline_ms":...,"trace_kind":"raw"}]}`，惰性过滤超时。
- 驱动 stop/reload/config apply 时自动清除该驱动的 trace。
- 60s 只是缺省值，允许请求 1..=300s；宿主 clamp 上限。

### 3.6 `trace_kind`

`GET /api/v1/drivers` 和 `GET /api/v1/config/status` 的每个驱动增加：

```json
{ "trace_kind": "raw" | "none" }
```

- 本期只有 Modbus TCP、IEC104、PMU、DLT645 为 `raw`。
- 其余驱动为 `none`；未来语义 trace 再扩为 `semantic`。
- 字段只增不改；旧的 API 消费方忽略即可。

### 3.7 安全与脱敏

- `logs/recent`、`observability/stream`、trace 端点只允许 loopback 对端。
- 通过 `demo-host`/反向代理回源时对端是 `127.0.0.1`；直接访问 `0.0.0.0` 的 LAN 客户端返回 403 `observability_loopback_only`。
- 不信任 `X-Forwarded-For`；代理认证是部署层职责。
- DLT645 trace 必须脱敏：DL/T 645 写帧的密码/操作者码字段置 0；不把明文 secret 写入 ring/SSE/日志。
- 日志中不记录 `password`、`token`、`secret`、完整报文；只记录结构化摘要。

### 3.8 详细日志的最低字段

所有从站至少记录生命周期和错误；四从站与高风险库管协议再记录请求/写回/拒绝：

| event | 必填字段 |
|---|---|
| `server_start` / `server_stop` | `driver_id`、`protocol`、`bind` |
| `decode_error` | `driver_id`、`error`、`error_class`；不打印明文报文 |
| `conn_open` / `conn_close` | 四从站 + 高风险协议：`driver_id`、`peer`、`conn_id` |
| `request` | 四从站 + 高风险协议：`driver_id`、`protocol`、协议摘要字段；不含完整 payload |
| `write` | 四从站 + 高风险协议：`driver_id`、`device_id`、`result`；失败带 `error` |
| `reject` | 四从站 + 高风险协议：`driver_id`、`error`、`error_class` |
| `trace_on` / `trace_off` | `driver_id`、`deadline_ms` |

高风险库管协议：

- OPC UA：连接/会话事件 + read/write 回调的 `device_id`、`variable`、`status`；不承诺 socket 字节。
- S7：vendor `DataStore` 的 read/write 回调（area/db/start/count/result）；不承诺 socket 字节。
- EtherNet/IP：本仓控制的生命周期 + 上游库 `tracing` target 日志；若上游没有连接回调，明确记录为限制，不伪造事件。

## 4. 从站接入矩阵

| 从站 | 本期 raw | 接入点 | 日志级别要求 |
|---|---:|---|---|
| Modbus TCP | 是 | `driver_modbus.rs` 的 `read` / `write_all` | 请求、写、拒绝、连接 |
| IEC104 | 是 | `iec104/server.rs` reader/writer 的 `read` / `write_all` | STARTDT/STOPDT、GI、命令、拒绝 |
| PMU | 是 | `pmu/server.rs` 的 mgmt 与 data pipe | 连接、命令、CFG、数据 pipe 状态 |
| DLT645 | 是 | `dlt645/server.rs` TCP/串口；按完整帧 dump | 连接、站地址、读/写、密码拒绝 |
| Modbus RTU | 否 | `driver_rtu.rs` | 串口打开、帧拒绝、写回 |
| IEC101 | 否 | `iec101/server.rs` | 串口、链路事件、命令/拒绝 |
| S7 PPI | 否 | `s7ppi/server.rs` | 串口、站地址、请求/拒绝 |
| FINS | 否 | `fins/server.rs` | TCP/UDP 连接、命令、错误 |
| MELSEC | 否 | `melsec/server.rs` | 连接、命令、错误 |
| DLMS | 否 | `dlms/server.rs` | 连接、AARQ、读/写、错误（不日志口令） |
| OPC UA | 否 | `driver_opcua.rs` read/write 回调 | 连接/会话、节点读写、status |
| S7 | 否 | `vendor/snap7-server` `DataStore` 回调 | area/db/read/write、错误 |
| EtherNet/IP | 否 | `eip/server.rs` 生命周期 + 库 target | 启动/停止、库 warning/debug |

## 5. TDD 任务拆分

约定：

- 每项先写失败测试，再做最小实现；一个任务一个原子提交，提交信息带 `LTM-<n>`。
- 不新增固定端口；所有 TCP e2e 用 `127.0.0.1:0`，串口用 `socat` pty。
- 新集成测试必须在 `crates/simulator/Cargo.toml` 写 `[[test]] required-features`，避免裁剪档假绿。
- 任何日志测试使用局部 tracing dispatcher 或局部 ring，不修改全局 subscriber 后并行跑测试。
- 不在测试中依赖真实时钟等待 60s；使用可注入 clock/deadline 或短 TTL。

### LTM-0：方案与契约冻结

- 依赖：无
- 写集：`docs/designs/2026-12-28-minimal-log-trace-plan.md`、必要的 `docs/architecture.md` 指针
- 红：无代码测试；检查文档中的端点/字段/范围与现有代码事实一致
- 绿：本文评审通过
- DoD：范围、D-LTM、API、四从站、日志字段、安全边界无歧义
- 风险：范围膨胀；不在本任务改代码

### LTM-1：日志配置、`LogEntry`、日志环

- 依赖：LTM-0
- 写集：`crates/sim-core/src/config.rs`、`crates/sim-core/src/validate.rs`、`schema/plant.schema.yaml`、`docs/config-reference.md`、`crates/simulator/src/observability/{mod.rs,log_ring.rs}`
- 红测试：
  - `ltm_log_cfg_defaults_to_2000`
  - `ltm_log_cfg_rejects_zero_capacity`
  - `ltm_log_ring_evicts_oldest_at_capacity`
  - `ltm_log_ring_filters_before_limit`
  - `ltm_log_ring_level_threshold_and_exact`
  - `ltm_log_ring_driver_and_device_filters`
- 绿实现：`LogCfg.ring_buffer_capacity`、`LogEntry`、`LogQuery`、`LogRing::push/query`
- DoD：`cargo test -j 2 -p sim-core log_cfg` + `cargo test -j 2 -p simulator observability` 通过；schema/config-reference 同步
- 风险：`log.ring_buffer_capacity` 需要列入 restart_required；不能把它误做成热切换

### LTM-2：tracing ring layer、日志 REST、可观测 SSE

- 依赖：LTM-1
- 写集：`crates/simulator/src/observability/{mod.rs,event.rs}`、`crates/simulator/src/logging.rs`、`crates/simulator/src/rest.rs`、`crates/simulator/tests/observability_e2e.rs`
- 红测试：
  - `ltm_ring_layer_captures_info_and_io_trace`
  - `ltm_ring_layer_ignores_below_info`
  - `ltm_logs_recent_returns_newest_first`
  - `ltm_observability_stream_emits_log_frame`
  - `ltm_logs_recent_target_io_trace_returns_packet_entries`
  - `ltm_observability_filtered_types_only_emit_requested`
- 绿实现：`RingBufferLayer`、`ObservabilityBus`、`GET /api/v1/logs/recent`、`GET /api/v1/observability/stream`
- DoD：局部 HTTP e2e 通过；现有 `/api/v1/events/stream` 的 runtime 事件测试不回归
- 风险：`tracing-subscriber` 当前未启 `env-filter`；优先用 `Targets`，若必须用 `EnvFilter` 再说明依赖理由

### LTM-3：`ctx:log` 结构化

- 依赖：LTM-2
- 写集：`crates/sim-lua/src/ctx.rs`、`crates/sim-lua/src/runtime.rs`（如新增 script 字段）、`docs/architecture.md`、`docs/lua-io.md`、`crates/simulator/tests/ctx_log_e2e.rs`
- 红测试：
  - `ltm_ctx_log_carries_device_id`
  - `ltm_ctx_log_enters_ring_not_only_stderr`
  - `ltm_ctx_log_respects_requested_level`
- 绿实现：用 `tracing::event!`/`tracing::info!` 发 `target: "sim_lua"`，`device_id` 取自 `CtxData.device_id`；消息格式保持可读
- DoD：真实 Lua 脚本 `ctx:log` 后 `/logs/recent?target=sim_lua` 能查到 `device_id`；不再要求 `ctx:log` 直写 stderr
- 风险：当前 `CtxData.device_id` 已存在（`crates/sim-lua/src/ctx.rs:24`），改造应很小；不要引入 Lua 侧新 API

### LTM-4：高风险库管协议详细日志 + 其余从站基础日志

- 依赖：LTM-2、LTM-3
- 写集：`driver_opcua.rs`、`s7/server.rs`、`s7/image.rs`、`eip/server.rs`、`fins/server.rs`、`melsec/server.rs`、`dlms/server.rs`、`iec101/server.rs`、`s7ppi/server.rs`、`driver_rtu.rs`、`crates/simulator/tests/driver_logs_e2e.rs`
- 红测试：
  - `ltm_opcua_logs_read_write_with_device_and_node`
  - `ltm_s7_logs_area_read_write_summary`
  - `ltm_eip_logs_server_lifecycle_and_upstream_target`
  - `ltm_logs_never_contain_secret_markers`
  - `ltm_non_trace_driver_has_lifecycle_and_error_log`
- 绿实现：
  - 公共事件使用 `target: "simulator::driver"`，字段至少 `driver_id/protocol/event`；
  - OPC UA 在 read/write 回调补 `device_id/variable/status`；
  - S7 在 `DataStore` read/write 回调补 `area/db/start/count/result`；
  - EIP 本仓只保证生命周期，第三方库日志按 `ethernetip_*` target 保留；
  - DLMS/DLT645 不输出口令/完整 payload
- DoD：高风险三协议各有至少一个真实 e2e 详细日志断言；其余非四从站至少有生命周期/错误日志；日志环可用 `driver_id` 过滤；无 secret 命中
- 风险：EIP 上游不提供连接回调，不能伪造 per-driver 连接日志；在计划/实现报告中明确限制

### LTM-5：Trace 核心

- 依赖：LTM-2（共享 `observability/mod.rs`，不并行改同一文件）
- 写集：`crates/simulator/src/observability/trace.rs`、`observability/mod.rs`、`crates/simulator/tests/trace_core.rs`
- 红测试：
  - `ltm_trace_registry_activates_and_expires_lazily`
  - `ltm_trace_inactive_dump_is_noop`
  - `ltm_trace_hex_is_space_separated_uppercase`
  - `ltm_trace_caps_at_4096_and_keeps_total_len`
  - `ltm_trace_redacts_dlt645_password_bytes`
  - `ltm_trace_kind_serializes_raw_none`
- 绿实现：`TraceRegistry`、`TraceState`、`TraceKind`、`Dir`、`dump`、`hex`、`redact_bytes`；同步 `dump` + tokio `TraceIo` 两种适配
- DoD：核心单测全绿；未激活路径只做一次 atomic/registry 检查；不新增 `dashmap` 依赖（用 `Mutex<BTreeMap>` 即可）
- 风险：不要把 `rs-iot` 的 `inst_id` 字段搬进来；所有字段改 `driver_id`

### LTM-6：Trace API、driver status、loopback 防护

- 依赖：LTM-2、LTM-5
- 写集：`driver.rs`、`manager.rs`、`rest.rs` 或 `routes_observability.rs`、`crates/simulator/tests/trace_api_e2e.rs`
- 红测试：
  - `ltm_trace_post_rejects_unknown_driver`
  - `ltm_trace_post_rejects_stopped_driver`
  - `ltm_trace_post_rejects_non_raw_driver`
  - `ltm_trace_get_lists_active_and_lazy_expires`
  - `ltm_trace_delete_clears_driver`
  - `ltm_driver_status_reports_trace_kind`
  - `ltm_observability_loopback_predicate_rejects_non_loopback`
- 绿实现：API、`DriverStatus.trace_kind`、`ConnectInfo<SocketAddr>` loopback predicate、stop/reload 清理
- DoD：loopback e2e 通过；non-loopback 用纯函数单测覆盖；现有驱动状态测试更新
- 风险：`RestServer` 需要 `into_make_service_with_connect_info`；不改现有事件流鉴权，只保护新端点

### LTM-7：Modbus TCP raw trace

- 依赖：LTM-6
- 写集：`crates/simulator/src/driver_modbus.rs`、`crates/simulator/tests/trace_modbus_e2e.rs`
- 红测试：
  - `ltm_modbus_trace_off_emits_no_packet`
  - `ltm_modbus_trace_captures_fc3_rx_tx_exact_bytes`
  - `ltm_modbus_trace_records_exact_total_len`
  - `ltm_modbus_trace_is_cleared_on_stop`
- 绿实现：连接建立时记录 `peer/conn_id`；`read` 成功后 dump Rx；`write_all` 成功后 dump Tx
- DoD：真实 Modbus TCP e2e；packet 有 `driver_id/protocol/peer/conn_id/dir/hex/total_len`
- 风险：dump 必须放在实际成功读/写之后；不能在 trace 关闭时格式化 hex

### LTM-8：IEC104 raw trace

- 依赖：LTM-6
- 写集：`crates/simulator/src/iec104/server.rs`、`crates/simulator/tests/trace_iec104_e2e.rs`
- 红测试：
  - `ltm_iec104_trace_off_emits_no_packet`
  - `ltm_iec104_trace_captures_startdt_and_i_frame`
  - `ltm_iec104_trace_records_both_directions_with_peer`
  - `ltm_iec104_trace_does_not_change_sequence_behavior`
- 绿实现：reader `read` 后 Rx dump；writer `write_all` 后 Tx dump；不改 k/t1/t2/t3 逻辑
- DoD：现有 `iec104_e2e`/`iec104_flow` 全绿；trace e2e 通过
- 风险：reader/writer 是分离任务；conn_id/peer 要随连接传入，不能靠全局猜

### LTM-9：PMU raw trace

- 依赖：LTM-6
- 写集：`crates/simulator/src/pmu/server.rs`、`crates/simulator/tests/trace_pmu_e2e.rs`
- 红测试：
  - `ltm_pmu_trace_captures_mgmt_cmd`
  - `ltm_pmu_trace_captures_data_frame_with_pipe_data`
  - `ltm_pmu_trace_off_emits_no_packet`
  - `ltm_pmu_trace_records_exact_total_len`
- 绿实现：mgmt read/write、data write 三处 dump；`pipe` 字段
- DoD：现有 `pmu_e2e` 全绿；trace 事件有 `pipe=mgmt|data`
- 风险：data pipe 是 25fps 高频；trace 关闭时零格式化，SSE 有界

### LTM-10：DLT645 raw trace（TCP + 串口）

- 依赖：LTM-6
- 写集：`crates/simulator/src/dlt645/server.rs`、`crates/simulator/src/dlt645/frame.rs`（暴露 raw frame 或脱敏 helper）、`crates/simulator/tests/trace_dlt645_e2e.rs`
- 红测试：
  - `ltm_dlt645_trace_redacts_write_password_and_operator`
  - `ltm_dlt645_trace_captures_tcp_frame`
  - `ltm_dlt645_trace_captures_serial_frame`
  - `ltm_dlt645_trace_off_emits_no_packet`
  - `ltm_dlt645_trace_does_not_leak_secret_marker`
- 绿实现：在完整帧边界 dump；TCP/串口共用；写帧脱敏副本；`FrameDecoder` 暴露原始帧字节或提供 `next_frame_raw`
- DoD：TCP e2e + socat pty e2e；密码/操作者码在 hex 中为 `00`，真实帧照发
- 风险：不能把“块读取的任意 chunk”当完整帧；必须避免半帧脱敏失败；串口 pty 不承载真实校验位，边界需声明

### LTM-11：最小控制台

- 依赖：LTM-2、LTM-6、LTM-7–LTM-10（至少一个 trace 面可演示）
- 写集：`crates/simulator/web/index.html`、`app.js`、`app.css`、`crates/simulator/tests/web_e2e.rs`
- 红测试（`web_e2e` 符号/CSP 守卫 + `generation.test.mjs` 纯函数）：
  - `ltm_console_has_logs_nav`
  - `ltm_console_has_trace_toggle`
  - `ltm_console_uses_observability_endpoints`
  - `ltm_console_has_no_inline_style_or_external_asset`
- 绿实现：
  - 新增 `#/logs`：level/target/driver 过滤、最近 200 条、刷新；
  - 驱动详情：`trace_kind=raw` 显示“激活 60s/关闭/倒计时”；报文列表从 `/logs/recent?target=io_trace&driver_id=` 补拉；
  - `observability/stream` SSE 实时追加；
  - 非 raw 驱动显示“仅日志”；
  - 保留现有 CSP：`default-src 'self'`，无外链、无内联样式
- DoD：`cargo test -j 2 -p simulator --test web_e2e` + `node --check`；Chromium CDP 手工验收至少覆盖日志页、trace 激活/关闭、packet 列表
- 风险：现有控制台是零构建 hash 路由；不要引入 Vue/Playwright/Tailwind；不要把 `/api/v1/events/stream` 改成可观测流

### LTM-12：文档、性能与收口

- 依赖：LTM-1–LTM-11
- 写集：`docs/architecture.md`、`docs/config-reference.md`、`docs/coverage-matrix.md`、`docs/status.md`、`docs/verification.md`、`README.md`（仅入口/命令）、`justfile`（必要时）
- 红/证据：
  - `ltm_trace_off_fast_path_no_packet`（单元）
  - `ltm_log_ring_capacity_is_bounded`（单元）
  - 性能探针：trace 关闭/开启各跑 Modbus TCP、IEC104、PMU 一组固定请求；记录基线、后测、limiter
  - `just gate` / `just gate-full` 真实输出
- 绿实现：文档契约与限制、状态回写、命令示例、已知未覆盖
- DoD：完整门禁全绿；验证记录写明 trace 关闭无格式化/无 packet、开启时 ring/SSE 有界；OPC UA/S7/EIP raw 未覆盖明确声明
- 风险：`gate-full` 需要本机 `socat`、动态端口、可选协议 feature；串口/Windows 限制写入未覆盖说明

### 任务总表

| ID | 目标 | 依赖 | 初始状态 |
|---|---|---|---|
| LTM-0 | 方案与契约冻结 | — | done（本文） |
| LTM-1 | 日志配置、`LogEntry`、日志环 | LTM-0 | done（2026-12-28；`just gate`） |
| LTM-2 | ring layer、日志 REST、可观测 SSE | LTM-1 | done（2026-12-28；目标 e2e + workspace clippy） |
| LTM-3 | `ctx:log` 结构化 | LTM-2 | done（2026-12-28；ctx_log_e2e 3/3） |
| LTM-4 | 高风险库管协议详细日志 + 其余基础日志 | LTM-2、LTM-3 | done（2026-12-28；旧提交复现 4/4 RED → 修复 4/4 绿） |
| LTM-5 | Trace 核心 | LTM-2 | done（2026-12-28；trace_core 7/7） |
| LTM-6 | Trace API、driver status、loopback 防护 | LTM-2、LTM-5 | done（2026-12-28；trace_api_e2e 4/4） |
| LTM-7 | Modbus TCP raw trace | LTM-6 | done（2026-12-28；trace_modbus_e2e 2/2 + 吞吐探针） |
| LTM-8 | IEC104 raw trace | LTM-6 | done（2026-12-28；trace_iec104_e2e 2/2） |
| LTM-9 | PMU raw trace | LTM-6 | done（2026-12-28；trace_pmu_e2e 2/2） |
| LTM-10 | DLT645 raw trace（TCP + 串口） | LTM-6 | done（2026-12-28；TCP + socat pty 串口 e2e 3/3，写帧口令脱敏双向断言） |
| LTM-11 | 最小控制台 | LTM-2、LTM-6、LTM-7–LTM-10（至少一个） | done（2026-12-28；web_e2e 1/1 + 真实 Chromium/CDP 1/1） |
| LTM-12 | 文档、性能与收口 | LTM-1–LTM-11 | done（2026-12-28；最终树 `9afb5b6` 复跑 `just gate` 434 / `gate-full` 1015 passed，均 EXIT=0；复跑抓出的 2 处收口回归已修，见 verification LTM-12；IEC104 开销未测已记录） |

## 6. 测试金字塔与命令

### 6.1 单元

- `log_ring`：容量、过滤顺序、level/exact、driver/device、target。
- `trace`：TTL、hex、4096 截断、total_len、脱敏、inactive no-op、TraceKind。
- `ctx:log`：device_id、level、ring 可见。
- 安全：loopback predicate、secret marker 不出现。

### 6.2 集成/e2e

- `cargo test -j 2 -p simulator --test observability_e2e`
- `cargo test -j 2 -p simulator --test ctx_log_e2e`
- `cargo test -j 2 -p simulator --test driver_logs_e2e`
- `cargo test -j 2 -p simulator --test trace_api_e2e`
- `cargo test -j 2 -p simulator --features "rest,modbus" --test trace_modbus_e2e`
- `cargo test -j 2 -p simulator --features "rest,iec104" --test trace_iec104_e2e`
- `cargo test -j 2 -p simulator --features "rest,pmu" --test trace_pmu_e2e`
- `cargo test -j 2 -p simulator --features "rest,dlt645" --test trace_dlt645_e2e`
- `cargo test -j 2 -p simulator --test web_e2e`

### 6.3 全量门禁

```bash
just fmt
just clippy
just test
just gate
just gate-full
```

说明：

- `gate-full` 覆盖 default/minimal/full/modbus-rtu 等 feature 档；新增 trace/日志测试必须写 `required-features`。
- 串口测试只有 `socat` pty 创建失败才允许 SKIP；SKIP 必须记录原因，不能记 pass。
- 动态端口固定用 `127.0.0.1:0`；禁止恢复固定端口表。

## 7. 风险与缓解

| 风险 | 影响 | 缓解 |
|---|---|---|
| 新端点无认证 | 报文/日志泄露 | loopback-only；反向代理认证是部署前提；DLT645 脱敏；不落盘 |
| 高频 trace 灌满内存 | 仿真/协议线程抖动 | 默认关闭；60s TTL；4096 截断；ring 有界；SSE 有界丢帧计数 |
| packet 与普通日志共享 ring | trace 期间普通日志被挤出快照 | 60s TTL；UI 明确“trace 会占用 ring”；需要时调大 `log.ring_buffer_capacity` |
| 同步/异步双栈 | `TraceIo` 不能统一 | 同步面直接 `dump`；tokio 面用 `TraceIo`；不要为统一而重构协议线程 |
| 驱动 ≠ 实例 | 无法按设备给 raw 报文归属 | 以 `driver_id` 为 trace 单位；日志用 `device_id`；不伪造 per-device raw |
| 库管协议无法拿裸字节 | OPC UA/S7/EIP raw 承诺落空 | 本期只承诺日志；S7/OPC UA 用回调，EIP 只保留库 target 日志 |
| `eprintln!` 未迁移 | ring 看不到实际日志 | LTM-4 为所有从站补结构化事件；未迁移的 `eprintln!` 只保留终端输出，不宣称进 ring |
| 无鉴权直连 0.0.0.0 | 可观测端点误暴露 | 403 loopback-only；demo/网关走 loopback 回源；文档警告 |
| 全局 subscriber 测试串扰 | flaky | 用局部 dispatcher/局部 ring；不并行改全局 subscriber |
| DLT645 半帧/凭据 | 脱敏失败或错误 hex | 只在完整帧边界 dump；`next_frame_raw`/raw accessor；secret marker 负断言 |
| 性能回归 | 100K 点目标受影响 | trace off 快路径；LTM-12 基线/后测；不达标回退 |

## 8. 执行顺序

```text
LTM-0
  └─ LTM-1
       └─ LTM-2
            ├─ LTM-3
            ├─ LTM-4
            └─ LTM-5
                 └─ LTM-6
                      ├─ LTM-7
                      ├─ LTM-8
                      ├─ LTM-9
                      └─ LTM-10
                           └─ LTM-11
                                └─ LTM-12
```

LTM-7–LTM-10 写集互不重叠，可按顺序或短任务分工执行；共享文件（`observability`、`driver.rs`、`rest.rs`、`web`）只由 LTM-1/2/5/6/11 修改，其他任务不同时改。LTM-3/4 可与 LTM-5 并行；LTM-6 必须等 LTM-5 完成后再改 `driver.rs`/`rest.rs`。

## 9. 完成定义

- 日志环：`/logs/recent` 可过滤；`ctx:log` 带 device；高风险协议有结构化日志；无 secret。
- Trace：四个从站真实 e2e 收到正确 TX/RX；关闭时不产生 packet；4096/total_len；DLT645 脱敏；TTL/stop 清理。
- 安全：新端点 loopback-only；远程请求 403；packet 不落盘。
- 控制台：日志页、trace 开关、packet 列表可用；CSP/无外链；`web_e2e` 通过。
- 门禁：`just gate` 和 `just gate-full` 真实通过；文档/状态/验证记录齐全。
- 未覆盖：OPC UA/S7/EIP 的 raw 报文、其他非四从站 raw、语义 trace、文件日志、认证，均在 `docs/verification.md` 明确标注。

## 10. 自主执行指令（复制给 Agent）

下面是给新会话 Agent 的完整指令。它假定当前工作区已有 LTM-1 的未提交改动；
Agent 必须先检查工作区，不得 reset/stash/revert，也不得要求用户确认。

```text
你是 simulator-v2 的自主执行 Agent。目标：按
`/home/ncpe/iot-git/simulator-v2/docs/designs/2026-12-28-minimal-log-trace-plan.md`
完成 LTM-2 到 LTM-12 的全部实现、测试、文档和本地原子提交；中间不要向用户请求确认。

## 0. 工作区与起点

cd /home/ncpe/iot-git/simulator-v2

先读：
1. `AGENTS.md`
2. `docs/designs/2026-12-28-minimal-log-trace-plan.md`
3. `docs/status.md`
4. `docs/verification.md`
5. `docs/architecture.md` 的日志/REST/驱动相关章节
6. 当前要改的协议 server 与相邻测试

执行 `git status --short`。当前 LTM-1 的改动可能尚未提交；如果存在这些改动，
先以 `LTM-1: ...` 做一次本地原子提交，保留全部改动。禁止 reset、stash、checkout 覆盖、
丢弃未提交文件；禁止修改 `AGENTS.md`、其他仓库、生产服务或长期数据。

## 1. 完成定义

按计划 §5 的任务表完成 LTM-2 到 LTM-12：

LTM-2 → LTM-3 → LTM-4 → LTM-5 → LTM-6 → LTM-7 → LTM-8 → LTM-9 → LTM-10 → LTM-11 → LTM-12。

允许 LTM-3/4 与 LTM-5 在 LTM-2 后按写集并行；LTM-6 必须等 LTM-5 完成；
LTM-7–LTM-10 按写集分别推进；LTM-11 至少依赖一个可演示的 trace 面。

每个任务必须：
- 先写能失败的测试，运行并记录失败（TDD RED）；
- 做最小实现，运行目标测试转绿；
- 更新必要的代码注释/文档/schema；
- 运行该任务对应的定向门禁；
- 一个任务一个本地原子提交，提交信息带 `LTM-<n>`；
- 在 `docs/status.md` 写任务状态，在 `docs/verification.md` 写命令/输出/未覆盖；
- 更新计划 §5 的任务总表状态。

最终必须让 `just gate` 通过；LTM-12 还必须跑 `just gate-full`。如果 `gate-full`
出现与本任务无关的既有失败，记录为基线问题，不得删除测试、放宽 lint 或伪造通过。

## 2. 范围与不可越界

- LTM-2：日志环接入 tracing layer、日志 REST、可观测 SSE。
- LTM-3：`ctx:log` 进入 tracing，带 `device_id`。
- LTM-4：OPC UA/S7/EIP 详细结构化日志；其余非四从站至少生命周期/错误日志；
  不承诺库管协议的 socket 裸字节。
- LTM-5/6：Trace 核心、API、`trace_kind`、loopback 防护。
- LTM-7/8/9/10：只给 Modbus TCP、IEC104、PMU、DLT645 做 raw trace；
  DLT645 必须脱敏密码/操作者码。
- LTM-11：最小控制台日志页 + 驱动 trace 面板；不引入前端框架或新的 Playwright 依赖。
- LTM-12：文档、性能证据、`just gate`/`just gate-full`、未覆盖清单。

明确不做：
- 给 OPC UA/S7/EtherNet/IP 做 raw hex；
- 给 Modbus RTU/IEC101/S7PPI/FINS/MELSEC/DLMS 做 raw hex；
- 语义 trace、日志文件轮转、持久化 packet、JWT/RBAC、远程可观测端点；
- push、force-push、merge master、deploy、重启/停止生产 warden 服务、
  删除用户文件/数据、修改 AGENTS.md、修改其他仓库。

新可观测端点默认只接受 loopback 对端；不信任 `X-Forwarded-For`。

## 3. 测试与门禁

每个任务至少：

```bash
cargo fmt --all -- --check
cargo clippy -j 2 --workspace --all-targets -- -D warnings
```

目标测试从计划 §6 选择；协议 e2e 使用 `127.0.0.1:0` 动态端口，串口用 `socat` pty，
不得恢复固定端口表。测试不得依赖真实 60s 时钟；用短 TTL 或注入 clock。

最终：

```bash
just gate
just gate-full
```

UI 改动还要跑：

```bash
node --check crates/simulator/web/app.js
cargo test -j 2 -p simulator --test web_e2e
```

如果 `just gate-full` 因既有环境/依赖问题失败，区分“本任务新增失败”和“既有失败”，
在 verification 中保留真实输出；不要用重跑、删测试、放宽 lint 掩盖。

## 4. 阻塞与继续

- 同一测试/编译问题连续 3 轮修复失败：停止该任务，在 `docs/status.md` 记
  `blocked`（现象、复现命令、已尝试、缺什么、影响哪些任务），然后继续不依赖它的任务。
- 外部库不提供回调（尤其 EIP）：按计划只做日志能力，记录限制，不伪造 raw trace。
- 缺少 Chromium/socat/外部 fixture：记录 SKIP 原因，不用 pass 替代；继续其他任务。
- 不得因为阻塞向用户请求确认；完成或到达无法继续的外部状态时，统一在最终报告说明。

## 5. 提交与收尾

- 只做本地提交，不 push；每个任务原子提交，提交信息用英文并带 `LTM-<n>`。
- 禁止提交 `target/`、日志、临时文件、密钥、`.env`。
- 每个任务完成后回写 `docs/status.md`、`docs/verification.md`、计划任务表。
- 最终报告必须包含：
  - `git log --oneline` 的 LTM-2..LTM-12 提交列表；
  - `git status --short`（应为干净）；
  - 每个任务的目标测试与结果；
  - `just gate`、`just gate-full` 的真实输出摘要和 exit code；
  - 未覆盖/blocked/SKIP 清单；
  - 未 push 的声明；
  - 对 LTM-11 UI 的最小验收说明（日志页、trace 开关、packet 列表）。

现在开始执行 LTM-2。不要向用户提问；按计划顺序自主推进，直到全部完成或命中上述 blocked 条件。
```

