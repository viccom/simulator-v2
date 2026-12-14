# simulator-v2

工业协议仿真器 v2：以**设备对象**而不是**扁平点表**为第一实体，用每台设备一份 Lua 脚本表达点位因果，并保持实时、轻量的定位。

当前阶段：**M1–M2 已完成**（core 模型/调度 + 每设备 Lua），M3 未开始。已初始化本地 git（`main`，无 remote）。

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

明确不做：历史数据仿真、完整 IEC 61850/OPC UA 栈、跨设备因果。

## 快速校验

```bash
cargo run -j 2 -p simulator -- check examples/plant.example.yaml
just gate
```

`just gate` 包含 `fmt`、`clippy -D warnings`、workspace 测试与 schema 校验。schema 脚本单独运行时需要 `pyyaml` 与 `jsonschema`：

```bash
just schema-check
```
