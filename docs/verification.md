# simulator-v2 验收账本

> 用途：记录每个 milestone/task 的“命令 + 真实输出 + 结论”，作为完成证据和压缩后的重定位锚点。
> 规则：没有记录 = 未验证；不把“应该可以/理论上”写成已验证。

## 1. 证据三态

- **已验证**：实际命令 + 真实输出。
- **未验证**：仅阅读/推断，写明依据。
- **不可达**：缺什么、影响哪些验收、如何补。

## 2. 环境事实（2026-12-14）

| 项 | 值 |
|---|---|
| OS | Linux 6.8.0-147-generic，x86_64 |
| CPU / RAM / Disk | 16 核 / 31 GiB / 根盘约 195 GiB 可用 |
| Rust | `rustc 1.100.1` / `cargo 1.100.1` |
| Git | 2.43.0 |
| 串口 | 无物理 RTU/101 环回；`socat 1.8` 可用，pty 自动化 |
| 辅助 | `python3` + `pyyaml` + `jsonschema`，`jq` |
| 参考仓库 | `../simulator`、`../rs-iot`、`../IEC60870-5-104-Simulator` 存在 |

## 3. 门禁矩阵

| 阶段 | 命令 | 通过标准 |
|---|---|---|
| M0 | Python schema 校验 + 负例 + 链接/重复键 | schema Draft 2020-12；示例通过；负例 reject；链接可解析 |
| M1 | `just gate`、`cargo test -j 2 -p sim-core` | fmt/clippy/test/schema 全绿；无协议确定性测试通过 |
| M2 | `just gate`、`cargo test -j 2 -p sim-lua`、确定性测试 | 同 seed/dt 两次一致；沙箱限额/degraded 生效 |
| M3 | `cargo test -j 2 -p simulator --test modbus_e2e/opcua_e2e/rest_e2e/cross_protocol` | 多 unit、地址空间、写回、跨协议同值 |
| M4 | `cargo build -j 2 -p simulator --no-default-features --features rest`、默认、`full`；lifecycle/IEC104 e2e | 三档构建；启停/重配/重叠拒绝；104 GI/COT3/控制 |
| M5 | `just gate-full`；十协议 e2e；migration/differential | 全部通过；v1/v2 重叠场景一致或差异有白名单 |

## 4. 记录格式

每条记录至少包含：日期 / milestone / task、命令、真实输出、结论（pass/fail/skip）、备注。

## 5. M0 记录

### 2026-12-14 / M0 / schema + example

命令（在 `simulator-v2/` 下执行）：

    python3 - <<'PY'
    import yaml
    from jsonschema import Draft202012Validator
    schema = yaml.safe_load(open("schema/plant.schema.yaml", encoding="utf-8"))
    Draft202012Validator.check_schema(schema)
    config = yaml.safe_load(open("examples/plant.example.yaml", encoding="utf-8"))
    Draft202012Validator(schema).validate(config)
    print("schema + example: ok")
    PY

输出：

    schema + example: ok

结论：pass

### 2026-12-14 / M0 / 负例

命令：Python `Draft202012Validator.iter_errors` 对示例做变异。

输出（摘要）：

    owner=client + access=R: reject
    owner=source + access=RW: reject
    script_override on client: reject
    modbus block missing size: reject
    modbus f64 mapping: reject

结论：pass

### 2026-12-14 / M0 / YAML 与链接

命令：重复键检测 + Markdown 相对链接检查。

输出：

    yaml duplicate keys: none
    relative links: ok

结论：pass

### 2026-12-14 / M0 / git 初始化与基线提交

命令：`git init -b main`；`git log --oneline -2`

输出：

    060a4a7 docs: add implementation plan and execution guardrails
    a0bf80a chore: bootstrap simulator-v2 M0 design and schema

结论：pass（本地 `main`；无 remote）

## 6. 已知不可达 / 待验证

- Rust workspace 尚不存在：M1 之前所有 `cargo` 门禁为“不可达”，不是通过。
- 物理 RTU/101 串口环回不存在：协议串口 e2e 用 `socat` pty；Windows COM 测试为可选/SKIP。
- `PmuSim` 未在本工作区：`SIM_PMUSIM_DIR` 未设置时 PMU 互操作 e2e SKIP。
- 尚未实现 M1–M5 协议；协议 e2e 未运行。
