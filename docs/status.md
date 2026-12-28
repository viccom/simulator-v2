# simulator-v2 进度账本

> 用途：长任务/上下文压缩后的重定位锚点。每个 task 完成必须更新本文件。
> 规则：状态只有 `pending / in_progress / done / blocked / skipped`；`done` 必须有 `verification.md` 证据。

## 1. 当前状态

| 项 | 值 |
|---|---|
| 当前 milestone | **M1–M7 全部 done**：M7 配置 API + 内嵌控制台（T7.0–T7.7 完成；T7.8 Phase 2 未立项） |
| 当前 task | **D126 Linux 桌面壳打包 done（2026-12-22）**：Linux 演示包新增根 `desktop-console`（Ubuntu 24.04 Docker 构建，WebKitGTK 4.1/GTK3 运行库由目标机提供），`scripts/build-demo-package.sh` 已接入并重打 lua-io 包；目标机无 GUI 时仍可用 `consolectl`/`run.sh`。<br>↓ 上一条：<br>**D125 D124 审查修复 done（2026-12-21）**：Lua client 通讯 P0/P1/P2 修复（绝对 deadline + idle gap、失败丢弃连接、多地址、串口 open 5s、reload 顺序、UDP 截断、名字校验、按设备开关、allowlist）；`just gate` 392 passed。<br>↓ 上一条：<br>**D116 OPC UA 发布节拍修复 done（2026-12-19）**：vendor `async-opcua-server 0.19.0` `run_subscription_ticks`/`periodic_tick` 改用调度时刻（D114 同源第二处）；回归测试 `opcua_publish_cadence` 未修 190/250 → 修复 250/250；跨仓 e2e（rs-iot `opcuaClient` 订阅本仓 100K 点、`publishing_interval=1000`、60 s）修复前 92.84% → 修复后 **1K/10K/100K 全部 100.0000%**。订正 D114「queue_size=1 丢在客户端队列」的误判（真因是发布节拍）。上游 PR #336 已追加该修复。<br>↓ 上一条：<br>**D115 T8.2 九个协议面 100K 量级压测 done（2026-12-19）**：先修加载期——S7/MELSEC/IEC101/IEC104 的 1000×100 夹具原要 11–21 s 才能通过 `check`（O(n²) 映射重叠校验 / IOA 分配），新增 `sim-core::IntervalSet` + 四个 `validate_maps` 改分桶排序，修后 **0.56–1.92 s**（守卫 `iec_map_scale`/`protocol_map_scale` 先红后绿）。吞吐（release 15 s/面）：S7 **979,942 reads/s**（全表 102 ms）、MELSEC **2,325,351 reads/s**、FINS node-1 **3,236,624 reads/s**、EIP 单 tag 15,634/s、DLMS 25,005/s、DLT645 29,841/s、PMU 2000 相量 **100,604 值/s**；IEC104 自发上送 **479,575 obj/s = 上限 96%**（口径：100K/push）。串口面只报加载期（pty 无真实线速）。工具箱：生成器扩到 12 面，`bench.py fixture` 打印探针命令，smoke 18 夹具。顺带修掉 `iec104_flow` 测试主站 N(R) 溢出。`just gate` EXIT=0。详见 decisions.md D115、verification.md D115。<br>↓ 上一条：<br>**D114 OPC UA 采样节拍修复 done（2026-12-19）**：vendor `async-opcua-server 0.19.0` 一行改 `into_std()`，reads 100%，`queue_size=10` 通知 99.8%；上游 PR #336。 |
| 下一个动作 | **M8 基本收口（2026-12-19；T8.1/T8.2/T8.3/T8.4/T8.6 done，T8.5 pending）**：T8.2 已由 D115 落表；剩余未测：EIP/DLMS/DLT645 批量读上限（客户端 API 限制）、多客户端并发、除 S7 外各面的 10 分钟 RSS soak、串口面真机线速。上游 PR #336（已含 SyncSampler + 发布节拍两处修复）待合并/发版，合并后按 PATCH.md 删除 vendor。T8.5 Lua 多 worker 分片（P3，未排期）。见 `implementation-plan.md` §13；工具箱入口 `scripts/capacity-bench/`。<br>↓ 旧条目：<br>Phase 2 候选：Lua 在线编辑、日志 SSE、degraded 查询、按驱动增量应用、模板库管理（T7.8，未立项） |
| 阻塞 | 无（T8.6 已于 D109 修复，T8.2 的 Modbus 档阻塞解除）。 |
| 最近代码提交 | M7：`c23d97c` 设计批准 + D89–D94（T7.0）、`95a5564` C1+C5（T7.1）、`b51b997` C2+C3+C6（T7.2）、`9567551` C4+C7（T7.3）、`8361993` 配置 CRUD + 内嵌控制台（T7.4–T7.6）、`5eb681a` M7 收口与全量门禁、`8ac3848` 总览计数、`6198327` 地址耗尽 422、`6781b83` 契约缺口 + 浏览器验收、`44b944f` 控制台视觉稿落地。M6-B：`0c54436` M5 示例 + D84；`093d0bc` 边界补测 + D82/D83；`3a286be` REST T6.2；`6a3bc3d` EIP T6.13；`0821b68` S7 `cpu_state` + T6.12；`3955ab7` IEC104 非数值映射 + SQ。M6-A：`346647b`、`6ee63fb`。M5：`376ffad` IEC101、`8203a25` PMU、`d41fa61` S7、`7ea0d26` EIP、`f0dc3f4` MELSEC、`1210f9a` FINS、`2781328` DLMS、`981dc64` RTU、`52eead5` migration、`6a8afb2` type library |
| 门禁 | **D125（2026-12-21）**：`just gate` **EXIT=0**（392 passed）；`io_tcp` 13 / `io_udp` 3 / `io_serial` 2 / `config_validation` 6。<br>↓ 上一条：<br>**D116（2026-12-19）**：vendor 发布节拍修复；`just gate` **EXIT=0**；`opcua_publish_cadence` 250/250；跨仓 1K/10K/100K 全部 100.0000%。<br>↓ 上一条：<br>**D115（2026-12-19）**：T8.2 压测落表 + 加载期修复；`just gate` **EXIT=0**（`iec_map_scale` 2 + `protocol_map_scale` 4 + `iec104_flow` 12 全绿）；`bench.py smoke` 18 种夹具 check 通过。<br>↓ 上一条：<br>**D114（2026-12-19）**：vendor 采样器修复；`just gate` EXIT=0；100K reads 100%、`queue_size=10` 通知 99.8%。 |
| 最新任务 | **LTM-2–LTM-12 全部 done（2026-12-28）**：日志环接 tracing/REST/SSE、`ctx:log` 带 device、13 从站结构化日志、四个 raw-trace 从站（Modbus TCP/IEC104/PMU/DLT645）、trace API + loopback、控制台日志页与 trace 面板（真实 Chromium/CDP 验收）。门禁在**最终树 `9afb5b6`** 复跑：`just gate` **EXIT=0（434 passed / 4 ignored / 76 块）**、`just gate-full` **EXIT=0（1015 passed / 6 ignored / 145 块）**；复跑曾抓出两处收口回归（主线程误丢弃的 clippy 修复、config-apply 断言与 Tx dump 竞态），均已修并记录。遗留：IEC104 trace 数值开销未测、SSE 自动追加未断言（见 verification LTM-12）。 |

### 2026-12-20 / 光伏与净水昼夜相位改取本机本地时间（done）

- `ctx:local_day_sec()` 新增：起点 = 进程启动时的本机本地当日秒数（`chrono::Local`，机器时区），随后由仿真时钟按 `time_scale` 推进；脚本取不到时返回 `nil`，`pv_model`/`plant_demo` 回退 12:00。
- `examples/plant-demo.yaml` 删除固定 `epoch_ms`（原 2026-12-19 04:00 UTC = 当地正午），时间戳随启动墙钟；两份 Lua 脚本共用同一时钟相位。
- `pv_model` 跨零点检测改为按共享时钟回绕，`energy_today` 归零；06:00–18:00 日照窗口不变。
- 验证：`demo_time_injection` **5/5**（21:00 辐照/出力 0、09:00 非 0、本地时间不可用回退 12:00、两脚本同相位、23:59→00:01 电量归零）；`just gate` **EXIT=0**；实机 21:39 启动 30 s 采样辐照/AC 均为 0（sim 30.2 s / 墙钟 30 s，约 1.007:1）。
- 演示包：`demo-output/simulator-demo-windows-pvclock.zip`（新包，旧 zip 未改）。详见 `verification.md` 同日条目。

### 2026-12-21 / Lua client 模式通讯（D124，done）

- `lua.io`（`enable` 默认 false、`timeout_ms` 200、`max_connections` 8）+ `ctx.io`：`tcp/udp/serial/request/send/recv/close/connections`。同步阻塞、失败返回 `nil, err`、`on_write` 内拒绝；连接存 Rust 侧 per-device 命名注册表，热重载保活、`reset_state` 时关闭。
- 串口面在 `sim-lua/io-serial`（只进 `full`，不进 `default`）；TCP/UDP 用 `std::net`，零新增依赖。`simulator check` 的 dry-run 不安装 `ctx`，永不打开 socket。
- 验证：`just gate` **EXIT=0 / 378 passed / 0 failed**；`io_tcp` 6、`io_udp` 1、`io_serial` 1（socat pty）、`config_validation` 4、`cli_check` 4、full `--lib` 242；`cargo tree` 断言 default 无 serialport、`lua-io-serial` 拉入 serialport。详见 `verification.md` 同日条目。
- **未覆盖**：`on_data` 被动帧、endpoint allowlist、自动重连、真机串口线速；`just feature-matrix` 在 HEAD 既有的 `protocol_capacity.rs:109/414` clippy 上失败（D115 引入，本次未修）。

### 2026-12-21 / D124 深度审查修复（D125，done）

- P0：`timeout_ms` 改绝对 deadline + 新增 `idle_gap_ms`（默认 20），trickle/流式对端不再能拖住 tick 线程；成功 `request` 的尾巴从 200ms 降到 20ms。
- P1：`request`/`send` 失败即移除连接（迟到回包不会被下一次请求消费）；TCP 多地址逐试 + UDP 按地址族绑定；串口 open 放 helper 线程 + 5s 超时。
- P2：失败的 `reset_state` reload 不再清空旧连接；UDP 缓冲 64 KiB、`recv` 超 `max_len` 报错；连接名校验 1–64 字节；`device.lua.io` 可按设备覆盖；新增 `lua.io.allow` 出站白名单。
- 验证：`just gate` **EXIT=0 / 392 passed / 0 failed**；`io_tcp` 13、`io_udp` 3、`io_serial` 2、`config_validation` 6；`lua-io-e2e` 2；`cargo tree` 断言 default 无 serialport。详见 `verification.md` 同日条目。

### 2026-12-22 / Linux desktop-console 打包（D126，done）

- 新增 `scripts/docker/tauri-linux.Dockerfile` 与 `scripts/build-tauri-linux.sh`：在 Ubuntu 24.04
  容器内安装 WebKitGTK 4.1/GTK3 构建依赖，使用宿主 Rust 工具链构建 Tauri release。
- `scripts/build-demo-package.sh` 的 Linux 分支不再只出 `consolectl`，同时复制根
  `desktop-console`；Windows 分支保持 `cargo xwin` 产出 `desktop-console.exe`。
- 包内 `README.txt` 与 `docs/demo-agent-guide.md`（包根 `AGENTS.md`）补充 Linux 启动方式、
  Ubuntu 24.04/WebKitGTK 运行库要求，以及无图形会话时用 `consolectl`/`run.sh` 兜底。
- Linux 包 `demo-output/simulator-demo-lua-io.zip` 重打；`consolectl`/`run.sh` 烟测与
  Xvfb 桌面壳启动验证见 `verification.md` 同日条目。

### 2026-12-21 / dev profile 对齐 line-tables-only（done）

- workspace 根新增 `[profile.dev] debug = "line-tables-only"`（与其他 Rust 仓库一致）：保留 file:line 回溯，优化级别与测试行为不变。
- 实测 `io_tcp` 测试二进制 **33 MB → 16 MB（约 -55%）**；`just gate` **EXIT=0 / 392 passed / 0 failed**。
- target 因旧代产物仍在 56 GB → 62 GB（磁盘 131 GB → 125 GB 可用）；清理旧代可回收，需另行执行 `cargo clean`（会触发重编）。

### 2026-12-21 / 清理旧代 target（done）

- `cargo clean -p sim-core -p sim-lua -p simulator -p demo-host`（先 `-n` 预览 94.5 GiB，实际回收 52.7 GiB）；第三方 build 目录保留（272 个），工作区重编约 50 s（`async-opcua` 因 fingerprint 重编一次）。
- 清理后 `just gate` **EXIT=0 / 392 passed**；target **62 GB → 15 GB**，磁盘可用 **125 GB → 172 GB**。

### 2026-12-21 / examples/modbus-lua-io 三链路实测 + ctx.io 指南（done）

- 新增 `examples/modbus-lua-io/`：Modbus TCP / UDP / RTU-over-TCP 三种成帧共用一套 Lua 脚本，`retry.lua`、`crc16.lua` 复制自 rs-iot `stdlib_seed`；`tools/check_schema.py` 增加 `examples/*/plant.yaml` 子示例校验。
- 实测从站 `192.168.123.2:2002`：TCP/UDP/RTU 读取正常；unit2 addr 0/1 写入并保留（TCP `0x3333/0x4444`、UDP `0x5555/0x6666`、RTU `0x7777/0x8888`）；unit1 FC04 只读，FC06/FC16 被 `illegal function (0x01)` 拒绝。
- 新增 `docs/lua-io.md`（API、时序、示例、排错），README/config-reference/architecture/demo-agent-guide 已链接。
- 验证：`just gate` **EXIT=0 / 392 passed**；`just schema-check` 通过（含 1 sub-example）。

### 2026-12-21 / 演示包默认编入 Lua TCP/UDP/串口 client（done）

- `scripts/build-demo-package.sh` 的 Linux 与 Windows 构建改为
  `--no-default-features --features rest,lua,lua-io-serial`；包内 `bin/simulator`
  已包含三种 client 链路。源码工作区的 `default` feature 仍按 D124 保持不拉起
  `serialport`，只有 `full` 或显式 `lua-io-serial` 才编入串口面。
- `docs/demo-agent-guide.md`（打包时复制为包根 `AGENTS.md`）新增 §3.2.1，覆盖
  `lua.io` 配置、`ctx.io` API、TCP/UDP/串口示例、`on_write` 排队、deadline/idle-gap
  与错误语义；包内 `README.txt` 同步说明。
- 打包脚本将 `OUT_ROOT`/`ZIP` 规范化为绝对路径，修复相对路径调用时 `zip` 的目录错误。
- 产物（旧包保留）：`demo-output/simulator-demo-lua-io.zip` 与
  `demo-output/simulator-demo-windows-lua-io.zip`；Linux 包真实启动、包内串口探针、
  `just gate` 与 `just lua-io-e2e` 均通过。证据见 `verification.md` 同日条目。

### 2026-12-21 / desktop-console 单窗口导航拦截（done）

- 根因：HMI 的编辑器预览/列表浏览使用 `window.open`；Tauri 2.13.1 默认拒绝新窗口请求，
  而壳只对启动器的 Web 入口执行 `window.navigate`，因此页面内跳转没有落到已有窗口。
- `apps/desktop-console/src-tauri/src/lib.rs` 给 `web` WebView 挂 `on_new_window`：
  同源请求 `navigate` 到已有 `web` 窗口并 `Deny` 新窗口；跨源请求仍拒绝，不创建未托管窗口。
- 新增 `apps/desktop-console/core/src/web_origin.rs` 的 origin 策略与 4 条单测，覆盖
  path/query 忽略、端口/scheme/host 区分、userinfo 与非 HTTP URL 拒绝。
- 验证：core **13 + 11 + 3 passed**；完整 `just gate` **EXIT=0 / 396 passed**；
  `cargo xwin check/build` 通过（仅第三方 `LNK4099` 链接告警）。用户于 2026-12-21
  在 Windows 真机确认预览/浏览均只在原有 `web` 窗口内导航。
- 带新壳的 Windows 包：`demo-output/simulator-demo-windows-single-window.zip`
  （包内 `desktop-console.exe` 与交叉构建产物 sha256 一致；旧包未改）。

### 2026-12-21 / 演示包文档校正 + 内置 GLB 基路径（done）

- 修正演示包指南的 211 个内置图元目录（69 `ah-*` + 112 `hp-*` + 30 `pi-*`），补全
  `GET /api/v1/config/plant` 的真实响应形状、`plant.lua.io` 位置、seed `version` 保留规则，
  并把 `twin3d.label` 从“投影开关”改为“铭牌/朝向元数据”。
- 修复 `hmi-studio-v2` 内置 GLB 资产的基路径：`cabinet.glb` / `bracket.glb` 现在跟随
  Vite `BASE_URL`，`/hmi/` 部署不再请求根 `/models`；单测锁定 `/hmi/models/...`。
- 验证：HMI typecheck、**1230 passed**、build；包内 `cabinet.glb` / `bracket.glb` 的
  `/hmi/models/...` 请求均 200；Linux/Windows lua-io 包已重建。证据见 `verification.md` 同日条目。

### 2026-12-21 / Windows 停止后台服务加固（done）

- Windows 停止失败路径：`taskkill` 现在使用 `%SystemRoot%\System32\taskkill.exe` 绝对路径；
  返回非 0 时立即重试无 `/T`，并增加 Win32 `TerminateProcess` 兜底；超时后再次无树强杀。
- 新增“忽略 SIGTERM 的进程必须被强制终止”的 `consolectl` 回归；core 28 tests、clippy、Windows
  `cargo xwin check` 均通过。
- Windows lua-io 包已重建，`desktop-console.exe` / `consolectl.exe` 均已替换；用户于 2026-12-21
  在 Windows 真机确认“停止全部”成功。证据见 `verification.md` 同日条目。

## 2. 里程碑

| 里程碑 | 状态 | 备注 |
|---|---|---|
| M0 文档/schema/示例 | done | 架构、schema、示例、执行文档 |
| M1 sim-core | done | 模型/校验/bindings/调度/快照/CLI |
| M2 sim-lua | done | VM/沙箱/ctx/热加载/physics/储罐 |
| M3 Modbus + OPC UA + REST | done | Modbus 多 unit、OPC UA 地址空间、REST/SSE、跨协议 e2e |
| M4 DriverManager + IEC104 | done | feature matrix、Manager/动态 config、IEC104 e2e |
| M5 其余协议 + 迁移 | done | T5.1–T5.11 完成 + final gate 绿；收口补漏 T5.12/T5.13 亦完成 |
| M6 backlog 重排 + 覆盖度表 | done | `docs/coverage-matrix.md`（D66–D68），T6.1 作废 |
| **M6-A 协议覆盖面收口** | **done** | T6.3 IEC104 k 窗口 + t1/t2/t3、T6.15 伪确认码、T6.11 OPC UA 安全面、T6.11a subscription；`m6a-e2e` 入 gate-full；181 passed |
| **M6-B T6.4 非数值映射 + SQ** | **done** | `bytes(≤4)` → `m_bo_na_1`（超长置 QDS IV）；`string`/`timestamp` 在 check 拒绝（D78）；同 `(CA,TI)` 连续 IOA 打包 `VSQ=0x80\|N`，GI/COT=3 共用；`m6b-e2e` 入 gate-full；193 passed |
| **M6-B T6.12 S7 测试债** | **done** | 13 条 e2e 补齐 u8/i8、length 语义、multi-item、25 项分批、RTC、T/C 索引、连接数/空闲超时/并发/流水线/畸形帧；修 `cpu_state` 不上报缺陷；D79（T/C 不做模型映射）+ D80（分片属客户端） |
| **M6-B T6.13 EIP 测试债** | **done** | 11 种 CIP 类型 round-trip（`eip_types`）、run/idle 两态（`eip_io`）、空表 rebuild 清两面（`eip_rebuild`）；`m6b-e2e` 增至 6 套，73 个 ok 块 |
| **M6-B 收口** | **done（2026-12-16；同日按 HEAD `d577da4` 复验）** | 六项全关（T6.4/T6.12/T6.13/T6.2/T6.14/T6.9）；新增决策 D78–D84；backlog 清空。**D85 互通修复后复验**：workspace **218 passed**、full `--lib` 164、gate-full **79 ok 块 / 540 通过（跨 recipe 累计）/ EXIT=0**、vendor 独立 **17 passed**（收口当时记的 216 是 D85 加测前的值） |
| **T3.1c S7-200 PPI 从站** | **done（2026-12-16）** | 新增 `s7-ppi` feature + `protocol: s7ppi` 面：
  SD1/SD2/SC 成帧（模 256 和校验）、PPI 承载的 S7 PDU 子集（Setup/Read/Write）、
  E5→轮询两步应答 + FCB 重复轮询、`ai/aq/sm/v/c/t/i/q/m` 区码、模型投影影像；
  三层测试 45（单元）/2（pty 手算 master）/3（python-snap7 互通）+ 1（8E1 缺省）全绿；
  `s7ppi-e2e` 入 gate-full；修掉「应答 transport size 回显请求」这个真实互通缺陷；
  D86（独立协议面 + 四条线级规则）、D87（第三方测试 SKIP 约定） |
| **T3.2f DL/T 645-2007 从站** | **done（2026-12-16）** | 新增 `dlt645` feature + `protocol: dlt645` 面：
  2007 帧层（`68 A0..A5 68 C L DATA CS 16`、`+0x33`、模 256 和校验、FE 前导跳过/坏帧重同步）、
  附录 A 单 DI 表（镜像 rs-iot `dlt645Client`）与压缩 BCD 编解码、TCP 包装 + `transport: rtu`
  串口（2400 8E1）、写密码校验与模型写回 ack；单元 **14**、`dlt645_e2e` **4**、
  `examples/faces/dlt645.yaml`（`examples_faces` 2 例 + `schema-check`）；
  rs-iot 跨仓 `dlt645_sim_e2e` **5/5**；D88（独立协议面 + ERR 映射 + 静默规则） |
| **M6 rs-iot 协议互通验证（D85）** | **done（2026-12-16）** | 六个 rs-iot 真 simulator e2e **48/48**、插件级 **4/4**（S7/Modbus/OPC UA/EIP）、Modbus/OPC UA/S7/EIP 的 v2 e2e **41/41**；`just gate` EXIT=0；三处 D85 修复（u16 DPI、控制写 COT=3、S7 18B COTP CC） |
| **M6-B T6.9 M5 协议面示例** | **done** | `examples/faces/` 8 份完整可跑示例（RTU/101/PMU/S7/EIP/MELSEC/FINS/DLMS）+ 入口 README；`examples_faces` 2 例（先 `check` 再真正启动，TCP 端口逐個 connect 验证）；`schema-check` 覆盖 8 份新示例；**顺带修掉真实缺陷**：`check` 从不解析 driver options、会接受 `run` 拒收的配置（D84） |
| **M6-B T6.14 帧层/边界补测** | **done** | 24 条用例跨 8 文件（默认档 201→216）：Modbus 半帧/流水线/qty=0 + coil 类型校验、RTU 8E1 流量、`interval_ms` 虚拟时钟精确节拍、DLMS 对象全周期 + AARQ 前门控、MELSEC/FINS 缩界拒绝、S7/MELSEC/EIP `bind` 期映射守卫；更正覆盖表 5 条误判 + 7 面升「覆盖」；**D82**（migrate 不再产出自相矛盾的 plant）+ **D83**（DLMS 删点读 Null，注释谎言已改） |
| **M6-B T6.2 REST 产品面** | **done** | 新增 8 条路由（13→21）：`GET /metrics`、`GET /api/v1/drivers`、`POST /api/v1/drivers/{id}/start|stop|reload`、`GET /api/v1/devices/{id}[/values]`、`POST /api/v1/devices/{id}/reload`；manager 新增单实例生命周期方法（stop 就地、start/reload 走 rebuild）；模拟线程控制通道 + reload_device；D81；`instances_api` 9 例（default 档） |

## 3. M1 任务

| Task | 状态 | 证据 |
|---|---|---|
| T1.0 Workspace / toolchain / gates | done | `just gate`、`tools/check_schema.py` |
| T1.1 Value / Quality / DataValue | done | `crates/sim-core/tests/m1.rs` |
| T1.2 Schema v1 收口 | done | schema/example + 负例 |
| T1.3 Model loader + validation | done | model/override/driver 校验测试 |
| T1.4 Bindings merge + Modbus block | done | 深合并/自动分配/冲突测试 |
| T1.5 Scheduler + sources + clock/seed | done | source/clock/确定性测试 |
| T1.6 Snapshot + write queue | done | 写回/ack/确定性测试 |
| T1.7 `simulator check` CLI | done | `cli_check.rs` + 手工运行 |
| T1.8 M1 gate | done | `just gate` |

## 4. M2 任务

| Task | 状态 | 证据 |
|---|---|---|
| T2.0 VM / sandbox | done | engine 测试 |
| T2.1 ctx API | done | `tests/ctx.rs` 5 例 |
| T2.2 Script load / dry-run / manifest | done | `tests/scripts.rs` |
| T2.3 Per-device VM / state / degraded | done | `tests/degraded.rs` |
| T2.4 Hot reload | done | `reload_device` + `reload_if_changed` 测试 |
| T2.5 Physics / alarm stdlib | done | `stdlib/` + require 测试 |
| T2.6 Tank example + deterministic test | done | `deterministic_tank.rs` 3 例 |
| T2.7 M2 gate | done | `just gate` |

## 4.1 M3 任务

| Task | 状态 | 证据 |
|---|---|---|
| T3.0 Driver trait + registry | done | `crates/simulator/src/driver.rs` / `registry.rs`；单测 `registry_validates_and_lifecycle` |
| T3.1 Modbus TCP multi-unit | done | `tests/modbus_e2e.rs` 5 例：多 unit、FC 矩阵、32 位字序、异常、连接上限、重建 |
| T3.2 OPC UA address space | done | `tests/opcua_e2e.rs` 3 例：browse/read/write、quality、重建取消旧会话 |
| T3.3 REST/SSE + run | done | `tests/rest_e2e.rs` 2 例；`tests/run_smoke.rs` 真实 CLI 三协议读写 |
| T3.4 Cross-protocol consistency | done | `tests/cross_protocol.rs` 2 例 |
| T3.5 M3 gate | done | `just gate` + 三协议 e2e + smoke |

## 4.2 M4 任务

| Task | 状态 | 证据 |
|---|---|---|
| T4.0 Feature matrix | done | `just feature-matrix`：minimal clippy+build+test / default build / full build；`tests/feature_gates.rs` 4 例；`available_features` |
| T4.1 DriverManager lifecycle | done | `tests/driver_manager.rs` 3 例：live/restart、重叠、启动失败回滚、reload 保留旧模型 |
| T4.2 Dynamic config API | done | `tests/config_api.rs`：driver PUT、reload、status、事件流 |
| T4.3 IEC104 driver | done | `tests/iec104_e2e.rs` 3 例（GI/COT3/quality/重连、select-execute 与负确认矩阵、投影 rebuild）、`tests/iec104_third_party.rs` |
| T4.4 M4 gate | done | `just gate-full` + 特征矩阵 + 四协议 smoke |

## 5. 进度日志

### 2026-12-28 / LTM-12 开销基线、复核缺口收口与全量门禁（done）

- 主线程复核退回三处过度声明并全部补齐：LTM-4 补旧提交 RED 复现、LTM-10 补 socat pty 串口 trace e2e、LTM-11 补真实 Chromium/CDP 交互验收。
- 修掉 4 个真缺陷：`apply_model` 未把 trace registry 注入新 `SimulationState`（config apply 后所有 raw trace 静默 no-op；已用变异证真——删掉该行则 2 条回归 FAILED，发现途径无证据故不宣称）、控制台激活态样式挂钩失效、`.log-row` 时间列溢出、四个 trace 从站缺 lifecycle 日志（Modbus-only plant 日志页整页空白）；后三条由真实浏览器 CDP 暴露。
- 吞吐基线（release/loopback/单客户端，13 次运行）：Modbus TCP 代价 6.3–18.1%（均值 11.5%）、PMU mgmt 4.5–26.4%（均值 11.2%）；摆动几乎全在 off 臂（PMU off 离散 33%），on 臂离散仅 8%。p50 稳定 +2~7 µs，**p99 在本机噪声内无法判定**。结论只给区间，不给精确百分比（详见 verification.md LTM-12 表）。
- **IEC104 数值开销未测**：探针以「每请求一次完整 GI」为口径，修好 GI 报文后 off 臂仍挂 6m42s / CPU 1s（阻塞在 socket，非 trace 代码）；按调试熔断删除该探针而非留 landmine。行为级覆盖仍在（`trace_iec104_e2e` 2/2）。
- `feature-matrix` 档首轮 `gate-full` EXIT=101：串口用例超时 panic 路径丢弃 `socat` 触发 `clippy::zombie_processes`；改为 panic 前 `kill()`+`wait()`，不用 `#[allow]` 压（那会真留僵尸）。
- 门禁：`cargo fmt --check` EXIT=0；`just gate` **EXIT=0（434 passed / 0 failed / 4 ignored，76 块）**；`just gate-full` **EXIT=0（1015 passed / 0 failed / 6 ignored，145 块）**；full 与 minimal 两档 `clippy -D warnings` EXIT=0。`web_console_cdp` 已进入常规 `just gate`。
- **收口复跑抓出两处回归（先前数字不可复现）**：① `tests/trace_modbus_e2e.rs:161-162` 的 `get(..).is_some()` 触发 clippy `unnecessary_option`（主线程曾把 `contains_key` 修复当 no-op 用 `git checkout --` 丢弃）→ `28fe08c`；② 两条 config-apply 断言与 `driver_modbus.rs:362-366` 的 Tx dump 竞态，全仓并行时 `1 != 2`、单跑却绿 → `9afb5b6` 改 2s 有界轮询，`trace_api_e2e` 10/10 复跑后两档门禁重新 EXIT=0。
- 未覆盖：IEC104 trace 数值开销、精确开销百分比、SSE 自动追加断言、非四从站与库管协议的 raw hex、语义 trace、日志落盘/轮转、报文持久化、鉴权、非 loopback 访问。

### 2026-12-28 / LTM-11 最小控制台（done，真实浏览器已验收）

- 导航新增 `logs`；`#/logs` 支持级别/target/driver 过滤、最近 200 条、刷新，并连接 `/api/v1/observability/stream?types=log,packet`。
- 驱动详情新增 `trace_kind`、激活 60s/关闭/**刷新报文**按钮和 `target=io_trace&driver_id=` packet 列表；非 raw 驱动显示“仅日志”。
- TDD：先扩展 `web_e2e` 符号守卫并确认 `renderLogs` 缺失 RED，后实现并转绿；CSP/无内联样式/无外链守卫保持。
- 复核指出仅有静态字符串守卫不能证明 DOM 可运行；补 `tests/web_console_cdp.rs` + `web/test/console-cdp.mjs`（真实 `simulator run` 进程 + headless Chromium over CDP，Node 24 自带 `WebSocket`，未引入 Playwright/npm 依赖），四步断言全走渲染后 DOM 并留两张截图。`web_console_cdp` 1/1；缺 Chromium/node 时显式 SKIP，不记 pass。
- 未覆盖：SSE 实时**自动追加**未断言（只验证连接已建立与手动刷新后的列表）。

### 2026-12-28 / LTM-10 DLT645 raw trace（done，TCP + 串口均已 e2e）

- `FrameDecoder::next_frame_raw` 提供完整帧原始字节；TCP/serial 统一在完整帧边界 dump，不再把任意 read chunk 当帧。
- write 帧 trace 用 `redact_write_frame` 将密码/操作者码置 0；真实帧照发，响应 TX 正常 trace。
- 复核指出首版只有 TCP e2e、串口仅凭「与 TCP 共用 `Handler`」推定，而计划 DoD 要求 TCP + 串口；共用 dump 函数不代表串口 worker 接线正确。补 `serial::ltm_dlt645_serial_trace_redacts_write_password_and_operator`（socat pty 对 + `transport: rtu`，读→写→验证读三次交换），断言 dump 的 `14..22` 全零、`total_len` 仍 25、`peer` 为串口路径，且**线上真实帧仍带口令**（否则表计拒写，脱敏就成了 bug 而非特性）。
- 验证：`trace_dlt645_e2e` **3/3**（TCP 2 + 串口 1）。TDD 缺口：hook 与 e2e 同批落地，未保留独立 RED；串口补测属复核驱动的缺口闭合，不是先红后绿。

### 2026-12-28 / LTM-9 PMU raw trace（done）

- PMU `spawn` 从 state 取 trace；mgmt read/write 与 data socket write 分别 dump，上下文带 `peer`/`conn_id`/`pipe`。
- data 侧保持 25fps 流原语义，trace 关闭时只做 registry 快查；不改 CFG/DATA 编码。
- TDD 记录缺口：e2e 与 hook 同批完成，未保留独立 RED；不把 fixture 调试失败冒充 TDD。
- 验证：`trace_pmu_e2e` 2/2，覆盖 mgmt RX/TX、data TX 和关闭态无 packet。详见 `verification.md`。

### 2026-12-28 / LTM-8 IEC104 raw trace（done）

- `run_server` 从共享 state 取 trace，向每个连接的 reader/writer 传同一 handle；reader `read` 成功 dump RX，writer `write_all` 成功 dump TX。
- 连接上下文带 `peer`/`conn_id`，不改 k/w/t1/t2/t3 时序；关闭态只做 registry 快查。
- TDD 记录缺口：e2e 与 hook 同批完成，未保留独立 RED；不把 fixture/socket 调试失败冒充 TDD。
- 验证：`trace_iec104_e2e` 2/2，覆盖 STARTDT RX/TX 与关闭态无 packet。详见 `verification.md`。

### 2026-12-28 / LTM-7 Modbus TCP raw trace（done）

- `SimulationState` 增加一次性 `TraceRegistry` 注入，`DriverManager` 启动时挂同一个 handle；驱动无需改 `DriverCtx` 字面量。
- Modbus TCP 在 socket `read` 成功后 dump RX、`write_all` 成功后 dump TX；连接上下文带 `peer`/`conn_id`，关闭态 `dump` 只做 registry 快查。
- TDD 记录缺口：本任务 e2e 与 hook 同批完成，未保留“hook 缺失但 fixture 正确”的独立 RED；不把 fixture 调参失败冒充 TDD。
- 验证：`trace_modbus_e2e` 2/2，覆盖 FC3 精确请求/响应 hex、total_len、peer/conn_id 和关闭态无 packet。详见 `verification.md`。

### 2026-12-28 / LTM-6 Trace API、状态与 loopback（done）

- `DriverStatus` 新增 `trace_kind`；Modbus TCP/IEC104/PMU/DLT645 为 `raw`，其余 `none`；`GET /drivers` 与 `/config/status` 同字段。
- 新增 `POST /api/v1/drivers/{id}/trace`（默认 60s，1..=300s）、`GET /api/v1/trace`、`DELETE /api/v1/drivers/{id}/trace`；未知 404、未运行 409 `driver_not_running`、不支持 409 `trace_unsupported`。
- 新可观测端点使用 `ConnectInfo<SocketAddr>` loopback-only（不信任 X-Forwarded-For）；`RestServer` 改用 `into_make_service_with_connect_info`。
- stop/reload/apply_model 清理 trace；TTL 惰性过滤。TDD：先红 `unresolved import rest::is_loopback`，后 4/4 `trace_api_e2e` 绿；回归 `observability_e2e` 6、`rest_e2e` 2、`web_e2e` 1，full-feature clippy 通过。详见 `verification.md`。

### 2026-12-28 / LTM-5 Trace 核心（done）

- 新增 `observability/trace.rs`：按 `driver_id` 的 `TraceRegistry`、惰性 `TraceState` TTL、`TraceKind::{Raw,None}`、`Dir::{Tx,Rx}`、`TraceContext`。
- `dump` 未激活时零格式化快速返回；激活后写 `target=io_trace` 的 `LogEntry`，hex 大写空格分隔，单条上限 4096，原始长度走 `total_len`。
- 提供 `redact_bytes`（字节串全出现置 0）、`TraceIo<T>`（tokio AsyncRead/AsyncWrite）与 `write_all_redacted`（真实写原始、dump 脱敏副本）。
- TDD：先红 `E0432`（trace 符号不存在），完成后 `trace_core` 7/7；覆盖 TTL、关闭态 no-op、hex、4096/total_len、DLT645 脱敏、trace_kind、TraceIo 双向。详见 `verification.md`。

### 2026-12-28 / LTM-4 高风险库管协议详细日志（done）

- OPC UA：启动/停止/错误、逐点 read DEBUG、write INFO、拒绝 WARN；字段带 `driver_id`/`device_id`/`variable`/`result`。
- S7：`DataStore::on_read` 逐次 DEBUG；写回调 INFO 带 `area/db/start/count`，映射点回写带 `device_id`/`variable`/`result`；启动/停止/错误进 ring。
- EIP：显式 tag/Class 1 生命周期与写回进 ring；第三方 `ethernetip_*` target 日志保留，未伪造 socket 回调。
- 其余从站：RTU/IEC101/S7PPI/FINS/MELSEC/DLMS 补 server_start/server_stop/错误日志；FINS 增加真实 bind 失败错误断言。
- TDD：已在临时 worktree 的旧提交 `4b79170` 上复跑同一 `driver_logs_e2e`，4/4 全部失败（旧实现只输出 `[s7]/[eip]/[fins]` eprintln，ring 为空），随后在修复提交上 4/4 绿；RED 证据见 `verification.md`。
- 验证：`driver_logs_e2e` 4/4；`s7_e2e` 1、`eip_e2e` 1、`fins_e2e` 3、`opcua_e2e` 3、S7/EIP image 单测 4+3；full-feature `clippy -D warnings` 通过。

### 2026-12-28 / LTM-3 `ctx:log` 结构化（done）

- `sim-lua` 新增 `tracing` 依赖；`ctx:log(level, ...)` 改为 `target=sim_lua` 的 tracing event，字段带 `device_id`。
- 保持 `ctx:log` 的 level 语义；字符串参数按文本输出（不再出现 `String("...")`），其他 Lua 值仍用 Debug 形式。
- TDD：先运行 `ctx_log_e2e`，真实观测到旧实现只写 stderr、ring 为空（0 passed / 3 failed）；实现后 3/3 通过。
- 验证：`cargo test -j 2 -p sim-lua`（7+5+3+2+2+13+3+4 tests）全绿；`cargo clippy -j 2 --workspace --all-targets -- -D warnings` 通过。未做全量 `just gate`，LTM-12 收口统一跑。详见 `verification.md` 同日条目。

### 2026-12-28 / LTM-2 日志环接入 tracing/REST/SSE（done）

- 新增 `Observability`（共享 ring + 256 容量广播总线）、`RingBufferLayer`、`ObservabilityEvent`；ring layer 独立捕获 INFO+ 与 `target=io_trace` 的 TRACE，不受 stderr 的 `log.level` 过滤影响。
- 新增 `GET /api/v1/logs/recent`（level/level_exact/target/driver_id/device_id/limit，空串视为不过滤，limit 上限 2000）与 `GET /api/v1/observability/stream?types=log,packet`；现有 `/api/v1/events/stream` 的 runtime 语义未改。
- `DriverManager::start_with_observability` 让 runner 的 tracing layer 与 REST 共享同一 ring；`DriverManager::start` 继续为测试/旧调用创建默认 handle。
- TDD：先以 `E0432`（`Observability`/`RingBufferLayer` 不存在）确认红灯；绿灯 `observability_e2e` 6/6，ring layer 单测 1、`observability` lib 3、`rest_e2e` 2、`web_e2e` 1。
- 门禁：`cargo fmt --all -- --check`、`cargo clippy -j 2 --workspace --all-targets -- -D warnings` 通过。未做全量 `just gate`，LTM-12 收口统一跑。详见 `verification.md` 同日条目。

### 2026-12-28 / LTM-1 日志配置 + 日志环（done）

- 新增 `log.ring_buffer_capacity`（默认 2000，范围 1..=100000）并纳入 `restart_reasons`；schema 与 `docs/config-reference.md` 同步。
- 新增 `simulator::observability::{LogEntry, LogQuery, LogRing}`：进程级有界 ring、最新在前、先过滤后 limit、level/level_exact/target/driver_id/device_id 过滤。
- TDD：config 默认/零容量红测；ring 容量淘汰/过滤顺序/级别/字段过滤红测；restart reason 红测；均先失败后转绿。
- 验证：`cargo test -p sim-core --test config_validation` 7 passed；`cargo test -p simulator --test observability_log` 5 passed；`cargo test -p simulator --lib observability::log_ring` 2 passed；`just gate` EXIT=0。
- 未接 tracing/REST/SSE；下一条 LTM-2。详见 `verification.md` 同日条目。

### 2026-12-14 / M0

- 完成 `docs/architecture.md`、`schema/plant.schema.yaml`、示例与执行控制面。
- 初始化本地 git（`main`，无 remote）。

### 2026-12-14 / M1

- 建立三 crate workspace：`sim-core` / `sim-lua` / `simulator`。
- 实现 Value/Quality/DataValue、model/overrides、bindings 深合并、Modbus 多 unit 地址分配、scheduler/sources/clock/seed、snapshot/write queue、`simulator check`。
- `cargo test -p sim-core`：24 个测试通过（11 单元 + 13 集成）。
- `just gate` 通过。

### 2026-12-14 / M2

- 实现 mlua 0.12 沙箱、每设备 VM/state、ctx API、脚本 dry-run/manifest、degraded、热加载、physics/alarm stdlib。
- 储罐示例：确定性两次运行一致、写命令接受/拒绝、液位越限 quality、热加载状态保留/坏脚本回滚、单设备 degraded 不影响其他设备。
- `cargo test -p sim-lua`：13 个测试通过（4 单元 + 5 ctx + 4 scripts）。
- `cargo test -p simulator`：8 个测试通过（2 CLI + degraded + 5 tank）。
- `just gate` 通过；`schema-check: ok`。

### 2026-12-14 / M1-M2 前置修复（M3 review P0）

- 增加 `LuaRuntime::step_real` + `run_real_for`；储罐 real-clock 测试通过。
- Modbus 投影改为 `BTreeMap<driver_id, ModbusMap>`；每个驱动实例只投影自己选中的设备，多实例同地址测试通过。
- `simulator check` 接入 Lua dry-run；`dry_run_with_roots` 与运行时 require 根一致，语法错误脚本被 CLI 拒绝。
- `LuaRuntime::write_with_ack` 接收 `WriteSource` + ack；REST/Protocol 来源可区分，接受/拒绝回执测试通过。
- `just gate` 再次通过；测试总数 45（sim-core 24、sim-lua 13、simulator 8）。

### 2026-12-15 / M3

- T3.0：`ProtocolDriver` + `Registry` + 命名实例状态；`rebuild` 原语支持按新 model version 重建投影。
- T3.1：Modbus TCP 多 unit，FC 1/2/3/4/5/6/15/16，32 位字序，连接上限，动态端口；写经统一 ack 路径，拒绝映射异常码。
- T3.2：OPC UA Device→Object / Variable→Variable，DataType/AccessLevel/EngineeringUnits/EURange，quality/双时标，稳定字符串 NodeId；默认 none + anonymous；重建取消旧会话。
- T3.3：REST `/healthz`、`/readyz`、`/api/v1/features|model|devices|values`、`PUT /api/v1/values/{device}/{variable}`、SSE `/api/v1/values/stream`；`simulator run` 启动并优雅停止全部 enabled 驱动。
- T3.4：同一变量经 Modbus/OPC UA/REST 读同一 Snapshot；一侧写后另一侧下一拍可见；REST/OPC UA quality/timestamp 一致。
- T3.5：workspace + 三协议 e2e + `simulator run` smoke 通过；测试总数 60（sim-core 24、sim-lua 13、simulator 23）。

### 2026-12-15 / M4

- T4.0：完成 default/minimal/full feature matrix；minimal 无 Lua 时 source-only 可运行，含 script 配置明确拒绝；features endpoint 不再硬编码全集。
- T4.1：`DriverManager` 管理命名实例、状态、设备集合、model_version、last_error；单实例失败与配置 reload 失败均保留旧 driver set/Snapshot。
- T4.2：`PUT /api/v1/drivers/{id}`、`POST /api/v1/config/reload`、`GET /api/v1/config/status`、`GET /api/v1/events/stream` 落地。
- T4.3：IEC104 CA/IOA/TI、STARTDT/STOPDT、GI、COT3、45–51、select/execute、QDS/CP56、重连；第三方 `iec104sim-core` master 对测通过。
- T4.4：`just gate-full` 通过；测试总数 115（sim-core 24、sim-lua 13、simulator 78）；四协议启动 smoke 通过。
- T4.0 收尾：集成测试改为显式 `[[test]] required-features`（D53），否则 minimal 档三档 build 会绿但测试目标编不过；`feature-matrix` 增加 minimal 档 `clippy --all-targets` 与 `cargo test`；补 `tests/feature_gates.rs` 与 IEC104 控制矩阵 e2e；清理 M4 遗留死代码占位。

### 2026-12-16 / M6-B / T6.9（M6-B 收口）

- `examples/faces/`：M5 每个协议面一份完整可跑示例（Modbus RTU、IEC101、PMU、S7、EtherNet/IP、
  MELSEC、FINS、DLMS）+ 入口 README（端口表、客户端接法、串口 pty 配方、内存布局在每份文件头部）。
- 新测试目标 `examples_faces`（full 档，2 例）并接入 `just examples-e2e` → `gate-full`：
  每份示例先 `simulator check`，再**真正启动**（端口改写为空闲端口、串口面换 socat pty），
  断言每个驱动 `state=running`、`bind` 是测试分配的地址、**每个 TCP 地址都能 connect**、
  串口 pty 链接存在、进程存活。`schema-check` 同步覆盖这 8 份文件。
- **发现并修掉真实缺陷（D84）**：`simulator check` 原先只查「有 bind + 面已编入」，从不解析
  `options`，于是缺 `mappings` 的 S7、坏 COSEM 对象表等配置能通过 `check` 却启动失败。
  修法是让 `check` 复用 `run` 的 `build_driver`（各面 `bind` 构造器只解析配置、不开 socket），
  不是给每个面复制一份校验；变异去掉该调用 → 回归用例红。
- 变异验证：`check` 缺选项解析 → 红；示例丢整张 `mappings` → 修复前 run 红而 check 绿、
  修复后两者都红；MELSEC 忽略配置端口 → 「nothing is listening」红；DLMS 不报 bind →
  **存活且应存活**（监听器仍在，状态回退到配置地址），据此把「bind 字符串」断言升级为
  「真的 connect 上」，并记录原因。
- 诚实边界：pty 不承载校验位；FINS 的 UDP 端口无法用 connect 证明监听者（由 `state=running`
  与 TCP 侧 connect 覆盖）；示例固定端口只用于照文档跑，测试一律改写为空闲端口。

### 2026-12-16 / M6-B 收口复验（D85 之后）

- **为什么复验**：M6-B 六项在 `0c54436`/`b7d49a4` 收口，但**之后** rs-iot 协议互通实测又落地了
  三处修复（`4e4ac76`：IEC104/101 允许原始 u16 DPI、控制写后发 COT=3、S7 COTP CC 补成 18 字节）。
  账本里的门禁数值是修复前测的，必须按当前工作树重跑，否则「done」下的数字不是当前事实。
- **复验结果（HEAD `d577da4`）**：`cargo test -j 2 --workspace` **218 passed / 0 failed**
  （216 → 218，新增的 2 条正是 D85 的 `double_point_accepts_bool_and_raw_u16_dpi`，104/101 各一条）；
  `cargo test -j 2 -p simulator --features full --lib` **164 passed**（不变）；
  `just gate-full` **EXIT=0**、**79 个 `test result: ok` 块 / 540 条通过 / 0 FAILED**
  （ok 块数与收口时一致：新增 2 条落在已有块内，未新增测试目标）；
  `vendor/snap7-server` 独立 **17 passed**（含 18 字节 CC 断言 `handshake_completes_with_valid_client`）。
- **改掉的账本谎言**：§1/§2 与 §11 的「`Cargo.lock` 与 `vendor/` 全程未变动」——
  **`vendor/` 已被 D85 改动**（`vendor/snap7-server/src/handshake.rs`，7B CC → 标准 18B 参数化 CC）。
  逐处核对：该说法出现在 `implementation-plan.md` §11.3（T6.13）、§11.5（T6.14）与
  本节 §5 的 T6.14 条目——对**当时为止**的工作成立（M6-B 六项本身确实没碰 vendor），
  故保留历史原文，只在 §11 收口段与本节标注失效边界；
  `Cargo.lock` 全程未变动（M6 零新增依赖，D42）仍成立，已核实 `git show 4e4ac76 -- Cargo.lock` 为空。
- **跑法注意**：`vendor/snap7-server` 不在 workspace `members` 内且**未被 `exclude`**，
  直接 `cargo test --manifest-path vendor/snap7-server/Cargo.toml` 会被 cargo 拒绝
  （「believes it's in a workspace when it's not」）；须在 workspace 外的副本补 `[workspace]` 再跑
  （本轮用 `/tmp/snap7-vendor-*`）。这是既有跑法约束，非本轮引入。
- 未改代码：本轮纯复验 + 账本对齐（文档改动，无源码/测试变更）。

### 2026-12-15 / M6-B / T6.14

- 帧层/边界补测合集关闭：新增 **24** 条用例跨 8 个测试文件（默认档 201 → **216**，
  另 9 条在 full / modbus-rtu 档）。新目标 `intervals`、`dlms_lifecycle`、
  `mapping_guardrails` 已入 `just m6b-e2e`；Modbus/MELSEC/FINS 用例搭已有 recipe。
- 覆盖表逐条重判（§2/§3/§4/§6/§7/§8/§9/§10/§11/§12/§14/§16）：Modbus TCP、Modbus RTU、
  IEC101、PMU、MELSEC、FINS、DLMS 七面由「接近覆盖」升为**覆盖**。
- **本表原判定有 5 条是错的**（能力早已断言，只是登记在单测里而非 e2e 文件）：
  101 未知 FC→FC=15（`session.rs:803-806`，M5 起）、PMU STAT=0 与 SOC/FRACSEC 严格增量
  （`pmu_e2e.rs:343/350-357/427`）、MELSEC 畸形/半帧隔离（`melsec_e2e.rs:318-334`）。
- **两条真实破坏**（不是测试债）：① `migrate` 会产出 `check` 拒收的 plant（v1 允许同 IOA
  不同 TI，v2 键是 `(ca,ioa)`）→ 改为生成前失败并点名两点（**D82**），已确认无 v1 生产点表
  使用该形态；② `dlms/store.rs`、`dlms/config.rs` 文件头仍在描述 v1 的 typed-zero 类型记忆，
  而 v2 代码里那份缓存根本不存在 → 按实测行为改写注释，删点读 `Null` 的差异裁决为 **D83**
  （v2 的 Model 不可变，删除后无处可推类型；猜类型即谎报对象形状）。
- 实测并钉住：AARQ 之前的格式良好 GET/SET 回 `d8 01 01`（operation-not-possible，与 v1 同义），
  判别性用「未知 tag → `d8 02 02`」对照证明；MELSEC/FINS 缩界后**拒绝**而非静默回 `[0]`
  （extent 固定化变异正好复现该泄漏）；`bind` 期重叠/重复映射拒绝补到 S7/MELSEC/EIP 三面入口，
  并配正对照 `well_formed_tables_still_bind`。
- `interval_ms` 改在虚拟时钟上精确钉拍（v1 是起进程 + 3.6 s 墙钟统计）；顺带实测到一个**调度
  启动相位**现象（混拍设备首个源间隔多一拍，之后逐拍精确），已写入 `architecture.md` §5.3 并由
  用例钉住，不在测试任务里顺手改调度语义。
- 变异验证 21 项：20 项使红 + **1 项等价变异存活并已证明等价**（缺省 `interval_ms` 改常量 10：
  `ceil(10/tick)*tick == tick` 恒成立）+ 1 项判别性对照；`vendor/`、`Cargo.lock` 全程未变动。
- 诚实边界：pty 不承载校验位（8E1 只证能开/宣告/往返）；RTU t3.5 维持 D58；PmuSim 仍 SKIP；
  `modbus_map.rs:195` 的 binding 级 bool 校验经单射性证明**不可达**（冗余分支，非缺测）；
  SSE `?interval_ms=` 周期参数 v2 无（本环境无消费者，记为已声明缺口）。

### 2026-12-15 / M6-B / T6.2

- 新增 REST 8 条路由（13→21）：metrics、drivers 列表、单实例 start/stop/reload、
  设备详情/值/脚本 reload。coverage-matrix §14 三条「v1 有」经查 v1 源码为**文档漂移**
  （v1 rest.rs 仅 8 条路由、零 metrics 命中），已改判 v2 独有。
- manager 新增 `stop_driver`/`start_driver`/`reload_driver`（D81，不复用 apply_driver_cfg）；
  stop 就地，start/reload 统一走 rebuild（各驱动 stop→start 能力不一致，实测 modbus 会
  NotRunning）。
- 模拟线程新增控制通道 `SimulationRequest::ReloadDevice` + `reload_device()`（D81）；
  `SimulationState` 顺手补了 writes/ticks 计数器供 /metrics 用。
- 测试 `instances_api` 9 例（default 档，modbus+rest+lua）：单实例隔离（D65 实证）、
  状态门 404/409、设备读写、脚本 reload（watch:false 保证非空转）、degraded→reload 救回、
  /metrics 计数递增与路由模板标签（未匹配路径合并 unmatched 桶）。
- 变异 5 项：stop 传染全 set / reload 空转 / reset_state 忽略 / recovered 恒 false /
  标签改请求路径——各自变红后恢复。
- 故意不做：资源侧指标（CPU/RSS/fd）、degraded 位进 /metrics（D63 watcher 会失真）、
  REST 鉴权（§2.2 非目标）——已写进 architecture §7.3 诚实边界。

### 2026-12-15 / M6-B / T6.13

- 补 3 套 4 条 EIP e2e：`eip_types`（11 种 CIP 原子类型 round-trip）、`eip_io`
  （run_idle_header true/false 两态 + 头不进 assembly 数据）、`eip_rebuild`
  （空表 rebuild：tag 面无实例可解析、assembly 清零、端口重绑）。
- 「运行时新建点」按 rebuild 语义断言（v2 模型变更必经 rebuild，D48）；空表即删点极限，
  单点新建/删除同路径。重复 tag 的 e2e 侧启动拒绝仍归 T6.14。
- 变异：LINT 截 i32 / SINT 去符号 → `eip_types` 红；rebuild 跳过 tag 同步或 assembly 清零
  → `eip_rebuild` 红。vendor 未动，`Cargo.lock` 未变。

### 2026-12-15 / M6-B / T6.12

- 补 13 条 S7 e2e（`s7_types` 6 + `s7_lifecycle` 7），覆盖矩阵 §8 的 12 条「部分/缺口」全部改判覆盖。
- 修真实缺陷：`cpu_state` 在 `S7Server::bind` 解析后被 `let _ = cpu_state;` 丢弃，
  服务器无论怎么配都只报 store 默认的 STOP。现在写进 `DataStore`，run/stop 两臂都有断言。
- 裁决 D79（T/C 区不做模型映射：v1 同样不映射，且 T/C 是 PLC 执行状态，接进模型等于伪造走时）、
  D80（跨 PDU 分片属客户端：snap7-client 自带 20 项装箱，我们只需逐批正确应答）。
- 变异 8 项逐个变红再恢复；vendor 侧变异逐字节还原（`git diff vendor/` 为空），未新增依赖。

### 2026-12-15 / M6-B / T6.4

- 裁决（D78）：`bytes` → `m_bo_na_1`；超长 bytes 置 QDS IV；`string`/`timestamp` 加载期拒绝
  （协议没有对应监视类型，不再静默 0.0）。SQ=1 仅用于同 `(CA,TI)` 连续 IOA，GI 与 COT=3 共用。
- 实现：两个 map 的 `default_ti`/`validate_ti`；`asdu::assemble_monitored_sequence` 与
  `sequence_capacity`；`server::project_element`/`send_monitored_set`，去抖改按元素字节。
- 测试：sim-core +7、asdu +2、新 e2e `iec104_types` +3；workspace 181 → 193，full `--lib` 164。
- 变异：关打包 / 关 bytes 映射 / 关 IV / 关拒绝，四处各自变红后恢复。
- 连带：`iec104_flow` 夹具改非连续 IOA，避免 SQ 把四帧并成一帧后窗口测试失效。

## 5.1 M5 任务（done）

| Task | 状态 | 证据 |
|---|---|---|
| T5.1 IEC101 | done | `crates/simulator/src/iec101/`；`tests/iec101_e2e.rs` 1 例（socat pty：FT1.2 reset/FCB/GI/变化上送/控制/负确认） |
| T5.2 PMU | done | `crates/simulator/src/pmu/`；`tests/pmu_e2e.rs` 1 例（自构帧 CFG-1/CFG-2/DATA/双管道/速率下载）；PmuSim 互操作 SKIP |
| T5.3 S7 | done | `crates/simulator/src/s7/` + `vendor/snap7-server`；`tests/s7_e2e.rs` 1 例（snap7-client：DB/MK/bit/写回/SZL/clock） |
| T5.4 EtherNet/IP | done | `crates/simulator/src/eip/`；`tests/eip_e2e.rs` 1 例（显式 tag + Class 1 assembly + 写回，动态三端口） |
| T5.5 MELSEC | done | `crates/simulator/src/melsec/`；`tests/melsec_e2e.rs` 1 例（3E/4E、D/W/M/X/Y/B/F、字序、错误码） |
| T5.6 FINS | done | `crates/simulator/src/fins/`；`tests/fins_e2e.rs` 1 例（UDP/TCP、0101/0102/0104、区域/bit/错误码） |
| T5.7 DLMS | done | `crates/simulator/src/dlms/`；`tests/dlms_e2e.rs` 3 例（GET/SET/with-list、LOW、HLS-GMAC suite0） |
| T5.8 Modbus RTU | done | `crates/sim-core/src/transport.rs` + `crates/simulator/src/driver_rtu.rs`；`tests/modbus_rtu_e2e.rs` 2 例（pty 实跑）、`m1.rs` face 用例、`feature_gates.rs` rtu 两面、`run_smoke.rs` rtu 面 |
| T5.9 v1 migration + differential | done | `migrate.rs` + `simulator migrate` CLI；`tests/migration.rs` 2 例、`tests/differential.rs` 4 例；真实 100 点 v1 fixture |
| T5.10 设备类型库 + examples | done | `types/` 8 类模板；`new-device` CLI；`tests/examples.rs` 3 例；`docs/config-reference.md` |
| T5.11 final gate | done | `just gate-full` EXIT=0；workspace 141；全协议 e2e + full smoke + 文档收口 |
| T5.12 MELSEC/FINS 字序 high_low | done | `melsec/image.rs` + `fins/image.rs` 各 4 单测；`*_high_low_word_order_reverses_32bit_values` e2e 各 1 例（原始字序列 + 写回）；顺带修 registry full 档失效断言 |
| T6.5 S7 PE/PA e2e | done | `tests/s7_e2e.rs`：PE/PA 读（111/222）+ 写回（0x2222/0x3333 → 模型），覆盖 v1 镜像语义 |
| T6.6 PMU CFG 单位字断言 | done | `tests/pmu_e2e.rs`：PHUNIT/ANUNIT/DIGUNIT/FNOM 偏移 346/350/354/358 逐字断言 |
| T6.7 full 档单元测试入闸 | done | `just feature-matrix` 增 `cargo test --features full --lib`；反向验证：回退 registry 修复后该行 FAILED 而 default 档 ok |
| T6.10 测试专用依赖移入 dev-deps | done | `omron-fins`/`plc-comm-slmp`/`snap7-client` 移 dev-deps；`melsec`/`fins` feature 置空；unused-dependency warning 清零；minimal/RTU 档仍绿 |
| T6.8 单实例 stop 隔离断言 | done | `driver_manager.rs` +3 例（驱动层隔离+rebuild 复活 / manager 禁用 live / 停机如实上报）；顺带修 `DriverManager::stop()` 不回写 registry 导致 `config/status` 谎报 running |
| T5.13 D37 无质量协议质量告警 | done | `projection.rs` `QualityWatcher` + `SimulationState::project/observe_projected`；7 面无质量面接线（Modbus 双 face 分开上报）；单测 4 例 + `tests/quality_projection.rs` 真实 Lua degraded → Modbus 读回 |

### 2026-12-15 / M5 / T5.8 Modbus RTU

- 重叠判定由按 `Protocol` 改为按 `(protocol, transport)`（D56），使同一设备可同时挂 Modbus TCP 面与 RTU 面；同 transport 内仍拒绝重叠。
- 新增 `sim-core::transport`：`transport: tcp | rtu` 与串口参数（`baud` 白名单 / `data_bits` 5..=8 / `stop_bits` 1|2 / `parity`）解析，全部在 `simulator check` 阶段拒绝非法值；TCP 实例上出现串口键也拒绝。
- 新增 `driver_rtu.rs`：RTU 成帧 + CRC16（0xA001/0xFFFF，小端追加，27 帧与 `crc16` crate 交叉复核）+ 复用 `driver_modbus::dispatch_pdu` 的 FC 处理器（D57）；只读 Snapshot、写走统一 `WriteSource`+ack，无独立 image；帧边界按功能码定长探测 + 50 ms 读超时（D58）。
- 纳入 DriverManager：`protocol()` 报 `modbus-rtu`，`config/status` 的 `bind` 显示串口路径 + 链路（如 `/dev/pts/3 9600 8N1`），打开失败只让该实例 `Failed` 并保留其余面；`transport`/`bind`/串口参数变更一律 `restart-required`。
- feature：`modbus-rtu = ["modbus", "dep:serialport"]`，不进 `default`，只进 `full`；`available_features()` 编入时报 `modbus-rtu`，未编入时 `transport: rtu` 明确 `Unsupported`。`just feature-matrix` 增加 `--no-default-features --features modbus-rtu` 构建档与 serialport 归属断言。
- 门禁：`just gate-full` 全绿；default 档 121 测试通过，RTU 档 simulator 84。

### 2026-12-16 / T3.2f DL/T 645-2007 从站

- 新增 `dlt645` feature（`["dep:serialport"]`，只进 `full`，不进 `default`）与
  `protocol: dlt645` 面（D88）。`crates/simulator/src/dlt645/`：`frame.rs`（2007 帧层：
  地址低字节在前 BCD、数据域 `+0x33`、模 256 和校验、FE 前导跳过与坏帧重同步）、
  `di.rs`（附录 A 单 DI 表 + 压缩 BCD 双向编解码，镜像 rs-iot `dlt645Client`）、
  `config.rs`（station/password/映射表校验）、`server.rs`（TCP 包装缺省 + `transport: rtu`
  串口 2400 8E1；模型投影读 + `WriteSource::Protocol` 写）。
- 写路径 ERR 映射：密码错/只读 DI/模型拒绝 → `D4 ERR=0x04`；未映射/未知/长度错 →
  `ERR=0x02`；未寻址到本站与未知控制码一律静默。只做 2007 版、单 DI 读 0x11/写 0x14。
- 测试：`dlt645` 单元 **14**、`dlt645_e2e` **4**（独立手写 master 打 TCP + socat pty 串口 +
  stop/rebuild 生命周期 + `check` 期配置错误）、`sim-core` transport **+1**（TCP 缺省与
  2400 8E1 串口缺省）、`examples/faces/dlt645.yaml` 第 10 份示例面；rs-iot 跨仓
  `dlt645_sim_e2e` **5/5**（33 点 DI 格式矩阵读写、错误密码/未映射/模型拒绝、从站重启重连、
  PTY 串口，`RS_IOT_REQUIRE_TEST_FIXTURE=1` 真跑）。
- 门禁：`just gate-full` **EXIT=0**（**84** 个 ok 块 / **675** 条通过跨 recipe 累计 / 0 FAILED）；
  `cargo test -j 2 --workspace` 默认档 **222 passed / 0 failed**；full 档 `--lib` 含
  `dlt645` 14 条；`python3 tools/check_schema.py` → 10 face examples；minimal 档与
  `serialport` 归属断言仍通过；`--no-default-features --features dlt645` 单档 `cargo check` 通过。
- 诚实边界：pty 不承载校验位，串口 8E1 只到配置/成帧层；真机表计差异与 1997 版仍不可达/不做。

### 2026-12-17 / M7 控制台视觉稿落地（`44b944f`）

- 按用户批准的静态视觉稿 `docs/designs/2026-12-17-console-ui-mockup.html` 重写
  `crates/simulator/web/{index.html,app.css,app.js}`：深色侧栏 + 顶栏 + 响应式控制台；
  总览、设备、设备类型、协议从站、实时数据、配置与事件全部接真实 REST/SSE；
  设备增删改/克隆、类型与变量编辑、驱动能力表编辑器、映射表、写值、导入校验与错误回执。
- 脚本下拉：按当前类型的 `default_script` / `used_by_types` / 同类型设备在用的脚本置顶并标 `★`；
  设备表单选择未关联脚本时显示 `data-script-warning`（Lua 按变量 id 访问点位，错配可能 degraded）；
  新建类型不再误报该 warning。
- 修复浏览器验收中发现的真实缺陷：CSP `style-src 'self'` 下全部内联 style 清除（动态进度条走
  CSSOM `setBarWidths`）；设备详情 SSE 值增量更新；`dataTable` 字符串表头不再被按字符拆分；
  `mappings` 编辑器完整渲染 9 个 item_fields，避免保存丢 `byte/bit/di/type`；串口字段不再重复；
  变量编辑补齐 `precision/enum/depends_on/bindings` 并保留未改字段；克隆清空自动分配地址；
  运行态 `modbus-rtu` 归一化为 `modbus · RTU`；驱动停止后显示“启动”；900px 顶栏/表格溢出修复。
- `crates/simulator/tests/web_e2e.rs` 收紧断言：严格 CSP（无 `unsafe-inline`、HTML/JS 无 `style=`）、
  资源无外链、脚本置顶/warning、映射 `data-mapping-field`、`data-width` 与克隆入口存在。
- 证据见 `docs/verification.md` 最后一条同名记录；本任务只改前端实现、内嵌资源测试与文档。

### 2026-12-19 / hmi-studio-v2 数据面适配（D117）

- 新增 `crates/simulator/src/hmi_adapter.rs`，在独立前缀 `/api/v1/hmi/*` 提供：
  `devices`/`devreg` 目录、`rtdatas/subscribe` SSE（`snapshot` + 仅变化点的
  `datachange`）、`command/send` 写信封、空告警快照与兼容事件流。
- 不改 simulator-v2 原有 21 条运行期路由和 `/api/v1/config/*`；`rest` feature 关闭时适配器整体不编译。
  hmi-studio-v2 的跨设备 demo（`plant-demo`/`solar-pv`）仍不能原样移入：本仓坚持每设备独立
  Lua/VM、禁止跨设备读写（D2），完整复刻需要另立共享因果层设计。
- 测试：`hmi_adapter_e2e` **3/3**（目录/disabled 设备、snapshot/datachange、命令写入后同一
  truth 读回、错误实例/未知点拒绝）；`just gate` **EXIT=0**（默认 workspace，含 72 lib +
  新增 3 例与既有协议面）。接入代理示例见 `architecture.md` §7.3。

### 2026-12-20 / demo-host + zip 演示包

> 本节为首轮打包记录（6 个脚本 / 28 个 seed）；最终两幅画面与最新产物见下方
> 「演示包收敛为两幅完整因果画面」。

- 新增 `crates/demo-host`：独立 Rust 演示入口，静态服务 `web/hmi`、只读/内存 seed 资源
  （screens/scenes/symbols）、demo 登录，并把 `/api/rsiot/api/v1/{devices,devreg,rtdatas,command,alarms,events}`
  反向代理到 simulator 的 `/api/v1/hmi/*`；`/api/rsiot/api/v1/history/batch` 返回空结果。
- 新增 `examples/plant-demo.yaml` 与 6 个 Lua 脚本，按 hmi `plant-demo` 的六个设备/点位建模；
  修改 `scripts/*.lua` 后 simulator 热加载，无需重编 Rust。
- 新增打包工具：`scripts/export-hmi-seed.mjs` 从 hmi mock-backend 导出 28 个 seed 资源；
  `scripts/build-demo-package.sh` 生成 Linux `demo-output/simulator-demo.zip` 与 Windows
  `demo-output/simulator-demo-windows.zip`（release `simulator` 只编译 `rest,lua`）；`scripts/update-demo-web.sh` 支持仅替换 `web/hmi` 不重编后端。
- 修复 `Model::load("plant.yaml")` 在无父目录路径下 `scripts_root` 解析失败的边界，
  新增 `sim-core/tests/root_relative_plant.rs` 回归守卫。
- 验证：`cargo test -p demo-host --all-targets` **4/4**；`root_relative_plant` **1/1**；
  `simulator check examples/plant-demo.yaml` `ok: types=6 devices=6`；`just gate` **EXIT=0**（workspace 含 demo-host 4 测试、sim-core 47+新增 root-relative 1 测试、全部协议测试）。

### 2026-12-20 / 演示包收敛为两幅完整因果画面

- **seed 只保留 `plant-demo` 与 `solar-pv`**（`scripts/export-hmi-seed.mjs` 用白名单裁剪；
  hmi-studio-v2 自身的 mock 后端与其 e2e 不受影响）。
- **新增完整光伏光储因果模型** `pv_model`（100 点位）+ `examples/scripts/pv_model.lua`：
  昼夜钟形辐照 → 组件温度 −0.35%/°C 修正 → 8 台 115 kW 削顶逆变器 → 厂用电/储能充放
  → 并网交换；含 SOC、电池电压/电流、VE.Bus 状态、今日电量与 PR。正午实测
  1000 W/m²、AC 819.8 kW、SOC 60%、PR 88.3%。
- **净水因果收进单设备 `plant_demo`**（24 点位）+ `examples/scripts/plant_demo.lua`：
  原 `plant_tank/pump/filter/clear/dose/supply` 六设备绑定改为统一指向 `plant_demo.*`，
  画面上的六个位号仍是 3D 孪生投影 id；按钮 `devid` 一并指向 `plant_demo`。
  因果链与 `physics.ts` 同口径（PI+PWM 水位、滤池压差/反洗、余氯 CSTR、加药联锁、
  供水 PI 恒压与干转保护）；需求曲线与光伏共用 `epoch_ms` 正午锚点，泵/供水日电量跨零点归零。
- owner/access 矩阵不放宽：客户端写位 `pump_run/filter_backwash/supply_speed` 保持
  `owner: client`/`RW`；`pump_run`、`supply_speed` 用 `script_writable: true` 回写实际泵位 /
  实际速度，让 2D 按钮和 3D 孪生运行位共用同一字段；反洗实际状态由只读 `filter_backwashing` 输出。
- 修复余氯假性归零：反洗期间滤池无水流只是**停止投加**，清水池余氯按停留时间继续衰减。
- 修复供水手动/自动切换：`supply_speed` 写值与 `supply_setpoint` 写值立即更新内部状态，
  `supply_mode` 与实际速度/压力按因果链响应。
- 回归：`hmi_causal_demo` **7/7**（泵命令→流量/功率、自动设定值驱动 PI 回写泵位、反洗→出水/压差、
  余氯不塌陷、供水速度/设定值切换模式、光伏正午出力与储能、全点位 Good）；`hmi-studio-v2`
  单测 **1224 passed**（`plant-demo` 画面绑定与 mock 物理投影同步更新）；`e2e/sim` 定向 4/4
  与排除已知超慢告警去抖用例后的 50/50 通过；演示包解压后 Chromium 实测通过（含 3D 孪生面板
  命令回写）。

### 2026-12-20 / demo-host 统一 Web 入口

- `demo-host` 新增统一入口：`/` 双入口页（HMI / Simulator）、`/simulator/` 反代 simulator-v2
  内嵌控制台、`/assets/*` 与 `/api/v1/*` 转发 simulator；`/api/v1/user/login|logout` 与
  `/api/rsiot/api/v1/*` 仍由 demo-host 自己处理，避免被通配代理吞掉。
- 演示 `examples/plant-demo.yaml` 启用 `rest.enable_web: true`；`run.sh`/`run.cmd` 与演示包 README
  改为打开 `/` 双入口页。
- 回归：`crates/demo-host/tests/console_proxy.rs` 2/2（真实 simulator REST + 真实 demo-host 二进制：
  `/hmi/`、`/simulator/`、`/assets/app.js`、`/api/v1/model`、`/api/v1/config/plant`、SSE 首帧、
  登录路由与 HMI adapter 不被遮蔽）；`demo-host --all-targets` 7/7；`just gate` **EXIT=0**。
- 真实演示包烟测：解压 `simulator-demo.zip` 启动 `run.sh`，Chromium 打开 `/` 双入口、`/simulator/`
  显示 `hmi-causal-demo` 并进入实时数据页、`/hmi/` 登录后 2 幅画面；页面零异常。

### 2026-12-20 / 双向顶部导航 + 通用桌面薄客户端（D120 / D121）

- 两套 Web 互为直达入口：`demo-host` 注入 `<meta name="simulator-console-url">`，
  hmi-studio-v2 三个顶栏页读 meta 才渲染 `Simulator 控制台 ↗`（真实 rs-iot 部署无死链）；
  simulator-v2 控制台只在 `/simulator` 路径下显示 `HMI 演示 ↗`（standalone 无死链）。
- 新增 `apps/desktop-console/`：`core`（编排内核 + `consolectl`）与 `src-tauri`
  （Tauri 2 薄壳，全 async command + `spawn_blocking` + `WebviewUrl::External`）。
  根 workspace `exclude`，Tauri 依赖不进主锁文件。
- 演示包：Windows 带根 `desktop-console.exe` + `console.toml` + `bin/consolectl.exe`；
  Linux 带 `bin/consolectl` + `console.toml`（本机无 webkit2gtk，不出 GUI 壳）。
- 验证：core 单测 8 + CLI 二进制级 4 + 演示配置 3 全绿；`just gate` **EXIT=0**；
  hmi-studio-v2 typecheck 0 错误、`demo-links` 2 passed、`topnav-demo` e2e 2 passed；
  真实演示包 Chromium 实测双向跳转通过、页面错误 0；`consolectl` 幂等启停与部分启停实测通过。
- 产物：`simulator-demo.zip` 9.3 MB（`71053e3a…`）、`simulator-demo-windows.zip`
  12 MB（`a554f811…`）。
- **未覆盖**：Windows 真机 UIA 验收、`close_behavior=stop` 关窗路径、
  第二个 WebviewWindow 的 10 次开/关 spike 均未在 Windows 上验证。

### 2026-12-20 / 桌面薄客户端代码审查修复（D122）

- 修 4 项 P0：`close_behavior=stop` 无窗口僵尸（改挂 `CloseRequested`）、并发 `start` 复制进程树（跨进程编排锁）、
  spawn 后写 state 失败谎报 stopped（先探可写 + 先落 state 再回收，失败当场 kill）、`auto_open` 死配置（接进前端 + `ready` 提前解禁）。
- 修 8 项 P1：`open_web_entry` 阻塞下沉 `spawn_blocking`、`try_begin` 单锁 check-and-set、`terminate` 校验死亡、
  原子 state 写、service id 校验、`process_matches` 路径优先、CLI CWD 优先、`log_tail` UTF-8 边界。
- 修 P2：定向进程刷新、HTTP 健康读完整状态行、死代码清理、capabilities 只留 `main`、CSP + 外置静态资源、
  逐步计时、依赖精确 pin、打包脚本 `cargo metadata` + sha256 校验。
- 验证：`just gate` **EXIT=0**（含新增 `desktop-console` 配方）；core 22 测试（8 单测 + 11 CLI + 3 配置）；
  并发 5 轮每轮恒定 3 进程、0 残留；只读 state 无残留进程；中文日志 tail 可读；CWD 配置生效；
  mock Tauri + CSP 下 `auto_open` 恰好触发 1 次、任务进行中入口已解禁、零页面错误；
  真实演示包 Chromium 双向导航通过。
- 产物：`simulator-demo.zip` 9.3 MB（`203fd27f…`）、`simulator-demo-windows.zip` 12 MB（`7f269cf3…`）。
- **未覆盖**：Windows 真机 UIA 验收（关窗 stop、auto_open、第二个 WebviewWindow 10 次开关）。

### 2026-12-20 / Web 入口共用单一窗口（D123）

- `open_web_entry` 固定 label `web`：已存在则 `navigate` + `set_title` + 聚焦，不存在才新建；
  删除按 `web-{id}` 派生 label 的逻辑；capabilities 改为 `["main", "web"]`；前端加「共用一个窗口」提示。
- 验证：`cargo fmt --check`、`cargo xwin build --release` 通过；`just gate` **EXIT=0**。
- 产物：`simulator-demo.zip` 9.3 MB（`0f0b9845…`）、`simulator-demo-windows.zip` 12 MB（`3ea83757…`）。
- 未覆盖：Windows 真机连续点 3 个入口只出现 1 个窗口、URL/标题切换正确。

### 2026-12-20 / 演示包内 AI Agent 二次开发指南

- 新增 `docs/demo-agent-guide.md`（打包时复制为包根 `AGENTS.md`，Linux/Windows 通用）：
  目录与运行面、改动生效表、**能开发/不能开发能力矩阵**、`plant.yaml` 变量模型、Lua 回调与
  `ctx` API/沙箱/热重载语义、HMI 画面文档结构与 69 个内置图元目录、绑定与按钮命令、
  3D 孪生、组合图元（`seed/symbols`）、`console.toml` 端口同步、REST/SSE 速查、交付自检。
- `scripts/build-demo-package.sh` 复制该文件并更新包内 `README.txt`；现有两个 demo-output 包
  已补入 `AGENTS.md` 并重建 zip。
- **§1 改为「运行期自发现」**：无源码、无 OpenAPI、无 skill/MCP 时，后端 API 是唯一权威。
  指南给出 11 步探测链（`consolectl status` → `features` → `protocols.compiled` → `model` →
  `config/status(etag)` → `device-types` → `devices` → `devices/<id>.effective_variables` →
  `scripts` → `devices/<id>/values` → `hmi/devices` → `screens`），要求 Agent 动手前先跑一遍，
  并把 §9 速查表降级为「非权威快照」。
- 探测纪律（全部实测）：SSE 端点必须 `--max-time`（裸 curl 挂死）；`/healthz` `/readyz` `/metrics`
  在 18080 上 404（仅 `:28080` 直连）；`PUT` 无 `If-Match` → **428** `precondition_required`、
  etag 过期 → **409** `model_version_conflict`；写 `owner: script` 变量 → **422** `write rejected`；
  simulator 错误是 `{code,error}`、demo-host 是纯文本。
- 11 步探测链已在真实实例上逐步跑通（`plant_demo` 24 变量 / `pv_model` 100 变量、
  `tank_level=49.8 good`、screens 2 / scenes 0 / symbols 0）。

## 6. 已知未覆盖 / 下一步

### 2026-12-16 审查结论（计划 vs 代码，逐条读断言核对）

- **T5.9 的「v1/v2 双跑响应差分」未实现**（D64），原拟转 T6.1；现依 D66/D67 **作废**：
  对齐尺度改为「协议面覆盖度 + 规范正确性」，裁判是标准第三方客户端，v1 只是覆盖度基线。
  v1 Modbus 由独立线程刷存储、比 REST 滞后一个 `update_ms` 属其**实现副作用**，不进基线；
  v2 单线程共享同一份 truth 快照因此不存在该滞后。覆盖度问题由 `docs/coverage-matrix.md` 回答。
- **MELSEC/FINS `word_order: high_low` 零测试** → T5.12（本轮已补，含读写两侧线序断言）。
- **D37 在无质量协议上未落地**（degraded 的 Bad 值静默返回）→ T5.13（本轮已补，形态见 D63：值不变，按 episode 告警一次）。
- 覆盖不足项随后已清（2026-12-16 同日第二轮）：S7 PE/PA（T6.5）、PMU 单位字（T6.6）、
  full 档单元测试入闸（T6.7）、单实例 stop 隔离断言（T6.8）、测试依赖移 dev-deps（T6.10）。
- **架构文档超前于实现**：`GET /metrics`、`GET /api/v1/drivers`、
  `POST /api/v1/drivers/{id}/start|stop|reload`、`GET /api/v1/devices/{id}[/values]`、
  `POST /api/v1/devices/{id}/reload` 均未实现；`architecture.md` §7.3 已拆成
  「已实现 / 尚未实现」两组，`rest.enable_web` 标注为保留字段（D62）→ T6.2。

- M5 已收口。**2026-12-16 覆盖度审查补充的缺口**（详见 `docs/coverage-matrix.md`）：
  OPC UA 安全面（策略/证书/账号）与 subscription 零测试（§13 → T6.11/T6.11a）；
  S7 的 T/C 区不可映射 + 跨 PDU 多 Item 未分片（§8 → 已由 D79/D80 裁决关闭）；DLMS 缺 AARQ 前请求
  路径（§12 → T6.14 已实测断言 `d8 01 01`）；EIP/MELSEC/DLMS 的「运行时增删点」在各自协议上无断言
  （通用 rebuild 机制存在 → T6.13/T6.14 已补 EIP/MELSEC/FINS/DLMS 四面本面 e2e）。
  跨设备因果、历史数据、完整 61850/companion、Web 大屏、云、多租户、认证体系仍未立项。
- `PmuSim` 第三方互操作未跑（不在工作区，`SIM_PMUSIM_DIR` 未设置）；PMU 自构帧 e2e 已实跑。
- RTU 未做：主站（只做从站）、Modbus ASCII、广播地址 0、串口热插拔自动重连（打不开即 `Failed`，靠 restart 恢复）。
- RTU 的 3.5 字符间隔计时在 pty 上不可验证，改用定长探测 + 读超时（D58）；真机粘帧风险待物理环回验证。
- M4 动态 driver PUT 是进程内重建；磁盘配置仍以 `POST /config/reload` 为准，不回写 PUT 到源文件。
- 物理 RTU/101 串口环回不可达；M3+ 串口测试用 `socat` pty，Windows COM 可选/SKIP。
- **PMU e2e stop→restart 偶发 `Address already in use`**（2026-12-15 实测 1/3 次）：
  `pmu/server.rs` 的 `stop()` 把 runtime drop 交给后台线程（join 不等待），`stop()` 返回时
  端口**不保证**已释放，测试里紧接着的 `start()` 可能撞上未关完的 socket。属 M5 遗留竞态，
  非 T6.2 引入（T6.2 未触碰 pmu；同日两次 gate 该用例均绿、单跑 3/3 绿）。修法是让 stop
  等 join 完成或记录句柄待重用——属 PMU 驱动任务，不在 T6.2 范围。**2026-12-17 D95 已把这条
  `thread::spawn(move || drop(runtime))` 改成等待释放**（与 OPC UA/IEC104 同一类竞态，那两个面已实证）；
  但该偶发本身在回退实验中 8/8 未复现，所以这条历史 flaky 是否由此根治**仍未实证**，见
  `verification.md` D95 记录。
- `PmuSim` 不在工作区；PMU 互操作 e2e 将按 `SIM_PMUSIM_DIR` SKIP。
- `simulator` 已有 `check` 与 `run`；`run` 支持 Ctrl-C/SIGTERM 优雅停止，示例使用 `1502/4840/2404/28080`。
- 热加载仍是 `reload_if_changed` 轮询式检测；`simulator run` 已每 tick 主动调用。
- **IEC104 链路监督已完整实现（M6-A / T6.3）**：发送侧按 `in_flight() < k` 节流，
  reader 只入队未盖戳的 `OutItem`，每连接一个 writer 作为唯一盖戳者；t1（窗口满持续 /
  TESTFR 无应答 → 断开该 master）、t2（延迟确认上限）、t3（空闲主动 TESTFR ACT）都有
  `iec104_flow` 用例。参数键 `options.{t1_ms,t2_ms,t3_ms,k,w}` 在 `sim-core::iec104_flow`
  校验，`simulator check` 即拒绝非法组合（`t2 < t1 < t3`、`k >= 1`、`w <= floor(2k/3)`）。
  未识别 TI 现回 cause 44、非本实例 CA 回 cause 46（T6.15/D72，与 101 面同形态）。
- **IEC104 非数值映射与 SQ 已实现（M6-B / T6.4，D78）**：`bytes(≤4)` → `m_bo_na_1`
  小端零扩展，>4 字节发 BSI=0 + QDS IV（不截断）；`string`/`timestamp` 在 `simulator check`
  阶段拒绝（101/104 无字符串/独立时间值监视类型）。同 `(CA,TI)` 连续 IOA 打包为
  `VSQ=0x80|N`，GI(COT=20) 与变化上送(COT=3) 共用；单元素仍 SQ=0，缺口处拆帧。
  去抖改为按编码后的信息元素比较。**仍未做**：时标监视类型（TI 30–40）、101 的 SQ。
- **OPC UA 安全面已实现（M6-A / T6.11）**：`options.security_policies`（none /
  basic128rsa15 / basic256 / basic256sha256）、`anonymous`、`users`、`certificate`/
  `private_key`、`trust_client_certs`（D73）。`users` 与「只有 none」互斥（明文口令门禁）。
  subscription/monitored item 经 e2e 证实可用，无需额外实现（D75）。
  注意 **D74**：每个 OPC UA 实例使用独立 pki 目录，否则同进程两实例会共用 `own/cert.der`
  并让加密握手挂起。
- **OPC UA 订阅容量（D102）**：`ServerBuilder` 配 `max_monitored_items_per_sub=0`（不限）、
  `max_notifications_per_publish=1000`（匹配默认客户端 `max_array_length`）、
  `max_queued_notifications=256`。10 分钟 100K monitored items 压测：~93,937 notif/s，
  服务端 CPU 37–40%、RSS 恒 594MB、无泄漏（见 `verification.md` D102）。
- `simulator migrate` 现会搬运 v1 的 `iec104.timing`（秒 → `_ms`）与 OPC UA 安全配置；
  v1 的 `max_sessions`/`max_subscriptions`/`max_monitored_items` **故意不搬**（v2 无实现，
  搬过去会变成无人读取的选项）。

## 7. 更新规则

- 开始 task：把状态改为 `in_progress`，写当前动作。
- 完成 task：改为 `done`，在 `verification.md` 追加证据。
- 阻塞：改为 `blocked`，写 `BLOCKED.md` 路径与影响。
- 跳过：改为 `skipped`，写原因和影响；不得把 skip 当 pass。
- 每个 milestone 完成：更新里程碑表，记录提交 hash。
