# simulator-v2

工业协议仿真器 v2：以**设备对象**而不是**扁平点表**为第一实体，用每台设备一份 Lua 脚本表达点位因果，并保持实时、轻量的定位。

当前阶段：**M0（架构与配置 schema）**。还没有可执行代码；已初始化本地 git（`main`，无 remote）。

- 架构设计：[docs/architecture.md](docs/architecture.md)
- 配置 schema：[schema/plant.schema.yaml](schema/plant.schema.yaml)
- 示例配置：[examples/plant.example.yaml](examples/plant.example.yaml)
- 示例脚本：[examples/scripts/tank.lua](examples/scripts/tank.lua)

执行文档：

- 项目规则：[AGENTS.md](AGENTS.md)
- 实施计划：[docs/implementation-plan.md](docs/implementation-plan.md)
- 决策记录：[docs/decisions.md](docs/decisions.md)
- 进度账本：[docs/status.md](docs/status.md)
- 验收账本：[docs/verification.md](docs/verification.md)

明确不做：历史数据仿真、完整 IEC 61850/OPC UA 栈、跨设备因果。

## M0 校验

需要 `pyyaml` 与 `jsonschema`（本机已具备）：

```bash
python3 - <<'PY'
import yaml
from jsonschema import Draft202012Validator

schema = yaml.safe_load(open("schema/plant.schema.yaml", encoding="utf-8"))
Draft202012Validator.check_schema(schema)
config = yaml.safe_load(open("examples/plant.example.yaml", encoding="utf-8"))
Draft202012Validator(schema).validate(config)
print("schema + example: ok")
PY
```
