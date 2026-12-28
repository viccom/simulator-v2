# Lua 客户端通讯（`ctx.io`）使用指南

本文是设备脚本调用 TCP/UDP/串口 **client** 的完整参考，覆盖配置、API、时序、
连接生命周期、可运行示例与故障排查。协议无关；Modbus 只是示例载荷。

相关：决策 D124/D125、架构 §5.5、配置参考 §4.1、可运行示例
`examples/modbus-lua-io/`。

## 1. 定位与边界

`ctx.io` 是沙箱里**唯一的出站通讯面**，并且必须 opt-in（`lua.io.enable`，默认
`false`）。它是**同步、一问一答**的 client 传输，不是通用网络栈：

| 能力 | 支持 | 说明 |
|---|---|---|
| TCP client | 是 | 懒连接、多地址逐试、断线后需脚本重连 |
| UDP client | 是 | connected socket，datagram 天然保帧 |
| 串口 client | 是 | 需 `sim-lua/io-serial` feature；`full` 已带 |
| 请求/响应 | 是 | `request` = 发送 + 按 deadline/idle 收一帧 |
| 分开发送/接收 | 是 | `send` / `recv`，脚本自己组帧 |
| 被动帧 `on_data` | **否** | 需要接收线程与跨线程回调，不在当前范围 |
| 自动重连 | **否** | `request`/`send` 失败即丢弃连接，脚本再次构造即重连 |
| TLS / HTTP / MQTT | **否** | 不在本功能范围 |
| 服务端 / 监听 | **否** | 只有 client 模式 |

设计约束来自 `sim-lua` 的单线程模型：整个 plant 的设备脚本跑在一条
`simulant-tick` 线程上，任何阻塞调用都会拖住所有设备。因此每个 IO 调用都有
**绝对 deadline**（见 §4），不能用“无限阻塞 + 靠脚本超时”的方式使用。

## 2. 开启方式

### 2.1 全局开启

```yaml
lua:
  io:
    enable: true
    timeout_ms: 200      # 单次 request/send/recv 的绝对 deadline（1–60000）
    idle_gap_ms: 20      # 收到首字节后判定帧结束的静默间隔（1–60000，运行时 ≤ timeout）
    max_connections: 8   # 每设备命名连接上限（1–64）
    allow: []            # 出站白名单；空 = 不限制
```

### 2.2 按设备覆盖

整厂默认关闭、单台设备开启（字段全部可选）：

```yaml
lua: { io: { enable: false } }
devices:
  - id: plc
    type: plc_type
    lua: { io: { enable: true, idle_gap_ms: 10, allow: ["192.168.1.10:502"] } }
```

未写的字段继承全局值；`allow` 是整体覆盖，不是追加。

### 2.3 出站白名单

`allow` 为空表示不限制。非空时：

- 条目含 `/` → 视为**串口路径**通配（`/dev/ttyUSB*`、`/dev/ttyACM0`）。
- 其余 → 视为 **`host:port`** 通配，支持 `*` / `?`（`192.168.1.*:502`、`*:502`）。
- `"*"` 单独表示全部放行。
- TCP/UDP 同时匹配脚本传入的字面 `host:port` 和解析出的 `ip:port`，所以
  `localhost` 别名不能绕过对 `127.0.0.1` 的限制。

```yaml
allow:
  - "192.168.123.2:2002"
  - "192.168.1.*:502"
  - "/dev/ttyUSB*"
```

### 2.4 串口 feature

串口面依赖 `serialport`，不进默认构建：

```bash
cargo run -j 2 -p simulator --features full -- run plant.yaml
# 或只开串口面
cargo run -j 2 -p simulator --features lua-io-serial -- run plant.yaml
```

未编入时 `ctx.io.serial` 仍存在，但返回
`serial io requires the \`io-serial\` feature`，不会静默失败。

## 3. API 参考

所有函数都是 `ctx.io` 表上的**点调用**（`ctx.io.request(...)`，不是冒号）。
IO 失败一律返回 `nil, err`，**不抛 Lua 错误**，因此网络抖动不会把设备打成
`degraded`；只有脚本自己 `error()`/`assert()` 才会。

### 3.1 建立连接

```lua
ctx.io.tcp(name, opts)      -> true | nil, err
ctx.io.udp(name, opts)      -> true | nil, err
ctx.io.serial(name, opts)   -> true | nil, err
```

| 参数 | 说明 |
|---|---|
| `name` | 连接名，1–64 字节，非空；同一设备内唯一 |
| `tcp`/`udp` `host` | 主机名或 IP（必填）；DNS 解析不受超时约束，现场建议直接写 IP |
| `tcp`/`udp` `port` | 0–65535（必填） |
| `tcp` `connect_timeout_ms` | 可选，默认 = `timeout_ms`，并被其 cap |
| `serial` `path` | 设备路径（必填），如 `/dev/ttyUSB0`、`COM4` |
| `serial` `baud` | 默认 9600 |
| `serial` `data_bits` | 5/6/7/8，默认 8 |
| `serial` `parity` | `none`/`even`/`odd`，默认 `none` |
| `serial` `stop_bits` | 1/2，默认 1 |

同名构造是**幂等替换**：已存在同名连接时直接换成新连接（这就是重连方式）。
连接数达到 `max_connections` 时，新名字返回 `connection limit (N) reached`；
同名替换不受该上限影响。

### 3.2 请求/响应

```lua
local resp, err = ctx.io.request(name, frame, timeout_ms?, idle_gap_ms?)
```

发送 `frame`，然后按 §4 的时序收一帧。成功返回二进制字符串；失败返回
`nil, err` 并**移除该连接**（避免迟到回包被下一次请求误收）。

| 参数 | 说明 |
|---|---|
| `frame` | Lua 字符串，可含 `\0`（用 `string.pack` 组帧） |
| `timeout_ms` | 本次调用的绝对 deadline；省略 = 配置值；上限 = 配置值 |
| `idle_gap_ms` | 首字节后的帧尾间隔；省略 = 配置值；上限 = `min(配置值, timeout)` |

### 3.3 分开发送 / 接收

```lua
ctx.io.send(name, frame, timeout_ms?)   -> true | nil, err   -- 失败移除连接
ctx.io.recv(name, timeout_ms?, max_len?) -> data | nil, err  -- 超时保留连接
```

- `send` 只写不读；`recv` 只读一拍（TCP/串口可能返回半包，脚本需自己循环）。
- UDP 的 `recv` 按 datagram 返回；超过 `max_len` 返回
  `datagram of N bytes exceeds max_len (M)`，不会静默截断。
- `recv` 超时返回 `nil, "no data"`，连接仍可用。

### 3.4 关闭与查询

```lua
ctx.io.close(name?)        -> boolean   -- 省略 name 关闭本设备全部连接
ctx.io.connections()       -> { name = "tcp"|"udp"|"serial", ... }
```

## 4. 时序模型（必须理解）

一次 `request` 有两个独立时间参数：

```text
发送 frame
  │
  ├──────────── timeout_ms（绝对 deadline）────────────┤
  │                                                      │
  │   首字节              idle_gap            帧结束      │
  │    │◄──────────────────►│◄────────────────►│         │
  └────┴────────────────────┴──────────────────┴─────────┘
```

- **`timeout_ms` 是绝对 deadline**：从发送开始计，首字节最晚等到 deadline；
  到点还没收齐就返回 `timeout with partial response (N bytes)`（或
  `no response (timeout)`），**不会**因为对端持续吐字节而无限延长。
- **`idle_gap_ms` 是帧尾间隔**：收到首字节后，只要静默超过该间隔就认为一帧
  结束并返回。它远小于 `timeout_ms`，所以“对端立即回包”的请求不会白等一个
  完整超时。

实测（`examples/modbus-lua-io` 同构用例）：

| 场景 | 修复前 | 现在 |
|---|---|---|
| 对端立即回 4 字节、连接保持 | 207 ms（等满 timeout） | **~20 ms**（idle gap） |
| 对端每 ~1 ms 吐 1 字节（trickle） | 可拖到分钟/小时级 | **~120 ms**（deadline 截断） |

预算是**每次调用**的：一个 `on_tick` 里发 N 次 `request`，最坏耗时是
N × timeout。断线时若每拍重连，会每拍卡一个 connect 超时——请做退避。

> `callback_timeout_ms` 目前只做配置校验，代码里没有强制执行；真正约束 IO 的
> 是 `lua.io.timeout_ms`。

## 5. 连接生命周期与热重载

| 事件 | 行为 |
|---|---|
| `on_init` / `on_tick` 内构造 | 建立或替换同名连接 |
| `request` / `send` 失败 | **移除**该连接；下次访问报 `no connection named "x"` |
| `recv` 超时 | 保留连接 |
| 热重载成功（`reset_state: false`） | 连接保留，新 VM 直接复用 |
| 热重载成功（`reset_state: true`） | 连接关闭，需 `on_init` 重建 |
| 热重载失败（如语法错误） | 旧 VM 与旧连接都不动 |
| 进程退出 | 全部关闭 |

推荐的重连模式（不要每拍无条件重连）：

```lua
local function ensure(ctx)
  if ctx.io.connections().plc then return true end
  local ok, err = ctx.io.tcp("plc", { host = ctx:param("host"), port = ctx:param("port") })
  if not ok then
    ctx:log("warn", "connect failed: " .. tostring(err))
    return false
  end
  return true
end
```

## 6. 完整示例

### 6.1 TCP：Modbus TCP 读 + 写

`plant.yaml`（节选）：

```yaml
lua:
  io:
    enable: true
    timeout_ms: 300
    idle_gap_ms: 20
    allow: ["192.168.123.2:2002"]

devices:
  - id: u2
    type: mb_u2
    script: modbus_u2.lua
    params: { host: "192.168.123.2", port: 2002 }
```

`modbus_u2.lua`（读 FC03，写经 `on_write` 排队）：

```lua
local mb = require("modbus")
local retry = require("retry")

local UNIT, FC, ADDR, QTY = 2, 3, 0, 4

local function connect(ctx)
  return ctx.io.tcp("u2", { host = ctx:param("host"), port = ctx:param("port") })
end

local function read_once(ctx)
  local tid = (ctx.state.tid + 1) % 65536
  ctx.state.tid = tid
  local resp, err = ctx.io.request("u2", mb.read_request(tid, UNIT, FC, ADDR, QTY), 300, 20)
  if not resp then
    connect(ctx)
    return false, err or "no response"
  end
  local values, perr = mb.parse_read_response(resp, tid, UNIT, FC, QTY)
  if not values then return false, perr end
  return true, values
end

local function write_once(ctx, pending)
  local tid = (ctx.state.tid + 1) % 65536
  ctx.state.tid = tid
  local resp, err = ctx.io.request(
    "u2", mb.write_single_request(tid, UNIT, pending.addr, pending.value), 300, 20)
  if not resp then
    connect(ctx)
    return false, err or "no response"
  end
  return mb.check_write_response(resp, tid, UNIT, pending.addr, pending.value)
end

local function flush_pending(ctx)
  local queue = ctx.state.pending
  if not queue or #queue == 0 then return end
  ctx.state.pending = {}
  for _, pending in ipairs(queue) do
    local ok, err = retry.retry(1, function() return write_once(ctx, pending) end)
    ctx:log(ok and "info" or "warn",
      string.format("FC06 addr=%d value=%d %s", pending.addr, pending.value,
        ok and "ok" or ("failed: " .. tostring(err))))
  end
end

function on_init(ctx)
  ctx.state.tid = 0
  ctx.state.pending = {}
  connect(ctx)
end

function on_tick(ctx, dt)
  flush_pending(ctx)
  local ok, values = retry.retry(1, function() return read_once(ctx) end)
  if not ok then
    for i = 0, QTY - 1 do ctx:set_quality("hr" .. i, "bad", "read failed") end
    return
  end
  for i = 0, QTY - 1 do
    ctx:set("hr" .. i, values[i + 1])
    ctx:set_quality("hr" .. i, "good")
  end
end

-- ctx.io 在 on_write 内被禁止：只入队，下一拍发送
function on_write(ctx, tag, value)
  local index = tag:match("^hr(%d+)$")
  if not index then return false end
  local addr = tonumber(index)
  if addr == nil or addr >= QTY then return false end
  if math.type(value) ~= "integer" or value < -32768 or value > 32767 then return false end
  table.insert(ctx.state.pending, { addr = addr, value = value })
  return true
end
```

### 6.2 UDP：同一套帧，换传输

UDP 与 TCP 的差别只在构造函数与 datagram 语义：

```lua
ctx.io.udp("u2", { host = "192.168.123.2", port = 2002 })
local resp, err = ctx.io.request("u2", frame, 300, 20)
```

- 一问一答天然按 datagram 保帧，`idle_gap_ms` 基本用不上。
- 单包上限 64 KiB；`recv` 超过 `max_len` 会报错而不是截断。

### 6.3 串口：Modbus RTU

串口帧 = `unit + PDU + CRC16(小端)`，复用 rs-iot 的 `algo/crc16.lua`：

```lua
local mb = require("modbus")   -- 内部 require("crc16")
local UNIT, FC, ADDR, QTY = 1, 4, 0, 6

function on_init(ctx)
  local ok, err = ctx.io.serial("line", {
    path = "/dev/ttyUSB0", baud = 9600,
    data_bits = 8, parity = "none", stop_bits = 1,
  })
  assert(ok, err)
end

function on_tick(ctx, dt)
  local resp, err = ctx.io.request("line", mb.rtu_read_request(UNIT, FC, ADDR, QTY), 500, 20)
  if not resp then
    ctx:log("warn", "rtu read failed: " .. tostring(err))
    return
  end
  local values, perr = mb.rtu_parse_read_response(resp, UNIT, FC, QTY)
  if not values then
    ctx:log("warn", "rtu parse failed: " .. tostring(perr))
    return
  end
  for i = 0, QTY - 1 do ctx:set("ir" .. i, values[i + 1]) end
end
```

没有物理串口时用 socat 建回环对：

```bash
socat -d -d pty,raw,echo=0,link=/tmp/ttySlave pty,raw,echo=0,link=/tmp/ttyMaster
# 脚本 path 填 /tmp/ttySlave，另一端用 cat/脚本收发
```

### 6.4 多连接与查询

```lua
ctx.io.tcp("plc", { host = "10.0.0.1", port = 502 })
ctx.io.udp("meter", { host = "10.0.0.2", port = 9000 })
for name, kind in pairs(ctx.io.connections()) do
  ctx:log("info", string.format("%s=%s", name, kind))
end
ctx.io.close("meter")
```

## 7. 错误处理模式

```lua
local resp, err = ctx.io.request("plc", frame, 300, 20)
if not resp then
  -- err 是稳定可读的字符串；连接已被移除
  ctx:log("warn", "request failed: " .. tostring(err))
  ctx:set_quality("power", "bad", "comm lost")
  return
end
```

- **不要**用 `pcall` 包 `ctx.io`：IO 失败本来就返回 `nil, err`，不会抛错。
- `retry.lua`（复制自 rs-iot）只适合“偶发单次失败”，重试会重复占用 timeout 预算；
  断线场景请退避（例如连续失败后每 N 拍再试）。
- 失败时用 `ctx:set_quality(..., "bad", reason)` 标记，而不是把旧值当新值。

## 8. 安全与运维

- `lua.io.enable` 默认关闭；未开启时 `ctx.io` 为 `nil`，脚本可用
  `if ctx.io then ... end` 做兼容。
- `on_write` 内禁止 `ctx.io`（与 `ctx:set` 同一约束），写路径不会被网络阻塞。
- `simulator check` 的 dry-run 不安装 `ctx`，因此**永不打开 socket**；脚本只应
  在回调里访问 `ctx.io`，不要在顶层 chunk 里连网。
- 白名单是防误配/防横向移动的第一道门；脚本来自本地文件时风险可控，若将来
  支持在线编辑 Lua，白名单应视为必需。
- 日志不要打印完整报文中的口令/密钥；Modbus 场景一般没有，但自定义协议要注意。
- `ctx:log(level, ...)` 走结构化 tracing（target `sim_lua`，字段 `device_id`），可被
  `/api/v1/logs/recent` 过滤；不要在 message 里拼接 secret。

## 9. 限制与已知边界

- 单线程 tick：一个设备的 IO 会拖慢全厂；靠 deadline 与退避控制，T8.5 分片
  落地后才能按设备隔离。
- 无 `on_data` 被动帧：纯推送型设备只能轮询。
- 无自动重连：失败后需脚本显式再构造。
- 串口 `open` 最多等 5s；坏驱动下 helper 线程可能滞留，脚本应退避，不要每拍重开。
- DNS 解析不受 timeout 约束；现场建议直接写 IP。
- UDP 响应缓冲上限 64 KiB；`recv` 超 `max_len` 报错而非截断。
- `recv` 是单次读，可能返回半包；需要完整帧请用 `request` 或自己循环。

## 10. 故障排查

| 错误/现象 | 原因 | 处理 |
|---|---|---|
| `attempt to index a nil value (field 'io')` | `lua.io.enable` 未开 | 开启配置；或脚本加 `if ctx.io` |
| `no connection named "x"` | 未构造、或上次 `request`/`send` 失败被移除 | 重新调用构造函数 |
| `endpoint host:port is not allowed by lua.io.allow` | 白名单不匹配 | 补条目或改地址；注意字面与解析 IP 都会匹配 |
| `serial path "..." is not allowed ...` | 串口路径不在白名单 | 补 `/dev/ttyUSB*` 之类条目 |
| `connection limit (N) reached` | 每设备连接数超上限 | `close` 不用的连接，或调 `max_connections` |
| `timeout with partial response (N bytes)` | 对端到 deadline 仍在发 | 确认帧尾/`idle_gap_ms`；必要时加大 `timeout_ms` |
| `no response (timeout)` | 首字节都没到 | 查链路/从站；`connect_timeout_ms` 是否够 |
| `modbus exception fc=4 code=0x01` | 从站拒绝该功能码（如 unit1 只读） | 正常现象；换支持的功能码/寄存器 |
| `serial io requires the \`io-serial\` feature` | 构建未带串口面 | 用 `--features full` 或 `lua-io-serial` |
| `serial open ...: timed out after 5s` | 串口被占用/驱动卡死 | 检查占用与驱动；退避重试 |
| `datagram of N bytes exceeds max_len (M)` | UDP 包大于 `recv` 上限 | 调大 `max_len`（≤64 KiB） |
| 设备反复 degraded | 脚本自己 `assert`/`error` | IO 失败用返回值处理，别在回调里 assert |

## 11. 实测记录（2026-12-21）

参考从站 `192.168.123.2:2002`（mbslave.exe）：

| 链路 | unit1 FC04 0..5 | unit2 FC03 0..3 | 写 unit2 addr 0/1 |
|---|---|---|---|
| Modbus TCP | `(0,0,24905,0,0,11617)` | `(13107,17476,24901,11620)` | `0x3333/0x4444` 成功并保留 |
| Modbus UDP | `(0,0,25370,0,0,12082)` | `(21845,26214,25366,12085)` | `0x5555/0x6666` 成功并保留 |
| Modbus RTU over TCP | `(0,0,26227,0,0,12939)` | `(30583,-30584,26223,12942)` | `0x7777/0x8888` 成功并保留 |

unit1（FC04 输入寄存器）对 FC06/FC16 均回 `illegal function (0x01)`，符合只读
语义；unit2（FC03 保持寄存器）可写，停掉 simulator 后直读从站仍保留写入值。
示例工程：`examples/modbus-lua-io/`（含 `modbus.lua`、`crc16.lua`、`retry.lua`）。
