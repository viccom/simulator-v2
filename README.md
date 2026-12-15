# simulator-v2

工业协议仿真器 v2：以**设备对象**而不是**扁平点表**为第一实体，用每台设备一份 Lua 脚本表达点位因果，并保持实时、轻量的定位。

当前阶段：**M1–M4 已完成，M5 进行中（T5.1–T5.10 已落地）**：core 模型/调度 + 每设备 Lua + feature matrix + DriverManager/动态 config + Modbus TCP/RTU、OPC UA、IEC104/101、PMU、S7、EtherNet/IP、MELSEC、FINS、DLMS、REST/SSE + v1 迁移/差分 + 设备类型库。剩余 T5.11 final gate。已初始化本地 git（`main`，无 remote）。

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

明确不做：历史数据仿真、完整 IEC 61850/OPC UA companion 栈、跨设备因果。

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

`just gate` 包含 `fmt`、`clippy -D warnings`、workspace 测试与 schema 校验；`just gate-full` 额外跑 feature matrix（minimal 档 clippy + build + test、default、full、`modbus-rtu`，并断言 default 档不含 `serialport`）、M3/M4/M5 协议 e2e（含第三方 IEC104 master、RTU 用 `socat` pty）与 feature 裁剪错误路径。集成测试用 `[[test]] required-features` 声明依赖的 feature，因此裁剪档只编译与自身相关的测试。schema 脚本单独运行时需要 `pyyaml` 与 `jsonschema`：

```bash
just schema-check
```
