# simulator-v2

工业协议仿真器 v2：以**设备对象**而不是**扁平点表**为第一实体，用每台设备一份 Lua 脚本表达点位因果，并保持实时、轻量的定位。

当前阶段：**M1–M7 全部完成**（M7：配置 API + 内嵌控制台；M6-B 已收口）：core 模型/调度 + 每设备 Lua + feature matrix + DriverManager/动态 config + Modbus TCP/RTU、OPC UA、IEC104/101、PMU、S7、S7-200 PPI（s7ppi）、EtherNet/IP、MELSEC、FINS、DLMS、REST/SSE + v1 迁移/差分 + 设备类型库 + **Lua 客户端通讯（`ctx.io`，opt-in，D124/D125）**；M5 final gate 与 M6-A gate 均通过。已初始化本地 git（`main`，无 remote）。

- 架构设计：[docs/architecture.md](docs/architecture.md)
- 配置参考：[docs/config-reference.md](docs/config-reference.md)
- 配置 schema：[schema/plant.schema.yaml](schema/plant.schema.yaml)
- 示例配置：[examples/plant.example.yaml](examples/plant.example.yaml)
- 示例脚本：[examples/scripts/tank.lua](examples/scripts/tank.lua)
- Lua stdlib：[stdlib/](stdlib/)

执行文档：

- 项目规则：[AGENTS.md](AGENTS.md)
- 实施计划：[docs/implementation-plan.md](docs/implementation-plan.md)
- 决策记录：[docs/decisions.md](docs/decisions.md)
- 进度账本：[docs/status.md](docs/status.md)
- 验收账本：[docs/verification.md](docs/verification.md)
- 协议覆盖度对照（v1 vs v2）：[docs/coverage-matrix.md](docs/coverage-matrix.md)

明确不做：历史数据仿真、完整 IEC 61850/OPC UA companion 栈、跨设备因果。

当前限制（与文档承诺的差异，2026-12-16 审查记录）：

- **对齐 v1 的尺度是协议覆盖度，不是逐字节等价**（D66）：差分是 v2 内的基线比对（按 v1
  源码语义钉值 + 投影逐点比对）；原计划的 v1/v2 双进程响应差分已作废（D67），改由
  [docs/coverage-matrix.md](docs/coverage-matrix.md) 回答「v2 覆盖了 v1 的哪些能力」。
  v1 的实现副作用（如 Modbus 独立线程刷存储、比 REST 滞后一拍）**不进基线**。
- **REST 产品面已补齐**（T6.2/D81，21 条路由）：`GET /metrics`（Prometheus 文本，HTTP RED
  按路由模板打标签）、`GET /api/v1/drivers`、
  `POST /api/v1/drivers/{id}/start|stop|reload`（单实例生命周期；动态端口重绑后地址会变，
  响应回实际 `bind`）、`GET /api/v1/devices/{id}[/values]`、
  `POST /api/v1/devices/{id}/reload`（单设备脚本热加载，`reset_state` 默认 false）。
  **仍未做**：CPU/RSS/fd 等资源侧指标；REST 面本身无鉴权（认证见
  `docs/architecture.md` §2.2 非目标）。`rest.enable_web` 已按 D90 激活：`true` 时提供内嵌零构建控制台
  （`/` + `/assets/*`），`false` 时页面/资产 404 而 API 照常；默认回环地址，非回环部署必须由反向代理加 TLS/鉴权。
- 无质量协议面（Modbus/S7/EIP/MELSEC/FINS/PMU/DLMS）不伪造 quality：坏值照读，
  但按点位劣化一次性告警（D37/D63）。
- IEC104 非数值与 SQ 已补齐（T6.4/D78）：`bytes(≤4)` 走 `m_bo_na_1`（超长置 QDS IV），
  `string`/`timestamp` 在 check 阶段拒绝（协议无对应监视类型）；同 `(CA,TI)` 连续 IOA
  打包为 `VSQ=0x80|N`，总召与变化上送共用。时标类型（TI 30–40）仍未实现。
- S7 的 `cpu_state` 现在真的会生效（T6.12 修：此前解析后被丢弃，无论怎么配都只报 STOP）。
  TIMER/COUNTER 区**不由模型投影**（D79：v1 同样不映射，且 T/C 是 PLC 执行状态），但可作为裸存储
  按元素索引读写；超过 20 项的多 Item 读由**客户端分批**（D80），服务器逐批正确应答并有 e2e。
  见 `docs/config-reference.md` §2.4。
- OPC UA 支持配置安全策略、证书与用户名密码（`drivers.<id>.options`，见
  `docs/config-reference.md` §2.3b），订阅/monitored item 已验证可用（D75）。
  **默认可用面仍是 none + anonymous**——要加密与账号必须显式配置。
- `PmuSim` 第三方互操作未跑（不在工作区）；PMU 自构帧 e2e 已实跑。
- **Lua 客户端通讯是 opt-in 的同步 client**（D124/D125）：`lua.io.enable` 默认关闭；`request` 是绝对 deadline + 独立 `idle_gap_ms`，失败即丢弃连接；串口 `open` 最多等 5s（坏驱动仍可能滞留 helper 线程）；无 `on_data` 被动帧、无自动重连、无 HTTP/MQTT。

完整清单见 `docs/status.md` §6 与 `docs/implementation-plan.md` §9（M6 backlog）。

Modbus 在 v2 是**协议族**：`drivers.{id}.options.transport: tcp | rtu`（缺省 `tcp`）。RTU 面的 `bind` 是串口路径（`/dev/ttyUSB0`、`COM4`），串口参数走 `options`（`baud`/`data_bits`/`stop_bits`/`parity`）。设备重叠按 `(protocol, transport)` 判定，所以同一台设备可以同时挂在 Modbus TCP 与 Modbus RTU 两个面上（共用一份模型真相）。RTU 需要 `modbus-rtu` feature（不在 `default`，只在 `full`）。自带示例只开 TCP 面；要开 RTU，给某个
driver 实例加 `transport: rtu` 与你的串口路径，然后带 feature 运行：

```yaml
drivers:
  modbus_rtu1:
    protocol: modbus
    bind: "/dev/ttyUSB0"          # 串口设备路径，不是 host:port
    devices: [tank1]
    options: { transport: rtu, baud: 9600, data_bits: 8, stop_bits: 1, parity: none }
```

```bash
cargo run -j 2 -p simulator --features modbus-rtu -- run <your-plant.yaml>
# 启动日志：[simulator] modbus-rtu modbus_rtu1 listening on /dev/ttyUSB0 9600 8N1 (1 devices, 4 points)
```

没有物理环回口时用 `socat` 建虚拟串口对（本仓库串口测试即此做法）：

```bash
socat -d -d pty,raw,echo=0,link=/tmp/slave pty,raw,echo=0,link=/tmp/master
```

## Lua 客户端通讯（D124）

设备脚本可以 opt-in 发起 TCP/UDP/串口 **client** 通讯；默认关闭，`lua.io.enable: true` 才安装 `ctx.io`。

```yaml
lua:
  io:
    enable: true
    timeout_ms: 200      # 单次 request/send/recv 的绝对 deadline
    idle_gap_ms: 20      # 收到首字节后判定帧结束的静默间隔
    max_connections: 8   # 每设备命名连接上限
    allow: []            # 出站白名单；空 = 不限制
```

```lua
function on_init(ctx)
  ctx.io.tcp("plc", { host = "127.0.0.1", port = 502 })
end

function on_tick(ctx, dt)
  local frame = string.pack(">I4", 0x01020304)
  local resp, err = ctx.io.request("plc", frame, 100)
  if resp then
    ctx:set("power", string.unpack(">I4", resp))
  end
end
```

- 方法：`tcp/udp/serial(name, opts)`、`request(name, frame, timeout_ms?, idle_gap_ms?)`、`send`、`recv`、`close`、`connections`。
- IO 失败返回 `nil, err`，不抛 Lua 错误；`request`/`send` 失败即丢弃该连接（重连 = 再次同名构造）。
- `allow` 非空时只放行匹配条目：含 `/` 的条目匹配串口路径（`/dev/ttyUSB*`），其余匹配 `host:port`（`127.0.0.1:502`、`192.168.1.*:502`、`*:502`），支持 `*`/`?`。
- 串口面需要 `lua-io-serial` feature（只在 `full`，不进 `default`；演示包构建例外，见下）；未编入时 `ctx.io.serial` 返回明确错误。
- 完整指南（API、时序、TCP/UDP/串口示例、排错）：[docs/lua-io.md](docs/lua-io.md)；参数见 `docs/config-reference.md` §4.1；决策见 D124/D125。

## 从 v1 迁移

> **默认不迁移（D127）**：本工具保留可用，但日常/联调请**直接按 v2 设备模型手写 `plant.yaml`**
> （从 `examples/plant-demo.yaml` 起步）——v1 平铺点表机械映射的产出是 1 点 1 设备，形态失真，
> 人工归组成本 ≈ 重写。以下为确有迁移需求时的说明。

v1 的 `config.yaml` + `points.yaml` 可以一次性转成 v2 的单一 `plant.yaml`：

```bash
cargo run -j 2 -p simulator -- migrate ../simulator/configs/config-100.yaml \
    ../simulator/configs/points-100.yaml --out /tmp/plant.yaml
# 省略 points 路径时，自动读取 config 里的 points_file（相对 config 所在目录）
cargo run -j 2 -p simulator -- migrate ../simulator/configs/config-100.yaml
```

迁移规则（D60）：每个 v1 point 变成一个 device；Modbus kind/address/byte_order、
IEC104/101 IOA、PMU 通道引用、`interval_ms`、`source.script.expr → source.expr`
逐点保留；协议段的缺省端口按 v1 补齐（Modbus 502、104 2404、REST 8080）。
无 source 的点按 v1 语义成为客户端可写（`owner: client`/`RW`）。
随机源的值流不追求逐值一致（v1 用 thread_rng，v2 用种子流）。

v1 允许两个 point 共用同一个 IEC101/104 IOA（只要 ASDU 类型不同），v2 的投影是「一个
`(ca, ioa)` 只对应一个变量」（D82）。这类点表会让 `migrate` **在生成前失败**并点名冲突的两个
point，而不是产出一份 `simulator check` 随即拒收的 plant；改法是把两点分到不同 IOA。
扫描 v1 自带点表确认：没有任何生产配置用到该形态。

## 演示包（simulator-v2 + hmi-studio-v2）

把因果模型、HMI 静态页面和只读演示画面一起分发：

```bash
./scripts/build-demo-package.sh
# Linux 产物：demo-output/simulator-demo/ 与 demo-output/simulator-demo.zip

PLATFORM=windows ./scripts/build-demo-package.sh
# Windows 产物（需要 cargo-xwin）：demo-output/simulator-demo-windows.zip
```

演示包结构：根 `desktop-console`（Linux）/ `desktop-console.exe`（Windows）+ `bin/simulator` +
`bin/demo-host` + `bin/consolectl` + `web/hmi/` + `seed/` + `plant.yaml` + `scripts/` +
`console.toml` + `AGENTS.md`。
演示包内的 `bin/simulator` 以 `--no-default-features --features rest,lua,lua-io-serial` 构建：
Lua 脚本可用 `ctx.io` 发起 TCP/UDP/串口 client（仍须在 `plant.yaml` 设置 `lua.io.enable: true`）。
包根 `AGENTS.md` 是给 AI Agent 的二次开发指南（源自 `docs/demo-agent-guide.md`，由打包脚本复制）：
说明无源码条件下能改的数据/配置（`plant.yaml`、`scripts/*.lua`、`seed/screens|symbols`、`console.toml`）、
不能改的编译产物，以及能/不能开发的功能边界。
`demo-host` 在 `127.0.0.1:18080` 提供统一入口：`/` 是 HMI / Simulator 双入口页，`/hmi/` 提供
HMI 页面，`/simulator/` 反向代理 simulator-v2 内嵌控制台；设备/实时/命令仍转发到 simulator 的
`127.0.0.1:28080/api/v1/hmi/*`，登录、画面、场景由 `demo-host` 本地提供。
HMI 顶栏的 `Simulator 控制台 ↗` 与控制台顶栏的 `HMI 演示 ↗` 互为直达入口。

### 启动方式（同一时刻只用一种）

| 方式 | 命令 | 说明 |
|---|---|---|
| **桌面控制台（推荐）** | Linux：`./desktop-console`；Windows：双击 `desktop-console.exe` | 按 `console.toml` 的依赖顺序拉起服务，就绪后在应用内窗口打开 Web 入口；关窗不停服务（`close_behavior = "keep"`） |
| 命令行编排 | `./bin/consolectl [--config console.toml] status [--json] \| start [id...] \| stop [id...] \| snapshot` | Windows / Linux 通用，适合脚本与排障 |
| 旧版脚本兜底 | `./run.sh` / `run.cmd` | 直接起两个进程并打开浏览器 |

Linux 桌面壳以 Ubuntu 24.04 / WebKitGTK 4.1 为构建与运行基线，二进制只打包应用本身，不捆绑
系统 WebView/GTK 运行库。目标机需要图形会话（X11/Wayland）并安装 `libwebkit2gtk-4.1-0`、
`libjavascriptcoregtk-4.1-0`、`libgtk-3-0t64`、`libsoup-3.0-0`、`libglib2.0-0t64`、`librsvg2-2`、
`libayatana-appindicator3-1`、`libxdo3`；无桌面的服务器继续用 `run.sh` 或 `consolectl`。
Linux 壳由 `scripts/build-tauri-linux.sh` 在 Ubuntu 24.04 Docker 镜像中构建（见
`scripts/docker/tauri-linux.Dockerfile`）；壳构建需要 Docker、Rust 工具链与 `python3`，
整包构建另需 `npm`/`node`/`zip`。

`console.toml` 是桌面薄客户端的唯一配置：`[[services]]` 声明后台程序、参数、
`depends_on`、`health`（`tcp://` 或 `http://`），`[[web_entries]]` 声明要在窗口里打开的
Web 入口；所有相对路径都相对于该文件所在目录。壳不含进程管理逻辑，`consolectl` 与
GUI 调用同一份 `apps/desktop-console/core`。
HMI 内部的 `window.open` 同源导航也由桌面壳接管，统一在当前 `web` 窗口中打开；
跨源新窗口请求保持拒绝，不会产生未托管的 WebView 窗口。

演示包只保留两幅**完整因果模型**画面：净水工艺 `plant-demo`（单设备 `plant_demo`，
24 点位）与光伏光储 `solar-pv`（单设备 `pv_model`，100 点位）。两套因果都由
`examples/scripts/*.lua` 推进，命令经 `on_write` 进入因果链，例如启泵 → 流量爬坡 →
水箱液位积分；反洗 → 滤池出水归零、压差回落；光伏白天出力 → 8 台逆变器削顶 → 余电充电。
净水画面上的六个位号只保留作图元/3D 投影 id，读值与命令统一绑定 `plant_demo`；`pump_run`
和 `supply_speed` 保持 `owner: client` / `access: RW`，通过 `script_writable` 回写实际状态，
让 2D 按钮与 3D 孪生运行位共用同一字段，不引入跨设备 Lua。

只改前端页面时不需要重编 Rust：

```bash
./scripts/update-demo-web.sh demo-output/simulator-demo
# 若画面 seed 也变了：加 --with-seed
```

只改 `plant.yaml` 或 `scripts/*.lua` 时直接修改演示包内文件并重启 `./run.sh`，模拟器会按
配置热加载 Lua；同样不需要重编后端。

## 设备类型库

`types/` 内置 8 类模板（水表/燃气表/电表/环境/压力/泵/阀/储罐），每类
`type.yaml` + `default.lua`。复制到现有配置：

```bash
simulator new-device plant.yaml --type water_meter --id wm1
simulator new-device plant.yaml --type water_meter --id wm2 --copy-script
```

`new-device` 会自动分配 Modbus `unit_id` 与 IEC104 `ca`，并在写入前完成
Model/Lua/Registry 校验；`--copy-script` 生成 `scripts/<id>.lua` 便于单设备修改。
模板格式、脚本 API 与驱动字段见 [docs/config-reference.md](docs/config-reference.md)。

## 快速校验

```bash
cargo run -j 2 -p simulator -- check examples/plant.example.yaml
just gate
```

## 启动

```bash
cargo run -j 2 -p simulator -- run examples/plant.example.yaml
```

示例使用非特权端口：Modbus `1502`、OPC UA `4840`、IEC104 `2404`、REST `28080`；启动日志会打印每个驱动实际绑定的地址。e2e 测试全部使用 `127.0.0.1:0` 动态端口，不依赖固定端口表。

`just gate` 包含 `fmt`、`clippy -D warnings`、workspace 测试、内嵌控制台的 `node --test` 单测（`web/test/`，直接测浏览器实际 import 的模块）与 schema 校验；`just gate-full` 额外跑 feature matrix（minimal 档 clippy + build + test、default、full、`modbus-rtu`，并断言 default 档不含 `serialport`）、M3/M4/M5 协议 e2e（含第三方 IEC104 master、RTU 用 `socat` pty）与 feature 裁剪错误路径。集成测试用 `[[test]] required-features` 声明依赖的 feature，因此裁剪档只编译与自身相关的测试。schema 脚本单独运行时需要 `pyyaml` 与 `jsonschema`：

```bash
just schema-check
```

## 协议面示例（M5）

`examples/plant.example.yaml` 覆盖 M3/M4 面（Modbus TCP、OPC UA、IEC 104、REST）。M5 的每个
协议面另有一份**完整可跑**示例，入口 [`examples/faces/README.md`](examples/faces/README.md)：

| 面 | 文件 | 默认端口 |
|---|---|---|
| Modbus RTU | `examples/faces/modbus-rtu.yaml` | 串口 9600 8N1 |
| IEC 60870-5-101 | `examples/faces/iec101.yaml` | 串口 9600 8E1 |
| PMU / 同步相量 | `examples/faces/pmu.yaml` | TCP 4712 + 4713，25 fps |
| S7comm | `examples/faces/s7.yaml` | TCP **1102**（102 需 root） |
| S7-200 PPI | `examples/faces/s7ppi.yaml` | 串口 19200 8E1，站号 2（**AI/AQ 只在此面存在**） |
| EtherNet/IP | `examples/faces/eip.yaml` | TCP 44818，隐式 I/O 44819/2222 |
| MELSEC MC 3E/4E | `examples/faces/melsec.yaml` | TCP 5007 |
| OMRON FINS | `examples/faces/fins.yaml` | UDP 9600 + TCP 9601 |
| DLMS/COSEM | `examples/faces/dlms.yaml` | TCP 4059 |

```bash
cargo run -p simulator --features full -- run examples/faces/pmu.yaml
```

每份文件头部列出该面的内存布局（DB/IOA/D 寄存器/OBIS 对象）与客户端接法；串口面在没有硬件时
用 `socat` pty 对（README 里有命令）。`just examples-e2e` 会对每份示例先跑 `check`、再真正启动
一次并断言每个驱动到达 `Running`，所以示例不会退化成"只能看不能跑"。
