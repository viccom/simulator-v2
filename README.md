# simulator-v2

工业协议仿真器 v2：以**设备对象**而不是**扁平点表**为第一实体，用每台设备一份 Lua 脚本表达点位因果，并保持实时、轻量的定位。

当前阶段：**M1–M6 全部完成（M6-B 已收口：T6.4 / T6.12 / T6.13 / T6.2 / T6.14 / T6.9）**：core 模型/调度 + 每设备 Lua + feature matrix + DriverManager/动态 config + Modbus TCP/RTU、OPC UA、IEC104/101、PMU、S7、S7-200 PPI（s7ppi）、EtherNet/IP、MELSEC、FINS、DLMS、REST/SSE + v1 迁移/差分 + 设备类型库；M5 final gate 与 M6-A（IEC104 链路监督 + 伪确认码、OPC UA 安全面 + 订阅）gate 均通过。已初始化本地 git（`main`，无 remote）。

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

## 从 v1 迁移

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

演示包结构：`bin/simulator` + `bin/demo-host` + `web/hmi/` + `seed/` + `plant.yaml` + `scripts/`。
`demo-host` 在 `127.0.0.1:18080` 提供 `/hmi/`，并把设备/实时/命令转发到 simulator 的
`127.0.0.1:28080/api/v1/hmi/*`；登录、画面、场景由 `demo-host` 本地提供。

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
