# simulator-v2

工业协议仿真器 v2：以**设备对象**而不是**扁平点表**为第一实体，用每台设备一份 Lua 脚本表达点位因果，并保持实时、轻量的定位。

当前阶段：**M1–M4 已完成**（core 模型/调度 + 每设备 Lua + feature matrix + DriverManager/动态 config + Modbus TCP/OPC UA/IEC104/REST）。已初始化本地 git（`main`，无 remote）。

- 架构设计：[docs/architecture.md](docs/architecture.md)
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

明确不做：历史数据仿真、完整 IEC 61850/OPC UA companion 栈、跨设备因果；M5 才接 IEC101/PMU/S7/EIP/MELSEC/FINS/DLMS 与 Modbus RTU（串口从站）。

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

`just gate` 包含 `fmt`、`clippy -D warnings`、workspace 测试与 schema 校验；`just gate-full` 额外跑 feature matrix（minimal 档 clippy + build + test、default、full）、M3/M4 协议 e2e（含第三方 IEC104 master）与 feature 裁剪错误路径。集成测试用 `[[test]] required-features` 声明依赖的 feature，因此裁剪档只编译与自身相关的测试。schema 脚本单独运行时需要 `pyyaml` 与 `jsonschema`：

```bash
just schema-check
```
