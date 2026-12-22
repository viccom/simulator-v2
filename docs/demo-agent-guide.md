# AI Agent 二次开发指南 — simulator-v2 + hmi-studio-v2 演示包

> 本目录是**已编译的演示包**：没有源码、没有 Cargo 工程、没有前端工程，也没有 skill / MCP。
> 你能改的是**数据与配置**（YAML / Lua / JSON / TOML）；**不能**改已编译二进制与前端产物。
>
> **本文件不预置 API 清单作为权威。** 服务在运行，后端就是你的文档：
> 任何写代码/改配置的动作之前，先用 `curl` 调后端 API 把能力、字段、当前状态查清楚（§2）。
> 文末 §9 的速查表只是「探测过的例子」，以实时返回为准。

## 0. 目录与运行面

```text
.
├── plant.yaml          # 仿真模型：设备类型 / 设备 / 变量 / 仿真参数 / Lua 限制
├── scripts/            # 每设备一份 Lua 因果脚本；可建 scripts/lib/ 放公共模块
│   ├── plant_demo.lua
│   └── pv_model.lua
├── seed/               # HMI 资源种子（demo-host 启动时读入内存）
│   ├── screens/*.json  # 2D 画面文档（plant-demo、solar-pv）
│   ├── scenes/         # 3D 场景文档（本包为空）
│   └── symbols/        # 「我的符号」组合图元（本包当前没有，可自建）
├── web/hmi/            # hmi-studio-v2 构建产物（只读，勿改）
├── bin/                # simulator / demo-host / consolectl（只读，勿改）
├── desktop-console     # Linux 桌面壳（Windows 为 desktop-console.exe；只读，勿改）
├── console.toml        # 桌面控制台编排配置
├── run.sh / run.cmd    # 旧版启动脚本
├── AGENTS.md           # 本文件
└── README.txt
```

**服务与入口**

| 服务 | 监听 | 作用 |
|---|---|---|
| `simulator` | `127.0.0.1:28080` | 仿真内核 + REST + `/api/v1/hmi/*` 数据面 + 内嵌控制台 |
| `demo-host` | `127.0.0.1:18080` | 统一 Web 入口：`/` 首页、`/hmi/` HMI、`/simulator/` 控制台 |

**启动 / 停止**

- Linux：`./desktop-console`（需要 X11/Wayland 和 WebKitGTK 4.1 运行库）；无界面服务器用
  `./bin/consolectl start | stop | status | snapshot` 或 `./run.sh`。
- Windows：双击 `desktop-console.exe`（`run.cmd` 是旧版兜底脚本）
- **同一时刻只用一种方式**，否则端口冲突。
- HMI 登录：`POST /api/gw/login`（HMI 实际使用）与 `POST /api/v1/user/login` 等价，**必须带非空 JSON body**：

  ```bash
  curl -X POST http://127.0.0.1:18080/api/v1/user/login \
    -H 'content-type: application/json' \
    -d '{"user_id":"admin","pass":"任意非空"}'
  ```

  成功返回 `{"status":"ok","token":"demo-token","user":{...}}`。失败响应取决于请求前提：

  - 不带 `Content-Type` + 空 body → **415** `Unsupported Media Type`（axum `Json` 提取器在进入 handler 前拒绝）
  - `Content-Type: application/json` + 空 body → **400** `Failed to parse the request body as JSON: EOF while parsing a value at line 1 column 0`
  - `Content-Type: application/json` + `{}` 或 `user_id`/`pass` 为空 → **401** `invalid user or password`

**改完怎么生效**

| 改动 | 生效方式 |
|---|---|
| `scripts/*.lua` | `lua.watch: true` 时**下一个 tick 自动热重载**（保留 `ctx.state`）。强制重载：`POST /api/v1/devices/<id>/reload`（空 body 保留状态；`{"reset_state":true}` 重置并重跑 `on_init`）。要干净初态就 `consolectl stop simulator && consolectl start simulator` |
| `plant.yaml` | `POST /api/v1/config/reload`（返回新的 `model_version`）；结构大改或报错时重启 simulator |
| `seed/screens`、`seed/scenes`、`seed/symbols` | 重启 demo-host：`consolectl stop demo-host && consolectl start demo-host`（或全停全起） |
| 替换整份 `web/hmi/` | 不需要重启（`index.html` 无缓存头，`assets/` 带内容 hash） |
| `console.toml` | 重启 GUI 壳或重新 `consolectl` |

> 服务地址可用 `http://127.0.0.1:18080`（经 demo-host 反代）或 `http://127.0.0.1:28080`（simulator 直连）；
> 下文所有 `/api/...` 路径在两者上都可用（除 `/api/rsiot/api/v1/*` 仅 demo-host 提供）。

---

## 1. 第一步永远是调 API（运行期自发现）

演示包没有 OpenAPI 文档、没有源码可读。**后端 API 就是唯一权威**，而且它已经提供了专门用于发现的端点。
顺序如下，每一步都是一条真实可执行的命令（`B=http://127.0.0.1:18080`）：

### 1.1 探测顺序

```bash
B=http://127.0.0.1:18080
./bin/consolectl status                      # 0) 两个服务 alive/healthy，否则先 start

curl -s $B/api/v1/features                  # 1) 编译进了哪些能力（本包 ["rest","lua"]）
curl -s $B/api/v1/config/protocols          # 2) 协议面清单：逐项看 compiled 字段，false = 本包不可用
curl -s $B/api/v1/model                     # 3) plant + 每设备 (id/type/script/tick_ms/enabled)
curl -s $B/api/v1/config/status             # 4) etag / model_version / ready / 已启动驱动
curl -s $B/api/v1/config/device-types       # 5) 类型 + 全部变量定义（type/kind/owner/access/range…）
curl -s $B/api/v1/config/devices            # 6) 设备清单
curl -s $B/api/v1/config/devices/<id>       # 7) 单设备：device + effective_variables（合并后真相）
curl -s $B/api/v1/config/scripts            # 8) 脚本清单 + used_by_types / used_by_devices
curl -s $B/api/v1/devices/<id>/values       # 9) 当前实时值（含 quality）
curl -s $B/api/v1/hmi/devices               # 10) HMI 绑定面板用的设备树
curl -s $B/api/rsiot/api/v1/screens         # 11) 画面族；scenes / symbols 同形
```

**必须遵守的探测纪律**

- **流式端点必须带超时**：`values/stream`、`events/stream`、`hmi/rtdatas/subscribe`、`hmi/events` 是 SSE 长连接，
  `curl -N ... --max-time 2` 才会返回；裸 `curl` 会挂死你的 shell。
- **`/healthz` `/readyz` `/metrics` 在 18080 上是 404**——它们只在 simulator 直连 `:28080` 上存在；demo-host 没有反代它们。健康检查用 `consolectl status`。
- **写操作前先读 etag**：`PUT /api/v1/config/plant` 等需要 `If-Match: "<etag>"`，etag 来自 `GET /api/v1/config/status` 或任何 GET 响应体。
  不带返回 **428** `precondition_required`（响应里带 `current_etag`）；带了但过期返回 **409** `model_version_conflict`——重新 GET 再提交，不要盲目重试。
- **先验后用**：改模型 JSON 先 `POST /api/v1/config/validate`（不落盘）；要落盘再 `POST /api/v1/config/reload`（从磁盘重读）或 `PUT` 整份。
- **错误形状**：simulator 返回 `{"code":..., "error":...}`（如 404 `not_found`、写被脚本拒绝 422 `write rejected`）；demo-host 返回纯文本 `resource not found`。两者都经 18080。
- **404 ≠ 不存在**：路径写错、方法不对（如对只读端点 POST）都会 404。先用 GET 探路。

### 1.2 怎么从 API 回答推导出「能做什么」

| 你看到的 | 推论 |
|---|---|
| `features` 不含 `opcua`/`modbus`/… | 协议从站不可用；`protocols[].compiled=false` 只是旁证 |
| `protocols[].compiled=false` 全部 | 往 `plant.yaml` 写 `drivers:` 不会启动任何面 |
| `config/devices/<id>.effective_variables[].owner` | 决定谁能写这个变量（§3.1 表） |
| `config/scripts[].used_by_devices` 为空、`used_by_types` 有值 | 脚本挂在类型上（`default_script`），设备未单独覆盖 |
| `screens` GET 有、PUT 后重启丢失 | 资源是内存态，持久化只能写 `seed/`（§4.4） |
| `history/batch` 返回空 `points` | 没有历史后端，趋势图元只能用实时缓冲 |
| `/api/agent/*` 返回 503 | AI 助手在演示包关闭 |

**不要靠猜。** 本文 §3–§7 给出的字段名、图元 id、props 键，全部来自对当前实例的探测；如果你的探测结果与之不符，以探测结果为准并顺手修正本文件。

### 1.3 能力边界：能开发什么、不能开发什么

#### 可以开发（只改数据/配置，无需重编译）

1. **仿真因果模型（Lua）**
   - 修改 / 新增 / 删除 `scripts/*.lua`，以及 `scripts/lib/*.lua` 公共模块（脚本内用 `require("模块名")`）。
   - 修改 / 新增设备类型、设备、变量（类型、kind、owner、access、单位、量程、精度、默认值）。
   - 用 `source:` 直接生成变量（constant / sine / random / ramp / step / expr），不必写 Lua。
   - 调整 `simulation`（`tick_ms` / `clock` / `seed` / `time_scale` / `epoch_ms`）与 `lua` 限制。
   - 每个设备一个独立 Lua VM / 独立 `ctx.state`，**脚本只能访问本设备变量，禁止跨设备**。
2. **HMI 2D 画面（`seed/screens/*.json`）**
   - 新建 / 修改 / 删除画面；布局、图元、点位绑定、按钮命令、管线、分组、子画面（`model`）。
   - 使用内置 211 个图元（§4.2：69 个 `ah-*` + 142 个 `hp-*`/`pi-*`）以及 `sys-line`、`text-vue`。
   - 3D 孪生标注（`twin3d.label` / `twin3d.yawDeg`）→ `/hmi/view/<id>?mode=3d` 自动投影。
3. **HMI 组合图元（`seed/symbols/*.json`，「我的符号」）**
   - 用现有图元拼组合模板，供编辑器左面板「我的符号」拖用（拖入即展开为独立子图元）。
   - **不能**新增底层渲染器组件（§5）。
4. **编排与入口（`console.toml`）**
   - 标题、`auto_start` / `auto_open`、`close_behavior`、超时、Web 入口列表。
   - 改端口时需同步三处：`plant.yaml` 的 `rest.bind`、`console.toml` 的 `args`/`health`、`demo-host` 的 `--sim`（§6）。
5. **用 REST / SSE 做自动化验证**（§9）。

#### 不能开发（缺源码 / 缺能力 / 需重编译）

| 想做的事 | 为什么不行 | 可行的替代 |
|---|---|---|
| 新增协议从站（Modbus / OPC UA / IEC104 / S7 / EIP / …） | 演示包只编译了 `rest` + `lua`：`GET /api/v1/features` 返回 `["rest","lua"]`；`GET /api/v1/config/protocols` 里全部 `compiled: false`。往 `plant.yaml` 加 `drivers` 不会启动任何协议面 | 只做 REST / HMI 面；需要协议从站请用完整版 simulator |
| 新增 Lua 内置 API、改沙箱/超时实现 | `sim-lua` 编译在 `bin/simulator` 里 | 只能用现有 `ctx` API + 纯 Lua；限制只能通过 `plant.yaml` 的 `lua:` 调参数。`ctx.io` 的 TCP/UDP/串口面都可经 `lua.io.enable` 开启（本包已编入串口），见 §3.2.1 |
| 新增底层图元（`vue` / `custom-svg` / `svg` 组件） | 图元注册表编译在 `web/hmi/assets/*.js` 里；`tag` 未注册时渲染为「未注册图元」占位框 | 用现有图元组合（§5），或写 `seed/symbols` 组合模板 |
| 修改 HMI 行为 / 路由 / 主题 / 登录逻辑 / 编辑器功能 | 前端是压缩构建产物，手改不可维护、无法验证 | 只改种子数据；要改行为必须换整份 `web/hmi/` 构建产物 |
| 修改 demo-host 的路由、认证、聚合逻辑 | 编译在 `bin/demo-host` | — |
| 历史数据 / 趋势后端 | `/api/rsiot/api/v1/history/batch` 恒返回空 `points` | `ah-trend-chart`、`ah-sparkline` 有**实时**环形缓冲可用；`ah-hist-trend` 与全部 `ah-bi-*` 没有历史数据 |
| 告警规则引擎 / 告警生命周期 | `/api/v1/hmi/alarms` 是空 stub | 在 Lua 里把越限结果写进变量，画面用 `ah-status-badge` / `ah-alarm-badge` 按值显示 |
| 通过界面/API 改完就持久化 | demo-host 的 screens/scenes/symbols 是**内存态**：seed 只在启动时读盘，PUT 不回写 | 改 `seed/` 文件后重启 demo-host；或把 `GET` 结果存回 `seed/`（见 §4.4） |
| 用户 / 角色 / 权限 | 演示登录任意非空密码，无 ACL | — |
| AI 助手面板 | `/api/agent/*` 固定返回 503 | — |
| 手写 3D 场景（`SceneDoc`） | `seed/scenes/` 为空，包里没有 SceneDoc 样例或 schema | 用 2D→3D 孪生（`/hmi/view/<id>?mode=3d`）；3D 场景编辑仅 UI 内存态可用 |

---

## 2. 动手纪律

- **先备份**要改的文件（例如复制到 `/tmp/`，不要留在包内）。
- **不要改** `bin/`、`web/hmi/`、`logs/`、`.desktop-console/`。
- 改端口前核对 §6 三处同步。
- 在共享机上先 `./bin/consolectl status`，别停掉别人正在用的服务。
- 校验 YAML/JSON 语法后再 reload；`POST /api/v1/config/validate` 可先验证模型而不应用。
- 探测 SSE 端点一律 `--max-time 2`；不要在循环里对 `hmi/events`、`values/stream` 发裸请求。
- 任何不确定的字段名/端点：先 `curl` 看真实返回，再决定怎么写；不要从本文件或画面 JSON 反推后端行为。

---

## 3. 因果模型开发（simulator-v2）

### 3.1 `plant.yaml` 结构

```yaml
version: 1
plant: { id: hmi-causal-demo, name: "...", description: "..." }

simulation:
  tick_ms: 200          # 全局 tick（毫秒）
  clock: real           # real | virtual
  seed: 7               # 随机源根种子
  # epoch_ms: 0               # 可选：仿真 0 点的 Unix 毫秒；省略时 real 用启动墙钟
  # time_scale: 1.0     # 可选：仿真时间倍率

scripts_root: scripts   # Lua 脚本根目录（相对于本文件）

lua:
  watch: true           # 脚本改动热重载
  # 可调限制（默认值）：mem_limit_mb: 32, hook_instr_limit: 1000000,
  #                     callback_timeout_ms: 1000, fail_threshold: 3

rest: { enabled: true, bind: "127.0.0.1:28080", enable_web: true }
log: { level: info, format: text }

device_types:
  <type_id>:
    description: "..."
    default_script: plant_demo.lua    # 相对于 scripts_root
    variables:
      - id: tank_level
        type: f32
        kind: measurement            # measurement|status|control|setpoint|configuration|diagnostic
        access: R                    # R | RW
        owner: script                # script | client | source
        unit: "%"
        range: [0, 100]              # 仅元数据（给 HMI 显示），运行时不截断
        precision: 1
        default: 50
        description: "TK-101 原水池液位"
        # 可选：script_writable: true   # owner=client 时允许脚本回写
        # 可选：script_override: true   # owner=source 时允许脚本覆盖
        # 可选：source: { sine: { amplitude: 10, period_s: 60, offset: 50 } }

devices:
  - id: plant_demo
    type: water_plant
    description: "..."
    # 可选：name, script（覆盖 default_script）, enabled, tick_ms,
    #       lua（单设备覆盖限制）, params（ctx:param 读取）, overrides（变量覆盖）, bindings
```

**变量 owner 语义（核心）**

| owner | 谁写 | 脚本能否写 | 说明 |
|---|---|---|---|
| `script` | Lua `ctx:set` | 是 | 计算结果（测量值/状态） |
| `client` | HMI / REST 写值（需 `access: RW`） | 仅当 `script_writable: true` | 设定值/控制命令；脚本 `ctx:get` 读，必要时回写实际状态 |
| `source` | `source:` 生成器 | 仅当 `script_override: true` | 演示波形；脚本可覆盖 |

**类型**：`bool` / `i16` / `u16` / `i32` / `u32` / `i64` / `u64` / `f32` / `f64` / `string` / `bytes` / `timestamp`。
**指针引用**：脚本里用变量 `id`（如 `ctx:get("tank_level")`）；HMI 绑定用 `"<device_id>.<variable_id>"`（如 `plant_demo.tank_level`）。

### 3.2 Lua 脚本契约

每个设备一份脚本（`scripts_root/<device.script 或 type.default_script>`），在独立 VM 中运行。

全局回调（按需定义，至少定义一个）：

```lua
function on_init(ctx) end          -- 启动时一次：初始化 ctx.state（可 ctx:set 初值）
function on_tick(ctx, dt) end      -- 每个 tick：dt = 本拍仿真秒数
function on_write(ctx, tag, value) -- 客户端写变量：返回 true 接受，false/nil 拒绝
  -- 注意：on_write 内禁止 ctx:set / ctx:set_quality（会报错）
  -- 用 ctx.state 记下意图，到 on_tick 里再应用
end
function on_start(ctx) end         -- 可选：不能写模型
function on_stop(ctx) end          -- 可选：不能写模型
```

`ctx` API（全部可用）：

| 调用 | 作用 |
|---|---|
| `ctx.state` | 每设备持久 Lua 表（跨 tick / 热重载保留） |
| `ctx:get(tag)` | 读本设备变量当前值（nil 表示未知） |
| `ctx:get_full(tag)` | 读 `{value, quality, quality_reason, source_ts, server_ts}` |
| `ctx:set(tag, value)` | 写本设备变量（类型按声明校验；不可写会报错） |
| `ctx:set_quality(tag, "good"\|"uncertain"\|"bad", reason?)` | 设置质量位 |
| `ctx:param(name)` | 读 `devices[].params[name]` |
| `ctx:now()` | 仿真开始以来的秒数 |
| `ctx:local_day_sec()` | 本机本地时间当日秒数（0..86399，机器时区；随仿真时钟推进） |
| `ctx:random()` | `[0, 1)` 随机数（种子化） |
| `ctx:log(level, ...)` | 写 stderr（`level` 如 `"info"`） |
| `ctx.io` | **opt-in**（`lua.io.enable`，默认关闭）：TCP/UDP/串口 client，`request/send/recv/close`；见 §3.2.1 |

**沙箱与限制**：只开放 Lua 标准库 `table / string / math / coroutine`；没有 `io` / `os` / `package` / `debug`；唯一的出站通讯面是显式 opt-in 的 `ctx.io`（默认关闭，D124/D125）。
`require("name")` 只允许加载 `scripts/lib/<name>.lua`（`.` 转 `/`，禁止 `..` 与绝对路径）。
默认：内存 32 MB、每回调 1,000,000 条指令（每次 `on_init`/`on_tick`/`on_write` 前重置计数）、
回调超时 1000 ms、连续失败 3 次 → 设备降级。

**最小脚本骨架**

```lua
function on_init(ctx)
  ctx.state.level = 50
end

function on_tick(ctx, dt)
  local setpoint = ctx:get("tank_setpoint") or 50
  ctx.state.level = ctx.state.level + (setpoint - ctx.state.level) * dt * 0.1
  ctx.state.level = math.max(0, math.min(100, ctx.state.level))
  ctx:set("tank_level", ctx.state.level)
end

function on_write(ctx, tag, value)
  if tag == "pump_run" then
    ctx.state.pump_run = (value ~= 0)
    return true
  end
  return false
end
```

**热重载语义**：`lua.watch: true` 时，保存脚本会在下一 tick 重新加载并**保留 `ctx.state` 顶层字段**；
新增状态字段要写成 `ctx.state.x = ctx.state.x or <默认值>`，或 `POST /api/v1/devices/<id>/reload` 带 `{"reset_state":true}`（或重启 simulator）获得干净初态。
脚本加载时会校验：未定义任何回调会失败；`plant.yaml` 加载时也会对所有 `default_script` 做语法试运行。

#### 3.2.1 客户端通讯：TCP / UDP / 串口（`ctx.io`）

本包的 `bin/simulator` **已编入** TCP、UDP、串口三种 client 链路（串口依赖已打包），
默认关闭。在 `plant.yaml` 顶层打开：

```yaml
lua:
  io:
    enable: true
    timeout_ms: 300      # 单次 request/send/recv 的绝对 deadline
    idle_gap_ms: 20      # 首字节后判定帧结束的静默间隔
    max_connections: 8   # 每设备命名连接上限
    allow: []            # 出站白名单；空=不限；建议按现场收紧
```

也可以按设备覆盖（整厂关闭、单台开启）：

```yaml
devices:
  - id: plc
    type: your_type
    lua: { io: { enable: true, allow: ["192.168.1.10:502"] } }
```

方法（全部是点调用；失败返回 `nil, err`，**不抛 Lua 错误**）：

| 调用 | 说明 |
|---|---|
| `ctx.io.tcp(name, {host, port, connect_timeout_ms?})` | TCP client；`connect_timeout_ms` 被 `timeout_ms` cap |
| `ctx.io.udp(name, {host, port})` | UDP client（connected socket，一问一答一个 datagram） |
| `ctx.io.serial(name, {path, baud?, data_bits?, parity?, stop_bits?})` | 串口；默认 9600 8N1 |
| `ctx.io.request(name, frame, timeout_ms?, idle_gap_ms?)` | 发一帧、收一帧 |
| `ctx.io.send(name, frame, timeout_ms?)` | 只发；失败会丢弃连接 |
| `ctx.io.recv(name, timeout_ms?, max_len?)` | 只收一拍；超时保留连接 |
| `ctx.io.close(name?)` | 关闭一个 / 全部 |
| `ctx.io.connections()` | `{name = "tcp"\|"udp"\|"serial", ...}` |

要点：

- `name` 1–64 字节；同名构造 = 替换（重连）。
- `timeout_ms` 是**绝对 deadline**；首字节后静默超过 `idle_gap_ms` 即认为帧结束。
  快速对端只付 idle gap，不会等满 timeout；慢速/流式对端到 deadline 即截断。
- `request`/`send` 失败会**移除连接**；下次请求报 `no connection named "x"`，
  再次构造即重连。`recv` 超时不移除。
- `on_write` 内禁止 `ctx.io`（与 `ctx:set` 同理）；写请求先放 `ctx.state`，
  `on_tick` 再发。
- `allow`：含 `/` 的条目匹配串口路径，其余匹配 `host:port`（支持 `*`/`?`）；
  TCP/UDP 同时匹配字面 host 与解析出的 IP。
- 单线程 tick：一个 `on_tick` 里 N 次 request 最坏 N×timeout；断线要退避，
  不要每拍重连。
- `simulator check` 不执行 `on_init`，因此即使 enable 了也不会在 check 阶段开 socket。

**TCP 示例（Modbus TCP FC03 读 2 个寄存器）**

```lua
function on_init(ctx)
  local ok, err = ctx.io.tcp("plc", { host = ctx:param("host"), port = ctx:param("port") })
  assert(ok, err)
end

function on_tick(ctx, dt)
  -- MBAP(tid=1, pid=0, len=6, uid=1) + FC03(addr=0, qty=2)
  local frame = string.pack(">I2I2I2BBI2I2", 1, 0, 6, 1, 3, 0, 2)
  local resp, err = ctx.io.request("plc", frame, 300, 20)
  if not resp then
    ctx:log("warn", "read failed: " .. tostring(err))
    return
  end
  local r0, r1 = string.unpack(">hh", resp, 10)  -- 跳 7B MBAP + fc + byte count
  ctx:set("temp", r0)
  ctx:set("speed", r1)
end
```

**UDP 示例**

```lua
ctx.io.udp("meter", { host = "192.168.1.20", port = 9000 })
local resp, err = ctx.io.request("meter", frame, 300)
```

一次 request 对应一个 datagram；`recv` 超过 `max_len` 会报错而不是静默截断；
单包上限 64 KiB。

**串口示例（Modbus RTU）**

```lua
local function crc16(data)
  local c = 0xFFFF
  for i = 1, #data do
    c = c ~ data:byte(i)
    for _ = 1, 8 do
      if c & 1 ~= 0 then c = (c >> 1) ~ 0xA001 else c = c >> 1 end
    end
  end
  return string.pack("<I2", c)
end

function on_init(ctx)
  local ok, err = ctx.io.serial("line", { path = "/dev/ttyUSB0", baud = 9600 })
  assert(ok, err)
end

function on_tick(ctx, dt)
  -- unit1 FC04 addr=0 qty=6
  local body = string.pack(">B", 1) .. string.pack(">BHH", 4, 0, 6)
  local resp, err = ctx.io.request("line", body .. crc16(body), 500, 20)
  if not resp then
    ctx:log("warn", "rtu read failed: " .. tostring(err))
    return
  end
  for i = 0, 5 do
    ctx:set("ir" .. i, string.unpack(">h", resp, 4 + i * 2))  -- 跳 unit+fc+bc
  end
end
```

Windows 串口路径写 `COM4` 之类；没有物理串口时可用 `socat` 建 pty 对做回环。

**写路径（`on_write` 排队）**

```lua
function on_write(ctx, tag, value)
  if tag ~= "cmd" then return false end
  ctx.state.pending = { addr = 0, value = value }  -- 只记意图
  return true
end

function on_tick(ctx, dt)
  local p = ctx.state.pending
  if p then
    ctx.state.pending = nil
    local body = string.pack(">B", 2) .. string.pack(">BHh", 6, p.addr, p.value)
    local resp, err = ctx.io.request("line", body .. crc16(body), 500, 20)
    if not resp then ctx:log("warn", "write failed: " .. tostring(err)) end
  end
  -- 然后正常轮询读
end
```

### 3.3 验证因果模型

```bash
B=http://127.0.0.1:18080

# 列出脚本与它们被哪些设备类型/设备使用
curl -s $B/api/v1/config/scripts

# 读某设备全部变量当前值
curl -s $B/api/v1/devices/plant_demo/values

# 订阅某设备实时变化（SSE，首帧 snapshot）
curl -N "$B/api/v1/hmi/rtdatas/subscribe?devid=plant_demo" --max-time 3

# 写一个 client 变量（等价于 HMI 按钮）
curl -s -X POST $B/api/v1/hmi/command/send -H 'content-type: application/json' \
  -d '{"devid":"plant_demo","cmd":"write","data":"{\"tag\":\"pump_run\",\"value\":1}"}'

# 改完 plant.yaml 后热应用（校验 + 应用）
curl -s -X POST $B/api/v1/config/reload

# 只校验不改：先 GET 当前模型，再 POST /api/v1/config/validate
curl -s $B/api/v1/config/plant
```

也可以直接看内嵌控制台：`http://127.0.0.1:18080/simulator/`（总览 / 设备 / 类型 / 实时数据 / 配置与事件）。

---

## 4. HMI 画面开发（hmi-studio-v2）

### 4.1 画面文件格式

`seed/screens/<id>.json`（推荐带包装；也接受裸 `doc` + 文件名作 id）：

```json
{
  "id": "plant-demo",
  "version": 1,
  "doc": {
    "name": "净水工艺演示（plant 因果模型）",
    "group": "演示",
    "canvasCfg": {
      "width": 1280, "height": 800, "scale": 1, "color": "#F0F0F0",
      "img": "", "guide": true, "adsorp": true, "adsorp_diff": 3,
      "transform_origin": { "x": 0, "y": 0 },
      "drag_offset": { "x": 0, "y": 0 }
    },
    "gridCfg": { "enabled": true, "align": true, "size": 10 },
    "json": [],
    "eventList": [],
    "eventFlow": []
  }
}
```

`doc.json[]` 是图元数组，每个元素：

```json
{
  "id": "pd-vb-tk101",
  "title": "值块",
  "type": "vue",                 // vue | svg | custom-svg | sys-line | group | model
  "tag": "ah-value-block",       // 图元 id（§4.2）；sys-line / text-vue 见下
  "binfo": { "left": 1040, "top": 20, "width": 220, "height": 110, "angle": 0 },
  "props": { "label": "TK-101 液位", "value": 0, "unit": "%", "precision": 1,
             "min": 0, "max": 100, "show_limits": true, "ll": 5, "l": 15,
             "h": 85, "hh": 95, "show_sp": false, "sp": 0, "prio": 0,
             "quality": 0, "compact": false, "fill": "#1F4E79" },
  "binds": [
    { "id": "bd-pd-vb-tk101", "pel_id": "pd-vb-tk101",
      "bind_id": "plant_demo.tank_level", "bind_name": "tank_level",
      "bind_attr": "props.value.val", "bind_mapping": [], "triggers": [] }
  ],
  "events": [],
  "ports": [],
  "common_animations": { "val": "", "delay": "delay-0s", "speed": "slow", "repeat": "infinite" },
  "active": false, "hide": false, "lock": false, "resize": true, "rotate": true
}
```

要点：

- **`props`**：保存态是扁平值；运行时归一化为 `{val}` 描述符，所以 **`bind_attr` 要写 `props.<key>.val`**（如 `props.value.val`、`props.h.val`、`props.state.val`）。
- **`binds[].bind_id`**：`<device>.<variable>`；`bind_name` 是变量名；`bind_mapping` 留 `[]`（现有画面均为空）。
- **`pel_id`**：绑定所属图元 id；`bind_attr` 指向该图元 props 的哪个键。
- **`twin3d`**（可选）：`{"label": "TK-101 原水池", "yawDeg": 180}` → 3D 孪生视图标签与朝向。
- **`text-vue` 文字**：`type: "vue", tag: "text-vue"`，`props: {text, fill, fontSize, fontFamily, vertical}`。
- **`sys-line` 管线**：`type/tag = "sys-line"`，`props: {stroke, stroke-width, marker-start, marker-end, point_position: [{x,y}...], bind_anchors: {start:{type:"rc",id:"<图元id>"}, end:{...}}}`。
- **`group` 组合**：`type: "group"`，`children: [...]`（子图元 binfo 为相对组合的百分比）。持久组合用编辑器 Ctrl+G 生成更稳。
- **`model` 子画面**：`type: "model"`，`model_json: {canvasCfg, json}`（嵌套深度上限 1）。

### 4.2 内置图元目录（211 个）

计数口径是编辑器左面板可拖入的底层图元：69 个宿主图元（`ah-*`）+ 142 个行业包图元
（112 个 `hp-*` + 30 个 `pi-*`）。`sys-line`、`text-vue`、`group`、`model` 是结构/文字/组合入口，
不计入 211。行业包来自 `@iotgit/hmi-core/packs/industry`，随本包前端编译产物提供，不需要额外安装。
`seed/screens/plant-demo.json` 已实际使用 `pi-filter` 与 `pi-pump-metering`，不是占位 tag。

#### 4.2.1 宿主图元（69 个，`tag` = `ah-*`）

| 分组 | 图元 id |
|---|---|
| 过程设备 | `ah-pump` `ah-fan` `ah-agitator` `ah-motor` `ah-tank` `ah-level-gauge` `ah-wind-turbine` `ah-bracket` `ah-cabinet` |
| 阀门管件 | `ah-gate-valve` `ah-butterfly-valve` `ah-check-valve` `ah-ball-valve` `ah-safety-valve` `ah-solenoid-valve` `ah-flow-meter` |
| 仪表计量 | `ah-gauge-pressure` `ah-thermometer` `ah-water-meter` `ah-gas-meter` `ah-power-gauge` |
| 新能源 | `ah-solar-array` `ah-inverter` `ah-transformer` `ah-breaker` `ah-busbar` `ah-battery` |
| 电气与操作 | `ah-digital-display` `ah-meter-panel` `ah-dis-switch` `ah-push-button` `ah-selector-switch` `ah-stack-light` |
| 导航与趋势 | `ah-nav-button` `ah-dev-selector` `ah-trend-chart` |
| 工业功能件 | `ah-value-block` `ah-sparkline` `ah-status-badge` `ah-alarm-badge` `ah-quality-badge` `ah-pipe` `ah-area-card` `ah-zone-frame` `ah-dev-faceplate` `ah-hist-trend` `ah-panel-title` `ah-kpi-card` `ah-legend` |
| BI 数据图表 | `ah-bi-kpi` `ah-bi-trend` `ah-bi-rank` `ah-bi-pie` `ah-bi-stack` `ah-bi-heat` `ah-bi-table` `ah-bi-matrix` `ah-bi-stack-area` `ah-bi-bars` `ah-bi-spike` `ah-bi-alarms` `ah-bi-window` `ah-bi-gauge` `ah-bi-scatter` `ah-bi-radar` `ah-bi-boxplot` `ah-bi-calendar` `ah-bi-progress` `ah-bi-waterfall` |

图元类型（`element.type`）：`ah-push-button`/`ah-value-block`/`ah-status-badge`/`ah-trend-chart` 等是 `vue`；
大多数过程设备是 `svg`；`ah-gauge-pressure`/`ah-thermometer`/`ah-stack-light`/`ah-power-gauge`/`ah-water-meter`/`ah-gas-meter` 是 `custom-svg`。
**每个图元有哪些 `props`**：以现有 `seed/screens/*.json` 的真实样例为准（`ah-value-block`、`ah-status-badge`、`ah-push-button`、`ah-gauge-pressure`、`ah-tank` 等都有现成例子），或在编辑器右侧属性面板查看。

> `seed/screens/` 里没有出现的图元（多数 BI 图元、`ah-hist-trend` 等）需要自己写 `props`；
> 可先用编辑器拖一个到画布、看右栏属性名，再保存/导出得到正确形状（但注意：编辑器保存是**内存态**，需按 §4.4 存回 seed）。

#### 4.2.2 行业图元包（142 个，`tag` = `hp-*` / `pi-*`）

这些图元全部是 `svg` 型，默认自带图形数据；`props` 主要是两个颜色变量：
`--mt-hp-line`（线色）与 `--mt-hp-static`（填充色）。不写 props 也能拖入和渲染。

| 分组 | 数量 | 图元 id |
|---|---:|---|
| 泵类 | 18 | `hp-centrifugal` `hp-diaph` `hp-pumphidra` `hp-pumpjet` `hp-pumpgear` `hp-pumpturbi` `hp-pumpcentri1` `hp-pumpvacuum` `hp-pumpcentri2` `hp-pumpscreew` `hp-pumpblower` `hp-pumpgear2` `hp-pumphorizo` `hp-pumpscreew2` `hp-pumpperis` `hp-pumpfeed` `pi-pump-centrifugal` `pi-pump-metering` |
| 压缩机与风机 | 17 | `hp-compvoid` `hp-compfan` `hp-comppiston` `hp-compring` `hp-compejector` `hp-compdiaph` `hp-comprotary` `hp-compscrew` `hp-compair` `hp-compreci` `hp-compreci2` `hp-compsilence` `hp-compturbo` `hp-comprotary2` `hp-compring2` `pi-compressor` `pi-fan` |
| 阀门 | 11 | `hp-valveax` `hp-valvebx` `hp-valvecx` `pi-valve-ball` `pi-valve-butterfly` `pi-valve-check` `pi-valve-control` `pi-valve-gate` `pi-valve-globe` `pi-valve-relief` `pi-valve-three-way` |
| 换热器 | 14 | `hp-exchtube` `hp-exchheat` `hp-exchanger1` `hp-exchanger2` `hp-exchanger3` `hp-exchanger4` `hp-exchanger5` `hp-exchanger6` `hp-exchanger7` `hp-exchanger8` `hp-exchanger9` `hp-exchfilter` `pi-heat-exchanger-plate` `pi-heat-exchanger` |
| 储罐与塔器 | 13 | `hp-tank1` `hp-tank2` `hp-tank3` `hp-tank4` `hp-tank5` `hp-tank6` `hp-tank7` `hp-tank8` `hp-tank9` `pi-column` `pi-tank-horizontal` `pi-tank-open` `pi-tank-vertical` |
| 分离与干燥 | 20 | `hp-centrifuge1` `hp-centrifuge2` `hp-centrifuge3` `hp-centrifuge4` `hp-crusher1` `hp-crusher2` `hp-crusher3` `hp-crusher4` `hp-crusher5` `hp-crusher6` `hp-crusher7` `hp-drier1` `hp-drier2` `hp-drier3` `hp-drier4` `hp-drier5` `hp-filter2` `hp-filter3` `pi-filter` `pi-strainer-y` |
| 搅拌与输送 | 9 | `hp-agitator-prop` `hp-agitator-turbo` `hp-agitator-disc` `hp-agitator-paddle` `hp-nozzle` `hp-nozzle2` `hp-feeder` `hp-feeder2` `hp-feeder3` |
| 管件与管线 | 23 | `hp-fitting1` `hp-fitting2` `hp-fitting3` `hp-fitting4` `hp-fitting5` `hp-fitting6` `hp-fitting7` `hp-fitting8` `hp-fitting9` `hp-fitting10` `hp-fitting11` `hp-fitting12` `hp-fitting13` `hp-pipi1` `hp-pipi2` `hp-pipi3` `hp-pipi4` `hp-pipi5` `hp-pipi6` `hp-pipi7` `pi-flange` `pi-line-electric` `pi-line-process` |
| 仪表与变送器 | 5 | `pi-instrument-field` `pi-tag-ft` `pi-tag-lt` `pi-tag-pt` `pi-tag-tt` |
| 动力与辅件 | 12 | `hp-motor` `hp-misc1` `hp-misc2` `hp-misc3` `hp-misc4` `hp-misc5` `hp-misc6` `hp-misc7` `hp-misc8` `hp-webcam` `pi-motor` `pi-reducer` |

3D 孪生会为这 142 个图元给出判定：30 个 `pi-*` 中 24 个有设备语义，6 个是明确的展示件
（`pi-line-electric`、`pi-line-process` 与 4 个 `pi-tag-*`）；112 个 `hp-*` 以灰盒兜底投影。
实际模型键与共享关系可用 `/hmi/twin-models` 工具页核对。

### 4.3 绑定与命令

**读值绑定**（把变量值写到某个图元属性）：

```json
"binds": [{
  "id": "bd-1", "pel_id": "<图元 id>",
  "bind_id": "plant_demo.tank_level", "bind_name": "tank_level",
  "bind_attr": "props.value.val", "bind_mapping": [], "triggers": []
}]
```

常见 `bind_attr`：`props.value.val`（值块/数显）、`props.h.val`（罐液位 0–100）、`props.state.val`（状态徽标）、`props.fill.val`（颜色）、`props.gauge.val`（表盘）。

**写值命令**（按钮）。`ah-push-button` 的 `props` 带 `devid` / `tag` / `value`，`events` 用 `customCode`：

```json
"events": [{
  "id": "ev-cmd", "type": "click", "action": "customCode", "change_attr": [],
  "custom_code": "$rsiot.send($getItemAttrByID($item_info.id, 'props.devid.val'), $getItemAttrByID($item_info.id, 'props.tag.val'), $getItemAttrByID($item_info.id, 'props.value.val'));",
  "event_flow_ids": [], "trigger_rule": {}
}]
```

- 目标变量必须是 `owner: client`（且 `access: RW`），否则写入被拒。
- 页面跳转按钮：`"custom_code": "$mtEventCallBack('nav', $item_info.id, '<目标画面 id>');"`。
- 命令等价于 `POST /api/v1/hmi/command/send`（§9）。

### 4.4 新增 / 修改画面（持久化流程）

1. 直接编辑 `seed/screens/<id>.json`（新建画面就从现有画面复制一份改 `id`/`name`/`json`）。
2. 重启 demo-host：`./bin/consolectl stop demo-host && ./bin/consolectl start demo-host`。
3. 浏览器验证：
   - 列表：`http://127.0.0.1:18080/hmi/`
   - 运行：`http://127.0.0.1:18080/hmi/view/<id>`（`?mode=3d` / `?mode=both` 看 3D 孪生）
   - 编辑：`http://127.0.0.1:18080/hmi/edit/<id>`

**如果是在浏览器编辑器里改的**（保存只写内存）：用 `GET` 把当前文档取回并存成 seed 文件，再重启 demo-host：

```bash
curl -s http://127.0.0.1:18080/api/rsiot/api/v1/screens/<id> > seed/screens/<id>.json
```

`GET` 的返回正好是 `{id, doc, version}` 包装格式，可直接作为 seed 文件；**包装里的 `version` 会被保留**。
如果只保存 `.doc` 或省略 `version`，demo-host 会把它当成裸文档，重启后从 `version: 1` 开始。
`scenes` / `symbols` 同理。
删除画面：删掉 `seed/screens/<id>.json` 并重启 demo-host（或 `DELETE` 内存态）。

### 4.5 3D 孪生

- `twin3d.label`（可选 `twin3d.yawDeg`）只提供 3D 铭牌与朝向，**不是投影开关**；是否投影由图元的 `tag` 分类规则和模型键决定。未判定/展示件可能只在 2D 出现，具体以 `/hmi/twin-models` 的判定清单为准。
- 这是无源码条件下**唯一可靠**的 3D 能力；不要试图手写 `seed/scenes/*.json`（没有样例与 schema）。

---

## 5. 图元开发：能做的与不能做的

### 5.1 可以：组合图元（「我的符号」）

在 `seed/symbols/<id>.json` 写（`id` 建议 `sym-` 前缀）：

```json
{
  "id": "sym-pump-set",
  "version": 1,
  "doc": {
    "name": "泵组（泵+状态灯）",
    "width": 160,
    "height": 140,
    "combin_json": {
      "type": "group", "tag": "group",
      "binfo": { "left": 0, "top": 0, "width": 160, "height": 140, "angle": 0 },
      "props": {},
      "children": [
        { "id": "c1", "type": "svg", "tag": "ah-pump", "title": "泵",
          "binfo": { "left": 0, "top": 0, "width": 96, "height": 96, "angle": 0 },
          "props": { "fill": "#1677ff" }, "binds": [], "events": [], "ports": [] },
        { "id": "c2", "type": "vue", "tag": "ah-status-badge", "title": "状态",
          "binfo": { "left": 0, "top": 100, "width": 140, "height": 30, "angle": 0 },
          "props": { "fill": "#5B6570", "state": 0, "label": "泵", "texts": "停止,运行,故障,维护,离线" },
          "binds": [], "events": [], "ports": [] }
      ]
    }
  }
}
```

- 重启 demo-host 后，编辑器左面板出现「我的符号」分组；拖入画布即**展开为独立子图元**、逐项可改。
- 存储 id 未带 `sym-` 时，编辑器注册项会自动补 `sym-` 前缀。

### 5.2 不能：新增底层渲染器

- `web/hmi/assets/*.js` 是编译产物，图元组件按 `tag` 注册在 bundle 里。
- 屏幕里出现未注册的 `tag` 会渲染成「未注册图元」占位框（不是报错，但什么也不显示）。
- `type: "custom-svg"` 不是「任意 SVG 字符串」——它同样要求 `tag` 指向已编译的 custom-svg 组件。
- 因此：**无源码时无法发明新的原始图形**，只能组合现有 211 个图元（§4.2）或用 `text-vue`/`sys-line` 拼。

### 5.3 无源码时的扩展策略

1. 先查现有 211 个图元的 props（看 `seed/screens/*.json` 或编辑器右栏），大多数工业场景能直接组合出来。
2. 复杂组合存成 `seed/symbols` 模板，复用给多个画面。
3. 缺少的视觉元素用 `text-vue`（文字）+ `sys-line`（线）+ `group`（分组）近似。
4. 若确实缺原始图元：只能获取完整 `hmi-studio-v2` 源码新增图元、重新 build 后整份替换 `web/hmi/`。

---

## 6. `console.toml` 与端口

`console.toml` 管服务编排（`consolectl` 与桌面壳共用）：

```toml
[app]
title = "simulator-v2 + HMI 演示"
auto_start = true
auto_open = true
close_behavior = "keep"   # keep 关窗不停服务；stop 关窗即停

[[services]]
id = "simulator"
program = "bin/simulator"
args = ["run", "plant.yaml"]
health = "tcp://127.0.0.1:28080"
start_timeout_ms = 30_000

[[services]]
id = "demo-host"
program = "bin/demo-host"
args = ["--bind", "127.0.0.1:18080", "--sim", "http://127.0.0.1:28080",
        "--hmi-dir", "web/hmi", "--seed-dir", "seed"]
depends_on = ["simulator"]
health = "http://127.0.0.1:18080/"

[[web_entries]]
id = "landing"
title = "演示首页"
url = "http://127.0.0.1:18080/"
service = "demo-host"
default = true
```

- `id` 只允许 `[A-Za-z0-9_-]`（会成为日志名/窗口 key）；最多一个 `default = true`。
- **改端口必须三处同步**：`plant.yaml` 的 `rest.bind`、`console.toml` 里 simulator 的 `health` 与 demo-host 的 `--sim`、`console.toml` 里 demo-host 的 `args`/`health`/web entry URL。
- 改完 `console.toml` 需重启壳（或 `consolectl stop && consolectl start`）。
- 三个 Web 入口共用同一个应用窗口（点另一个只会导航，不会新开窗口）。
- Linux 包只带应用二进制，不捆绑 WebKitGTK/GTK；目标机缺少运行库时 `desktop-console`
  会启动失败，可改用 `bin/consolectl`（无 GUI 依赖）。

---

## 8. 交付前自检

- [ ] 动手前跑过 §1.1 的探测链，字段/能力以实时返回为准，没有凭记忆或本文猜测。
- [ ] 改过的文件语法正确（YAML 可被 `config/reload` 接受；JSON 可 `jq .` 解析）。
- [ ] `scripts/*.lua` 不跨设备（只用本设备变量）；`on_write` 里没有 `ctx:set`。
- [ ] 画面引用的 `bind_id` 在 `plant.yaml` 里真实存在（`GET /api/v1/config/devices` 或 `/api/v1/hmi/devices` 可查）。
- [ ] 按钮写的变量是 `owner: client` 且 `access: RW`；写后能读到脚本回写的状态。
- [ ] 新画面 / 新符号已写入 `seed/` 并在重启 demo-host 后仍能加载（不是只在内存里）。
- [ ] 重启全部服务后演示仍正常：`/`（200）、`/hmi/`（可登录、画面可见）、`/simulator/`（可访问）。
- [ ] 没有留下临时备份文件、调试日志或半成品画面。
- [ ] 没有修改 `bin/`、`web/hmi/`、`logs/`、`.desktop-console/`。

## 9. REST / SSE 速查（**非权威**，只是 §1 探测过的例子）

> 这张表是某次探测的快照，用来省你的时间；字段与行为以实时返回为准。
> 发现表里没有的端点就补上（顺手更新本文件）。

| 方法与路径 | 用途 |
|---|---|
| `GET /api/v1/features` | 编译进来的 feature（本包 `["rest","lua"]`）——**能力发现第一跳** |
| `GET /api/v1/config/protocols` | 协议面清单，逐项 `compiled` 字段——判断协议从站可用性 |
| `GET /healthz` `GET /readyz` `GET /metrics` | **仅 `:28080` 直连**；18080 上 404，别当健康检查用 |
| `GET /api/v1/model` | 模型摘要（版本、设备数等） |
| `GET /api/v1/config/plant` | 当前模型（含 `etag`、`model_version`、`plant`） |
| `POST /api/v1/config/reload` | 从磁盘重载 `plant.yaml` |
| `POST /api/v1/config/validate` | 校验模型 JSON（不应用） |
| `PUT /api/v1/config/plant` | 整份替换（**需 `If-Match: <etag>`**） |
| `GET /api/v1/config/device-types` / `.../{id}` / `.../{id}/variables` | 设备类型/变量查询（支持 POST/PUT/DELETE） |
| `GET /api/v1/config/devices` / `.../{id}` | 设备查询（支持 CRUD、`PATCH {enabled}`） |
| `GET /api/v1/config/scripts` | 脚本清单（含 `used_by_types` / `used_by_devices`） |
| `GET /api/v1/devices` / `GET /api/v1/devices/{id}/values` | 设备与当前值 |
| `POST /api/v1/devices/{id}/reload` | 重载该设备 Lua；body `{}` 保留状态，`{"reset_state":true}` 重置 |
| `GET /api/v1/values/stream` | 全量值 SSE（200ms） |
| `GET /api/v1/hmi/devices` | HMI 设备树（编辑器绑定面板用） |
| `GET /api/v1/hmi/rtdatas/subscribe?devid=<id>` | HMI 点值 SSE（snapshot + datachange） |
| `POST /api/v1/hmi/command/send` | 写点（`{"devid","cmd":"write","data":"{\"tag\":...,\"value\":...}"}`）；写 `owner: script` 变量返回 **422** `write rejected` |
| `GET /api/rsiot/api/v1/screens[/<id>]` | 画面列表 / 单画面（GET/PUT/DELETE；PUT body 是 `doc` 本身） |
| `GET /api/rsiot/api/v1/screens/<id>/versions` | 内存版本历史（重启后丢失） |
| `POST /api/rsiot/api/v1/screens/<id>/rollback` | `{"to_version":N}` 回滚（内存态） |
| `GET/PUT/DELETE /api/rsiot/api/v1/scenes[/<id>]` | 3D 场景族（同上） |
| `GET/PUT/DELETE /api/rsiot/api/v1/symbols[/<id>]` | 「我的符号」族（同上） |
| `POST /api/gw/login` / `POST /api/v1/user/login` | 演示登录（JSON body `{"user_id","pass"}`，见 §0）→ `demo-token`；缺失/空字段 401 `invalid user or password` |
| `GET /api/agent/*` | 固定 503（演示包关闭 AI 助手） |

`GET /api/v1/config/plant` 的实际响应形状（结构骨架；`device_types` / `devices` 的具体内容省略，字段以实时返回为准）：

```json
{
  "model_version": 1,
  "etag": "<opaque>",
  "plant": {
    "version": 1,
    "plant": { "id": "hmi-causal-demo", "name": "...", "description": "..." },
    "simulation": { "tick_ms": 200, "clock": "real", "seed": 7, "time_scale": 1.0, "epoch_ms": null },
    "lua": {
      "watch": true,
      "mem_limit_mb": 32,
      "hook_instr_limit": 1000000,
      "callback_timeout_ms": 1000,
      "fail_threshold": 3,
      "io": {
        "enable": false,
        "timeout_ms": 200,
        "idle_gap_ms": 20,
        "max_connections": 8,
        "allow": []
      }
    },
    "scripts_root": "scripts",
    "types_root": "types",
    "rest": { "enabled": true, "bind": "127.0.0.1:28080", "enable_web": true },
    "log": { "level": "info", "format": "text" },
    "device_types": {},
    "devices": [],
    "drivers": {}
  },
  "redacted_fields": []
}
```

注意：`lua` 在 `plant.lua`，不是响应顶层；顶层是 `model_version`、`etag`、`plant` 和 `redacted_fields`。

**注意**：`/api/rsiot/api/v1/screens|scenes|symbols` 的写操作只改**内存**；重启 demo-host 会把内存恢复成 `seed/` 内容。

---
