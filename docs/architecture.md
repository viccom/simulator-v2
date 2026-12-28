# simulator-v2 架构设计

> 状态：M1–M4 已实现（2026-12-15）；M5 进行中（T5.8 Modbus RTU 已实现）。可执行能力为 feature matrix、DriverManager/动态 config、Modbus TCP + RTU、OPC UA、IEC104、REST/SSE 与 `simulator run`。
> 定位：工业协议仿真器。不是协议一致性测试仪，也不是历史数据库；它是物理工业设备在数字世界里的轻量替身。

## 1. 背景

v1 的模型是一张扁平点表：所有设备、所有协议共享一个 `Vec<f64>`，点位靠名字前缀和地址分段区分。它把“协议能不能通”做对了，但无法表达“设备”这个第一实体：

- 一台设备没有独立身份、独立状态、独立脚本、独立生命周期。
- 点位之间没有因果关系，只能各自跑 sine/random/step。
- 值只有 f64，没有质量、时标、单位、枚举、字符串。
- 同一协议只有一个实例、一个 unit、一个地址空间。
- 协议驱动各自维护 image/sync，模型变更时容易产生冻结、旧表应答、地址冲突。
- 协议代码全部编进同一个二进制，不能按需裁剪；驱动不能运行时启停。

v2 把模型从“信号表”改成“资产图”：**Device 是状态、脚本、协议投影和生命周期的共同单位；Variable 是 Device 的属性。**

## 2. 目标与非目标

### 2.1 目标

1. **设备对象模型**：Device → Variable（可选 group），设备类型作为模板，设备实例带参数与脚本。
2. **类型化数据模型**：值、质量、时标、单位、量程、语义类型、读写权限都是模型的一部分。
3. **设备内因果**：每台设备一份 Lua 脚本，表达点位之间的状态机、积分、滞后、联锁、故障传播。
4. **基础仿真能力保留**：constant/sine/random/ramp/step/expr 仍是一等能力；没有脚本的设备用内置源驱动，调度支持 `device.tick_ms` + `variable.interval_ms` 两级节拍。
5. **实时数据 only**：不存历史，不做回填，不做趋势查询。
6. **协议驱动可控**：编译期 feature 裁剪；运行期命名实例的启动、停止、重配。
7. **协议是投影，不是状态所有者**：所有协议观察同一份 DataValue；驱动不再各持一套 truth。

### 2.2 非目标（v2.0 明确不做）

- 历史数据仿真、历史库、回填、趋势、保留策略。
- 完整 IEC 61850 建模或 MMS/GOOSE/SV 协议栈；61850 只作为设计参考。
- 完整 OPC UA companion spec、History、Events、Methods、PubSub。
- 跨设备因果、Plant 级脚本、跨设备读写。
- 分布式仿真、多租户、云端部署、安全认证。
- 安全仪表/PLC 运行时认证；Lua 只用于仿真，不用于真实控制逻辑。

## 3. 设计裁决

| 编号 | 裁决 | 理由 |
|---|---|---|
| D1 | 领域层级是 `Plant → Device → Variable`，`group` 只是 Variable 上的可选字符串 | 轻量，能表达设备即可；不引入 61850 的 LD/LN/DO/DA 强制层级 |
| D2 | 每台设备一份 Lua 脚本、一个独立 VM、一份独立 state | 设备是隔离单元；复制脚本即可定制，不改也能用 |
| D3 | 只做设备内因果；`ctx:get/set` 不跨设备 | 先控制复杂度；未来需要时再加 Plant 层，不改现有 schema |
| D4 | IEC 61850 只借“语义类型 + 质量 + 时标 + 单位 + 量程”的思想 | 不把 61850 字段写进 schema，避免为少数设备支付建模成本 |
| D5 | 值模型是 `DataValue { value, quality, source_ts, server_ts }` | 质量/时标是工业数据的一等公民；协议投影需要它们 |
| D6 | 协议驱动 = 编译期 feature + 运行期命名实例 | “二进制里有没有”与“这次跑不跑”是两件事 |
| D7 | 驱动是模型的投影，不拥有独立 image；需要缓存时按 `model_version` 失效 | 从结构上消除跨协议 truth 漂移和同步 bug |
| D8 | 仿真默认单线程、两阶段 tick、确定性排序 | 先保证可复现；性能不够再按设备分片，并行不是默认 |

## 4. 领域模型

### 4.1 层级

```text
Plant
└─ Device（设备实例）
   └─ Variable（点位；可选 group 分组）
```

- `Device` 是状态、脚本、协议投影和生命周期的单位。
- `Variable` 是设备的属性，不是全局表里的一行。
- `group` 只用于组织变量（例如 `measurements`、`status`、`control`），不是强制层级。

### 4.2 DeviceType（设备类型）

设备类型是模板，定义“这类设备有哪些变量、默认怎么仿真、默认怎么投影”：

```yaml
device_types:
  tank:
    description: 储罐
    default_script: tank.lua
    variables:
      - { id: inflow, type: f32, kind: measurement, access: R, owner: source, unit: "m3/h",
          source: { constant: { value: 0 } } }
      - { id: level,  type: f32, kind: measurement, access: R, owner: script, unit: "m" }
    bindings:
      modbus: { unit_id: 1 }
```

字段：

| 字段 | 必填 | 说明 |
|---|---|---|
| `description` | 否 | 人类可读说明 |
| `default_script` | 否 | 设备未指定 `script` 时使用的脚本名 |
| `variables` | 是 | 变量定义数组，至少一个 |
| `bindings` | 否 | 按协议类型分的默认投影配置 |

### 4.3 Device（设备实例）

```yaml
devices:
  - id: tank1
    type: tank
    script: tank.lua
    params: { rated_flow: 20 }
  - id: tank2
    type: tank
    bindings:
      modbus: { unit_id: 2 }
    params: { rated_flow: 25 }
```

字段：

| 字段 | 必填 | 说明 |
|---|---|---|
| `id` | 是 | 设备实例 ID，Plant 内唯一 |
| `type` | 是 | 引用 `device_types` 的键 |
| `name` / `description` / `location` | 否 | 资产元数据 |
| `vendor` / `model` / `serial` / `firmware` | 否 | 资产元数据，供 OPC UA DI / rs-iot 注册使用 |
| `script` | 否 | 相对 `scripts_root` 的脚本名；缺省用类型的 `default_script` |
| `tick_ms` | 否 | 覆盖全局 `simulation.tick_ms`；也是该设备 Lua `on_tick` 的周期 |
| `lua` | 否 | 覆盖顶层 Lua 沙箱参数（内存/指令/超时/失败阈值/文件监听） |
| `params` | 否 | 脚本参数，标量键值；同一脚本靠参数复用 |
| `overrides` | 否 | 按变量 ID 覆盖类型定义（默认值、源、量程、权限等） |
| `bindings` | 否 | 按协议类型覆盖类型默认投影 |

`overrides` 不允许改 `id`；允许改 `type`、`kind`、`access`、`owner`、`group`、`unit`、`range`、`precision`、`interval_ms`、`enum`、`default`、`source`、`script_override`、`script_writable`、`depends_on`、`bindings`、`description`。

### 4.4 Variable（变量/点位）

| 字段 | 必填 | 说明 |
|---|---|---|
| `id` | 是 | 设备内唯一；`[A-Za-z][A-Za-z0-9_-]*` |
| `type` | 是 | `bool/i16/u16/i32/u32/i64/u64/f32/f64/string/bytes/timestamp` |
| `kind` | 是 | `measurement/status/control/setpoint/configuration/diagnostic` |
| `access` | 是 | `R/RW`，面向协议客户端；v2.0 不支持 `W`（M1 schema 收口） |
| `owner` | 是 | `source/script/client`，谁是主写入者 |
| `group` | 否 | 变量分组名，用于组织和 OPC UA 子对象 |
| `unit` | 否 | 工程单位，如 `m3/h`、`MPa`、`°C` |
| `range` | 否 | `[min, max]`，用于量程校验和 OPC UA EURange |
| `precision` | 否 | 显示/序列化精度 |
| `interval_ms` | 否 | 仅 `owner: source` 有意义：源更新节拍；实际间隔向上取整到设备 tick |
| `enum` | 否 | 值到标签的映射，用于状态枚举 |
| `default` | 否 | 初始值 |
| `source` | 条件 | `owner: source` 时必填；内置仿真源 |
| `script_override` | 否 | `owner: source` 时允许脚本覆盖，默认 false |
| `script_writable` | 否 | `owner: client` 时允许脚本回写，默认 false |
| `depends_on` | 否 | 同设备变量 ID 列表，仅用于文档/因果图，不参与执行 |
| `bindings` | 否 | 按协议类型的变量级投影，优先级最高 |
| `description` | 否 | 人类可读说明 |

`bindings` 的合并规则：按协议块深合并，顺序是 **device_type → device → variable**。对象递归合并，标量/数组替换，`null` 删除继承键；合并完成后再做协议校验。v2.0 一个设备在一个**协议面**（`protocol` + `transport`，见 §6.2）下只有一个投影；同一设备在同一协议面内最多被一个驱动实例选中，重叠由语义校验拒绝。需要同协议面多网关时，让不同设备分配到不同驱动实例；按驱动实例覆盖留到后续版本。

### 4.5 所有权规则

| `owner` | 内置源写 | 脚本写 | 客户端写 | 典型用途 |
|---|---|---|---|---|
| `source` | 是 | 仅 `script_override: true` | 否 | 传感器原始值、正弦/随机/斜坡 |
| `script` | 否 | 是 | 否 | 派生值、状态、积分结果 |
| `client` | 否 | 仅 `script_writable: true` | 是（`access: RW`） | 控制命令、设定值 |

规则在加载期和 `overrides` 合并后校验：

- `owner: source` 必须有 `source`；`owner: script/client` 不允许带 `source`。
- `owner: client` 的 `access` 必须是 `RW`；`owner: source/script` 的 `access` 必须是 `R`。
- `script_override: true` 只允许 `owner: source`；`script_writable: true` 只允许 `owner: client`。
- `access: R` 的客户端写请求必须在协议层被拒绝；v2.0 不支持只写 `W`，M1 schema 收口时旧配置 `W` 拒绝或迁移为 `RW`。

如果将来需要“客户端临时覆盖 source 点”，增加显式的 `client_override` 概念，不要松动 owner/access 矩阵。

### 4.6 DataValue

```text
DataValue {
  value:      Bool | Int | UInt | Float | String | Bytes | Timestamp | Null
  quality:    Good | Uncertain | Bad   (+ reason)
  source_ts:  Unix epoch 毫秒（i64），值产生时间
  server_ts:  Unix epoch 毫秒（i64），快照提交时间
}
```

- 内置源默认 `Good`。
- 脚本可以显式设置 `Uncertain/Bad`（例如传感器故障、超量程）。
- 脚本异常时，该设备输出保持最后值并置 `Bad`（脚本主动标记越限用 `Uncertain`），不把 0 写进模型。
- `source_ts` / `server_ts` 始终是 epoch 毫秒；虚拟时钟用 `simulation.epoch_ms` 锚定。
- 协议投影负责把 `DataValue` 转成协议自己的值/质量/时标表示；模型不关心线级编码。

### 4.7 命名与校验

- `Plant.id`、`Device.id`、`DeviceType.id`、`Variable.id`：`[A-Za-z][A-Za-z0-9_-]{0,63}`。
- 变量全路径：`<device>.<variable>`；v2.0 不引入多点路径分隔符。
- 加载期做三层校验：YAML 语法 → JSON Schema → 语义校验。
- 语义校验至少包括：重复 ID、未知类型引用、变量覆盖引用、owner/source/access 矩阵（含 `overrides` 合并后）、`script_override`/`script_writable` 适用 owner、`default` 与变量类型一致、`range` 只用于数值类型、`interval_ms` 只用于 `owner: source`、`depends_on` 只指向本设备、脚本文件存在、同一协议面（`protocol` + `transport`）的驱动设备集合不重叠、Modbus block/地址冲突、驱动引用的设备/类型存在。

## 5. 仿真与因果

### 5.1 内置源

保持 v1 的能力，作为“没有脚本也能跑”的基础：

| 源 | 参数 | 说明 |
|---|---|---|
| `constant` | `value` | 常量 |
| `sine` | `amplitude/period_s/offset/phase` | 正弦 |
| `random` | `min/max/seed` | 均匀随机；每设备可复现 |
| `ramp` | `step/min/max/initial` | 往返斜坡 |
| `step` | `values/hold_s` | 档位序列，`hold_s` 保持 |
| `expr` | `expr` | 兼容 v1 的表达式；新逻辑优先 Lua |

`expr` 的形状是 `source: { expr: "sin(t) + 1" }`；v1 的 `source.script.expr` 在 v2 写作 `source.expr`，M5 的 `simulator migrate` 会转换。

内置源只负责“这个变量自己怎么变”。点位之间的相关性由 Lua 负责。

### 5.2 每台设备一份 Lua

- 设备实例通过 `script` 指向 `scripts_root` 下的 `.lua` 文件；不写则用类型的 `default_script`。
- 每台设备一个独立 Lua VM、独立 `ctx.state`；即使两台设备指向同一个脚本文件，状态也不共享。
- 复制工作流：`simulator new-device plant.yaml --type tank --id tank2 --copy-script` 会把类型脚本复制成 `scripts/tank2.lua`；改不改都能用。
- 同一脚本不改也能复用的关键是参数化：`ctx:param("rated_flow")`；实例差异放 `params`，不放代码。
- 共享脚本被修改时，引用它的所有设备重载；复制脚本被修改时，只影响该设备。

### 5.3 执行模型

每个设备按 `device.tick_ms`（缺省 `simulation.tick_ms`）周期执行，按设备 ID 稳定排序；`dt` 单位是秒。一个 device tick 的顺序固定：

1. **源更新**：对本拍到期的 `owner: source` 变量运行内置源。变量 `interval_ms` 缺省为每个设备 tick；否则实际间隔向上取整到设备 tick。未到期的源保持上一值。
2. **冻结读快照**：取本设备所有变量此刻的 `DataValue`；这包含上一拍提交的值和 tick 之间到达的客户端写。
3. **执行脚本**：调用 `on_tick(ctx, dt)`；脚本只能读冻结快照，写集合先缓冲。
4. **原子提交**：把脚本写集合与源结果合并后一次性提交。`script_override` 覆盖同拍的 source 值；脚本未显式设置 quality 时继承该变量上一拍的 quality，source 写入默认 `Good`；`script_writable` 允许脚本回写 `owner: client` 变量。

**混拍设备的首拍相位**（T6.14 实测，`intervals.rs` 已钉住）：共享环路周期取各设备 `tick_ms` 的 gcd，
但 `Scheduler` 从 t=0 起算「设备何时到期」，而 `SourceRuntime` 从**它第一次真正被调用**的时刻起算
`interval_ms`。当环路周期细于某个设备的 tick 时，这两个网格差一拍，于是该设备的**第一个**源间隔会被拉长
一个环路步（例：10 ms 环路 + 100 ms 设备 ⇒ 第二次刷新落在 190 ms 而非 100 ms），此后逐拍精确。
值本身永不会错，只是启动时最多晚一个设备 tick；单设备植物看不到此现象（环路周期 == 设备 tick）。
改这一行为属于调度语义变更，不在测试收尾任务里顺手做。

客户端写在 tick 之间立即写入模型（读回立刻可见），脚本在下一个 tick 看到。`on_write` 在写路径上同步执行，返回 `true/false` 决定协议正/负确认；它更新 `ctx.state`，接受的值由宿主写入模型，不直接改变 tick 快照。`on_init` 的 `ctx:set` 在首拍前提交；`on_start/on_stop` 不写模型，只做生命周期副作用。

默认单线程执行，保证确定性。未来若按设备分片并行，跨设备读取语义必须重新定义；v2.0 不做。

### 5.4 回调与 ctx API

回调：

| 回调 | 时机 | 必需 | 用途 |
|---|---|---|---|
| `on_init(ctx)` | 设备启动一次 | 否 | 初始化 `ctx.state` |
| `on_tick(ctx, dt)` | 每个设备周期 | 否 | 因果计算、状态机、写输出 |
| `on_write(ctx, tag, value)` | 客户端写 | 否 | 接受/拒绝/换算/更新命令状态 |
| `on_start(ctx)` / `on_stop(ctx)` | 生命周期 | 否 | 启动/停止钩子 |

`ctx`：

| API | 说明 |
|---|---|
| `ctx:get(tag)` | 读本设备变量当前值；不存在返回 `nil` |
| `ctx:get_full(tag)` | 返回 `{ value, quality, source_ts, server_ts }` |
| `ctx:set(tag, value)` | 写本设备变量；提交到 tick 写集合 |
| `ctx:set_quality(tag, quality, reason?)` | 设置质量 |
| `ctx.state` | 每设备独立状态表，跨 tick 保留 |
| `ctx:param(name)` | 读设备 `params` |
| `ctx:now()` | 仿真时间（秒） |
| `ctx:local_day_sec()` | 本机本地时间当日秒数（0..86399，机器时区；起点取进程启动墙钟，随后由仿真时钟推进） |
| `ctx:random()` | 每设备 seed 的随机数 |
| `ctx:log(level, fmt, ...)` | 结构化日志，target `sim_lua`，带 `device_id`；INFO+ 进入 ring/SSE |
| `ctx:emit(event, data)` | 设备事件（供 SSE/测试观察，不跨设备） |
| `ctx.io` | opt-in 客户端通讯（D124/D125）：`tcp/udp/serial/request/send/recv/close/connections`，见 §5.5 的 opt-in 客户端通讯 |

**v2.0 不提供跨设备 get/set。** 脚本只能访问本设备变量；加载期和运行期都拒绝跨设备引用。

### 5.5 沙箱与错误

- `mlua` 0.12，Lua 5.4 vendored；库裁剪为 `TABLE | STRING | MATH | COROUTINE`，禁止 `io/os/debug/package`；唯一的出站通讯面是显式 opt-in 的 `ctx.io`（D124）。
- 指令 hook 防死循环；内存限额；单回调超时；Rust panic 转 Lua 错误。
- 脚本错误：设备标记 `degraded`，输出保持最后值并置 `Bad`（脚本主动标记越限用 `Uncertain`），其他设备不受影响。
- 脚本日志带 `device`、`script`、`line` 字段；错误计数进入设备状态。

Lua 运行参数：顶层 `lua` 是默认值，`device.lua` 覆盖。

| 字段 | 默认 | 说明 |
|---|---:|---|
| `mem_limit_mb` | 32 | 单设备 VM 内存上限 |
| `hook_instr_limit` | 1000000 | 单次 `on_init/on_tick/on_write` 的指令预算，防死循环（每次回调前重置计数） |
| `callback_timeout_ms` | 1000 | 单次 `on_init/on_tick/on_write` 预算 |
| `fail_threshold` | 3 | 连续回调失败达到该次数后进入 degraded |
| `watch` | true | 是否监听脚本文件变化并热加载 |
| `io.enable` | false | 是否安装 `ctx.io`（D124）；可在 `device.lua.io` 按设备覆盖 |
| `io.timeout_ms` | 200 | 单次 `request/send/recv` 的绝对截止时间（1–60000），也 cap `connect_timeout_ms` |
| `io.idle_gap_ms` | 20 | 收到首字节后判定帧结束的静默间隔（1–60000，运行时取 `min(idle, timeout)`） |
| `io.max_connections` | 8 | 每设备命名连接上限（1–64） |
| `io.allow` | `[]` | 出站白名单；空 = 不限制；含 `/` 匹配串口路径，其余匹配 `host:port`（`*`/`?` 通配） |

进入 degraded 后停止调用 `on_tick`，保持最后值并置 `Bad`，写请求拒绝；恢复途径有三条：
单设备脚本热加载（`POST /api/v1/devices/{id}/reload`，D81）、配置 reload、或进程重启（§7.3）。

#### opt-in 客户端通讯（D124）

`lua.io.enable: true` 后，脚本可在 `on_init`/`on_tick` 中打开命名的 TCP/UDP/串口客户端连接：

完整 API、时序模型、TCP/UDP/串口示例与故障排查见 [docs/lua-io.md](lua-io.md)。

```lua
ctx.io.tcp("plc", { host = "127.0.0.1", port = 502 })
local resp, err = ctx.io.request("plc", frame, 100)
ctx.io.udp("meter", { host = "127.0.0.1", port = 9000 })
ctx.io.serial("line", { path = "/dev/ttyUSB0", baud = 9600 })
```

- 方法：`tcp/udp/serial(name, opts)`、`request(name, frame, timeout_ms?, idle_gap_ms?)`、`send(name, frame, timeout_ms?)`、`recv(name, timeout_ms?, max_len?)`、`close(name?)`、`connections()`；连接名 1–64 字节。
- `timeout_ms` 是**绝对 deadline**：首字节最多等到 deadline，后续字节以 `idle_gap_ms` 判帧尾；慢速/流式对端到 deadline 即返回错误（半帧报 `timeout with partial response`），不会拖住 tick 循环。
- IO 失败返回 `nil, err`，**不抛 Lua 错误**；`request`/`send` 失败即**移除该连接**（迟到的回包不会被下一次请求误收），脚本再次同名构造即重连；`recv` 超时不移除。
- 连接保存在 Rust 侧 per-device 命名注册表（同名幂等复用）；热重载成功保留，`reset_state: true` 成功 reload 后关闭（失败的 reload 不动旧连接）。
- `allow` 非空时：TCP/UDP 同时匹配字面 `host:port` 与解析出的 `ip:port`；串口匹配路径通配；不匹配返回 `not allowed`。
- 多地址解析：TCP 逐个地址尝试（共享 deadline），UDP 按地址族绑定。
- 串口 `open` 在 helper 线程执行，宿主最多等 5s；超时后线程可能仍在驱动里阻塞，脚本应退避重连、不要每拍重开。串口面依赖 `sim-lua/io-serial`，未编入时 `ctx.io.serial` 返回明确错误。
- 主机名 DNS 解析发生在 connect 之前，不受 timeout 约束，现场建议直接写 IP；UDP 单包上限 64 KiB，`recv` 超过 `max_len` 返回错误而不是静默截断。
- `on_write` 内禁止 `ctx.io`（与 `ctx:set` 同一约束），写路径不会被网络阻塞。
- `simulator check` 的 dry-run 不安装 `ctx`，因此永不打开 socket（延续 D84）。

### 5.6 热加载

- 文件 watcher + REST `POST /api/v1/devices/{id}/reload` 两条路径。
- 默认只换代码，保留 `ctx.state`；reload body 的 `reset_state: true` 会重新执行 `on_init`（这是 API 字段，不是配置文件字段）。
- 新脚本 dry-run 失败则回退旧 VM，记录错误，不中断设备。
- 进程重启不保留状态；配置 reload 时未变化的设备保留状态，被重建或换脚本的设备重置；共享脚本重载按设备独立回退。

### 5.7 示例

`examples/scripts/tank.lua`：

> 下面是精简版；完整文件含液位越限时的 quality 设置。

```lua
function on_init(ctx)
  ctx.state.level = 5.0
end

function on_tick(ctx, dt)
  local rated = ctx:param("rated_flow") or 20
  local area = ctx:param("area_m2") or 1.0
  local outflow = (ctx:get("valve_cmd") or 0) / 100 * rated
  local inflow = ctx:get("inflow") or 0
  ctx.state.level = ctx.state.level + (inflow - outflow) / 3600 * dt / area
  ctx.state.level = math.max(0, math.min(10, ctx.state.level))
  ctx:set("outflow", outflow)
  ctx:set("level", ctx.state.level)
end

function on_write(ctx, tag, value)
  if tag == "valve_cmd" then
    return value >= 0 and value <= 100
  end
  return false
end
```

### 5.8 时钟、随机与时间戳

- `clock: real`：调度器按 `device.tick_ms` 睡眠；`dt = min(actual_elapsed, 2 * tick_ms / 1000) * time_scale`，`ctx:now()` 累加仿真秒。clamp 防止机器卡顿造成一次巨大积分跳变。
- `clock: virtual`：不等待墙钟；`dt = device.tick_ms / 1000 * time_scale`，调度器尽快推进。协议服务器仍在实时线程上服务请求；虚拟模式主要用于测试/回放，协议 e2e 用 real 或暂停/步进。
- `simulation.seed` 是根种子，用稳定的 FNV-1a 64 派生（避免 Rust 版本差异）：
  - 设备 seed = `hash(plant.seed, device.id)`；
  - 变量 random seed = `source.random.seed`，缺省 `hash(plant.seed, device.id, variable.id)`；
  - `ctx:random()` 用设备 seed 的独立流，跨 tick 连续；热加载默认保留，进程重启重置。
- `simulation.epoch_ms` 是仿真 0 点的 Unix epoch 毫秒；省略时 real 用启动墙钟，virtual 用 0。`source_ts` / `server_ts` = `epoch_ms + floor(sim_time * 1000)`。
- `ctx:now()` 返回仿真开始以来的秒数（float），不是 epoch；epoch 换算用 `epoch_ms / 1000 + ctx:now()`。
- `ctx:local_day_sec()` 返回 `(启动时本机本地当日秒 + ctx:now()) mod 86400`，时区由操作系统决定；它随仿真时钟（含 `time_scale`）推进，脚本不需要也不允许直接读 `os` 墙钟。
- `time_scale` 只影响仿真时间推进，不改变协议端的 wall-clock 连接、重连和超时语义。

## 6. 协议驱动

### 6.1 编译期：feature 裁剪

```toml
[features]
default = ["opcua", "modbus", "iec104", "rest", "lua"]
opcua = ["dep:async-opcua"]
modbus = []                         # 自研 TCP 帧（PDU 层）
modbus-rtu = ["modbus", "dep:serialport"]   # 复用同一 PDU 层 + RTU 成帧/CRC16；不进 default
iec104 = []
iec101 = []
pmu = []
s7 = []
eip = []
melsec = []
fins = []
dlms = []
dlt645 = ["dep:serialport"]          # DL/T 645-2007：TCP 包装 + 串口；只进 full
rest = ["dep:axum", "dep:tokio-stream"]
lua = ["dep:sim-lua"]
full = ["opcua", "modbus", "modbus-rtu", "iec104", "iec101", "pmu", "s7", "s7-ppi", "eip", "melsec", "fins", "dlms", "dlt645", "rest", "lua"]
```

`GET /api/v1/features` 返回当前二进制实际编入且可用的驱动集合（编入 `modbus-rtu` 时额外报告 `modbus-rtu`）。未实现协议的 feature 名称可预留，但启用配置时必须返回明确 Unsupported；不得伪实现。CI/门禁至少跑 minimal、default、full 三档，外加 `--no-default-features --features modbus-rtu`（串口面单独一档），并断言 default 档的依赖树里查不到 `serialport`。

### 6.2 运行期：DriverManager

驱动实例在配置里命名，每种协议可以有多个实例：

```yaml
drivers:
  modbus_gw1:
    protocol: modbus
    bind: "0.0.0.0:502"
    devices: [tank1, tank2]
    options: { max_connections: 50 }
  opcua_main:
    protocol: opcua
    bind: "0.0.0.0:4840"
    devices: ["*"]
```

```rust
trait ProtocolDriver {
    fn validate(&self, model: &Model, cfg: &DriverCfg) -> Result<()>;
    fn start(&mut self, ctx: DriverCtx) -> Result<()>;
    fn stop(&mut self) -> Result<()>;
    fn status(&self) -> DriverStatus;
    fn rebuild(&mut self, model: &Model, state: Arc<SimulationState>) -> Result<()>;
}
```

- `devices` 是显式允许列表，可含 `"*"`；`filter.types/groups` 是额外谓词。有效集合 = `devices`（缺省为全部）∩ `filter`（存在时）。
- 同一设备在同一**协议面**（`protocol` + `transport`）下最多被一个驱动实例选中；各实例的有效设备集合按 `(protocol, transport)` 分组两两求交，同组非空即语义错误。缺 `transport` 的协议只有一个组，等价于按 `protocol` 判定。
- 配置变更分级：设备过滤、地址映射、协议选项可 live apply；bind/串口/协议栈参数变更要求单驱动 restart。
- 目前只有 Modbus 区分 transport（`options.transport: tcp | rtu`，D56）：两个面各是一个命名实例、各自一套 `ModbusMap`，可以同时服务同一设备——这与 v1「一份点表、两个面」的语义一致，也正是上一条要按 `(protocol, transport)` 分组的原因。
- 模型变更递增 `model_version`；驱动重建投影。OPC UA 先 `cancel` 旧会话再重建，Modbus 重建 `(unit, kind, address)` 索引。
- 协议驱动不拥有独立 image；读走模型快照，写走统一写队列；缓存按 `model_version` 失效。

### 6.2.1 M3 实际运行路径

```text
std simulation thread (LuaRuntime)
  ├─ 每 tick 推进内置源 + Lua，发布 Snapshot（RwLock）
  └─ 接收 WriteRequest（device/tag/value/source/ack）
       ├─ LuaRuntime::write_with_ack（on_write + owner/access）
       ├─ 原子写模型并发布新 Snapshot
       └─ ack 回执

Modbus TCP thread ── read Snapshot / write queue ──┐
OPC UA tokio task  ── read snapshot / write queue ──┼─> same Snapshot + ack
REST/SSE tokio task ── read Snapshot / write queue ──┘
```

`simulator run` 负责启动/停止 enabled 驱动与 REST；e2e 全部用动态端口。单驱动 `rebuild` 是可测试的投影重建原语。

### 6.2.2 M4 DriverManager 与动态配置

`DriverManager` 持有当前 `Arc<Model>`、`SimulationHandle`、命名 driver 实例和 `Registry`：

- `PUT /api/v1/drivers/{id}` 接受完整 `DriverCfg`，返回 `live` 或 `restart-required`；当前实现会在进程内重建投影，bind/protocol/options 变化标记 restart-required。
- `POST /api/v1/config/reload` 从原配置文件读取候选模型；校验失败保留旧模型、旧 driver 和旧 Snapshot。
- 成功 reload 只增加一次 `model_version`；兼容变量值从旧 Snapshot 迁移到新 `SimulationState`，脚本/设备变化按 M2 语义处理。
- `GET /api/v1/config/status` 输出 model_version、driver state/bind/points/last_error/apply_mode。
- `GET /api/v1/events/stream` 通过 SSE 发布 driver_started/stopped/failed、config_applied/rejected。
- reload 采用“新 Simulation + 新 driver set 启动成功后才替换旧集合”；启动失败会重建旧 driver set，避免半更新。

### 6.3 协议投影

| 协议 | Device 投影 | Variable 投影 | 备注 |
|---|---|---|---|
| OPC UA | Device → Object（TypeDefinition 来自 DeviceType） | Variable，带 DataType/AccessLevel/EngineeringUnits/EURange | NodeId 稳定；可选 NodeSet2 导出 |
| Modbus TCP | Device → unit_id 或地址块 | kind/address/type/byte_order/scale | 多 unit 是一等能力 |
| Modbus RTU | 同上（按 driver instance 各自一套 map） | 同 TCP，共用 PDU 层 | 串口；`transport: rtu`；与 TCP 面可服务同一设备（D56） |
| IEC 104 | Device → CA 或 IOA 块 | IOA/TI/quality；控制方向 45–51 | 每设备独立站 |
| IEC 101 | Device → 链路地址/CA/IOA 块 | 同 104 | 串口 |
| S7 | Device → DB/area 块 | DB/byte/bit/type | 模板生成 |
| S7-200 PPI | Device → S7-200 区（ai/aq/sm/v/c/t/i/q/m） | area/byte/[bit]/type | 串口 RS-485；与 S7 是**两个协议**（区码表与链路层都不同，D86）；ai/aq 只容纳 16 位字 |
| DL/T 645 | Device → 表地址（station） | point/di（附录 A 单数据项） | TCP 包装 + 串口 RS-485（`transport: rtu`，2400 8E1）；与 DLMS 是**两个协议**（帧结构与数据标识都不同，D88） |
| EtherNet/IP | Device → tag namespace/assembly | tag/assembly | 显式 + Class 1 |
| MELSEC | Device → D/W/M/X 块 | device/address/type | |
| FINS | Device → DM/CIO 等区域 | area/address/bit | |
| DLMS | Device → 逻辑设备/OBIS | OBIS 对象/类/属性 | |
| PMU | Device → 一个 PMU 子站 | 相量/模拟量/开关量通道 | |

### 6.4 Modbus 多 unit

v1 的最大结构性缺口是“单进程单 unit”。v2 的规则：

- 每台设备可以有自己的 `unit_id` 和独立地址块；一个 Modbus 驱动实例可以暴露多台设备。
- 设备/类型级 `bindings.modbus` 可声明 `blocks`，按 kind 给出基址和容量；`size` 的单位是该 kind 的地址单元（寄存器或位）。

```yaml
bindings:
  modbus:
    unit_id: 1
    blocks:
      holding_register: { base: 0, size: 100 }
      coil: { base: 0, size: 16 }
```

- 变量级 `bindings.modbus` 的 `address` 相对 `blocks[kind].base`；没有 block 时按绝对地址处理。
- 变量未写 `address` 时，按声明顺序在对应 kind 的 block 内自动分配：bool/u16/i16 占 1 个寄存器，f32/u32/i32 占 2 个寄存器；coil/discrete_input 每变量占 1 位且类型必须是 bool；block 容量不足报语义错误。
- 显式 `address` 优先于自动分配；没有 `kind` 的变量不能自动分配，必须显式声明或报错。
- f64/i64/u64/string/bytes/timestamp 不支持 Modbus 绑定，语义校验拒绝。
- 配置校验按 `(driver_instance, unit_id, kind, address)` 检测重叠，含 32 位跨寄存器。
- 网关建模：一个 TCP 监听端 + N 个 unit；不再需要把多台设备挤进一个 unit 的地址空间。

### 6.5 IEC 104 投影（M4）

- 设备级 `bindings.iec104: { ca, ioa_base }`；变量级 `bindings.iec104: { ioa, asdu_type, access }`。
- 缺省 CA=1，缺省 IOA 从 1 开始按设备声明顺序自动分配；同一驱动实例内 `(ca, ioa)` 冲突由模型校验拒绝。
- 支持 STARTDT/STOPDT、GI、COT3 变化上送、时钟同步、45–51 控制、select/execute、QDS 和 CP56Time2a。
- 读只读共享 Snapshot；写走 `WriteSource::Protocol` + ack；拒绝映射为负确认，不维护独立 image。
- `iec104sim-core` 作为 sibling path dev-dep 做第三方 master 对测（MIT）。

### 6.5 模型变更

- 新增/删除设备、改变变量、改变绑定：递增 `model_version`。
- 驱动先 `validate` 新投影；失败则拒绝变更，保持旧模型运行。
- 成功则按驱动能力选择 live apply 或 restart；restart 只影响该驱动实例。

## 7. 运行时架构

### 7.1 线程模型

```text
┌───────────────────── 仿真线程（单线程） ─────────────────────┐
│  write queue → 模型（每设备快照） → Lua VM（每设备一个）      │
│       ↑                                      ↓               │
│       │                                 新 DataValue 快照     │
└───────┼──────────────────────────────────────┼───────────────┘
        │                                      │
  协议驱动任务（tokio/线程）               REST/SSE
  读快照、发写请求                          读快照、推事件
```

- 仿真线程独占模型和 Lua VM，负责 tick、脚本、写队列。
- 协议驱动只读 `ArcSwap` 快照，写通过 `mpsc` + oneshot ack 回仿真线程。
- REST/SSE 读快照；写走同一队列，保证与协议客户端一致。

### 7.2 快照与写队列

- 每台设备一个 `ArcSwap<DeviceSnapshot>`；`DeviceSnapshot` 包含不可变 defs 和当前 `DataValue`。
- tick 时冻结读快照，脚本只读冻结值；提交时原子替换设备快照。
- 写请求带 `source`（protocol/rest）和可选 ack；仿真线程校验 owner/access 后应用。脚本写走 5.3 的 tick 写集合，不经过协议写队列。

### 7.3 REST/SSE

已实现（`crates/simulator/src/rest.rs` 的运行期路由 + `config_api.rs` 的配置路由；
现有 21 条运行期方法+路径保持不变）：

- `GET /healthz`、`GET /readyz`（D31：ready 要求模型已加载且 enabled driver 全部 Running）。
- `GET /api/v1/features`：实际编入且可用的驱动集合。
- `GET /api/v1/model`：设备、变量、绑定、驱动。
- `GET /api/v1/values`；`GET /api/v1/values/{device}/{variable}`；
  `PUT /api/v1/values/{device}/{variable}`（写走统一 WriteSource + ack）。
- `GET /api/v1/values/stream`（SSE）：帧周期**固定 200 ms**（`rest.rs:317`），无客户端可调周期参数。
  v1 有 `?interval_ms=`（clamp 200..=10000、缺省 1000）；v2 不做，因为本环境无消费者且 v2 有意不做
  内嵌 dashboard（D62）——已登记为产品面缺口，见 coverage-matrix §14。
- `POST /api/v1/config/reload`：读取外部 YAML，成功后更新持久化基线/磁盘指纹并返回
  `{model_version, etag, warnings}`；运行期 `PUT /drivers/{id}` overlay 会在此被丢弃并列入
  `runtime_overlay_discarded`。`GET /api/v1/config/status` 输出 `model_version`、`boot_id`、
  `etag`、driver 状态与运行期 overlay，并设置带引号的 `ETag` 响应头。
- `GET /api/v1/events/stream`（SSE：driver started/stopped/failed、config applied/rejected）。

按设备寻址（T6.2 / D81）：

- `GET /api/v1/devices`：设备列表。
- `GET /api/v1/devices/{id}`：单设备定义，比列表多每个变量的绑定键名。
- `GET /api/v1/devices/{id}/values`：该设备当前值，取自与 `/api/v1/values` 同一份快照。
- `POST /api/v1/devices/{id}/reload`：重载该设备的 Lua 脚本。请求经模拟线程控制通道
  下发（engine 只归模拟线程所有，REST 线程不得直接触碰）。`reset_state` 默认 `false`
  以保留 `ctx.state`；被 degradation 停掉的设备可由一次 reload 救回，响应带 `recovered`。
  脚本路径取自运行中的模型，改完文件即生效，不必整套 reload 配置。

实例生命周期（T6.2 / D81）：

- `GET /api/v1/drivers`：实例清单，与 `GET /api/v1/config/status` 同源同形状。
- `PUT /api/v1/drivers/{id}`：运行期 overlay，返回 `live` 或 `restart-required`（D50）、
  `etag` 与 `status`（实际 bind/state/points）；不写 YAML、不更新 `persisted_plant`。
- `POST /api/v1/drivers/{id}/start|stop|reload`：单实例生命周期，**不复用**
  `apply_driver_cfg`（那会整套 stop + 整套重绑，D50/D65）。`stop` 就地停且不动邻居；
  `start` 与 `reload` 都走 D48 `rebuild`——因为各驱动对「stop 后再 start」的能力并不一致
  （modbus 在 `start` 里 `take()` 掉 bind 时建的 listener，S7/EIP 则在 `start` 内重新 bind）。
  **后果：动态端口（`:0`）重绑后地址会变**，因此响应体回实际 `bind`，调用方必须读它。
  状态门：未声明 id 回 404；`enabled: false` 回 409 disabled；start 一个 Running 或
  stop 一个非 Running 回 409 且消息带当前状态。

- `GET /metrics`：Prometheus 文本面（D81）。导出 `simulator_uptime_seconds`、
  `simulator_model_version`、`simulator_ticks_total`、
  `simulator_writes_total{result="ok|rejected"}`、`simulator_loop_tick_milliseconds`
  （循环**实际**周期 = 各设备 tick 的 GCD，不是配置的全局 `tick_ms`）、每驱动
  `simulator_driver_{enabled,devices,points}`，以及 HTTP RED：
  `simulator_http_requests_total{route,method,status}` 与
  `simulator_http_request_duration_milliseconds_total{route}`。
  标签取 `MatchedPath` 路由模板而非请求路径，未匹配路径合并成一个 `unmatched` 桶——
  否则任意设备名都会新造一条时间序列（由 `instances_api` 钉住）。

**hmi-studio-v2 数据面适配（2026-12-19，可选）**

`hmi-studio-v2` 的运行时数据桥需要 rs-iot 的设备目录、SSE 帧和命令信封；本仓提供独立前缀
`/api/v1/hmi/*`，不改变上面 21 条运行期路由及 `/api/v1/config/*` 的契约：

- `GET /api/v1/hmi/devices`、`GET /api/v1/hmi/devreg`：从当前模型生成 rs-iot 形状的
  设备/变量目录；`disabled` 设备不出现，`owner_inst` 固定为 `simulator-v2`。
- `GET /api/v1/hmi/rtdatas/subscribe?dev_id=a,b&interval=1000`：SSE 首帧 `snapshot`，
  其后 `datachange` 只带 JSON 值发生变化的点；cell 为
  `[unix_s, UTC_time, JSON_string]`，与 `hmi-studio-v2/src/lib/sse.ts` 的解析器一致。
- `POST /api/v1/hmi/command/send`：接受 hmi 的
  `{instance, devid, cmd:"write", data:"{\"tag\":\"setpoint\",\"value\":42}"}`，写仍走统一
  owner/access 校验和仿真线程写队列。
- `GET/DELETE /api/v1/hmi/alarms` 返回空快照/成功；`GET /api/v1/hmi/events` 只维持
  SSE 连接。simulator 没有告警生命周期，不伪造 fire/clear 事件。

hmi-studio-v2 可用反向代理只把数据面前缀指向本仓（画面存储仍由原后端负责），例如：

```ts
'/api/v1/rtdatas': { target: 'http://127.0.0.1:28080', rewrite: p => p.replace('/api/v1', '/api/v1/hmi') },
'/api/v1/command': { target: 'http://127.0.0.1:28080', rewrite: p => p.replace('/api/v1', '/api/v1/hmi') },
'/api/v1/devices': { target: 'http://127.0.0.1:28080', rewrite: p => p.replace('/api/v1', '/api/v1/hmi') },
'/api/v1/devreg':  { target: 'http://127.0.0.1:28080', rewrite: p => p.replace('/api/v1', '/api/v1/hmi') },
'/api/v1/alarms':  { target: 'http://127.0.0.1:28080', rewrite: p => p.replace('/api/v1', '/api/v1/hmi') },
'/api/v1/events':  { target: 'http://127.0.0.1:28080', rewrite: p => p.replace('/api/v1', '/api/v1/hmi') },
```

这是一条**数据面边界**，不是把 simulator-v2 伪装成 rs-iot：screens/scenes/symbols、历史
和告警生命周期仍不属于本仓。演示画面收敛为两幅完整因果模型：`plant-demo` 由单个
`plant_demo` 设备承载整条净水工艺链（24 点位），画面上的 `plant_tank` 等六个位号只保留作图元 /
3D 孪生投影 id，全部绑定与命令指向 `plant_demo.*`；`solar-pv` 由单个 `pv_model` 设备承载
（100 点位）。两台设备各自一份 Lua / VM / `ctx.state`，仍遵守 D2/D3，不引入跨设备 get/set。
`pump_run`、`supply_speed` 保持 `owner: client` / `access: RW`，并用 `script_writable: true`
让脚本回写实际状态，使 2D 按钮与 3D 孪生运行位共用同一字段；反洗实际状态仍由只读
`filter_backwashing` 输出。演示 seed 白名单只导出 `plant-demo` 与 `solar-pv`（D118）。

演示包的 `demo-host` 同时作为统一 Web host（D119）：`/` 提供 HMI / Simulator 双入口页，
`/hmi/` 服务 HMI 静态页面，`/simulator/` 反向代理 simulator-v2 内嵌控制台；simulator 控制台
使用的绝对路径 `/assets/*` 与 `/api/v1/*` 也在 `demo-host` 同源转发，而 `/api/v1/user/*`
和 `/api/rsiot/api/v1/*` 仍由 `demo-host` 自己处理。演示配置因此启用 `rest.enable_web: true`；
simulator 控制台的 CSP `default-src 'self'` 在 18080 同源下仍然成立，SSE 流经 `proxy::forward`
保持流式响应。

两套 Web 的顶部导航互为直达入口（D120）：`demo-host` 在 `/hmi/index.html` 注入
`<meta name="simulator-console-url" content="/simulator/">`，hmi-studio-v2 三个顶栏页
读到才渲染入口；simulator-v2 控制台只在 `/simulator` 路径下显示 `HMI 演示 ↗`。
入口由宿主声明而不是硬编码，真实 rs-iot 部署与 standalone 控制台都不会出现死链。

演示包另带一个**配置驱动的通用桌面薄客户端**（D121，`apps/desktop-console/`）：
`core` 是编排内核（TOML 配置、依赖拓扑、健康检查、PID 归属、日志 tail），同时提供
`consolectl` 二进制；`src-tauri` 只是壳，不含进程管理逻辑，每个按钮都调同一份内核。
它通过 `WebviewUrl::External` 打开 `console.toml` 里声明的 Web 入口，因此同一个壳
可以托管任意「后台服务 + 本地 Web 入口」组合，不绑定 simulator-v2。
Linux 演示包现在也带根 `desktop-console`（D126）：构建在 Ubuntu 24.04 Docker 镜像中完成，
运行库（WebKitGTK 4.1/GTK3）由目标系统提供；`consolectl` 仍是无 GUI 依赖的脚本/服务器入口。

仍未实现（诚实边界，勿当成既有能力）：

- USE 的**资源侧**指标（CPU / RSS / fd 数）：`/metrics` 目前只有 RED + 引擎自身计数。
- 设备 degraded 位**不**进 `/metrics`。D63 的 `degraded_points()` 只统计「恰好被无质量面
  读到」的点，当健康度指标会随抓取时机失真；引擎真正的 degraded 位在模拟线程内，
  需要独立查询通道，另立任务。
- 抓取端点本身无鉴权（与其余 REST 面一致；认证是 §2.2 的明确非目标）。

`rest.enable_web` 已激活（D90）：`rest` feature 下由 `include_str!` 内嵌
`web/index.html`、`web/app.css`、`web/app.js`，`GET /` 与 `/assets/*` 同源提供；
`enable_web: false` 时页面/资产 404 而 API 照常，`PUT /config/plant` 修改后下一次请求即生效。
页面含 CSP、无外链/CDN/构建步骤，hash 路由覆盖总览/设备/类型/驱动/实时/配置事件。

设备模型 CRUD 已按 D89/D94 落地：`/api/v1/config/*` 提供 plant、device-types、variables、
devices、drivers 的持久化 CRUD，统一 `If-Match`、纯校验、原子 YAML + 脚本事务、应用回滚报告；
运行期 `PUT /api/v1/drivers/{id}` 仍是 overlay，不进入持久化基线。

### 7.4 配置加载

1. YAML 解析。
2. schema 等价约束校验（计数、范围、枚举、路径根 containment）。
3. 语义校验：ID、引用、owner/access、bindings 合并、同协议面驱动不重叠、Modbus block/地址、
   脚本存在；未使用类型与 disabled 设备同样校验，全部 source 纯编译。
4. Lua dry-run（含未使用类型的默认脚本）。
5. 驱动纯校验：enabled/disabled 全量 options/transport/bind/mapping；不创建 listener；
   未编入协议面的 disabled 驱动只给 warning。
6. 构建模型与投影；失败则拒绝启动/重载，保留旧模型。

### 7.5 容量（100K 变化/秒目标，2026-12-17 实测）

> **可复现入口**：`scripts/capacity-bench/`（`./bench.py smoke` 自检、
> `./bench.py run --group core` 跑达标档；口径、测量方法与踩坑见其 README）。
> 2026-12-18 用该工具箱对下表三档做过复现验证，结论与 D101/D105 一致（见 D108）。
> **T8.6/D109 后的最新全表复测（2026-12-18，D110）**：Lua 因果 120s 高刷 soak
> **10.017 轮/秒 = 1,001,667 点·变化/秒**（100/100 抽样全变、73.1% 单核、RSS 恒 305 MiB、0 停摆）；
> 目标档仍是 1.000 轮/秒（9.3% 单核）。Modbus 100K 点加载由 >16 小时外推降到 **1.06 s**。

**目标口径**：**1000 台虚拟设备 × 每设备 100 个点位 = 100,000 点，且每秒每个点都必须产生新值**。
换到实现上就是 `simulation.tick_ms = 1000`（每秒刷一轮）× 10 万点 = **10 万点·变化/秒**。

两个单位先说清，避免歧义：

- **轮/秒**：每秒把全厂 10 万点刷新几遍。目标 = **1 轮/秒**。
- **点·变化/秒**：轮/秒 × 100,000。目标 = **100,000/秒**。同一件事，差 10 万倍，不要混用。

**统一测试条件**：单机 Linux x86_64，16 核 / 31 GiB；单个 simulator 进程，release 构建。
下表全部为实测；内核/Lua 行为 D110（2026-12-18）复测值，OPC UA 订阅行为 D114 + D116
（2026-12-19，vendor 采样器 + 发布节拍修复后）实测值。原始数据与复现命令见 `verification.md`
D101 / D102 / D103 / D110 / D114 / D116；决策依据见 `decisions.md`。

#### 目标口径（1 轮/秒 = 10 万点·变化/秒）

| 场景 | 测法 | 实测 | 是否达成 |
|---|---|---|---|
| 纯仿真内核 | 10 万点全部由内置源驱动，每秒刷新一次 | **1.000 轮/秒**（ratio 1.00），**0.7% 单核**（线程级），RSS 208 MiB（D110） | **达成**，余量极大 |
| 仿真 + Lua 因果（**100 点全变**） | 每设备一份 Lua 脚本：正弦源 `inflow` 每轮刷新，`on_tick` 再写 99 个 script 变量，即**每设备每秒 100 个点全部产生新值** | **1.000 轮/秒**（ratio 1.00）= **100,000 点·变化/秒**；单设备 100 个点位**逐点比对 100/100 全部变化**；D110：**9.3% 单核**、RSS 285 MiB、120s soak RSS 294 MiB 后平台、**0 脚本失败** | **达成**，单核约用一成（优化前 D103 为 20.1% CPU / 863 MB） |
| OPC UA 订阅端到端 | 一个客户端订阅全部 10 万点，每点每秒变一次即推送（1 s 采样） | **D114 + D116 修复后（`tick_ms: 1000`，60 s，跨仓 e2e）**：rs-iot `opcuaClient` 以生产默认 `publishing_interval=1000`、`queue_size=1` 订阅 1K/10K/100K 点，到达/预期全部 **100.0000%**（100K：6,000,000/6,000,000）；服务端 reads 100,002/s（100%），首 item `source_ts` 全部 1000 ms，CPU 0.4%，RSS 990 MiB。修复前（D116）1K/10K 93.33%、100K 92.84%——丢失在服务端发布节拍，不是客户端队列。D102 10 分钟 soak 为 93,937/s | **达成**（采样器 + 发布节拍都已 100%） |

**其余协议面的 100K 量级（D115，2026-12-19，release，15 s/面，客户端+服务端同进程，CPU 为全进程）**：
探针 `crates/simulator/tests/protocol_capacity.rs`，夹具 `bench.py fixture --protocol <面>`。

| 面 | 读法 | 读吞吐 | 10 万点全表 | CPU | RSS |
|---|---|---:|---:|---:|---|
| Modbus TCP（D110） | 单请求 125 寄存器 | 0.042 ms/请求；单连接 19–20K req/s，4 连接 32,460 req/s | — | — | — |
| IEC 104 GI（D110） | 仓内主站总召 | **28.067 ms / 3,562,935 obj/s** | 28 ms | — | — |
| IEC 104 自发上送（D115） | `tick 100ms / push 200ms` | **479,575 obj/s = 上限（100K/push）的 96%** | — | — | — |
| S7comm | 20 DB × 400 B/PDU | **979,942 reads/s** | **102 ms** | 146% | 583→620 MiB（120 s 趋平台） |
| MELSEC MC 3E | 960 字/请求 | **2,325,351 reads/s** | **43 ms** | 97% | 581→593 MiB |
| FINS（每节点 2 万点） | 每设备 100 项 multi-read | **3,236,624 reads/s** | 9.3 ms / 2 万点 | 96% | 456→464 MiB |
| EtherNet/IP | 单 tag/请求（客户端无批量读） | 15,634 reads/s | 6.4 s | 176% | 431 MiB 恒定 |
| DLMS/COSEM | 单寄存器 `get` | 25,005 reads/s | 4.0 s | 90% | 405 MiB 恒定 |
| DL/T 645-2007 | 单 DI/请求，9,152 DI | 29,841 reads/s | 307 ms / 9,152 DI | 92% | 173 MiB 恒定 |
| PMU（2000 相量） | 25 fps 固定流 | 25.0 fps × 4019 值 = **100,604 值/s** | 固定流 | 3.4% | 149→157 MiB |

**读法**：S7/MELSEC/FINS 是批量读，10 万点全表 9–102 ms，远低于 1 s 目标节拍；EIP/DLMS/DLT645 的
数字是单请求一点的请求率（客户端库形态所限，不是服务端上限）；PMU 容量由 2000 相量 × 25 fps 决定。
串口面（IEC101 / PPI / Modbus RTU / DLT645 RTU）**不报 100K 吞吐**：pty 无真实线速，不可外推。
加载期：S7/MELSEC/IEC101/IEC104 原为 11–21 s（O(n²) 校验/分配），D115 修到 **0.56–1.92 s**。

#### 超出目标的余量（把刷新率往上顶，`tick_ms` 越短要求越高）

**CPU 口径**：本表按 `simulant-tick` **线程级** `schedstat` run_time 差分测量
（D104 起统一为此口径；D103 早期版本混用过进程级 `ps pcpu`，已订正）。
纯仿真场景下进程其余线程基本空闲，两种口径接近但不等价，跨档比较一律用线程级。

| 场景 | 要求 | 实测 | 说明 |
|---|---|---|---|
| 纯仿真内核 | **100 轮/秒**（目标 100 倍，1000 万点·变化/秒） | ratio **0.999**，进程 70.6% CPU（修复前 0.545 / 99.8%） | 内核侧余量约两个数量级 |
| Lua 因果，每轮写 98 点（名字预生成） | 10 轮/秒 | **10.000 轮/秒 = 1,000,000 点·变化/秒**（**73.0% 单核**，305 MiB）；**120s soak 10.017 轮/秒 = 1,001,667 点·变化/秒**（73.1% 单核，RSS 恒 305 MiB，0 停摆，D110） | D105 后达到目标的 10 倍；优化前为 5.00 轮/秒 / 163.66 ms |
| Lua 因果，每轮写 98 点（`string.format` 现算） | 10 轮/秒 | **10.033 轮/秒**（**96.8% 单核**，D110；D105 记 96.87 ms/轮） | 脚本自身造字符串再加约 0.22 µs/次；优化前为 5.30 轮/秒 / 188.65 ms |
| Lua 回调为**空函数** | 10 轮/秒 | **10.00 轮/秒**（**20.71 ms/轮，20.7% 单核**） | 固定开销从 D104 的约 68.25 µs/设备·轮降到约 **14.4 µs**；无 Lua 档每轮 6.33 ms |

**读法**：100K 点·变化/秒（1000 设备 × 100 点，每秒每点都变）**已达成**；D105 后 Lua 因果
只用约 **9–10% 单核**（D112：9.2%），OPC UA 订阅仍是另一条独立链路（D114：100K、1 s 采样 reads 100%、`queue_size=10` 通知 99.8%；D102 10 分钟 soak 93,937 通知/s、约 37–40% 服务端 CPU）。
超出目标 10 倍的高刷档也已达到 **10 轮/秒 = 100 万点·变化/秒**：D110 实测空回调 20.4–22.1% 单核、
预生成名写 98 点 **73.0% 单核且 120s soak 稳定**、`string.format` 现算名 96.8% 单核。
同一差值法拆分，Lua 固定开销从 D104 的约 **68.25 µs/设备·轮** 降到 **14.4 µs**；预生成名写入边际
从 **0.79 µs/次** 降到 **0.55 µs/次**（`string.format` 另加约 0.22 µs/次）。
高刷档仍全部串行在单个仿真线程上，`string.format` 档已接近单核上限；预生成名档保留约 25% 余量。
高刷档每轮墙钟比 CPU 多约 53 ms 的自愿阻塞尚未定位（需 root），目标档 1 轮/秒不受影响。
**写入本身已经是批量的**——脚本内 `ctx:set` 只记进本设备本轮的写槽，`on_tick` 返回后一次性 apply，
每轮只 publish 一次快照；高刷档的成本不在通知扇出，而在每设备调用与脚本自身计算。
证据见 `verification.md` D104（剖析）与 D105（实施复测）。

**协议侧（10 万点规模，不限刷新率；D110/D111 复测项已标注，其余为 D101 旧值）**

| 场景 | 测法 | 实测 |
|---|---|---|
| OPC UA 服务就绪 | 10 万点建成地址空间直到可连接 | **1.05–1.62 秒**（D111；修复前 >183 秒） |
| OPC UA 主动查询 | 上位机批量读 10 万点 | 全表扫描 **54.2 万 reads/s**、热批 **75.8 万 reads/s**（D111 客户端侧含往返；D101 为 41.6–54.6 万） |
| IEC 104 总召（GI） | 10 万点一次性全量上送 | **28.067 毫秒**（≈356 万对象/秒，D110；仓内主站探针） |
| IEC 104 自发上送 | 10 万点持续变化上报（push 200ms） | **49.1 万对象/秒** |
| Modbus TCP 轮询 | 10 万点单面，反复读 125 寄存器 | 单连接 **19,499–20,146 请求/秒**（0.042 ms/请求）；4 连接聚合 **32,460 请求/秒**（D110） |
| Modbus 地址表构建 | 10 万点模型加载（`simulator check`） | **1.05–1.08 秒**（T8.6/D109 修复前 25K 点即 >900s） |
| 管理面单点查询 | HTTP 读任意一点实时值 | **0.38 ms**（修复前 9.51 ms） |

**已知配套约束**：`lua.hook_instr_limit` 默认 1,000,000（`crates/sim-core/src/config.rs:451`）。
2026-12-20 起该 hook 在每次 `on_init`/`on_tick`/`on_write` 前重置，是**单次回调预算**；
此前「默认值会让每设备 100 变量脚本每轮停摆」的结论基于 VM 级累计语义，已不适用。
默认值是否按变量数自适应，仍可随 `implementation-plan.md` **T8.4** 评估。

**未覆盖（诚实边界）**：① 九个从站面的 100K 量级已于 D115 落表（上表），但 EIP/DLMS/DLT645 的
**批量读**上限（客户端库无此 API）、多客户端并发与除 S7 外的 10 分钟 RSS soak 仍未测；串口面
只有加载期数字（pty 无真实线速）；② 10 万点 + Lua + 多个协议面
同时在线的复合场景未测；③ 订阅的 5–8% 差额已由 D114 + D116 修复：根因是 async-opcua `SyncSampler`
与订阅发布节拍两处都用 `Instant::now()` 造成的 100 ms 滑拍（任意规模），vendor 修复后
reads 100%、跨仓 1K/10K/100K 通知 **100.0000%**；缩短采样间隔在 10 万点规模下仍会因饱和更糟；④ Lua 每轮墙钟比 CPU 多出的
**约 55 ms 自愿阻塞未定位**（`ptrace`/tracingfs 权限受限，→ T8.4 第二阶段；目标档不受影响）；⑤ 全部结论为本机 loopback、
单客户端，**不可直接外推到公网/高 RTT 或多客户端场景**；串口类协议受 pty 限制，亦不可外推到真机。

### 7.6 日志 sink（D106）

`simulator run` 在模型加载后、DriverManager 启动前安装一次 `tracing` subscriber：

- `log.level` 映射到 per-target 过滤：`info` 只放行 `simulator`/`sim_core`/`sim_lua` 的 info，
  第三方库默认压到 warn；`debug`/`trace` 才打开 async-opcua 等依赖的完整日志。
- `log.format: text` 输出人类可读行；`json` 每条事件一行 JSON，字段平铺（`timestamp`/`level`/
  `target`/`message` 及事件字段）。两者都写 **stderr**。
- `tracing-log` 兼容层随全局 subscriber 一起安装，依赖里使用 `log` crate 的记录也会进入同一
  sink；`[simulator] ...` 的 stdout 启动/ready/shutdown 行保持不变，供自动化读取。
- `ctx:log(level, ...)` 不再直接写 stderr，而是发 `target=sim_lua` 的 tracing event，字段带
  `device_id`；字符串参数不再包 `String("...")`，可直接按文本阅读。INFO/WARN/ERROR 进入
  日志环，DEBUG/TRACE 仍只受 stderr sink 的级别过滤。
- 第一方从站日志统一 `target=simulator::driver`，字段至少 `driver_id`/`protocol`/`event`；
  四从站和高风险库管协议的 `server_start`/`server_stop`/错误/写回进入 ring。OPC UA 的逐点
  read 为 DEBUG（不默认进 ring），write 与拒绝为 INFO/WARN；S7 DataStore 的 read 为 DEBUG，
  write 带 `area/db/start/count`；EIP 只保证本仓生命周期和写回，第三方 `ethernetip_*` target
  日志保留，不伪造 socket 回调。所有日志都不得包含口令/私钥/完整敏感帧。
- 可观测端点 `logs/recent`、`observability/stream`、`trace` 只接受 loopback 对端；
  `POST /api/v1/drivers/{id}/trace` 仅对 `state=running && trace_kind=raw` 生效，默认 60s、
  上限 300s；`GET /api/v1/trace` 惰性过滤过期项，stop/reload/config apply 清除对应 trace。
- `log.level`/`log.format` 是重启项，运行中的配置应用会把它们列入 `restart_reasons`。

## 8. 配置与 schema

### 8.1 文件布局

```text
plant.yaml                 # 主配置（schema version 1）
scripts/                   # 每台设备一份 .lua
types/                     # 设备类型模板（YAML + 默认 Lua）
schema/plant.schema.yaml   # 配置 schema
```

- `scripts_root` 默认 `scripts`，相对配置文件目录。
- 脚本名只允许 `[A-Za-z0-9_-]+.lua`；路径穿越在加载期拒绝。
- 设备类型 v2.0 内联在 `plant.yaml`；`types/` 用于模板库和 `new-device` 复制来源，后续可支持拆分加载。

### 8.2 校验层级

| 层级 | 内容 | 失败行为 |
|---|---|---|
| 语法 | YAML 可解析 | 拒绝启动 |
| Schema | 字段、类型、枚举、必填、范围 | 拒绝启动，指出 JSON Pointer |
| 语义 | 引用完整性、owner/source/access 矩阵、bindings 合并、同协议面驱动不重叠、Modbus block/地址冲突、脚本存在、驱动设备集合 | 拒绝启动/重载 |
| 运行期 | 脚本 dry-run、协议 bind、端口/串口占用 | 单设备/单驱动 degraded，不影响其他单元 |

## 9. 仓库结构

M0 只有文档与配置；M1 起增加 Rust workspace：

```text
simulator-v2/
  README.md
  docs/architecture.md
  schema/plant.schema.yaml
  examples/plant.example.yaml
  examples/scripts/tank.lua
  types/                     # 设备类型模板
  scripts/                   # 用户脚本
  crates/sim-core/           # M1：模型、值、质量、调度、校验
  crates/sim-lua/            # M2：mlua 沙箱、ctx、physics stdlib
  crates/simulator/          # M3+：bin、DriverManager、REST、协议 feature
```

`sim-core` 不依赖协议库和 mlua，可被测试 harness 或 rs-iot 复用；协议实现不拆成 10 个 crate，避免 workspace 膨胀。

## 10. 里程碑

| 里程碑 | 内容 | 验收 |
|---|---|---|
| M0 | 架构文档、schema、示例配置/脚本 | schema 能校验示例；文档覆盖模型/因果/驱动/运行时 |
| M1 | `sim-core`：模型、校验、内置源、确定性调度 | 单元测试覆盖 owner/access、bindings 合并、seed/clock、Modbus 分配 + 无协议场景测试 |
| M2 | `sim-lua`：每设备 VM、沙箱、热加载、储罐示例 | 确定性测试：同一 seed/dt 输出一致；沙箱限额与 degraded 策略生效 |
| M3 | Modbus 多 unit + OPC UA 对象树 + REST/SSE | 协议 e2e；跨协议读同一 DataValue |
| M4 | feature 裁剪 + DriverManager 动态启停 + 第二个协议（建议 IEC 104） | feature 矩阵构建 + 驱动生命周期测试 |
| M5 | v1 配置迁移 + 同场景差分 + 设备类型库 | v1/v2 重叠协议响应一致；迁移示例可跑 |

## 11. 未来扩展（不属于 v2.0）

- Plant 级脚本/跨设备因果：在 Device 之上加一层，现有 schema 不变。
- IEC 61850 profile 与 ICD 导出：只导出模型语义，不实现 MMS/GOOSE/SV。
- OPC UA NodeSet2 导入/导出。
- 数组/结构体变量。
- 多 Plant、快照/恢复、分布式仿真。
- 历史仿真：明确不做，避免把实时仿真器变成 TSDB。
