# simulator-v2 前端控制台与设备模型管理设计

> **状态**：设计基线（2026-12-16 已批准实施；D89–D94 已入 `docs/decisions.md`，任务表见
> `docs/implementation-plan.md` §12）。文中标注「目标/C1–C8」的行为在对应任务完成前**不是**当前实现。
> **范围**：simulator-v2 内嵌 Web 控制台，以及支撑设备模型、虚拟设备、协议从站管理的 REST 扩展
> **依据**：`docs/architecture.md` §2/§4/§5/§6/§7.3、`docs/decisions.md` D1–D3/D20/D28/D50/D56/D59/D62/D65/D66/D81/D84/D86/D88、`docs/config-reference.md`、`schema/plant.schema.yaml`、`crates/sim-core/src/{config,model,validate,source,runtime,transport,opcua_security}.rs`、`crates/sim-lua/src/runtime.rs`、`crates/simulator/src/{rest,manager,main,registry,simulation,runner}.rs`、各协议 server/config 模块
> **说明**：文中新增的 API、页面和决策均为设计方案，不代表已经实现。现有行为以当前代码为准，现状核对见 §2。

## 0. 摘要

simulator-v2 当前已经具备设备对象模型、每设备 Lua、内置数据源、协议投影、21 条运行期 REST/SSE 路由，但**没有内嵌前端，也没有设备类型/设备/点位的持久化 CRUD API**：

- 读模型、读写点位值、驱动启停/重载、脚本热重载、Prometheus 指标都已经存在；模型结构变更仍只能手改 plant YAML 后 `POST /api/v1/config/reload`。
- `rest.enable_web` 是保留字段（D62），当前服务端没有 HTML 或静态资源路由。
- 现有 `PUT /api/v1/drivers/{id}` 可以修改内存中的驱动配置，且当前实现通过 `file.drivers.insert` 也允许插入一个新的内存驱动（`manager.rs:219`），但不写回 YAML，也不支持 DELETE；它还会改写当前 `Model.file`，不能作为持久化基线。
- 设备类型是模板，设备是实例：一个类型可派生多个实例，每个实例可有不同的 Lua、`params`、`overrides`、`bindings` 和启用状态。
- 协议从站通过 `drivers.<id>` 选择并投影设备；同一协议面（`protocol + transport`）内一个设备最多属于一个驱动实例，不同协议面可以并存。

本设计给出两条主线：

1. **后端**：新增 `/api/v1/config/*` 持久化配置 API，覆盖设备类型、类型变量、虚拟设备、驱动实例和整份 plant 的完整 CRUD；保留现有 21 条运行期 REST 路由语义。所有写操作经过单写者、`If-Match`（`boot_id:model_version` 不透明 ETag）、纯候选校验、原子落盘和事务式模型应用；应用失败明确报告 `rollback` 状态，不承诺零中断。
2. **前端**：由 `rest` feature 提供内嵌零构建控制台（原生 HTML/CSS/ES module），覆盖总览、设备、设备类型、协议从站、实时数据、配置与事件；支持增删改、启停、写值、SSE 实时观测和错误定位，不引入 npm/打包器/外部 CDN。

本稿同时标出必须在配置 API/前端之前或同步落地的代码前置项 **C1–C7**（§9.1）和 REST API 契约冻结门禁 **C8**（§9.2）。建议实施前把六项新决策记入 `docs/decisions.md`：**D89（配置 API 与持久化基线）**、**D90（内嵌控制台与 `rest.enable_web`）**、**D91（从站生命周期与回滚边界）**、**D92（驱动纯校验与能力表）**、**D93（设备 `enabled` 与协议投影范围）**、**D94（配置校验、路径与脚本事务安全）**。详见 §8。

## 1. 目标与非目标

### 1.1 目标

按 `docs/architecture.md` §2.1 的功能定义逐项覆盖：

| simulator-v2 能力 | 配置 API 与前端覆盖方式 |
|---|---|
| 设备对象模型：Plant → Device → Variable，DeviceType 作模板 | 设备类型/类型变量/设备/驱动 CRUD；类型与实例的一对多关系可视化 |
| 类型化数据模型：值、质量、时标、单位、量程、读写权限 | 点位表展示类型/单位/量程/owner/access；实时数据展示 `DataValue` 全字段；写值按 owner/access 限制 |
| 设备内因果：每台设备一份 Lua、独立 VM/state | 设备表单选择脚本、`params`、`tick_ms` 和 Lua 覆盖；设备详情支持脚本热重载；不把 Lua 做成可视化编排器 |
| 基础仿真能力：constant/sine/random/ramp/step/expr | 变量编辑与覆写表单展示内置 `source`；实时页观察结果 |
| 实时数据 only | 实时表基于 SSE；不提供历史、趋势、回填入口 |
| 协议驱动可控：编译期裁剪 + 运行期命名实例启停重配 | 协议能力清单、驱动 CRUD、持久化启用/禁用、运行期 start/stop/reload、未编译协议不可启用 |
| 协议是投影，不是状态所有者 | 设备详情展示被哪些驱动选中及映射到哪些地址；所有协议与 REST 读同一份快照；写值走统一写队列 |

另外明确覆盖用户提出的六个问题：模型 CRUD、点位与仿真的关系、虚拟设备增删改、类型与设备一对多、协议从站关联、从站启用/禁用/删除。逐条回答见 §3。

### 1.2 非目标

- 不引入 React/Vue、npm 工程、打包器或新的运行时依赖；页面为原生 HTML/CSS/ES module，资源随二进制内嵌。
- 不做历史库、回填、趋势、保留策略或 TSDB 查询；simulator-v2 仍是实时仿真器。
- 不做跨设备 Lua 因果、Plant 级脚本或设备间引用（D2/D3）。
- 不做认证、授权、多租户、TLS 终结和云部署（architecture §2.2 非目标）。默认只监听回环；对外暴露由反向代理负责，控制台给出风险提示。
- 不做完整 IEC 61850、OPC UA companion/History/Events/Methods/PubSub；不在 UI 中伪造协议能力。
- 不替代独立第三方客户端的协议 e2e（D66）；“在界面上看到了值”不作为协议正确性证据。
- 不在 v1 的 `web/index.html` 上继续加功能；v1 只作交互参考，不复制其扁平点表模型。
- MVP 不提供在线 Lua 代码编辑、日志 ring buffer/日志 tail、设备 degraded 位查询；这些列在 Phase 2（§11）。

## 2. 现状与代码核对

### 2.1 配置与模型现状

- 根配置 `PlantFile`（`crates/sim-core/src/config.rs:67`）包含：`version`、`plant`、`simulation`、`lua`、`scripts_root`、`types_root`、`rest`、`log`、`device_types`、`devices`、`drivers`。
- `RestCfg`（`config.rs:176`）：`enabled` 默认 true、`bind` 默认 `127.0.0.1:8080`、`enable_web` 默认 true；**当前 `enable_web` 没有消费者**（D62，schema/config-reference 都标注为保留字段）。
- `LogCfg`：`level`、`format` 存在，但当前没有日志 SSE 或结构化日志订阅端点。
- `DeviceTypeCfg`（`config.rs:215`）：`description`、`default_script`、`variables`、`bindings`；键是 `device_types` 的 map key，没有独立 `id` 字段。
- `DeviceCfg`（`config.rs:227`）：`id`、`type`（JSON 字段名为 `type`）、资产元数据、`script`、`enabled`、`tick_ms`、`lua`、`params`、`overrides`、`bindings`。
- `VariableCfg`（`config.rs:263`）：`id`、`type`、`kind`、`access`、`owner`、`group`、`unit`、`range`、`precision`、`interval_ms`、`enum`、`default`、`source`、`script_override`、`script_writable`、`depends_on`、`bindings`、`description`。
- `DriverCfg`（`config.rs:390`）：`protocol`、`enabled`、`bind`、`devices`、`filter`、`options`、`description`。协议枚举为 `opcua/modbus/iec104/iec101/pmu/s7/s7ppi/eip/melsec/fins/dlms/dlt645`（`config.rs:44`）。
- `Model::from_file`（`crates/sim-core/src/model.rs:85`）先校验 `PlantFile`，再合并类型变量与实例 `overrides`、解析脚本、合并 bindings、校验模型，并按**启用的** Modbus/IEC104/IEC101 驱动构建地址映射；没有启用驱动时会生成 `__default__` 映射。`Model::load` 每次加载都把进程内版本置为 1。

### 2.2 运行期 REST/SSE 现状

`crates/simulator/src/rest.rs:133` 的 `router` 有 **20 个 `.route` 声明 / 21 条方法+路径路由**，方法计数为 `GET ×14 / POST ×5 / PUT ×2`，**没有 DELETE 和 PATCH**：

| 类别 | 方法 | 路径 |
|---|---|---|
| 探活/元信息 | GET | `/healthz`、`/readyz`、`/api/v1/features`、`/api/v1/model`、`/metrics` |
| 模型读 | GET | `/api/v1/devices`、`/api/v1/devices/{id}`、`/api/v1/devices/{id}/values`、`/api/v1/config/status`、`/api/v1/drivers` |
| 值 | GET/PUT | `GET /api/v1/values`、`GET/PUT /api/v1/values/{device}/{variable}` |
| 实时流 | GET | `/api/v1/values/stream`（SSE，事件名 `values`，固定 200 ms，无 `interval_ms` 查询参数） |
| 运行期控制 | POST | `/api/v1/drivers/{id}/start`、`/stop`、`/reload`、`/api/v1/devices/{id}/reload`、`/api/v1/config/reload` |
| 运行期配置更新 | PUT | `/api/v1/drivers/{id}`（返回 `live` 或 `restart-required`，不写 YAML） |
| 事件 | GET | `/api/v1/events/stream`（SSE，事件名 `runtime`，内容为 `{event, model_version, driver, message}`） |

关键事实：

- `GET /api/v1/model` 是摘要（设备只含 id/type/enabled/script/tick_ms，drivers 是 key 列表），不是完整配置。
- `GET /api/v1/devices/{id}` 的变量信息只有部分字段，`bindings` 返回键名而不是完整投影配置。
- `POST /api/v1/devices/{id}/reload` 经模拟线程控制通道重载该设备的 Lua，`reset_state` 默认 false，不改变模型定义。
- `GET /api/v1/config/status` 返回 `{model_version, ready, drivers}`，驱动字段为 id/protocol/enabled/state/bind/devices/points/last_error/apply_mode，与 `/api/v1/drivers` 同源。当前尚未携带 ETag。
- 事件流只发布运行期事件，没有配置 CRUD 的事件；`GET /api/v1/values/stream` 帧只有 `model_version`，没有 ETag/boot_id。当前唯一会改变 `model_version` 的入口是配置 reload 和 `PUT /api/v1/drivers/{id}`。

### 2.3 目前如何测试、为什么没有 REST 模型 CRUD

- 协议级 e2e 多数直接在进程内 `Model::load` → 构造 `SimulationHandle`/`DriverManager` → `bind`/`start` 驱动，再用独立客户端收发包（例如 `tests/dlt645_e2e.rs`、`s7ppi_e2e.rs`）。
- 进程级测试（`run_smoke.rs`、`examples_faces.rs`、`feature_gates.rs`）启动 `simulator check/run` 子进程，通过最小 HTTP/1.1 请求或协议客户端验证；REST 测试（`rest_e2e.rs`、`config_api.rs`、`instances_api.rs`）用动态端口启动 `RestServer`。
- 跨仓测试（`../rs-iot/tests/*_sim_e2e.rs`）写临时 plant YAML，启动 simulator，再用 rs-iot 的真实协议客户端测读写；不依赖 REST 模型管理。
- 没有设备类型/设备/变量的 CRUD API、没有配置落盘事务、没有驱动新增/删除接口，也没有浏览器页面和前端测试。

### 2.4 需要先修正的现状差异

以下不是设计假设，而是阅读代码发现的实施前置条件：

1. **`bind` 构造器并非都无端口副作用，D84 的“只解析、不开 socket”表述与代码不完全一致（C3/D92）。**
   - `driver_modbus.rs:51-71` 的 `ModbusServer::bind` 直接 `TcpListener::bind`；`driver_opcua.rs:89-104` 同样绑定 TCP；`iec104/server.rs:111-125` 同样绑定 TCP。S7/PPI/EIP/MELSEC/FINS/DLMS/DLT645/RTU/101 等则在 `start` 打开 socket 或串口。
   - `main.rs::load_and_validate` 目前调用 `validate_driver_configs`（`manager.rs:608`），而后者遍历启用驱动调用 `build_driver`。因此 `simulator check` 对 TCP 协议会临时占用端口；对已经运行驱动的配置 API，这个校验还会因旧驱动占着端口而误报冲突。
   - **设计结论**：C3 必须拆分“纯配置校验”与“绑定监听器/串口”；`simulator check` 和配置 API 共用无副作用校验；D92 修正 D84 的说明。
2. **D28 禁止 REST 模型 CRUD、D62 称 `enable_web` 无效**。本文用 D89/D90 修订这两条，不修改现有运行期端点语义。
3. **配置校验并不等价于 schema，且 `simulator check` 漏掉运行时校验（C2）。**
   - `validate_plant_file`（`validate.rs:10`）/`validate_model`（`validate.rs:110`）没有覆盖全部 schema 约束（例如 `device_types`/`devices` 的最小数量、`device_types.*.variables` 的最小数量、`precision` 0..=18、`lua` 上下限、`log.level/format` 枚举、`rest.bind` 格式）；`simulator check` 也不做 JSON Schema 校验。实测 `source.sine.period_s: 0`、`precision: 200`、`log.level: bogus`、空变量类型和空 plant 都能通过 `simulator check`，而前两类会在 `Runtime::new`/`run` 时失败。
   - `Model::from_file` 只对设备解析脚本；未被任何设备引用的 `device_types` 的 owner/access、source、`default_script` 文件存在性不会被完整校验。`simulator check` 的 Lua `validate_model` 只 dry-run 脚本（`sim-lua/runtime.rs:396`），不编译 `source`；源编译只在 `Runtime::new`（`sim-core/runtime.rs:48`）发生，且会为全部设备构造运行态。
   - 设计必须把 schema 等价检查、所有类型/设备（含 disabled）的 source 纯编译与脚本检查纳入同一纯校验流水线；不能以“serde + 现有语义校验”代替，也不能用会执行 `on_init` 的 `LuaRuntime::new`（`sim-lua/runtime.rs:32`、`:71`）或 `Runtime::new`（`sim-core/runtime.rs:31`）充当校验。
4. **`enabled: false` 的运行期语义尚未实现，映射型协议的设备选择也没有真正过滤投影。**
   - 当前 `Runtime::new`（`sim-core/runtime.rs:31`）、`LuaRuntime::new`（`sim-lua/runtime.rs:32`）、`run_due`（`:116`）和 `Scheduler`（`sim-core/src/scheduler.rs`）都遍历全部设备，只有客户端写入在 `apply_external_write` 被拒绝（`sim-core/runtime.rs:118`）；禁用设备仍会更新 source、执行 `on_init`/`on_tick` 并出现在 snapshot 中。Modbus/IEC104/IEC101 的 map 过滤 `enabled`，OPC UA 使用 `driver_device_set`；S7/EIP/MELSEC/FINS/DLMS/PMU 等映射型驱动取得 `selected` 后丢弃或根本不调用（`s7/server.rs:114`、`eip/server.rs:130`、`melsec/server.rs:138`、`fins/server.rs:148`、`dlms/server.rs:379`、`pmu/server.rs:824`），仍可按 mapping 读取禁用/未选设备。
   - 目标 `enabled` 语义、删除语义和映射范围必须由 C1/C5 先改代码；在此之前 UI/验收不得宣称“禁用后不做 tick / 所有协议排除”。
5. **`PUT /api/v1/drivers/{id}` 会改写 `model.file`，且能在内存中新增驱动（C4）。**
   - `apply_driver_cfg` 克隆 `self.model.file`、`file.drivers.insert(...)` 后构造新 `Model`，`apply_model` 成功时把 `candidate` 赋给 `self.model`（`manager.rs:219`、`:429`）；`put_driver` 不检查 id 是否存在（`rest.rs:284`）。因此运行期 PUT 的改动会留在 `model.file` 中，下一次基于 `model.file` 的配置写入会误把它当作持久配置；它也不能被描述为“不覆盖新增/删除”。
   - 配置服务必须使用独立的 `persisted_plant` 基线（见 §4.1/§4.4），并明确运行期 overlay 在配置/重载时被丢弃并返回 warning；或者改造 `apply_driver_cfg` 使运行期改动不进入持久基线。
6. **事务回滚承诺超过现有 `apply_model` 能力（C7）。**
   - `apply_model` 在新 driver set 启动前已停止旧驱动（`manager.rs:422`）；失败时通过 `start_driver_set(&old_model, ...)` 重建旧驱动（`:438`），`:0` 动态端口会重新分配，客户端仍需重连；若回滚失败，旧 registry 会被标记 `Failed` 并返回复合错误（`:445`、`:452`）。因此失败写入不能承诺“旧驱动继续按原地址服务”或“零部分状态”。
7. **`scripts_root`/`types_root` 目前没有路径根安全校验，绝对路径也能通过（C6）。** `validate_plant_file` 只检查非空（`validate.rs:10`），`Model::from_file` 直接 `base_dir.join`（`model.rs:89`）；实测 `scripts_root: /tmp` 通过 `simulator check`。结合配置 API 的 `copy_script`，必须新增路径根规范化/边界检查。
8. **`model_version` 只在进程内递增，重启归 1；设备 degraded 位与日志流没有统一查询面（C4）。** `/metrics` 不导出 degraded 位，前端只能通过 quality/事件/`last_error` 呈现；ETag 需使用启动代次（boot_id）而不是裸 `model_version`，避免旧客户端在重启后复用相同版本号（§4.2）。
9. **当前 `rest.rs` 没有 PATCH/DELETE、没有 `/api/v1/config/*` 配置 CRUD，也没有 `rest.enable_web` 的页面/静态资源路由。** 这些是 D89/D90 与 C8 的交付范围，不能在前端中假定已经存在。

## 3. 六个问题的设计回答

### 3.1 问题 1：设备模型是否有完整接口，可以增删改？

**现状**：没有。只有只读的 `/api/v1/model`、`/api/v1/devices*` 等；结构变更只能编辑 YAML 后 `POST /api/v1/config/reload`。CLI 的 `simulator new-device` 只能从模板追加一个设备，不支持删除或在线应用。

**目标**：新增 `/api/v1/config/*` 持久化配置 API，完整覆盖：

| 资源 | 读 | 增 | 改 | 删 |
|---|---|---|---|---|
| 整份 plant | `GET /api/v1/config/plant` | `PUT /api/v1/config/plant` 全量替换/导入 | 同左 | 不支持删除整份 |
| 设备类型 | `GET /api/v1/config/device-types[/{type}]` | `POST /api/v1/config/device-types` | `PUT .../{type}` | `DELETE .../{type}`（被设备或 `filter.types` 引用时 409） |
| 类型变量 | 含在类型详情，也可单独 GET | `POST .../device-types/{type}/variables` | `PUT .../variables/{var}` | `DELETE .../variables/{var}`（被 override/depends_on/mapping/`filter.groups` 引用时 409） |
| 虚拟设备 | `GET /api/v1/config/devices[/{id}]` | `POST /api/v1/config/devices` | `PUT .../{id}`、`PATCH .../{id}`（仅 enabled） | `DELETE .../{id}`（被驱动显式引用/映射引用时 409） |
| 协议从站 | `GET /api/v1/config/drivers[/{id}]` | `POST /api/v1/config/drivers` | `PUT .../{id}`、`PATCH .../{id}`（仅 enabled） | `DELETE .../{id}`（停止实例并从配置移除） |

所有配置 CRUD 写请求都要求 `If-Match`（`POST /config/validate` 和外部编辑同步用的 `POST /config/reload` 例外，见 §5.1），并做结构/语义/脚本/驱动纯校验、引用保护、原子落盘和事务式应用；支持整份 plant 的 JSON 导入导出（MVP 不做浏览器 YAML 解析）。配置 API 不改变现有 21 条 `/api/v1/*` 运行期端点的语义，`POST /api/v1/config/reload` 继续作为外部编辑后的重载入口。校验失败不产生磁盘/运行期副作用；应用失败明确返回 `rollback` 状态（C7），不承诺驱动地址不变。

### 3.2 问题 2：设备点位和数据仿真之间是什么关系？

点位（模型中的 `Variable`）是仿真、协议投影、REST/SSE 观测共用的唯一数据单元。关系分三层：

1. **变量定义层**：`type`、`unit`、`range`、`precision`、`enum`、`default`、`owner`、`access`、`interval_ms`、`script_override`/`script_writable`、`bindings`。它决定变量的语义、权限和协议编码。
2. **内置源层（逐点）**：`owner: source` 的变量必须配置 `source`（`constant/sine/random/ramp/step/expr`），由仿真线程按设备 tick 或 `interval_ms` 更新；没有 Lua 也能运行。
3. **Lua 因果层（逐设备）**：`owner: script` 的变量由该设备的 Lua `on_tick` 写；`owner: source` 只有 `script_override: true` 时允许脚本覆盖；`owner: client` 只有 `script_writable: true` 时允许脚本回写。每台设备一个独立 VM 和独立 `ctx.state`，共享脚本文件也不共享状态（D2/D3）。

所有权/访问矩阵（`validate::validate_variable`）：

| `owner` | 内置源写 | 脚本写 | 客户端写 | 变量必须满足 |
|---|---|---|---|---|
| `source` | 是 | 仅 `script_override: true` | 否 | `access: R` 且 `source` 必填 |
| `script` | 否 | 是 | 否 | `access: R`，无 `source` |
| `client` | 否 | 仅 `script_writable: true` | 是 | `access: RW`，无 `source` |

数据流：

```text
                     ┌── 内置源（owner=source，逐点，按 interval_ms）
设备类型+实例override ─┼── Lua on_tick（owner=script / script_override / script_writable）
                     └── REST/协议写（owner=client、access=RW，经统一 WriteSource + ack）
                                      │
                                      ▼
                          DataValue 快照（value + quality + reason
                                        + source_ts + server_ts）
                                      │
                 ┌────────────────────┼────────────────────┐
                 ▼                    ▼                    ▼
          协议投影（各协议）     REST / SSE /metrics    内嵌控制台（只读观测 + 限权写值）
```

前端展示约定：

- 点位表同时显示**配置定义**（owner/access/source/interval_ms）和当前值；不把“当前值”误当“定义”。
- 仅 `owner: client && access: RW` 显示写入按钮；`source`/`script` 点位的写入由服务端返回 403，前端只读并解释原因。
- 展示 `quality`（Good/Uncertain/Bad + `quality_reason`）和 `source_ts`/`server_ts`；界面不制造历史/趋势语义。

### 3.3 问题 3：虚拟设备如何增删改？

simulator-v2 的“虚拟设备”就是 `devices[]` 中的 `DeviceCfg` 实例。现状只有 `simulator new-device` 追加设备和手改 YAML；没有 REST CRUD，也不能在线删除。目标行为：

| 操作 | 接口 | 语义 |
|---|---|---|
| 新增 | `POST /api/v1/config/devices` | 指定 `id`、`type` 及可选实例字段；可从类型复制脚本（`copy_script: true`）；仅在类型声明了对应协议绑定且实例未提供地址时，复用 `new-device` 的空闲 `unit_id`/`ca` 分配逻辑 |
| 修改 | `PUT /api/v1/config/devices/{id}` | 全量更新元数据、`enabled`、`script`、`tick_ms`、`lua`、`params`、`overrides`、`bindings`；`id` 和 `type` 在 MVP 中不可变 |
| 快速启停 | `PATCH /api/v1/config/devices/{id}` | 只接受 `{ "enabled": bool }`；持久化，并同步到模型 |
| 删除 | `DELETE /api/v1/config/devices/{id}` | 引用保护通过后删除；从模型/快照移除该设备的所有点位值 |
| 脚本热重载 | `POST /api/v1/devices/{id}/reload`（现有） | 只重载运行中模型引用的 Lua；`reset_state` 默认 false；不改变模型定义 |
| 克隆 | 前端预填 `POST /config/devices` 表单 | 不新增专门接口；`copy_script` 可选择生成独立脚本 |

`enabled: false` 与删除不同：

**当前代码事实（2026-12-16 核对）**：`enabled: false` 目前只在客户端写入时被拒绝（`Runtime::apply_external_write`），并在 Modbus/IEC104/IEC101 的投影响应和 OPC UA 的设备选择中过滤；仿真线程/Lua/Scheduler 仍会运行 disabled 设备的 source 与脚本，snapshot 也包含它们；S7/S7PPI/EIP/MELSEC/FINS/DLMS/PMU/DLT645 的 mapping 不受 `driver_device_set` 过滤。因此文档中的“禁用不 tick、所有协议排除”是**目标语义，不是当前行为**。

- **禁用（目标，C1）**：设备仍在配置/类型/引用保护中，但不执行 source/Lua tick（也不执行 `on_init`/`on_tick`），不进入任何协议投影，不出现在 snapshot 和 `/values` 中；对禁用设备的写请求在 REST 返回 409 `device_disabled`，协议侧返回对应的拒绝/异常；启用后由全模型重建恢复，点位从默认值/源重新开始。实现完成前，UI 必须显示“已禁用”并清除该设备的实时值，但不得把值冻结/协议不可见当作当前既定事实。
- **删除**：从配置中彻底移除，需要先解除显式引用（§5.6）；删除后不可撤销，前端必须二次确认并展示引用；删除后新模型不包含该设备，快照中不再出现其点位。

### 3.4 问题 4：设备模型和 simulator-v2 中的设备是什么关系？

**一对多：设备类型是模板，设备实例是派生结果。**

```text
device_types.tank（模板）
  ├─ variables: inflow / outflow / level / valve_cmd
  ├─ default_script: tank.lua
  └─ bindings: 默认的 Modbus/OPC UA/IEC104 投影
         │
         ├─ devices.tank1（实例）→ 可覆盖 script / params / overrides / bindings / enabled
         └─ devices.tank2（实例）→ 不同参数、可复制独立脚本、不同协议地址
```

继承和覆盖规则（沿用 `model.rs:85` 与 architecture §4.2–§4.4）：

1. **变量继承**：实例先复制类型 `variables`，再逐项应用 `overrides.<variable>`；`overrides` 不能改变量 `id`，合并后必须重新满足 owner/access/source 矩阵。
2. **脚本继承**：`device.script` 优先，否则用 `device_type.default_script`；两者都无则只有内置源/客户端值。即使多台设备指向同一脚本文件，每台仍有独立 VM 和 `ctx.state`。
3. **参数化**：实例差异放 `params`，Lua 用 `ctx:param(name)` 读取。
4. **绑定继承**：按 `device_type → device → variable` 深合并（对象递归、标量/数组替换、`null` 删除继承键）；合并后按协议校验。
5. **独立生命周期**：每台设备独立 `enabled`、`tick_ms`、Lua 覆盖、协议选择与映射。
6. **编辑约束**：修改类型变量会影响所有未用 `override` 覆盖的实例；删除类型变量或被实例引用的类型必须报引用冲突。前端在类型页显示“影响 N 个实例”。

`types/<type>/type.yaml` 是磁盘上的模板库（D29），不是运行时加载源；运行时权威是 plant 内的 `device_types`。

### 3.5 问题 5：各个工业协议从站如何与设备关联？

关联分两层：

1. **驱动选择设备集合**：`DriverCfg.devices`（缺省=全部设备；可写 `"*"`；显式列表可含 disabled 设备）和 `filter.types`/`filter.groups`（额外过滤）。先得到配置选择范围 `selected_devices`（含 disabled），运行时再取其中 enabled 的 `active_devices`。同一 `(protocol, transport)` 协议面中，一个设备最多被一个启用驱动选中；不同协议面可同时暴露（如 Modbus TCP + RTU、Modbus + OPC UA）。
2. **协议投影**：把选中设备的变量映射为协议地址/对象/通道。不同协议使用不同配置位置：

| 协议（feature / transport） | 设备选择 | 点位/地址投影位置 | 主要 driver options（均为 `drivers.<id>.options`） |
|---|---|---|---|
| Modbus（`modbus`；`modbus-rtu` 提供串口面） | `devices`/`filter` | 设备/类型/变量 `bindings.modbus`：设备级 `unit_id`/`blocks`（`unit_id` 仅设备级），变量级 `kind/address/type/byte_order/scale/offset`；无地址时自动分配 | `transport: tcp\|rtu`、`max_connections`（TCP）、串口 `baud/data_bits/stop_bits/parity` |
| IEC 60870-5-104（`iec104`；TCP） | `devices`/`filter` | `bindings.iec104`：设备 `ca/ioa_base`，变量 `ioa/asdu_type/access`；同一驱动内 `(ca,ioa)` 唯一 | `max_connections`、`push_ms`、`t1_ms/t2_ms/t3_ms/k/w` |
| IEC 60870-5-101（`iec101`；串口） | `devices`/`filter` | `bindings.iec101`：设备 `ca/ioa_base`，变量 `ioa/asdu_type/access`；独立于 104 的地址空间 | `link_addr`（0..=254，禁止 255）、`push_ms`、串口参数 |
| OPC UA（`opcua`；TCP） | `devices`/`filter` | 自动暴露所选设备的全部变量为节点；无需逐点地址表 | `security_policies`、`anonymous`、`users`、`certificate`、`private_key`、`trust_client_certs` |
| S7comm（`s7`；TCP） | `devices`/`filter` | `options.mappings`：`point`（`device.variable`）/`area`（`db/mk/pe/pa`）/`db`/`byte`/`bit?`/`type` | `mappings`、`cpu_state`（`run/stop`）、`max_connections`、`idle_timeout_s` |
| S7-200 PPI（协议 `s7ppi`，feature `s7-ppi`；串口） | `devices`/`filter` | `options.mappings`：`point`/`area`（`ai/aq/sm/v/c/t/i/q/m`）/`byte`/`bit?`/`type`；`ai/aq/c/t` 仅 16 位字并受窗口限制 | `mappings`、`station`（0..=126，默认 2）、`push_ms`、串口参数（默认 8E1） |
| EtherNet/IP（`eip`；TCP socket） | `devices`/`filter` | 显式 `options.tags`（`point/tag/type`）；Class 1 为 `options.assemblies` + `assembly_points`（`point/assembly/offset/bit?/type`） | `tags`、`assemblies`、`assembly_points`、`run_idle_header`、`io_tcp_bind`、`io_udp_bind`；顶层 `bind` 是显式报文面 |
| MELSEC MC 3E/4E（`melsec`；TCP） | `devices`/`filter` | `options.mappings`：`point`/`device`（`D/W/M/X/Y/B/F`）/`address`/`type` | `mappings`、`frame`（`auto/3e/4e`）、`word_order`、`max_connections`、`idle_timeout_s` |
| OMRON FINS（`fins`；TCP/UDP） | `devices`/`filter` | `options.mappings`：`point`/`area`（`CIO/WR/HR/DM/AR`）/`address`/`bit?`/`type` | `mappings`、`udp_bind`/`tcp_bind`（至少一个）、`node`（1..=254）、`word_order`、`max_connections`、`idle_timeout_s` |
| DLMS/COSEM（`dlms`；TCP） | `devices`/`filter` | `options.objects`：`obis`、`class_id?`、`point?/text?/octets?`、`access`、`scaler`、`unit` | `objects`、`authentication`、`security`、`system_title`、`password`、`encryption_key`、`authentication_key`、`max_pdu_size`、`device_sap`、`max_connections`、`idle_timeout_s` |
| PMU（`pmu`；TCP） | `devices`/`filter` | `options.channels`：`idcode`、`stn`、`phasors[].{name,re,im}`、`freq`、`dfreq`、`analogs[]`、`digitals[]`（引用的都是 `device.variable`） | `channels`、`data_rate_fps`（1..=100）；顶层 `bind` 为管理端口，数据端口=管理端口+1 |
| DL/T 645-2007（`dlt645`；TCP 默认，`transport: rtu` 串口） | `devices`/`filter` | `options.mappings`：`point/di`（DI 为附录 A 8 位十六进制） | `mappings`、`station`（1..=12 位数字串）、`password`（8 位十六进制）、`max_connections`、串口参数（默认 2400 8E1） |

补充约束：

- `options` 在 schema 中是开放对象（`additionalProperties: true`），但各协议解析器按能力表严格校验已知字段；C3 后拼错的键、错误类型和非法枚举返回 422，不再静默忽略。配置 API 必须调用与驱动相同的解析函数，不能在前端复制一份规则。
- 协议面由 `(protocol, transport)` 决定：Modbus 和 DL/T 645 有 TCP/串口两面；IEC101、S7PPI 只有串口面；其余为 TCP/socket 面（FINS 可在 options 内再开 UDP 和 TCP 监听）。给单面协议写不支持的 `transport` 必须在校验阶段拒绝（D59）。
- **关联语义分两类（目标，D93/C5）**：自动投影协议（Modbus/IEC104/IEC101/OPC UA）用 `devices/filter` 过滤实际投影；映射型协议（S7/S7PPI/EIP/MELSEC/FINS/DLMS/PMU/DLT645）当前代码只用 `devices/filter` 做重叠/状态计算，实际投影由 `options` mapping 决定，且 mapping 不检查设备是否在选中集合/是否 enabled。目标契约是：所有协议都以 `devices/filter` 得到配置选择范围（`selected_devices`，可含 disabled）；运行时只投影其中 enabled 的设备（`active_devices`）。mapping `point` 必须是该选择范围内已存在设备的变量；指向 disabled 设备的映射保留为惰性配置引用，不进入投影，设备启用后自动生效；指向范围外设备或不存在变量的映射由 `simulator check`、配置 API 和运行时统一拒绝。API 必须分别暴露 `selected_devices`（配置选择范围）、`active_devices`（运行时可用子集）、`projected_devices` 与 `projected_points`，实现前不得把 `selected_devices` 当作映射型协议的实际投影集合。
- 映射型协议当前在运行时容忍 mapping `point` 缺失并读 0/Null（S7/PPI/EIP/MELSEC/FINS/DLMS/PMU/DLT645）。C5 将配置/`check` 的悬空或越界映射改为 422；驱动级单元测试仍可保留“运行期防御性容错”的独立用例，但生产配置不得依赖它。
- 前端协议表单从服务端能力表 `GET /api/v1/config/protocols` 读取 transport、bind 形态、options 字段、隐藏/敏感字段和 mapping 类型；未编译进当前二进制的协议显示为不可用，不能在配置 API 中创建为启用实例。

### 3.6 问题 6：工业协议从站应该支持启用/禁用/删除

必须区分四个动作：

| 动作 | 接口 | 持久化 | 运行期效果 |
|---|---|---|---|
| 永久启用配置 | `PATCH /api/v1/config/drivers/{id}` `{enabled:true}` 或 PUT 配置 | 写入 YAML `enabled: true` | 纯校验通过后应用模型；成功则启动（仍需满足 bind/协议/端口条件） |
| 永久禁用配置 | `PATCH /api/v1/config/drivers/{id}` `{enabled:false}` | 写入 YAML `enabled: false` | 从运行驱动集合移除，重启进程后仍不启动 |
| 运行期暂停/恢复 | `POST /api/v1/drivers/{id}/stop` / `start`（现有） | 不修改 YAML | `stop` 就地停单个实例、不动邻居；`start` 走 `rebuild`，动态端口可能变化；`enabled:false` 的实例 `start` 返回 409 |
| 运行期重载投影 | `POST /api/v1/drivers/{id}/reload`（现有） | 不修改 YAML | 从当前内存模型重建该实例；动态端口可能变化 |
| 删除配置 | `DELETE /api/v1/config/drivers/{id}` | 从 YAML 删除该驱动 | 停止实例并事务应用；删除后不再出现在 `/api/v1/drivers`；无引用级联 |

此外：`POST /api/v1/config/drivers` 新增驱动；`PUT /api/v1/config/drivers/{id}` 更新配置；请求 id 重复返回 409；启用状态下未知设备、未编译协议、非法 `bind`/transport、非法映射返回 422（带 JSON Pointer）；`enabled: false` 的未编译协议可保存并返回 warning，启用时必须先编译。`GET /api/v1/config/drivers` 返回配置，运行状态继续从现有 `GET /api/v1/drivers` 读取。

> **实现影响提示**：MVP 的配置保存复用现有的 `DriverManager::apply_model` 事务路径，它会停止并重建全部启用驱动，而不是只重建受影响的实例。因此每次配置应用都会导致协议客户端重连，使用 `:0` 的 TCP 端口可能变化。响应必须返回每个驱动的实际 `bind` 与状态，前端必须醒目提示。单实例无中断的 `stop`/`start`/`reload` 仍走 D81 的已有路径，不用于持久化配置修改。

> **现有 PUT 的边界**：`PUT /api/v1/drivers/{id}` 是内存运行期入口，当前允许新 id 插入（`file.drivers.insert`），不写 YAML；它还会改写 `Model.file`。它不能替代 `/api/v1/config/drivers` 的持久 CRUD，也不能与持久化基线混用（见 C4）。

## 4. 总体架构

### 4.1 组件与职责

```text
浏览器（内嵌静态页面）
        │  同源 HTTP/JSON + SSE
        ▼
axum REST（crates/simulator/src/rest.rs）
  ├─ 现有 21 条运行期路由（保持不变）
  ├─ 新增 /api/v1/config/* 配置路由
  └─ 新增内嵌静态资源路由（由 rest.enable_web 控制）
             │
             ▼
DriverManager（现有，Arc<Mutex<DriverManager>> 作为唯一串行化点）
  ├─ 运行期模型、SimulationHandle、DriverSet、运行期事件
  ├─ apply_model（成功替换；失败尽力回滚）
  └─ PUT /drivers/{id} 的运行期 overlay（不写入持久化基线）
             │
             ▼
ConfigService（新增；在同一个 DriverManager 锁内编排）
  ├─ PlantStore：persisted_plant（持久化基线）+ 文件指纹 + 原子 YAML
  ├─ 资源级 CRUD 补丁（类型/变量/设备/驱动）
  ├─ 引用完整性检查、JSON Pointer 错误、秘密脱敏
  └─ 候选校验（schema 等价/语义/Lua/源码/纯驱动；不得开端口）
```

`ConfigService` 是配置 API 的编排者，内部使用 `PlantStore` 管理**持久化基线** `persisted_plant`（启动加载、成功保存或成功 `POST /config/reload` 时更新）、文件内容指纹和原子 YAML 写入；它不持有第二份运行期模型，所有操作在现有 `DriverManager` 锁内执行，并最终通过 `DriverManager::apply_model` 替换运行期模型。

**持久化基线与运行期 overlay**：

- 配置 CRUD 永远克隆 `persisted_plant`，不克隆运行期 `model.file`；`Model.file` 可能已被现有 `PUT /api/v1/drivers/{id}` 改写（`manager.rs:219`、`:429`），不能当作持久配置。
- `PUT /api/v1/drivers/{id}` 只修改运行期模型（且当前可插入新 id）；它不更新 `persisted_plant`。下一次成功的配置保存或 `POST /config/reload` 以持久化基线为准，会丢弃未落盘的运行期 overlay，并在响应 `warnings` 中列出被丢弃的 driver id。
- 如果将来希望支持运行期 overlay 持久化，必须提供显式合并接口，不能在配置保存时静默吸收 `model.file` 的改动。

设计原则：

1. **运行期模型是唯一运行真相，持久化基线是唯一配置真相**：驱动状态、点位值、协议投影都由运行期 `Model` 产生；配置写入只编辑 `persisted_plant` 的候选。
2. **单写者**：复用现有 `Arc<Mutex<DriverManager>>` 的互斥锁，所有配置写、`/config/reload`、现有 `PUT /drivers/{id}` 和运行期生命周期命令共享同一串行化点；不引入第二个可能死锁的模型锁。REST 异步处理函数中不得持锁跨 `.await`。
3. **配置与运行期命令分离**：配置 API 持久化；`start/stop/reload` 和 `PUT /api/v1/drivers/{id}` 是一次性运行命令，不写配置文件。
4. **校验失败不改磁盘/模型；应用失败尽力回滚并暴露结果**：应用失败时旧驱动可能被重建、动态端口可能变化，回滚失败会把受影响驱动标为 Failed；响应必须返回 `apply_failed`/`rollback` 状态，不能承诺零中断。
5. **同源 API**：前端只调用相对路径 `/api/v1/*`，不依赖跨域。

### 4.2 版本与乐观锁

- `model_version` 由 `DriverManager`/当前 `Arc<Model>` 持有，是进程内显示/事件版本；加载时为 1，每次成功的配置应用（含 `POST /config/reload`）递增一次。
- 所有配置读响应带 `model_version` 和不透明的 `etag` 字段。`etag` 字段值是 `b7f3:8` 这类不带外层引号字符的值（JSON 写法为 `"etag": "b7f3:8"`）；响应头 `ETag` 是加引号的同一值（`ETag: "b7f3:8"`）。`etag` 由启动代次和运行期 `model_version` 组成（`<boot_id>:<model_version>`），`boot_id` 每次进程启动随机生成，不写入 YAML。
- 所有配置 CRUD 写请求要求 `If-Match: "<etag>"`（HTTP 头必须带引号；`/config/validate` 与 `/config/reload` 例外，见 §5.1）；缺失返回 **428 `precondition_required`**，不匹配返回 **409 `model_version_conflict`**，并带 `current_model_version`、`current_etag`。重启后 `boot_id` 变化，旧进程的 ETag 不会误匹配新进程的 `model_version = 1`。
- `POST /api/v1/config/validate` 是无状态校验，不需要 `If-Match`。
- 现有 `POST /api/v1/config/reload` 保留“读取外部 YAML”的无版本命令语义（它没有请求体）；成功后递增 `model_version`、刷新 `boot_id:<version>` ETag、更新 `persisted_plant` 和磁盘内容指纹，响应追加 `etag` 与 `warnings`。
- `GET /api/v1/config/status` 保留现有字段并追加 `etag`，供前端在 SSE 只带 `model_version` 时校准 ETag。
- 成功写入仅递增一次 `model_version` 并生成新 ETag，在事件流发布 `config_applied`；失败发布 `config_rejected`。现有运行期 `PUT /api/v1/drivers/{id}` 也会递增运行期 `model_version`，因此会改变 ETag，但不会更新 `persisted_plant`。
- **重启语义**：`model_version` 和 `boot_id` 不写入 YAML；重启后版本从 1 开始、ETag 变化。前端在重连/重启后必须重新拉取当前版本。

### 4.3 校验流水线

任何配置写入按以下顺序校验，任一步失败立即返回 4xx/5xx，不落盘、不改模型：

1. **结构与 schema 等价校验**：JSON 请求体按目标类型解析（`PlantFile`、`DeviceCfg`、`DeviceTypeCfg`、`VariableCfg`、`DriverCfg` 均有 `deny_unknown_fields`）。**不假设 serde 类型等价于 schema**：C2 必须在 `sim-core` 增加或复用与 `schema/plant.schema.yaml` 对齐的纯检查，至少覆盖 `device_types` minProperties 1、`devices` minItems 1、`device_type.variables` minItems 1、`precision` 0..=18、`lua` 各字段上下限、`log.level/format` 枚举、`rest.bind` 的 `host:port` 语法、`simulation` 范围和 `scripts_root`/`types_root` 路径安全。`just schema-check` 继续作为 CI 校验，配置 API 不新增 JSON Schema 运行时依赖。
2. **全模型语义校验**：调用 `validate::validate_plant_file` + `Model::from_file`，并对**所有 `device_types`（含未被实例引用的类型）**和**所有设备（含 disabled）**补充独立校验：变量 owner/access/source 矩阵、`default`/`range`/`interval_ms`/`depends_on`、`default_script` 文件存在与合法名、类型/实例绑定、同协议面重叠、Modbus/IEC104/IEC101 地址映射。`Model::from_file` 目前不会校验未使用类型的 owner/access 或缺失 `default_script`，C2 必须补上。
3. **source 纯编译校验**：对所有 `owner: source` 变量（含 disabled 设备和未使用类型中的变量）调用 `CompiledSource::compile`，覆盖 `period_s`、`step`、`min/max`、表达式等规则；该校验是纯函数，不启动仿真。**不得用 `Runtime::new` 或 `LuaRuntime::new` 做 `/config/validate`**：`LuaRuntime::new` 会执行 `on_init`（`sim-lua/runtime.rs:32`、`:71`），且 `Runtime::new` 会为所有设备构造运行态并编译 source（`sim-core/runtime.rs:31`、`:48`）；校验应复用纯编译函数而不是构造运行态。
4. **Lua dry-run**（`lua` feature）：调用 `sim_lua::runtime::validate_model`（与 `simulator check` 相同）；它只加载并 dry-run 脚本（`sim-lua/runtime.rs:396`），不执行 `on_init` 或 tick。配置 API 需要确保脚本名安全、脚本文件存在且沙箱/dry-run 通过；disabled 设备的脚本同样校验。
5. **驱动纯配置校验**：C3 为每个协议提供无副作用 `validate_config`，按 `(protocol, transport)` 校验 options、bind 形态、设备选择、映射表、重叠和协议参数；对已编译 face，禁用的驱动也校验 options 结构、transport、bind 形态、映射和引用关系；对未编译 face 的 disabled 驱动只校验协议枚举/ID/引用并返回 `protocol_not_compiled` warning，启用时返回 422。校验函数不得创建 TCP listener、打开串口或执行协议启动；所有错误返回结构化的 `{pointer, message}`（当前 `build_driver` 返回 `anyhow::Error` 字符串，需引入 `DriverConfigError` 或复用 `ValidationError`）。能力表声明的 `type/min/max/enum` 必须严格校验，非法值返回 422 而不是静默默认/夹断（如当前的 `cpu_state`、`authentication`、`security`、`frame`、`word_order`）；不属于该协议面的 options 键（如 S7 上的 `link_addr`、IEC101 上的 `mappings`）同样拒绝。`simulator check`、`/config/validate` 和配置保存共用同一路径。
6. **引用与删除保护**：检查显式 driver `devices`、mapping `point`、`filter.types`/`filter.groups`、设备 override、`depends_on` 和类型引用；所有 driver（含 disabled）都要检查。`enabled` 设备的运行期过滤仍由 C1/C5 先实现，不能仅靠引用检查掩盖运行期语义。
7. **落盘前预检**：把候选序列化到同目录临时文件，使用与第 1–6 步相同的校验函数重新加载，确认 YAML 可写、可读、可解析；任何校验失败都不得写入目标文件或创建/覆盖脚本文件。

### 4.4 持久化与事务应用

`ConfigService` 在现有 `DriverManager` 互斥锁内执行：

```text
1. 获取 DriverManager 锁，读 persisted_plant、current_etag 和文件指纹
2. 检查 If-Match: current_etag；读取当前磁盘文件并与上次成功读/写的指纹比较
   → 外部修改提示 409 external_change_detected（要求先 /config/reload）
3. 克隆 persisted_plant（不是 model.file），应用资源级变更，得到 candidate；
   记录 copy_script 将创建/覆盖的脚本文件及其备份
4. 按 §4.3 校验 candidate；失败返回 4xx，磁盘/运行期模型均不变，清理临时文件
5. 将 candidate 序列化为 YAML，写入同目录临时文件，回读并重新加载校验
6. 备份当前 plant.yaml 与待覆盖脚本；把临时文件原子替换为目标文件，写入新脚本
7. 设置 candidate.model_version = current + 1，调用现有 apply_model(candidate)
   - apply_model 先构造新 SimulationHandle（兼容变量值从前一 Snapshot 迁移）
   - 停止旧驱动集合 → 校验/启动新驱动集合；新 driver set 失败时重建旧集合
   - 旧驱动重建会重新绑定端口，:0 动态端口可能变化；重建也失败时旧 registry 标记 Failed
8. 若第 7 步失败：恢复 plant.yaml 和脚本备份，清理本次新增脚本；
   发布 config_rejected，返回 apply_failed/rollback 状态，不再承诺“旧驱动保持原地址/零部分状态”
9. 成功：更新 persisted_plant、文件指纹和 current_etag，发布 config_applied，
   返回 {model_version, etag, apply, warnings}（资源响应再追加对应资源字段）
```

约定：

- **持久化是强制的**：配置 CRUD 成功即写入 YAML；配置文件不可写时返回 503 `persistence_unavailable`，绝不出现“只在内存生效但 UI 显示已保存”。
- **持久化基线**：`persisted_plant` 只在启动加载、成功保存和成功 `POST /config/reload` 时更新；`PUT /api/v1/drivers/{id}` 的运行期 overlay 不更新它。成功保存/重载会丢弃未落盘的运行期 overlay，并在 `warnings` 中列出 driver id；前端在保存前应提示该影响。
- **原子替换**：同目录 temp 文件写完并回读校验，再做替换；Windows 上若 `rename` 不能覆盖已有文件，使用“备份原名 → 改名临时文件 → 删除备份”的顺序并在失败时恢复备份。配置写串行化在进程内；外部编辑器不得与 API 同时编辑。
- **外部编辑检测**：启动/每次成功保存时记录 plant 文件的内容指纹（可直接保存原始字节的比较结果，或计算稳定的无依赖哈希）；API 写入前发现磁盘已变化则返回 409，避免覆盖用户手改内容。`POST /config/reload` 是同步外部修改的显式入口。
- **脚本文件纳入事务**：`copy_script` 创建或 `overwrite_script` 覆盖的脚本必须在写 plant 前备份，校验/落盘/应用任一步失败时恢复或删除；不能只回滚 YAML 留下孤儿脚本。覆盖被多个设备/类型共享的脚本时，响应 `warnings` 必须列出 `used_by_devices`/`used_by_types`。
- **回滚能力边界**：现有 `apply_model` 在失败时会重启旧驱动；`:0` 端口可能换号，客户端需重连。若旧驱动重建失败，驱动状态为 `Failed`，不能返回成功或声称旧服务仍健康。错误响应使用 `code: "apply_failed"` 和 `rollback: "restored" | "failed"`，并带可读细节；前端收到 5xx 后刷新 `/api/v1/drivers`。
- **路径安全**：`scripts_root`/`types_root` 必须是相对路径、不得包含 `..`、规范化后必须位于 plant 所在目录内，并拒绝符号链接逃逸；`copy_script`/`GET /config/scripts` 只能使用规范化后的脚本根（C6）。
- **YAML 注释丢失**：与现有 `simulator new-device` 一致，`serde_yaml` 重写不保留注释；高级导入/保存确认框必须提示，建议用户在 VCS 中管理配置。
- **值继承与连接影响**：复用 `SimulationHandle::new_with_snapshot`，未变更的兼容点位保留当前值；新设备取默认值，删除设备的点位从快照消失。现有 `apply_model` 会重建全部启用驱动，因此所有协议客户端会断开并重连；响应必须返回每个驱动的实际 `bind`（动态端口可能变化）。
- **REST 自身配置变化**：`rest.bind`/`rest.enabled` 不能在当前连接内平滑切换，`PUT /config/plant` 遇到这些字段变化时持久化成功但返回 `restart_required: true` 及原因，提示重启进程；`rest.enable_web` 可由路由处理函数实时读取，切换后下一次请求即生效。
- **`log.level/format`**：当前没有结构化日志消费者，按配置持久化，标为下次重启生效。
- **运行期 overlay 与 ETag**：`PUT /api/v1/drivers/{id}` 成功会改变运行期 `model_version` 和 ETag，但不会更新 `persisted_plant`。配置保存/重载始终返回最新 ETag；若检测到运行期 overlay，响应 `warnings` 包含 `runtime_overlay_discarded` 与 driver id 列表。

### 4.5 成功响应中的应用报告

配置写的成功响应统一带应用报告，避免前端猜测：

```json
{
  "model_version": 8,
  "etag": "b7f3:8",
  "apply": {
    "mode": "full-model-rebuild",
    "restart_required": false,
    "restart_reasons": [],
    "drivers": [
      {
        "id": "mb1",
        "protocol": "modbus",
        "enabled": true,
        "state": "running",
        "bind": "127.0.0.1:1502",
        "devices": 1,
        "points": 4
      }
    ]
  },
  "warnings": []
}
```

- MVP 的配置 CRUD 统一使用 `full-model-rebuild`；**例外**：`PATCH /api/v1/config/drivers/{id}` 的启用开关使用 `driver-toggle`，只启停目标面，不重建其他从站（D96）。现有 `/api/v1/drivers/{id}` 仍返回自己的 `live`/`restart-required` 语义，三者不混用。
- 成功响应始终带 `model_version` 和 `etag`；`warnings` 用于非阻断提醒，元素为 `{code, message, pointer?, driver_ids?, used_by_devices?, used_by_types?}`（例如 `device_unselected`、`runtime_overlay_discarded`、`shared_script_overwritten`）。
- 返回驱动配置或 plant 的响应按 §5.7 追加 `redacted_fields`；不得回显密码/密钥。
- 错误响应沿用 `{"error": "..."}` 兼容形状，并追加 `code`、`details`，以及可选的 `references`、`current_model_version`、`current_etag`、`rollback: "restored" | "failed"`；完整错误契约见 §5.1。

## 5. REST API 规格

### 5.1 通用约定

- 配置 API 前缀：`/api/v1/config`。现有 21 条运行期路由的路径和旧字段保持不变；`PUT /api/v1/drivers/{id}` 保留为运行期 overlay，不属于持久化配置 API，前端不得用它替代 `/config/drivers`。
- 请求/响应使用 `application/json`，写请求体上限 2 MiB。MVP 不做浏览器 YAML 解析：整份导入导出走 JSON，外部 YAML 编辑用 `POST /api/v1/config/reload`。
- **版本与 ETag**：
  - 所有配置 GET 响应返回 `model_version` 和 `etag`（字段值为 `b7f3:8`，不含外层引号字符），并设置响应头 `ETag: "b7f3:8"`；`If-Match` 必须写 `"b7f3:8"`。
  - 所有配置变更写请求（POST/PUT/PATCH/DELETE，`POST /config/validate` 除外）强制 `If-Match: "<etag>"`（HTTP 头带引号）；缺失返回 428 `precondition_required`，不匹配返回 409 `model_version_conflict`，并带 `current_model_version`、`current_etag`。`If-Match` 校验先于资源校验。
  - `POST /config/validate` 不需要 `If-Match`；`POST /config/reload` 保留“读取外部 YAML”的无 `If-Match` 语义。
  - `GET /config/status` 保留现有字段并追加 `etag`。SSE `values/stream` 帧仍只带 `model_version`，前端发现版本变化后调用 `/config/status` 获取新 ETag，不得自行拼接。
- **统一写响应形状**：创建成功 201，更新/PATCH/删除成功 200（删除因返回应用报告而不用 204）。所有配置变更写响应（`POST /config/validate` 除外）统一带：

```json
{
  "model_version": 8,
  "etag": "b7f3:8",
  "apply": {
    "mode": "full-model-rebuild",
    "restart_required": false,
    "restart_reasons": [],
    "drivers": []
  },
  "warnings": [],
  "device": {}
}
```

资源字段按端点替换 `device`（如 `device_type`/`variable`/`device`/`driver`）。`PUT /config/plant` 不重复回显整份 plant。删除响应为 `{"deleted": true, "model_version": ..., "etag": ..., "apply": ..., "warnings": [...]}`。`apply` 结构固定见 §4.5；`warnings` 元素为 `{code, message, pointer?, driver_ids?, used_by_devices?, used_by_types?}`。

- **错误响应**：

```json
{
  "error": "validation failed",
  "code": "validation_error",
  "details": [
    { "pointer": "/drivers/dlt645_bench/options/mappings/0/di", "message": "unsupported DI 000100FF" }
  ]
}
```

  - `details[].pointer` 是相对请求体的 RFC 6901 JSON Pointer，`details[].message` 是该字段的错误说明；`references` 用于 `reference_conflict`，元素为 `{kind, id, pointer}`（`filter.groups` 悬空时额外带 `group`），`kind` 取 `device|driver|variable|type|filter`；`model_version_conflict` 带 `current_model_version` 与 `current_etag`；`apply_failed` 带 `rollback: "restored" | "failed"`。错误消息不得回显密码/密钥。
  - 状态码与 `code`：
    - `400`：`invalid_json`；
    - `403`：`write_forbidden`（沿用点值写入 owner/access 语义）；
    - `404`：`not_found`；
    - `405`：`method_not_allowed`；
    - `409`：`model_version_conflict`、`reference_conflict`、`duplicate_id`、`overlap_conflict`、`external_change_detected`、`script_exists`、`driver_disabled`、`driver_state_conflict`；
    - `422`：`validation_error`、`unsupported_feature`、`invalid_bind`、`invalid_transport`、`invalid_script`、`secret_placeholder_unresolved`；
    - `428`：`precondition_required`；
    - `500`：`apply_failed`、`internal_error`；
    - `503`：`persistence_unavailable`、`runtime_unavailable`。
- 普通 DTO 用 `deny_unknown_fields` 拒绝未知字段；`options`/`bindings` 由协议校验器按能力表严格校验，不静默忽略拼错的键。
- 脱敏与 `redacted_fields` 规则见 §5.7。

### 5.2 元信息、plant 与校验接口

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/v1/features` | 现有：已编译 feature 集合 |
| GET | `/api/v1/config/protocols` | 新增：协议能力表，供前端生成表单与选择 transport；结构见下 |
| GET | `/api/v1/config/scripts` | 新增：`{model_version, etag, scripts: [{name, size, modified_ms, used_by_devices, used_by_types}]}`；只列规范化 `scripts_root` 下的合法 `.lua` 文件，按 name 排序，不返回脚本内容 |
| GET | `/api/v1/config/plant` | 新增：`{model_version, etag, plant: PlantFile, redacted_fields: [...]}`；`plant` 为脱敏后的完整 `PlantFile` JSON，`redacted_fields` 的 pointer 相对响应根（如 `/plant/drivers/d1/options/password`） |
| PUT | `/api/v1/config/plant` | 新增：body 为完整 `PlantFile` JSON（不包外层 wrapper），要求 `If-Match`；走 §4.4 事务；`rest.bind`/`rest.enabled`/`log` 变化在 `apply.restart_required`/`restart_reasons` 报告 |
| POST | `/api/v1/config/validate` | 新增：body 为完整候选 `PlantFile` JSON；只做 §4.3 纯校验，不落盘、不启动、不执行 `on_init`、不改变版本；200 返回 `{valid: true, warnings: []}`，失败返回 422 错误包 |

**`GET /api/v1/config/protocols` 能力表结构**（C8 必须冻结并由后端解析器/字段描述单源生成）：

- 顶层：`{model_version, etag, protocols: [ProtocolCapability]}`。
- `ProtocolCapability`：`{id, label, compiled, default_transport, faces: [FaceCapability]}`；`id` 使用 `Protocol` 枚举值（`opcua/modbus/iec104/iec101/pmu/s7/s7ppi/eip/melsec/fins/dlms/dlt645`），`compiled` 表示至少一个 face 已编入，`default_transport` 是 `options.transport` 缺省时的 face（对应 `Transport::default_for`）。
- `FaceCapability`：
  - `transport`：`"tcp"` 或 `"rtu"`（**串口统一使用代码值 `rtu`**）；多 face 协议（Modbus、DL/T 645）由前端把所选 face 的 `transport` 写入 `options.transport`，单 face 协议省略 `options.transport`。
  - `feature`：启用该 face 所需 feature 名（如 `modbus`、`modbus-rtu`、`iec101`）；`compiled`：该 face 是否编入当前二进制。
  - `bind`：`{kind: "tcp"|"serial"|"multi", fields: [BindField]}`；每个 `BindField` 为 `{key, pointer, kind, required_when_enabled, placeholder, description}`。单 bind 协议只有一个 `key: "bind"`、`pointer: "/bind"`；EIP/FINS 等额外地址字段以 `pointer: "/options/io_tcp_bind"` 等形式列出。
  - `options`：`[OptionField]`，每项为 `{key, pointer, type, required, default, min, max, enum, secret, advanced, description, example, item_fields}`。`type` 取 `bool|u32|u64|i32|i64|f64|string|enum|string_array|array|object|json`；对象/数组必须提供 `example`，数组元素的字段用 `item_fields` 描述。
  - `mapping`：`{mode: "auto"|"bindings"|"options", description, point_paths: [string]}`；`point_paths` 是可用于点位自动补全的 JSON Pointer 模式（如 `/options/mappings/*/point`），`auto`/`bindings` 模式为空数组。
- 后端必须为所有**已编译**协议/face 完整覆盖每个解析器认识的字段，并把非法枚举/类型/范围作为 422 拒绝；未编译 face 返回 `compiled: false`（至少含 `transport`/`feature`/`compiled`），前端只将其显示为不可启用。前端不得复制任何协议专属校验规则。`options` 中未在能力表声明的键在表单里保留原始 JSON（避免编辑时丢数据），但保存仍由服务端严格校验。

最小示例（节选一个 Modbus TCP face）：

```json
{
  "model_version": 8,
  "etag": "b7f3:8",
  "protocols": [
    {
      "id": "modbus",
      "label": "Modbus",
      "compiled": true,
      "default_transport": "tcp",
      "faces": [
        {
          "transport": "tcp",
          "feature": "modbus",
          "compiled": true,
          "bind": {
            "kind": "tcp",
            "fields": [
              {
                "key": "bind",
                "pointer": "/bind",
                "kind": "tcp",
                "required_when_enabled": true,
                "placeholder": "127.0.0.1:502",
                "description": "TCP 监听地址 host:port"
              }
            ]
          },
          "options": [
            {
              "key": "max_connections",
              "pointer": "/options/max_connections",
              "type": "u32",
              "required": false,
              "default": 50,
              "min": 1,
              "max": null,
              "enum": null,
              "secret": false,
              "advanced": false,
              "description": "最大并发连接数",
              "example": null,
              "item_fields": null
            }
          ],
          "mapping": {
            "mode": "bindings",
            "description": "地址由 device_type/device/variable 的 bindings.modbus 深合并得到",
            "point_paths": []
          }
        }
      ]
    }
  ]
}
```

现有 `GET /api/v1/config/status`、`POST /api/v1/config/reload` 保留并追加字段：`config/status` 增加 `etag`；`config/reload` 成功返回 `{model_version, etag, warnings}`，成功后同步 `persisted_plant` 与磁盘指纹。`reload` 是“读外部修改”，`PUT /config/plant` 是“写候选并应用”，两者语义不混用。

### 5.3 设备类型与类型变量

`DeviceTypeView` 为 `{id, description, default_script, variables, bindings}`；`DeviceTypeSummary` 为 `DeviceTypeView + {instance_count}`。`id` 来自 `device_types` 的 map key，不在 `DeviceTypeCfg` 结构体内。`GET /api/v1/config/device-types` 返回 `{model_version, etag, device_types: [DeviceTypeSummary]}`（按 id 稳定排序）；`GET .../{type}` 返回 `{model_version, etag, device_type: DeviceTypeView, used_by_devices: [ids], used_by_drivers: [{id, enabled, pointer}]}`。

| 方法 | 路径 | 请求/响应要点 |
|---|---|---|
| GET | `/api/v1/config/device-types` | 列出全部类型（按 id 稳定排序） |
| POST | `/api/v1/config/device-types` | body 为扁平创建 DTO `{id, description?, default_script?, variables, bindings?}`；`id` 必须符合 identifier；201 返回统一写响应 + `device_type` |
| GET | `/api/v1/config/device-types/{type}` | 详情 + `used_by_devices` + `used_by_drivers`（含 `filter.types` 引用） |
| PUT | `/api/v1/config/device-types/{type}` | 全量替换；body 为 `{description?, default_script?, variables, bindings?}`（`id` 可选，若带且不等于路径 → 422 `/id`）；重新校验所有引用它的实例（含 disabled） |
| DELETE | `/api/v1/config/device-types/{type}` | 被任何设备（含 disabled）或任一驱动 `filter.types`（含 disabled）引用 → 409 `reference_conflict` + `references`；否则删除 |
| GET | `/api/v1/config/device-types/{type}/variables` | 返回 `{model_version, etag, variables: [VariableCfg]}` |
| POST | `/api/v1/config/device-types/{type}/variables` | body `VariableCfg`（`id` 必填且类型内唯一）；201 返回统一写响应 + `variable` |
| PUT | `/api/v1/config/device-types/{type}/variables/{var}` | body `VariableCfg`；`id` 必须等于路径 `{var}`（否则 422 `/id`）；替换后重校验所有实例 override、depends_on、mapping、filter |
| DELETE | `/api/v1/config/device-types/{type}/variables/{var}` | 被引用 → 409 `reference_conflict`；否则删除并返回统一删除响应 |

变量删除/改名的引用保护至少包括：`/devices/*/overrides/{var}`（含 disabled 设备）、其他变量解析后的 `depends_on`、任一驱动（含 disabled）mapping 中等于 `<device>.{var}` 的 `point`；若删除/更新会让某个 `filter.groups` 悬空（即该 group 不再出现在任何变量中），同样返回 409 `reference_conflict`。

### 5.4 虚拟设备

`GET /api/v1/config/devices` 返回 `{model_version, etag, devices: [DeviceSummary]}`（保持声明顺序，含 disabled）。`DeviceSummary` 为 `{id, type, name, description, enabled, script, tick_ms, variable_count, selected_by_drivers: [ids], mapped_by_drivers: [ids]}`，其中 `tick_ms` 是生效值（实例值或全局默认）。

`GET /api/v1/config/devices/{id}` 返回 `{model_version, etag, device, effective_variables, selected_by_drivers, mapped_by_drivers}`：

- `device`：完整 `DeviceCfg` + `variable_count`；
- `effective_variables`：类型 + override 合并后的变量数组（`VariableCfg` 字段 + `origin: "type" | "override"`），前端不再自行合并；
- `selected_by_drivers`：`[{id, enabled, protocol, transport}]`，表示该设备落在哪些驱动的配置选择范围内（含 disabled 驱动）；
- `mapped_by_drivers`：`[{id, enabled, protocol, pointers: ["/drivers/.../options/mappings/0"]}]`，表示哪些驱动显式映射了该设备的变量（含 disabled 驱动）。

| 方法 | 路径 | 请求/响应要点 |
|---|---|---|
| GET | `/api/v1/config/devices` | 列出全部实例（含 disabled） |
| POST | `/api/v1/config/devices` | body 为 `DeviceCfg` 字段 + `copy_script?: bool` + `overwrite_script?: bool`（后两者仅 API 包装，不写入 YAML）；201 返回统一写响应 + `device` + `allocated_bindings` |
| GET | `/api/v1/config/devices/{id}` | 配置详情 + `effective_variables` + `selected_by_drivers` + `mapped_by_drivers` |
| PUT | `/api/v1/config/devices/{id}` | body 为 `DeviceCfg`；`id` 必须等于路径、`type` 不可变（否则 422）；禁止 `copy_script`/`overwrite_script`；返回统一写响应 + `device` |
| PATCH | `/api/v1/config/devices/{id}` | 仅接受 `{"enabled": bool}`，其他字段 422；返回统一写响应 + `device`；目标语义见 C1 |
| DELETE | `/api/v1/config/devices/{id}` | 被任一驱动（含 disabled）显式 `devices` 或 mapping `point` 引用 → 409 `reference_conflict`；仅被通配/过滤器选中则允许删除并在 `warnings` 列出 `driver_ids` |
| POST | `/api/v1/devices/{id}/reload` | 现有运行期脚本重载，不在此表中改变配置 |

`copy_script` 规则：

- 目标固定为 `scripts_root/<id>.lua`；`script` 可省略（服务端补 `<id>.lua`），若显式给出必须等于 `<id>.lua`，否则 422 `/script`。`overwrite_script: true` 只能与 `copy_script: true` 同时使用，否则 422。
- 模板来源优先 `types_root/<type>/default.lua`；若不存在则回退到该类型 `default_script` 指向的现有 `scripts_root` 文件；两处都不存在返回 422 `invalid_script`。目标存在时：若与来源同一文件则无需复制；否则 409 `script_exists`，只有 `overwrite_script: true` 才允许覆盖。
- 覆盖被其他设备或类型使用的脚本时，响应 `warnings` 返回 `shared_script_overwritten`，列出 `used_by_devices`/`used_by_types`；校验/落盘/应用失败时按 §4.4 恢复原脚本或删除新脚本。
- 复用 `new-device` 的分配算法：类型变量声明了 `modbus`/`iec104` 绑定且实例未给地址时，`modbus.unit_id` 取现有最大值 +1（≤247），`iec104.ca` 取现有最大值 +1（≤254）并补 `ioa_base: 1`；结果放进 `allocated_bindings`（形如 `{"modbus":{"unit_id":2},"iec104":{"ca":3,"ioa_base":1}}`，无分配则为 `{}`），不自动加入任何驱动的显式 `devices` 列表。

### 5.5 协议从站（驱动配置）

`DriverConfigView` 为 `{id, protocol, enabled, bind, devices, filter, options, description}`：`bind` 为 `null` 或字符串；`devices` 为 `null` 或字符串数组；`filter` 为 `null` 或 `{types?, groups?}`；`options` 脱敏。`GET /api/v1/config/drivers` 返回 `{model_version, etag, drivers: [DriverConfigView], redacted_fields: [...]}`（按 id 稳定排序，含 disabled）。运行状态不放在配置对象里，继续由 `GET /api/v1/drivers` 提供。

`GET /api/v1/config/drivers/{id}` 返回 `{model_version, etag, driver: DriverConfigView, resolved, redacted_fields: [...]}`，其中 `resolved` 为：

```json
{
  "transport": "tcp",
  "compiled": true,
  "selected_devices": ["d1", "d2"],
  "active_devices": ["d1"],
  "projected_devices": ["d1"],
  "projected_points": [
    { "point": "d1.temp", "source": "mapping", "pointer": "/drivers/s7_1/options/mappings/0" }
  ],
  "warnings": [
    { "code": "mapping_device_disabled", "pointer": "/drivers/s7_1/options/mappings/1/point", "message": "device d2 is disabled; mapping is inactive" }
  ]
}
```

- `selected_devices` 是 `devices` + `filter` 得到的配置选择范围（含 disabled）；`active_devices` 是其中 enabled 的子集；`projected_devices` 是实际进入协议投影的设备集合；`projected_points` 是实际投影点位。绑定型协议（Modbus/IEC104/IEC101/OPC UA）为 `source: "variable"`，`pointer` 指回变量声明位置（`/devices/{id}/variables/{var}`），并带编译后的协议 `address`（如 `unit 1 · holding_register@0 · ab_cd`、`CA 1 · IOA 16640 · TI 13`、`Devices/tank1/level`）与线型 `type`；映射型协议为 `source: "mapping"` 及对应 options pointer，`address`/`type` 由前端从映射行解析（D97）。
- `transport` 在无法解析或对应 face 未编译时为 `null`；`compiled` 表示当前 face 是否编入二进制。
- `resolved` 从 `persisted_plant` 计算（配置真相），运行期 overlay 状态不混入；当前状态仍看 `/api/v1/drivers`。C5 前，映射型驱动的 `projected_devices`/`projected_points` 必须如实反映 `persisted_plant` 的映射集合，不得用 `selected_devices` 冒充；若存在运行期 overlay，配置详情仍以持久化基线为准，运行期实际差异看 `/api/v1/drivers`。C5 后越界/悬空映射在保存期即被拒绝。

| 方法 | 路径 | 请求/响应要点 |
|---|---|---|
| GET | `/api/v1/config/drivers` | 列出配置（含 disabled） |
| POST | `/api/v1/config/drivers` | body `{id, protocol, enabled?, bind?, devices?, filter?, options?, description?}`；`id` 为 API 顶层字段（不属于 `DriverCfg`）；协议/transport/选项/mapping 严格校验后 201，返回统一写响应 + `driver` + `resolved`；重复 id 409 |
| GET | `/api/v1/config/drivers/{id}` | 配置详情 + `resolved` |
| PUT | `/api/v1/config/drivers/{id}` | 全量替换；`id` 可选，若带且不等于路径 → 422；返回统一写响应 + `driver` + `resolved` |
| PATCH | `/api/v1/config/drivers/{id}` | 仅接受 `{"enabled": bool}`；持久化并应用；启用前重新完整校验（bind/compiled/overlap），失败 422；返回统一写响应 + `driver` |
| DELETE | `/api/v1/config/drivers/{id}` | 停止实例并从配置移除；返回统一删除响应；不存在 404 |
| POST | `/api/v1/drivers/{id}/start\|stop\|reload` | 现有运行期命令，不修改配置；动态端口以响应 `bind` 为准 |

说明：

- `bind` 在启用驱动时必填；禁用驱动可暂不填，`PATCH enabled:true` 若仍无 bind 返回 422。TCP 的 `bind` 必须通过 `host:port` 语法校验（不实际 bind）；串口面的 `bind` 是设备路径，不能含冒号（`validate_serial_bind`）。
- `devices` 为空数组非法；省略/`null` 表示全部设备；`"*"` 表示全部设备；显式列表可含 disabled 设备（运行时惰性，保留配置引用并阻止删除该设备）。
- `options` 是协议专属对象，必须由对应驱动的纯解析器按 `GET /config/protocols` 的字段元数据严格校验；拼错的键、错误类型、非法枚举/范围均返回 422，不能静默默认或夹断。敏感字段规则见 §5.7。
- 未编译协议：`enabled: true` 创建/启用返回 422 `unsupported_feature`；`enabled: false` 可保存但返回 `protocol_not_compiled` warning，启用时必须先编译或改配置。
- 新增/删除/修改/启停驱动都会走 §4.4 的模型事务；MVP 全模型重建会中断全部协议连接，`:0` 端口可能变化。响应 `apply.drivers` 必须给出实际 `bind` 与状态；应用失败带 `rollback` 状态，前端展示后刷新 `/api/v1/drivers`。
- `PUT /api/v1/drivers/{id}` 是旧运行期 overlay：不写 YAML、不进 `persisted_plant`、可插入新 id；前端不得用它与 `/config/drivers` 混用。现有 `start` 对 `enabled:false` 实例返回 409 `driver_disabled`。

### 5.6 引用完整性与错误语义

| 场景 | 结果 |
|---|---|
| 新增重复类型/设备/驱动/变量 id | 409 `duplicate_id` |
| 删除仍被设备（含 disabled）引用的类型 | 409 `reference_conflict`，`references` 列出 device |
| 删除仍被任一驱动（含 disabled）的 `filter.types` 引用的类型 | 409 `reference_conflict`，列出 driver 和 pointer |
| 删除仍被实例 override（含 disabled）、`depends_on` 或任一驱动 mapping `point` 引用的变量 | 409 `reference_conflict`，列出引用路径 |
| 删除/更新变量后，任一驱动（含 disabled）的 `filter.groups` 悬空 | 409 `reference_conflict`，列出 driver 和 pointer |
| 删除被任一驱动（含 disabled）显式 `devices` 引用的设备 | 409 `reference_conflict`，列出 driver 和字段 |
| 删除被任一驱动（含 disabled）mapping `point` 引用的设备 | 409 `reference_conflict`，列出 driver 和 mapping pointer |
| 删除仅被通配/过滤器选中的设备 | 允许；返回 `warnings`（`device_unselected` + `driver_ids`） |
| 两个 enabled 驱动在同一协议面选中同一设备 | 409 `overlap_conflict`（disabled 驱动不参与重叠，但仍做引用检查） |
| 驱动 `filter.types`/`filter.groups` 指向未知类型/组 | 422 `validation_error`，pointer 指向 filter 字段 |
| mapping `point` 不存在，或设备不在该驱动的配置选择范围内 | 422 `validation_error`，pointer 指向 `.../point` |
| mapping `point` 指向选择范围内的 disabled 设备 | 允许保存；`resolved.warnings` 返回 `mapping_device_disabled`，运行时惰性不投影 |
| 启用驱动引用未编译协议 face | 422 `unsupported_feature`；disabled 保存返回 `protocol_not_compiled` warning |
| `transport` 不支持、串口/TCP bind 形态错误、非法 options/枚举 | 422 `invalid_transport` / `invalid_bind` / `validation_error` |
| 写回秘密 `"***"` 无法唯一定位原值 | 422 `secret_placeholder_unresolved` |
| `If-Match` 缺失/不匹配 | 428 `precondition_required` / 409 `model_version_conflict`；优先于资源校验 |
| 磁盘 plant 被外部修改 | 409 `external_change_detected`，要求先 `/config/reload` |
| 校验或落盘失败 | 不修改磁盘/模型/版本，发布 `config_rejected` |
| 应用失败 | 500 `apply_failed` + `rollback`；尝试恢复 YAML/脚本，驱动可能重建且 `:0` 端口可能变化；回滚失败时受影响驱动标 `Failed` |

### 5.7 秘密字段脱敏与保留

需要作为**秘密值**处理的字段：

- OPC UA `options.users[].password`；
- DLMS `options.password`、`options.encryption_key`、`options.authentication_key`；
- DL/T 645 `options.password`；
- 未来协议能力表中声明 `secret: true` 的字段（同义 `password`/`secret`/`token`/`api_key` 等）。

OPC UA `options.certificate` 与 `options.private_key` 在当前代码中是**文件系统路径**（`OpcuaSecurity.private_key: Option<PathBuf>`），不是密钥正文，因此不按秘密值替换为 `"***"`，也不进入 `redacted_fields`。服务端不得读取或返回这些文件的内容；若未来 schema 支持内联 PEM 私钥正文，再将其标为 `secret: true`。

- 返回 `PlantFile` 或 `DriverCfg.options` 的接口（`GET /config/plant`、`GET /config/drivers`、`GET /config/drivers/{id}`，以及包含 `driver`/`plant` 的写响应）必须包含 `redacted_fields`：数组元素是**相对响应体根**的 RFC 6901 JSON Pointer（列表如 `/drivers/0/options/password`，详情如 `/driver/options/users/0/password`，plant 如 `/plant/drivers/d1/options/password`）。秘密值返回 `"***"`；不返回明文，不写入日志/错误消息。
- 写请求中的 `"***"` 表示保留持久化基线中的当前值：标量按相同路径恢复；OPC UA `users` 数组按 `username` 唯一匹配恢复，不能唯一匹配时返回 422 `secret_placeholder_unresolved`，绝不猜测到错误账号；如果新字段写 `"***"` 而基线没有旧值，同样返回 422。
- 新建配置中的秘密字段必须提供真实值，或省略以使用协议默认值（若协议允许）；界面中的密码输入框不自动回填真实值，只显示“已配置/未配置”。
- `GET /config/plant` 的导出在导出时脱敏；它不能作为可直接运行的完整备份。导入脱敏 JSON 时 `"***"` 只能保留已有秘密，不能凭空生成秘密。
- ETag 只包含 `boot_id` 与 `model_version`，不含秘密；校验错误对秘密字段只报告格式/指针，不回显值。

### 5.8 请求示例

以下示例按顺序执行。前置条件：`scripts/meter.lua` 已存在于 `scripts_root`（MVP 不提供在线 Lua 编辑；可预先从模板复制）。若缺失，服务端按 §4.3 返回 422 `invalid_script`。示例中的 ETag 为不透明值示例，实际值以响应为准。

1）创建设备类型 `meter`：

```http
POST /api/v1/config/device-types
Content-Type: application/json
If-Match: "b7f3:6"

{
  "id": "meter",
  "description": "电表",
  "default_script": "meter.lua",
  "variables": [
    {
      "id": "voltage",
      "type": "f32",
      "kind": "measurement",
      "access": "R",
      "owner": "source",
      "unit": "V",
      "range": [0, 500],
      "source": { "sine": { "amplitude": 5, "period_s": 60, "offset": 220 } },
      "bindings": { "modbus": { "kind": "holding_register" } }
    },
    {
      "id": "energy",
      "type": "f64",
      "kind": "measurement",
      "access": "R",
      "owner": "script"
    }
  ],
  "bindings": {
    "modbus": { "blocks": { "holding_register": { "base": 0, "size": 16 } } }
  }
}
```

成功为 201，返回统一写响应及 `device_type`（`model_version: 7`、`etag: "b7f3:7"`）。

2）从 `meter` 派生 `meter1` 并复制脚本：

```http
POST /api/v1/config/devices
Content-Type: application/json
If-Match: "b7f3:7"

{
  "id": "meter1",
  "type": "meter",
  "name": "1 号电表",
  "script": "meter1.lua",
  "copy_script": true,
  "bindings": { "modbus": { "unit_id": 2 } }
}
```

`copy_script: true` 会把类型默认脚本复制到 `scripts_root/meter1.lua`；成功为 201，响应含 `device`、`allocated_bindings`、`apply`、`warnings`，并产生新 ETag（示例为 `"b7f3:8"`）。若 `meter1` 已存在，返回 409 `duplicate_id`；若目标脚本已存在且未指定 `overwrite_script: true`，返回 409 `script_exists`。

3）为 `meter1` 创建 DL/T 645 驱动（字段以 `GET /config/protocols` 为准；DI 示例来自 2007 表）：

```http
POST /api/v1/config/drivers
Content-Type: application/json
If-Match: "b7f3:8"

{
  "id": "dlt645_bench",
  "protocol": "dlt645",
  "enabled": true,
  "bind": "127.0.0.1:2404",
  "devices": ["meter1"],
  "options": {
    "station": "111111111111",
    "password": "04000000",
    "mappings": [
      { "point": "meter1.voltage", "di": "02010100" },
      { "point": "meter1.energy", "di": "00010000" }
    ]
  }
}
```

成功为 201，响应含 `driver`、`resolved`、`apply`（`apply.drivers` 返回实际 `bind`）与 `warnings`，并产生新 ETag（示例为 `"b7f3:9"`）。

4）校验失败示例（服务端不改磁盘/模型，版本号和 ETag 不变）：

```http
POST /api/v1/config/drivers
Content-Type: application/json
If-Match: "b7f3:9"

{
  "id": "bad645",
  "protocol": "dlt645",
  "bind": "127.0.0.1:2405",
  "devices": ["meter1"],
  "options": {
    "mappings": [{ "point": "meter1.energy", "di": "000100FF" }]
  }
}
```

响应：

```json
{
  "error": "validation failed",
  "code": "validation_error",
  "details": [
    { "pointer": "/drivers/bad645/options/mappings/0/di", "message": "unsupported DI 000100FF" }
  ]
}
```

`GET /api/v1/config/drivers/dlt645_bench` 的秘密字段脱敏示例：`options.password` 返回 `"***"`，且 `redacted_fields` 包含 `/driver/options/password`；写回 `"***"` 会保留原值。

## 6. 前端设计

### 6.1 形态、资源与构建

采用**内嵌零构建控制台**：

```text
crates/simulator/web/
  index.html          # 应用壳，无构建步骤
  app.js              # 原生 ES module：hash 路由、API client、SSE、视图
  app.css             # 样式，全部本地资源
```

- `rest` feature 下由 `crates/simulator/src/web.rs`（或 `rest.rs` 的 `web` 子模块）通过 `include_str!` 提供：
  - `GET /` → `index.html`（`text/html; charset=utf-8`）
  - `GET /assets/app.js`、`GET /assets/app.css` → 对应静态资源；
  - 静态路由在 `rest` feature 编译时注册，处理函数读取当前模型的 `rest.enable_web`：为 false 时返回 404，为 true 时返回页面；因此 `PUT /config/plant` 修改 `enable_web` 后下一次请求即生效。
- `rest.enabled=false`：现有语义不变，整个 REST 不启动；`rest` feature 关闭时没有页面和 REST API。
- 不新增 npm、打包器、CDN、外链字体或第三方脚本；不新增运行时 crate 依赖。`index.html` 引用同源 `/assets/app.js` 和 `/assets/app.css`。
- 页面响应可加基础安全头：`Content-Security-Policy: default-src 'self'; connect-src 'self'; img-src 'self' data:`，不读取第三方资源。
- 浏览器基线：现代 Chromium/Firefox/Safari，支持 ES2020、`fetch`、`EventSource`；不兼容 IE。
- Hash 路由（`#/overview` 等）避免对静态服务增加 SPA fallback；刷新后仍定位到当前视图。

### 6.2 信息架构与布局

```text
┌─ 页头：simulator-v2 · plant id/name · model_version · ready 指示灯 · SSE 状态 · features chips ─┐
│  [总览] [设备] [设备类型] [协议从站] [实时数据] [配置/事件]       刷新 / 搜索 / 连接帮助        │
│                                                                                                  │
│  当前视图（hash 路由）                                                                            │
│  #/overview  #/devices  #/devices/:id  #/types  #/types/:type  #/drivers  #/drivers/:id         │
│  #/live  #/config                                                                                │
└──────────────────────────────────────────────────────────────────────────────────────────────────┘
```

- 桌面优先的响应式布局；窄屏折叠导航，表格横向滚动或转为卡片。浅色工业控制台风格即可，不引入设计系统。
- 页头状态：
  - `ready` 来自 `/readyz`（503 也解释为模型已加载但驱动未就绪）；
  - `model_version` 来自 `/config/status` 或任意成功响应；`etag` 来自 `/config/status`、配置 GET 响应或成功写响应，发生重连/冲突时以 `/config/status` 为准，不自行拼接；
  - `features` 来自 `/api/v1/features`；
  - SSE 状态由事件流连接/重连状态驱动；断线时显示降级。
- 页面启动时并行请求（不新增聚合端点，减少服务端面）：
  - `GET /api/v1/config/status`（含 `etag`）、`GET /api/v1/features`、`GET /api/v1/model`；
  - 按当前页面需要加载 `/api/v1/config/plant`、`/config/device-types`、`/config/devices`、`/config/drivers`、`/config/protocols`、`/config/scripts`；
  - `GET /api/v1/values` + `EventSource /api/v1/values/stream`；
  - `EventSource /api/v1/events/stream`。

### 6.3 页面一：总览（`#/overview`）

内容：

1. **Plant 摘要**：`plant.id/name/description`、`model_version`、仿真 `tick_ms/clock/time_scale`、`sim_time_s`、`epoch_ms`、`ready`、驱动数量、设备数量。
2. **驱动运行表**（来自 `GET /api/v1/drivers`）：id、protocol/transport、配置 `enabled`、运行 `state`、实际 `bind`、设备数、点数、`last_error`、`apply_mode`；提供快捷 `stop`/`start`/`reload` 和跳转驱动详情入口。
3. **实时质量概览**：从 `/api/v1/values` 初始帧和 SSE 统计 `Bad`/`Uncertain` 点位，列出设备、点位、`quality_reason`、最后时标。**不展示**不存在的设备级 degraded 字段。
4. **运行事件**：订阅 `/api/v1/events/stream`，在页面内存 ring（例如最近 200 条）显示 `driver_started/stopped/failed`、`config_applied/rejected` 的时间、driver、message；不写磁盘、不做历史。

布局（2026-12-17 定稿）：驱动运行表整宽在上，**实时质量**与**运行事件**以 `.overview-pair` 两列等宽等高（`align-items: stretch`）并排在下方，≤1180px 退化为单列；卡片内滚动区 `flex: 1`，两栏底部对齐不留空白。

原设计的第 5 项**快捷入口已删除**：页面头部已有「新建从站」，各面板页眉也各带「全部从站 ›」「实时数据 ›」「配置与事件 ›」跳转，独立入口卡与之重复，且删除后底部会留下空白，故一并重排。

### 6.4 页面二：设备（`#/devices` 与 `#/devices/:id`）

#### 设备列表

每行/卡片显示：`id`、`name`、`type`、`enabled`、`script`、生效 `tick_ms`、变量数、`selected_by_drivers`、`mapped_by_drivers`、当前质量摘要（从值快照派生）。支持按类型、启用状态和文本搜索。

操作：

- **新建**：选择已有的 `device_types` 类型；填写 `id`、资产元数据、`script`（从 `/config/scripts` 选择，或勾选 `copy_script`；勾选后 `script` 为空或固定为 `<id>.lua`）、`params`（标量键值对）、`overrides`（变量级覆盖）、`bindings`（协议 JSON/结构化子表单）；协议地址未填时展示服务端 `allocated_bindings`；
- **克隆**：以选中设备预填新建表单，生成新 id，可选复制脚本；
- **启用/禁用**：`PATCH /api/v1/config/devices/{id}`（带 `If-Match`，目标语义依赖 C1）；确认框提示会全模型重建、协议连接中断；禁用后清除该设备实时值；
- **删除**：二次确认；若服务端返回 409，展示 `references` 和修复路径（disabled 驱动引用也阻止删除；仅通配/过滤器选中时显示 warning）；
- **打开详情**。

#### 设备详情

按锚点/分页组织：

1. **概览**：元数据、`enabled`、`tick_ms`、脚本、`params`、Lua 覆盖项（`mem_limit_mb/hook_instr_limit/callback_timeout_ms/fail_threshold/watch`，可折叠高级区）。
2. **变量与点位**：直接使用接口返回的 `effective_variables` 展示合并后的有效变量：`id/type/kind/access/owner/unit/range/default/interval_ms/source/script_override/script_writable/description/origin`，标记“类型默认 / 实例 override”。提供实例 override 编辑（不允许改变量 id）；每个变量可跳到类型定义。
3. **实时值**：`GET /api/v1/devices/{id}/values` + SSE 更新；列值、quality、quality_reason、source_ts、server_ts；仅对 `owner=client && access=RW` 且 `enabled=true` 显示写值入口，提交 `PUT /api/v1/values/{device}/{variable}`，展示服务端 ack 和错误；禁用设备不展示陈旧值。
4. **协议绑定与归属**：分别展示 `selected_by_drivers`（配置选择范围，含 disabled 驱动）与 `mapped_by_drivers`（显式映射到该设备的 pointer）；`bindings` 原始结构按协议折叠。不得把 `selected_by_drivers` 等同于实际投影；可跳转编辑驱动。
5. **脚本**：显示 `script`、类型默认脚本、文件是否存在；`POST /api/v1/devices/{id}/reload`，可勾选 `reset_state`（默认 false）；显示返回的 `recovered`。MVP 只做列表/选择/重载，不做 Lua 在线编辑。

### 6.5 页面三：设备类型（`#/types` 与 `#/types/:type`）

- **类型列表**：`id`、`description`、变量数、默认脚本、`instance_count`、默认 binding 键。支持新建、编辑、删除；被设备实例或任一驱动 `filter.types` 引用时删除按钮禁用并显示 `used_by_devices`/`used_by_drivers`。
- **类型详情**：
  - 基本信息、`default_script`、默认 `bindings`；
  - 变量表：`id/type/kind/access/owner/unit/range/default/source/interval_ms/script_*`；支持新增、编辑、删除变量；
  - 变量编辑表单实时提示 owner/access/source 约束（与服务端校验一致），保存后展示 422 JSON Pointer；
  - 顶部显示“影响 N 个实例”；删除变量若被实例 override、`depends_on`、驱动映射或 `filter.groups` 引用，显示 409 引用列表。
  - 新建/编辑类型时，`default_script` 只能从 `/config/scripts` 选择或留空；不存在的脚本在 C2 校验后返回 422 `invalid_script`。
- **模板库**：MVP 中 `types/` 仍由现有 CLI `new-device` 与文件管理；控制台可为新建设备/类型提供已有脚本选择提示。模板库的在线导入/管理列 Phase 2（§9.2、§11）。

### 6.6 页面四：协议从站（`#/drivers` 与 `#/drivers/:id`）

#### 驱动列表

每行显示：`id`、协议 + transport 徽标（由能力表 `default_transport` 与 `options.transport` 得出）、配置 `enabled`、运行 `state`、实际 `bind`、设备数、点数、`last_error`、`apply_mode`。操作：

- **启用开关**（持久化）：`PATCH /api/v1/config/drivers/{id}`；
- **运行期控制**：`stop`/`start`/`reload`（现有端点；仅 enabled 且状态符合时可 start/stop）；
- **编辑**：`PUT /api/v1/config/drivers/{id}`；
- **删除**：`DELETE /api/v1/config/drivers/{id}`，确认框显示将停止并删除该配置；
- **新建从站**。

#### 驱动新建/编辑表单

由 `GET /api/v1/config/protocols` 驱动，避免前端复制协议规则：

1. **基本信息**：`id`（创建后不可改）、`enabled`、`description`；
2. **协议与 transport**：`protocol` 下拉按能力表列出协议和 face；`compiled=false` 的 face 不可启用（仍可保存 disabled 配置并显示 warning，表单退化为原始 JSON）。多 face 协议把所选 face 的 `transport` 写入 `options.transport`，单 face 协议不写该键；
3. **地址**：按能力表 `bind.fields` 渲染一个或多个地址输入（TCP `host:port` 或串口设备路径）；`options` 中的串口字段由能力表默认值填充（如 DL/T645 2400 8E1、PPI 9600 8E1、Modbus RTU 9600 8N1）；TCP face 不显示串口字段（服务端会拒绝）；
4. **设备选择**：模式“全部设备（缺省/`*`，含 disabled 但运行时惰性）/ 显式设备 / 类型过滤 / 组过滤”；显式列表用设备多选；在客户端预检同协议面 enabled 驱动重叠，最终以服务端 409/422 为准；
5. **协议 options / 映射**：
   - 能力表声明的普通字段渲染成输入控件；
   - `mappings`/`tags`/`assemblies`/`assembly_points` 等标准数组用表格编辑器，`mapping.point_paths` 指向的字段提供设备变量自动补全；
   - `objects`（DLMS）、`channels`（PMU）等嵌套结构用带格式校验的 JSON 编辑器 + 示例模板；所有内容最终由服务端协议解析器校验；
   - 保留高级 JSON 编辑视图，保留能力表未声明但配置中已有的键，避免编辑时丢数据；保存前显示即将发生的全模型重建和连接中断提示；
   - `secret: true` 字段使用 password 输入，GET 显示 `"***"` 或“已配置”，未修改时提交 `"***"` 保留原值；`certificate`/`private_key` 是路径字段，按普通文本存储，不显示文件内容；
6. **保存结果**：显示新 `model_version`、`etag`、`apply` 报告、每个驱动的实际 `bind`、`resolved` 与 `warnings`；若 `restart_required`，显示需要重启的字段和原因；若失败，显示 422 pointer 或 500 `apply_failed` + `rollback` 状态；刷新 `/api/v1/drivers` 与 `/api/v1/config/drivers`。

#### 驱动详情

- 运行状态（state/bind/devices/points/last_error）；
- 配置选择、协议 options/映射；分别展示 `resolved.selected_devices`、`resolved.active_devices`、`resolved.projected_devices` 与 `resolved.projected_points`，明确 selected 不等于 projected；
- 运行控制按钮；
- 展示该驱动关联的设备列表和点位映射预览；`resolved.warnings` 中 `mapping_device_disabled` 等惰性原因直接呈现；缺失/越界点位由服务端校验给出 422 pointer。

### 6.7 页面五：实时数据（`#/live`）

- 数据源：`GET /api/v1/values` 首帧 + `GET /api/v1/values/stream` SSE（事件名 `values`，固定 200 ms）。
- 表格按设备分组：`device.variable`、值、quality、quality_reason、`source_ts`、`server_ts`；支持按设备/类型/owner/文本过滤，支持暂停/恢复 UI 重绘。
- SSE 帧结构为 `{model_version, sim_time_s, epoch_ms, devices: {device: {variable: DataValue}}}`；前端只更新变化单元格，不在 200 ms 重建整表。
- 显式标注“实时 only，无历史/趋势”；断流时标红并显示最后帧时间。
- 写值：仅 `client/RW` 点位显示；提交前按变量类型和 `range` 做基本客户端校验，服务端返回值为准；显示 403/400/409/503 错误。
- SSE 帧没有 ETag/boot_id。当 SSE 中的 `model_version` 与页面不一致时，先调用 `GET /api/v1/config/status` 取新 `etag`，再刷新配置/设备列表；不继续显示已删除或已禁用设备的旧值。

### 6.8 页面六：配置与事件（`#/config`）

- **事件流**：`/api/v1/events/stream` 的事件表（时间、event、driver、message、model_version），可暂停/清空，仅页面内存；
- **配置快照/导入**：
  - 显示 `model_version`、`etag`、`redacted_fields`，以及 `GET /api/v1/config/plant` 的 `plant` 摘要/查看；
  - 下载 `plant` 的脱敏 JSON（PlantFile）；提供高级导入 textarea/文件选择，解析后发送 `PUT /api/v1/config/plant`（body 为 PlantFile，带 `If-Match`）；确认框提示“整份替换、全模型重建、YAML 注释丢失、`"***"` 保留已有秘密/新秘密必须填写、应用失败可能重建驱动且动态端口变化”；
  - 422/409 时分项展示 `details[].pointer`；
- **外部编辑同步**：提供 `POST /api/v1/config/reload`（读取磁盘外部修改，不需要 If-Match），提示会递增版本、刷新 ETag、重建驱动并在 `warnings` 报告被丢弃的运行期 overlay；
- **已知限制与安全提示**：非回环 `rest.bind` 时显示醒目“无鉴权”警告；`copy_script` 会创建/覆盖脚本文件，必须走服务端路径安全校验；说明无历史/趋势、无日志 tail、设备 degraded 未单独暴露；展示 `rest.enable_web` 状态。

### 6.9 前端状态、并发与降级

```text
启动
  ├─ 并行拉取 features / model / config/status（权威 etag） / 当前页面资源
  ├─ 打开 EventSource: /api/v1/values/stream + /api/v1/events/stream
  └─ 保存全局 model_version + etag（以后端响应为准）

用户保存
  ├─ 写请求带 If-Match: "<etag>"
  ├─ 200/201 → 用响应更新 model_version/etag，刷新相关集合与 /api/v1/drivers
  ├─ 409 model_version_conflict → 拉取 /config/status 与最新配置，显示冲突提示，不静默重试
  ├─ 409 external_change_detected → 提示先 /config/reload 再编辑
  ├─ 422 validation_error → 按 details[].pointer 定位字段/映射行
  ├─ 500 apply_failed → 显示 rollback: restored|failed，刷新 /api/v1/drivers 与配置
  └─ 5xx/网络错误 → 顶部 alert 横幅，保留未保存表单内容

SSE runtime
  ├─ config_applied / config_rejected → 刷新 /config/status 取 model_version+etag，更新事件/驱动状态
  └─ driver_started / stopped / failed → 刷新驱动行

SSE values
  └─ model_version 变化 → 刷新 /config/status 取新 etag，刷新配置/设备列表
```

- `EventSource` 自动断线后由自定义 exponential backoff（1/2/4/8s，最大 30s）重连；期间可用 2s 轮询 `GET /api/v1/values` 和 `/api/v1/config/status` 降级，恢复 SSE 后停止轮询并显示状态。
- 每次 SSE 重连后都调用一次 `/config/status`：SSE 本身不携带 `boot_id`/ETag，不能只比较本地记忆的 `model_version` 判断是否跨进程重启。
- 表单保存期间禁用同一资源的重复提交；不实现多用户协同编辑（无 auth）。
- 前端不把 `etag`、真实秘密值或未保存配置写入 `localStorage`；仅可在 sessionStorage 保存非敏感 UI 过滤条件。

### 6.10 协议表单的边界策略

为控制实现复杂度并避免前端与协议实现漂移：

- 服务端 `GET /api/v1/config/protocols` 返回 §5.2 定义的**结构描述**（`faces[].transport`/`feature`/`compiled`、`bind.fields`、`options` 字段类型/默认值/范围/枚举/secret、`mapping.mode`/`point_paths`），不把协议规则复制到 JS；
- 通用字段由 `OptionField` 生成表单；`mapping.point_paths` 驱动点位自动补全；`type: "array"` 且有 `item_fields` 的用表格编辑器；`type: "json"` 或未声明字段用保留原始键的 JSON 编辑器；
- `secret: true` 用 password 控件；`compiled: false` 的协议/face 不可启用；保存永远由服务端校验，客户端只做即时形状提示，不把客户端校验当安全边界；
- 对现有配置中不常见的协议 options，优先保证“可查看、可编辑 JSON、可发现错误”，不为了 UI 简化而删减协议能力，也不静默丢弃客户端不认识的键。

### 6.11 可用性与安全

- 颜色不是唯一状态载体：同时显示 `Running/Stopped/Failed`、`enabled`、quality 文本；错误摘要使用 `role="alert"`。
- 表格/表单支持键盘操作和 label 关联；模态框 Esc 关闭并把焦点还给触发按钮；破坏性操作二次确认并显示目标 id/type、影响设备/实例数和引用列表。
- 默认 `rest.bind=127.0.0.1:8080`；若发现非回环地址，页面顶部常驻警告“控制台无鉴权且可修改配置/脚本路径，请置于带 TLS/鉴权的反向代理后”。MVP 不实现认证（architecture §2.2 非目标）；无鉴权时不得默认暴露到非回环网络。
- 页面只请求同源相对路径；不启用 CORS；不回显服务端错误中的秘密；导入配置时显示 `redacted_fields` 和 `"***"` 占位提示；不提供任意路径读写或脚本执行入口，`copy_script` 仅走服务端固定目标 `scripts_root/<id>.lua`。
- 不渲染用户提供的 HTML；所有文本用 `textContent`/安全模板转义，避免 XSS（配置中的 description/name 等字段来自文件或 API）。

## 7. 目标覆盖矩阵

| 目标/功能 | 后端能力 | 前端入口 | 验收要点 |
|---|---|---|---|
| 设备类型模板（变量/默认脚本/默认绑定） | `/config/device-types` + variables CRUD（C2/C8） | 设备类型页 | 创建/更新/删除；被设备或 `filter.types`（含 disabled 驱动）引用时 409 |
| 设备实例（资产、脚本、参数、覆盖、绑定、启用） | `/config/devices` CRUD + PATCH enabled（C1） | 设备列表/详情 | 一个类型派生多个实例；disabled 不 tick/不投影/不暴露陈旧值；PATCH 带 If-Match |
| 点位与仿真关系 | owner/access/source 校验 + 点位展示/写值限制 | 变量表、实时页 | source/script 不可写，client/RW 可写，quality/时标可见 |
| 每设备 Lua 与脚本重载 | `script` 字段、现有 `POST /devices/{id}/reload`、`/config/scripts` | 设备详情 | 重载成功/失败/恢复可见，不丢模型定义 |
| 类型化数据模型 | `DataValue` + `/api/v1/values` + SSE | 实时页、设备详情 | 值/质量/原因/双时标完整展示 |
| 协议面与驱动可控 | `/features`、`/config/protocols`、驱动 CRUD、纯校验（C3/C8） | 驱动表单、页头 chips | 未编译协议不可启用；transport/bind/options 严格校验且无端口副作用 |
| 协议投影与设备关联 | `devices/filter` + 各协议 bindings/options mapping（C5） | 驱动详情、设备绑定 | `selected_devices`/`projected_points` 区分；越界映射 422；disabled 惰性；同面重叠 409 |
| 从站启用/禁用/运行/删除 | `/config/drivers` PATCH/DELETE + 现有 start/stop/reload | 驱动列表/详情 | 持久化禁用、运行期停止不改变 enabled、删除停实例 |
| 实时观测与事件 | `/values/stream`、`/events/stream`、`/metrics`、`/config/status` | 总览、实时、配置/事件 | SSE 重连/降级；model_version 变化时经 `/config/status` 刷新 etag；无历史入口 |
| 配置可靠性与安全 | 持久化基线、boot ETag、原子写、脚本事务、rollback、脱敏、引用保护（C4/C6/C7） | 全局错误/冲突流程 | 校验失败无副作用；应用失败报告 rollback 与端口变化；秘密不泄漏；版本冲突可见 |
| 前端开工契约 | 冻结的 `/config/*` DTO 与 `GET /config/protocols` 能力表（C8） | 全部页面 | `tests/config_crud_e2e.rs`/`web_e2e.rs` 锁定字段；前端无需猜测后端形状 |
| 模板库（`types/`） | 现有 CLI `new-device` + 文件模板（MVP 不新增线上模板管理） | 设备/类型创建提示 | 复制脚本与地址分配复用现有逻辑；Phase 2 再开放模板管理 |

## 8. 决策建议与默认值

### 8.1 建议新增/修订的决策（实施前写入 `docs/decisions.md`）

| 编号 | 建议决策 | 理由与边界 |
|---|---|---|
| **D89** | 新增 `/api/v1/config/*` 持久化模型配置 API：设备类型/变量/设备/驱动的 CRUD、整份 plant JSON 导入导出、`persisted_plant` 持久化基线、`boot_id:model_version` ETag 乐观锁、引用保护、脱敏、纯候选校验、原子 YAML 落盘和事务式应用；**取代 D28 中“不在 REST 做模型 CRUD”的绝对禁止**，保留 `/config/reload` 作为外部编辑入口 | 解决只能手改 YAML 的瓶颈；不改现有运行期 `/values`、`/drivers`、`/devices` 的语义。校验失败无副作用；应用失败返回 `rollback`，不承诺零中断。现有 `PUT /drivers/{id}` 只作为运行期 overlay，不进入持久化基线 |
| **D90** | 激活 `rest.enable_web`，由 `rest` feature 内嵌零构建控制台（`/` + `/assets/*`）；不启用时不返回页面但保留 API；不新增依赖或构建链；无鉴权边界沿用 architecture §2.2，默认回环，非回环必须由反向代理加 TLS/鉴权 | 修订 D62 的“页面不做/字段无效”。保持 feature 裁剪：只有 `rest` 也能编译和提供页面；页面和配置 API 的路径安全不能依赖前端校验 |
| **D91** | 明确从站四类动作：配置 `enabled` 持久化；现有 `start/stop/reload` 是运行期且不写文件；`DELETE /config/drivers/{id}` 停止并删除；配置写统一事务应用。MVP 配置应用走现有 `apply_model` 全量重建并返回实际 bind 与 `rollback` 状态，后续再优化按驱增量重建 | 避免把“暂停一次”和“永久禁用”混淆；避免删除留下孤儿实例；向前端暴露连接中断、动态端口变化和回滚失败 |
| **D92** | 驱动选项校验拆成**无副作用的 `validate_config`** 与运行期 `bind`/`start`；`simulator check`、`/config/validate` 和配置保存共用纯校验，禁止在校验期创建 TCP listener 或打开串口；`GET /config/protocols` 从同一描述源生成；修正 D84 中“构造函数不开 socket”的错误表述 | 当前 `driver_modbus.rs`、`driver_opcua.rs`、`iec104/server.rs` 的 `bind()` 会 `TcpListener::bind`；运行中配置 API 若复用 `validate_driver_configs` 会把合法端口误报为占用。非法选项/枚举必须 422，而不是静默默认；C3 必做 |
| **D93** | 设备 `enabled: false` 具有运行期语义：不执行 source/Lua（不执行 `on_init`/`on_tick`）、不进入 snapshot/协议投影、写请求返回 `DeviceDisabled`；所有协议（含映射型）以 `devices/filter` 为配置选择范围，运行时只投影 enabled 设备；mapping `point` 必须在选择范围内、指向存在的变量，disabled 设备映射保留为惰性引用；API 区分 `selected_devices`/`projected_devices`/`projected_points` | 修正当前 disabled 仍 tick、映射型协议忽略 selected 的代码事实；确保禁用/启用设备不需要重写驱动映射。C1/C5 先实现 |
| **D94** | 配置校验与文件安全统一为纯校验流水线：覆盖 schema 等价约束、未使用类型和 disabled 设备、source 纯编译、Lua dry-run、脚本/路径根安全；`scripts_root`/`types_root` 必须相对且规范化在 plant 目录内，拒绝 symlink 逃逸；`copy_script`/覆盖脚本与 plant 写入同一事务，失败恢复或删除，覆盖共享脚本给出 warning | 当前 `validate_plant_file` 仅查非空、`simulator check` 可接受坏 source/空类型/绝对路径；`LuaRuntime::new` 会执行 `on_init`，不能用于校验。C2/C6 必做 |

### 8.2 推荐默认值（评审后冻结）

1. **命名空间**：推荐 `/api/v1/config/*`；不改现有 `/api/v1/devices`、`/api/v1/drivers` 的写语义。
2. **版本锁**：所有配置 CRUD 写强制 `If-Match: "<boot_id:model_version>"`（缺失 428、冲突 409）；`etag` 字段值为 `b7f3:8`（不带外层引号字符），`ETag` 头/`If-Match` 为 `"b7f3:8"`，前端不得用裸 `model_version` 构造。
3. **不可变字段**：设备 `id`/`type`、类型变量 `id`、驱动 `id` 在更新时不可变；更换先删除重建或使用专门迁移接口（MVP 不提供）。
4. **删除策略**：默认严格 409 + 引用列表，不提供隐式级联；disabled 驱动和 `filter.types`/`filter.groups` 也参与引用检查；`?force=true` 不纳入 MVP。
5. **在线脚本编辑**：MVP 只做脚本列表/选择/重载与 `copy_script`/`overwrite_script`；在线编辑 Lua 需要额外的大小限制、路径防御、dry-run、回滚和审计，列 Phase 2。
6. **映射严格度**：所有协议在配置 API 和 `simulator check` 中统一执行选择范围校验：mapping `point` 必须指向选择范围内存在的变量；disabled 设备在范围内的映射保留但不投影；运行期保留防御性容错，不允许作为配置正确性的依赖。C5 统一实现并调整依赖旧容错的测试/夹具。
7. **应用策略**：MVP 配置 CRUD 统一全模型重建；失败返回 500 `apply_failed` + `rollback`，`:0` 端口可能变化；按驱动增量重建列 Phase 2。
8. **模板库**：继续使用 `types/` 和 `simulator new-device` 的现有机制；控制台不新增模板 CRUD，列为 Phase 2。
9. **日志/设备 degraded**：不伪造 UI；日志 tail 和设备级 degraded 查询列 Phase 2。
10. **秘密策略**：`password`/`encryption_key`/`authentication_key` 等秘密值脱敏并以 `"***"` 保留；OPC UA `certificate`/`private_key` 是路径，返回路径但不读取文件内容。
11. **无认证边界**：MVP 不实现认证；默认 `rest.bind=127.0.0.1:8080`，非回环暴露必须由部署方提供 TLS/鉴权反向代理，控制台常驻警告。
12. **前端开工顺序**：T7.5/T7.6 只依赖 T7.4（C8 REST 契约冻结）；契约冻结前不写前端，冻结后后端不得无声改字段，变更须同步 e2e/文档。

## 9. 实施计划（建议 M7）

### 9.1 必须先改/同步完成的代码前置项（C1–C7）

这些不是文档承诺，而是配置 API/前端可如实工作的代码条件。未完成前不得在前端或验收中宣称对应能力已经成立。

| 项 | 目标与根因 | 文件落点 | 验收 |
|---|---|---|---|
| **C1** | 真正实现设备 `enabled` 运行期语义：disabled 设备不执行 source，运行期不加载执行 Lua 回调（不执行 `on_init`/`on_tick`），不进入 snapshot；REST 写返回 `DeviceDisabled`，协议侧拒绝/异常；启用后恢复 | `crates/sim-core/src/{runtime.rs,scheduler.rs}`、`crates/sim-lua/src/runtime.rs`、`crates/simulator/src/simulation.rs` | 测试断言 disabled 设备无 source/Lua tick、无 `on_init`、不在 snapshot/values；启用后出现；写返回 `DeviceDisabled` |
| **C2** | 统一纯配置校验：schema 等价约束、所有类型（含未使用）与所有设备（含 disabled）的 owner/access/source、`default_script` 存在性、所有 source 的 `CompiledSource::compile`、Lua dry-run、`rest.bind` 与 `log` 枚举、结构化 `{pointer,message}`；`simulator check` 与 `/config/validate` 同源 | `crates/sim-core/src/{validate.rs,model.rs,source.rs}`、`crates/sim-lua/src/runtime.rs`、`crates/simulator/src/main.rs`、新纯校验模块 | 坏 `period_s:0`、`precision:200`、非法 `log.level/format`、空类型/空 plant、坏 `rest.bind` 在 check 与 API 都失败且 pointer 一致；校验不执行 `on_init`、不构造 `Runtime` |
| **C3** | 拆分驱动纯 `validate_config` 与 `bind`/`start`；校验不创建 TCP listener/串口；严格校验类型/范围/枚举/face 专属键，不静默默认或夹断；`GET /config/protocols` 由同一字段描述/解析器生成 | `crates/simulator/src/{driver.rs,manager.rs,driver_modbus.rs,driver_opcua.rs,driver_rtu.rs,iec104/server.rs,iec101/server.rs,s7/server.rs,s7ppi/server.rs,eip/server.rs,melsec/server.rs,fins/server.rs,dlms/server.rs,dlt645/server.rs,pmu/server.rs}` | 端口已占用时纯校验仍通过而启动失败；非法枚举（`cpu_state`/`frame`/`word_order`/`authentication`/`security` 等）返回 422；`simulator check` 与 API 一致 |
| **C4** | 持久化基线与版本：引入 `persisted_plant` + 文件指纹；现有 `PUT /api/v1/drivers/{id}` 仅运行期 overlay，不更新基线；ETag 使用 `boot_id:model_version`；`GET /config/status` 返回 `etag`；`POST /config/reload` 同步基线与指纹；ConfigService 同时负责秘密脱敏与 `"***"` 写回保留 | `crates/simulator/src/{manager.rs,rest.rs}`、新增 `config_service`/`plant_store` | 运行期 PUT 不写 YAML/不入基线，保存/重载返回 `runtime_overlay_discarded` warning；重启后旧 ETag 409；外部改文件 409；秘密字段往返不泄露 |
| **C5** | 统一设备选择与映射投影：`devices/filter` 得到配置选择范围；所有协议（含 S7/PPI/EIP/MELSEC/FINS/DLMS/PMU/DLT645）只投影 enabled 且被选中的设备；mapping `point` 必须在选择范围内且指向存在变量；disabled 设备映射惰性；API 区分 selected/active/projected | `crates/sim-core/src/validate.rs`、各协议 server/map 构造路径、`model.rs` 及协议测试 | 禁用设备在所有协议不可读写；范围外/悬空 mapping 在 check 与 API 422；disabled mapping 不投影、启用后恢复；`selected_devices` 不再冒充 `projected_devices` |
| **C6** | 路径根安全与脚本事务：`scripts_root`/`types_root` 相对、无 `..`、规范化在 plant 目录内、拒绝 symlink 逃逸；`copy_script`/`overwrite_script` 与 plant 写入同一事务，失败恢复/清理；共享脚本覆盖 warning | `crates/sim-core/src/{validate.rs,model.rs}`、`crates/sim-lua/src/loader.rs`、`crates/simulator/src/main.rs`、新 `plant_store`/`config_service` | 绝对路径、`../`、symlink 逃逸均拒绝；应用失败无孤儿脚本；覆盖共享脚本返回 `used_by_devices`/`used_by_types` |
| **C7** | 回滚可观测性：`apply_model` 返回/记录 `apply_failed` 与 `rollback: "restored" \| "failed"`，不能返回成功掩盖回滚失败；失败时受影响旧驱动标 `Failed`；暴露动态端口变化；`config_rejected` 事件带可读原因 | `crates/simulator/src/manager.rs`（`apply_model`/`start_driver_set`）、`rest.rs`/配置服务、`registry.rs`、`events` | 新驱动启动失败时 YAML/脚本恢复、版本不递增、响应带 `rollback:"restored"`；模拟旧驱动重建失败时 `rollback:"failed"` 且 registry 为 `Failed` |

依赖顺序：C1 → C5；C2 → C3；C4 → C7；C6 可与 C2/C4 并行。C1–C7 完成前，配置 API 不得把对应的目标语义写成已实现。

### 9.2 REST API 交付与前端无阻塞门禁（C8）

C8 不是额外的前置修复，而是配置 API 的交付验收。**以下全部满足后，T7.5/T7.6 可直接开工，不需要再猜后端字段或等后端补接口**：

1. `/config/plant`、`/config/validate`、`/config/scripts`、`/config/protocols`、`/config/device-types`（含 variables）、`/config/devices`、`/config/drivers` 按 §5.2–§5.5 定义的全部方法实现，现有 21 条运行期路由保持兼容。
2. §5.1 的统一写响应、错误响应、`If-Match`/`etag`、状态码/错误码由 e2e 断言；所有配置 GET 带 `etag`，`/config/status` 带 `etag`。
3. `GET /config/protocols` 对每个已编译协议/face 返回完整 `bind.fields`、`options` 字段元数据和 `mapping.point_paths`，未编译 face 明确标 `compiled:false`；来源为后端解析器单源，前端不需要复制协议规则。
4. §5.3–§5.7 的所有 DTO 字段已冻结：`effective_variables`、`selected_by_drivers`/`mapped_by_drivers`、`resolved.selected_devices`/`active_devices`/`projected_devices`/`projected_points`、`redacted_fields`、`warnings`、`rollback`。
5. 现有 `GET /api/v1/drivers`、`GET /api/v1/values`、SSE `values/stream`/`events/stream` 字段兼容；SSE 只带 `model_version` 的刷新规则（通过 `/config/status` 取 ETag）已经写入前端契约。
6. `rest.enable_web` 的 `/`、`/assets/app.js`、`/assets/app.css` 路由可用；`enable_web=false` 时页面 404、API 仍 200。
7. `tests/config_crud_e2e.rs` 与 `tests/web_e2e.rs`（按 D53 声明 `required-features`）锁定上述形状并通过；提供一份与文档字段一致的 JSON 契约样例/快照 `crates/simulator/tests/fixtures/config_api_contract.json`，由 e2e 对每个 DTO 的必填键、可选键与字段类型逐项断言。
8. 没有悬而未决的字段命名、状态码、错误 pointer 或 secret 处理问题；任何后续修改都必须同步 e2e/文档，不得静默破坏前端。

### 9.3 分期任务

| 任务 | 内容 | 依赖 | 验收 |
|---|---|---|---|
| T7.0 | 评审本文；把 D89–D94 写入 `decisions.md`；更新 `architecture.md` §7.3、`config-reference.md`、`schema/plant.schema.yaml` 描述、`coverage-matrix.md` Web 行 | — | 文档无“保留字段/未实现承诺”冲突；决策编号连续 |
| T7.1 | 实施 C1 + C5：设备 enabled 运行期语义、统一选择范围与映射型协议投影 | D89/D93 | C1/C5 测试通过；所有协议对 disabled/未选设备一致 |
| T7.2 | 实施 C2 + C3 + C6：纯模型/驱动校验、能力表元数据、路径与脚本事务 | D92/D94 | check/API 一致；无端口副作用；路径逃逸拒绝；脚本失败回滚 |
| T7.3 | 实施 C4 + C7：持久化基线、ETag/boot_id、外部指纹、运行期 overlay 分离、回滚可观测性 | D89/D91 | ETag/overlay/rollback e2e；重启与外部修改测试通过 |
| T7.4 | 实施 C8：`/config/*` REST CRUD、`/config/protocols`、`/config/scripts`、静态 Web 路由、契约 e2e；新增 `ConfigService`/`PlantStore` | T7.1/T7.2/T7.3 | C8 八项门禁全部满足；无新依赖；现有 21 路由兼容 |
| T7.5 | 内嵌前端骨架与只读视图：资源嵌入、`rest.enable_web`、hash 路由、总览/设备/类型/驱动/实时/事件、SSE 重连/降级、写值 | T7.4 | `web_e2e`：`/`/assets 200、enable_web=false 404、无外链；手工浏览器验收 SSE/写值 |
| T7.6 | 前端编辑流：类型/变量/设备/驱动表单、协议能力表驱动表单、映射编辑器/JSON 保留、422 pointer、409 冲突/引用、秘密 `***`、rollback 展示 | T7.5 | 浏览器/自动化验收：CRUD 闭环、删除保护、重启持久化、版本冲突、回滚失败可见 |
| T7.7 | 测试与文档收口：D53 `required-features`、`just` 配方、feature matrix、status/verification/implementation-plan/coverage-matrix 更新；确认无新依赖 | T7.6 | `just gate-full` 全绿；minimal/default/full 档均通过；文档链接/示例可解析 |
| T7.8（Phase 2，可选） | Lua 在线编辑、日志 ring buffer/SSE、设备 degraded 查询、按驱动增量应用、模板库管理 | T7.7 | 各自独立任务、独立验收，不阻塞 M7 主功能 |

### 9.4 实现边界与文件落点（建议）

- `crates/sim-core/src/runtime.rs`、`scheduler.rs`、`sim-lua/src/runtime.rs`：C1 enabled 语义；`sim-core/src/{validate.rs,model.rs,source.rs}`：C2/C5/C6 纯校验与选择范围。
- `crates/simulator/src/driver_validation.rs`（或 `driver.rs`）：C3 纯配置校验与能力字段描述；各协议模块实现 `validate_config` 并复用解析器。
- `crates/simulator/src/config_service.rs` + `plant_store.rs`（或 `config/` 子模块）：C4/C6/C7 持久化基线、资源补丁、引用检查、ETag、脱敏、文件/脚本事务、rollback 状态；同时更新 `manager.rs` 与 `rest.rs`。
- `crates/simulator/src/rest.rs`：现有 21 路由兼容 + 配置路由 + 静态 Web 路由；沿用 `Arc<Mutex<DriverManager>>` 单写者与 `HttpCounters`。
- `crates/simulator/web/`：`index.html`、`app.js`、`app.css`，通过 `include_str!` 嵌入；`rest` feature 关闭时不编译页面资源。
- 测试文件：`tests/config_crud_e2e.rs`、`tests/web_e2e.rs`（或扩展现有 `config_api.rs`/`rest_e2e.rs`），按 D53 在 `crates/simulator/Cargo.toml` 声明 `[[test]] required-features`。
- 不新增第三方 crate；不改变现有协议驱动、模拟线程和快照的所有权模型。

## 10. 测试与验收计划

### 10.1 单元/集成测试

1. **纯校验无端口副作用（C3）**：先占用本地端口，再校验引用该端口的候选配置；纯校验应通过，启动仍失败/报告占用。覆盖 Modbus TCP、OPC UA、IEC104 三个现状会 bind 的面；串口协议校验不得打开设备。
2. **schema 与全模型语义（C2）**：`simulator check` 与 `/config/validate` 对坏 `source.sine.period_s: 0`、`precision: 200`、非法 `log.level/format`、空 `device_types`/空 `devices`、空类型变量、坏 `rest.bind` 全部失败且错误 pointer 一致；未使用类型与 disabled 设备的 owner/access/source、`default_script`、source 编译同样校验；校验过程不执行 `on_init`、不构造 `Runtime`。
3. **设备 `enabled` 运行期语义（C1）**：disabled 设备无 source 更新、无 Lua `on_init`/`on_tick`、不在 snapshot/values；写返回 `DeviceDisabled`；启用后恢复；`PATCH enabled` 后协议投影立即排除/恢复。
4. **协议选择与投影范围（C5）**：`devices/filter` 算出配置选择范围；disabled 设备在范围内时映射保持惰性但不投影；范围外或悬空 mapping 在 check 与 API 均 422；所有协议（含 S7/PPI/EIP/MELSEC/FINS/DLMS/PMU/DLT645）不暴露未选/disabled 设备；`selected_devices`/`projected_devices`/`projected_points` 与实际一致。
5. **驱动严格校验（C3）**：非法枚举/类型/范围（`cpu_state`、`frame`、`word_order`、`authentication`、`security`、`parity` 等）、错面 options 键（如 S7 上的 `link_addr`）返回 pointer；`GET /config/protocols` 字段元数据与各协议解析器一致；`filter.types`/`filter.groups` 未知引用被拒绝。
6. **路径安全与脚本事务（C6）**：绝对路径、`../`、symlink 逃逸的 `scripts_root`/`types_root`/脚本名拒绝；`copy_script` 只在规范化脚本根内创建；目标存在时默认 409、`overwrite_script` 才覆盖；校验/落盘/应用失败后恢复或删除脚本；覆盖共享脚本返回 `used_by_devices`/`used_by_types` warning。
7. **事务与回滚（C7）**：模拟新 driver set 启动失败，验证 YAML/脚本恢复、`model_version` 不递增、响应 `rollback: "restored"`；模拟旧驱动重建失败，验证 `rollback: "failed"`、受影响驱动标 `Failed`、不返回成功。
8. **乐观锁、overlay 与外部修改（C4）**：`boot_id` 在进程重启变化，旧 ETag 409；`PUT /api/v1/drivers/{id}` 不更新 `persisted_plant`，下一次保存/重载返回 `runtime_overlay_discarded`；磁盘被外部改写时返回 409 `external_change_detected`，`/config/reload` 后同步。
9. **引用完整性**：类型被设备或 `filter.types`（含 disabled 驱动）引用、变量被 override/`depends_on`/mapping/`filter.groups` 引用、设备被显式 `devices` 或 mapping 引用时 409；仅通配/过滤器选中允许删除并 warning。
10. **秘密脱敏**：OPC UA `users[].password`、DLMS `password/encryption_key/authentication_key`、DL/T645 `password` 在 GET 为 `***` 且列入 `redacted_fields`；PUT 携带 `***` 保留；`users` 按 username 唯一恢复，失败 422；`certificate`/`private_key` 路径可见但不返回文件内容；日志、错误、ETag 无秘密。
11. **驱动校验一致性**：`simulator check`、`/config/validate` 对同一坏配置给出一致 pointer；每个面复用各自纯解析器，无第二份校验副本。

### 10.2 REST e2e

新增 `tests/config_crud_e2e.rs`（临时 plant + 动态 REST 端口，必要时进程内 `DriverManager` + `RestServer`）：

- 契约形状：所有配置 GET 带 `etag` + `ETag` 头；所有写响应带 `model_version/etag/apply/warnings`；错误结构含 `code/details`；`GET /config/protocols` 的 `faces/transport/bind.fields/options/mapping` 字段符合 §5.2；`GET /config/scripts` 含 `used_by_devices/used_by_types`；`GET /config/status` 含 `etag`。
- CRUD 闭环：创建类型 → 派生两个设备（一个共享脚本、一个 `copy_script`）→ 查询 `effective_variables`/`origin`；修改 override/params/bindings → 快照/协议映射生效；`PATCH enabled` 后仿真和协议选择排除，恢复后生效。
- 驱动闭环：新建 Modbus/DL/T645 驱动 → `resolved`/映射生效；`PATCH enabled:false` → `start` 409 `driver_disabled`、进程重启后仍禁用；运行期 `start/stop/reload` 不改配置；`DELETE` 后配置消失且实例停止；动态端口在 `apply.drivers` 中返回新 `bind`。
- 引用保护：删除被引用类型/变量/设备返回 409 `reference_conflict`，`references` 含 disabled 驱动、`filter.types`/`filter.groups`、mapping pointer；解除引用后删除成功；仅通配选中的设备删除有 warning。
- 错误与版本：`If-Match` 缺失 428、不匹配 409 + `current_etag`；校验失败 422 + pointer；落盘失败 503；应用失败 500 `apply_failed` + `rollback`（restored/failed）；旧 21 条路由字段兼容。
- 外部修改与重启：外部改 plant 后 API 写 409 `external_change_detected`，`POST /config/reload` 后同步并产生新 ETag；进程重启后修改仍在但 ETag 变化；运行期 overlay 被保存/重载丢弃并有 warning。
- 未编译协议：`enabled:true` 创建/启用 422 `unsupported_feature`；`enabled:false` 可保存但 warning；非法 bind/串口/transport/options 422。
- 秘密与脱敏：`GET /config/plant`/`/config/drivers` 无明文秘密、`redacted_fields` pointer 正确；PUT 回写 `"***"` 保留原值；OPC UA users 重排仍按 username 恢复；无法匹配 422。
- 最终 smoke：配置 API 全链路通过后，`GET /config/protocols` + §5.3–§5.7 所有接口返回可作为前端 fixture 的稳定 JSON。

### 10.3 前端/路由 e2e

- `rest.enabled=true, rest.enable_web=true`：`GET /` 200 `text/html`；`/assets/app.js`、`/assets/app.css` 200 且非空；
- `enable_web=false`：`/` 和 assets 404，API 仍 200；
- `rest` 关闭或 feature 编译期缺少 `rest` 时仍能编译（页面资源不参与）；
- 静态资源无 `http://`/`https://` 外部脚本、字体或 CDN 引用；
- minimal 档 `--no-default-features --features rest` 编译并运行页面/API；
- C8 契约夹具：`web_e2e`/`config_crud_e2e` 断言 `GET /config/status` 的 etag 刷新、`selected_devices` vs `projected_devices`、`redacted_fields`、错误 pointer 与 rollback 字段，前端据此直接编码；
- 无默认浏览器自动化依赖：使用手工验收清单（打开页面、建立 SSE、启停驱动、创建/编辑/删除设备、写值、刷新后配置仍在），在 `docs/verification.md` 记录执行结果；如后续引入浏览器自动化，作为独立依赖/许可评审。

### 10.4 门禁与兼容

- `just gate`（fmt/clippy/test/schema-check）与 `just gate-full` 保持全绿；新增测试声明 `required-features`（D53）。
- 现有 `config_api`/`instances_api` 等测试不因新增配置 API 改变旧字段/状态语义而失败；所有新增字段保持向后兼容。
- `serialport` 仍不进入 default 依赖树（D49）；新增代码不引入新依赖；`Cargo.lock` 不因本设计新增依赖而变化。
- 协议覆盖度不回退；`docs/coverage-matrix.md` 中 Web 控制台由“不适用（D62）”更新为“本设计覆盖”。

## 11. 风险、限制与后续方向

| 风险/限制 | 影响 | 缓解/后续 |
|---|---|---|
| 配置保存触发 `apply_model` 全量停止/重建全部驱动，回滚也可能失败 | 保存后所有协议客户端断线，`:0` 端口可能变化；回滚失败旧驱动进入 `Failed` | C7：响应返回实际 bind + `full-model-rebuild` + `rollback:restored\|failed`；前端保存前确认并刷新 `/api/v1/drivers`；后续再做按驱动增量事务 |
| 当前 `bind()` 有端口副作用（D84 表述不实） | 运行中校验会与旧驱动冲突；`check` 临时占端口 | C3/D92 拆出纯 `validate_config`；测试用“端口已占用仍能校验通过”钉住 |
| C1/C5 未完成前 disabled 设备仍 tick、映射型协议忽略选择 | UI 的“禁用”与协议行为不一致，验收失真 | C1/C5 先于前端可写能力交付；测试断言所有协议不投影 disabled/未选设备 |
| 校验缺口（未检查未使用类型、source、disabled、schema 约束） | 配置保存成功但运行时失败，前端拿不到可定位错误 | C2/C3 共用纯校验流水线；坏 source/precision/log/空类型/坏 bind 同时覆盖 check 与 API |
| 现有 `PUT /api/v1/drivers/{id}` 改写 `model.file` 与版本 | 持久化配置被运行期 overlay 污染；ETag 语义混乱 | C4：独立 `persisted_plant` 基线；overlay 保存/重载时丢弃并 warning；前端只用配置 API |
| 运行期 overlay 改变 `model_version`/ETag | 旧 ETag 保存得到 409，用户需刷新 | 前端处理 409 时重新拉取 `/config/status` 与配置；不静默重试；成功保存返回 `runtime_overlay_discarded` |
| 路径穿越/符号链接逃逸、脚本覆盖不在事务内 | `copy_script` 可写出 plant 目录或失败后留下孤儿脚本 | C6：相对路径 + canonical 包含检查 + symlink 拒绝 + 脚本备份恢复；前端只选脚本或走固定 copy_script |
| 无鉴权，配置含设备口令/密钥且可改脚本路径 | 非回环暴露会泄露配置、控制仿真并修改文件 | 默认回环；脱敏 + `***` 保留；非回环页面常驻警告；部署必须反向代理 TLS/鉴权；认证 Phase 2 |
| YAML 重写丢注释；外部编辑器与 API 并发 | 用户手写注释丢失或外部改动被覆盖 | 保存/导入确认提示；外部文件指纹冲突返回 409；建议 VCS 管理；进程内单写者 |
| `rest.bind`/`rest.enabled`/`log` 变更无法在当前进程完全热切换 | 保存后服务地址/日志行为与配置不一致 | 持久化并返回 `restart_required: true`；`rest.enable_web` 可动态读取；UI 明确提示 |
| 映射型协议运行期防御性容错与配置严格校验不同 | 旧测试/手工配置可能依赖悬空 mapping；边界易混淆 | C5 统一配置/check；驱动单元测试可保留防御性容错，但生产配置不允许依赖；在测试注释中区分 |
| `/config/protocols` 能力表不完整 | 前端只能靠猜字段，编辑时丢配置 | C8 把能力表完整覆盖列为前端开工门禁；前端保留未声明键的 JSON 视图；字段缺失即视为未完成 |
| 前端无自动化浏览器依赖 | 交互回归靠手工 | web_e2e + 契约夹具 + 手工验收清单；后续独立评估 Playwright 等依赖/许可 |
| 设备 degraded 位、日志历史无查询面 | 控制台不能显示“设备已 degraded”或日志 tail | 只展示 quality/事件/last_error；Phase 2 另立查询协议/日志 ring buffer |
| PMU/DLMS/EIP 等复杂 options 的 JSON 编辑体验一般 | 用户容易写错结构 | 服务端 pointer 错误 + 示例模板 + 常用映射表格；后续逐步补专用表单 |
| SSE 只带 `model_version`，没有 boot_id/ETag | 跨重启或 overlay 后前端可能误用旧 ETag | 重连和版本变化时调用 `/config/status` 取新 ETag；不把 `model_version` 当 ETag |
| 200 ms SSE 更新大量点位导致 DOM 抖动 | 前端性能下降 | 仅更新可见/变化的单元格，支持暂停重绘；后续需要时做虚拟滚动 |
| 配置 API 严格删除保护可能阻挡批量清理 | 用户需要逐个解除引用 | 返回完整引用列表，前端提供跳转；不隐式级联，后续可设计显式 `force` 但需单独决策 |
| OPC UA `private_key` 路径可见 | 暴露本地路径信息 | 不返回密钥文件内容；默认回环/反向代理；若未来支持内联私钥再纳入 `secret: true` |

### 11.1 已冻结边界与不阻塞前端的后续项

以下边界不再作为前端开工前的开放问题：

1. **命名空间与写锁**：`/api/v1/config/*`，所有配置 CRUD 写强制 `If-Match: "<boot_id:model_version>"`（`/config/validate` 与 `/config/reload` 例外）。
2. **不可变字段**：设备 `id`/`type`、类型变量 `id`、驱动 `id` 不可通过更新修改。
3. **映射严格度**：配置 API、`simulator check`、运行时选择范围统一由 C5/D93 实现；不再保留“仅 API 严格”的待定项。
4. **脚本与模板**：MVP 不做在线 Lua 编辑/模板库 CRUD；`copy_script` 是唯一写脚本文件的配置入口（Phase 2 再扩展）。
5. **认证**：MVP 不做认证，默认回环；非回环部署由反向代理负责 TLS/鉴权，后续若要内置角色/令牌单独立项。
6. **导入格式**：MVP 只做 JSON 导入导出；外部 YAML 用编辑器修改后 `POST /config/reload`。
7. **性能与增强**：按驱动增量应用、日志 SSE、degraded 查询、Playwright 自动化、专用复杂协议表单均在 T7.8/Phase 2，不阻塞当前前端。

## 12. 参考文件

- `docs/architecture.md` §2.1 目标、§4 领域模型、§5 仿真与 Lua、§6 协议驱动、§7.3 REST/SSE
- `docs/config-reference.md` §1–§6（顶层配置、设备/变量、各协议选项、驱动实例）
- `docs/decisions.md` D1–D3、D9–D12、D20、D28、D29、D32、D37、D50、D56、D59、D62、D65、D66、D81、D84、D86、D88；拟新增 D89–D94（§8.1）
- `schema/plant.schema.yaml`（`PlantFile`/`device_type`/`device`/`variable`/`driver`/`rest`）
- `crates/sim-core/src/config.rs:44/67/176/215/227/263/390`（`Protocol`/`PlantFile`/`RestCfg`/`DeviceTypeCfg`/`DeviceCfg`/`VariableCfg`/`DriverCfg`）
- `crates/sim-core/src/model.rs:78/85/89/189`（`Model::load`/`from_file`/scripts_root 直接 join/model_version 固定为 1）
- `crates/sim-core/src/validate.rs:10/110/300/359`（`validate_plant_file`/`validate_model`/`validate_drivers`/`driver_device_set`）
- `crates/sim-core/src/runtime.rs:31/48/85/118`（`Runtime::new`/source 编译/`update_sources_for_device`/`apply_external_write`）
- `crates/sim-core/src/scheduler.rs`（调度器遍历全部设备）、`source.rs`（`CompiledSource`）、`transport.rs`（`parse_transport`/串口参数）
- `crates/sim-core/src/{modbus_map.rs,iec104_map.rs,iec101_map.rs}`（过滤 enabled 的自动映射）、`opcua_security.rs`（OPC UA 用户/私钥路径）、`iec104_flow.rs`
- `crates/sim-lua/src/runtime.rs:32/71/116/396`（`LuaRuntime::new` 执行 `on_init`、`run_due`、`validate_model` dry-run）
- `crates/simulator/src/rest.rs:133/284`（现有 20 个 `.route` 声明/21 条方法+路径路由；运行期 `PUT /drivers/{id}`）
- `crates/simulator/src/manager.rs:183/202/219/415/486/608`（`reload_config`/`apply_driver_cfg`/`file.drivers.insert`/`apply_model`/`start_driver_set`/`validate_driver_configs`）
- `crates/simulator/src/main.rs:57/130`（`load_and_validate`/`new-device` 地址与脚本分配）
- `crates/simulator/src/driver_modbus.rs:51`、`driver_opcua.rs:89`、`iec104/server.rs:111`（现状 `bind()` 绑定 socket 的三处）
- `crates/simulator/src/s7/server.rs:114`、`eip/server.rs:130`、`melsec/server.rs:138`、`fins/server.rs:148`、`dlms/server.rs:379`、`pmu/server.rs:824`（映射型驱动忽略 `driver_device_set`）；`s7ppi/server.rs`、`dlt645/server.rs` 未调用该函数
- `crates/simulator/src/{registry.rs,simulation.rs,runner.rs,main.rs}`（feature、模型版本、事务启动、状态）
- `crates/simulator/src/{s7,s7ppi,eip,melsec,fins,dlms,dlt645,pmu}/`（各协议选项与映射解析）

