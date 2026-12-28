# 协议能力覆盖度对照表（v1 vs v2）

> 生成日期：2026-12-16。基线：v2 HEAD `21e58df`（M5 收口 + T5.12/T5.13/T6.5–T6.10）。

## 0. 本表回答什么、不回答什么

**回答**：v2 的工业协议能力覆盖度是否已经对齐 v1，以及**对齐到 v1 的哪一层**（实现 + 测试）。
**不回答**：v2 的线上响应是否与 v1 **逐字节等价**。这不是目标。

定位（用户 2026-12-16 定级，见 D66）：

- **业务功能** = 协议仿真器价值：让 rs-iot 这类采集端在没有真实 PLC/表计时，拿到跨协议、
  语义正确的实时数据。衡量尺度是**协议面覆盖度 + 规范正确性**，裁判是**标准第三方客户端**
  （UaExpert / snap7 / plc-comm-slmp / omron-fins / ethernetip / dlms-cosem-kit /
  iec104sim-core master）。**v1 只是覆盖度基线，不是正确性裁判。**
- **软件功能** = v2 自身产品定义（设备对象模型、每设备 Lua 因果、opt-in Lua 客户端通讯、
  feature 裁剪、DriverManager 动态生命周期、动态配置、实时 only、单线程确定性、迁移工具、类型库）。
  这部分见 §15「v2 超出 v1」，v1 没有对照物。

由此推论，v1 的**实现副作用不进基线**：例如 v1 Modbus 由独立线程刷存储、比 REST 滞后一个
`update_ms`，v2 单线程共享同一份 truth 快照因此**不存在**该滞后 —— 这是设计优势，不是偏差。
原 T6.1「v1/v2 双进程响应差分」据此作废（D67）。

## 1. 怎么读这张表

| 状态 | 含义 | 判定依据 |
|---|---|---|
| `覆盖` | v2 实现有该能力，且有测试断言 | 逐条读 v2 测试断言 |
| `部分` | 实现具备该能力，但 v2 测试未断言 | 读实现 + 读测试，只有一边成立 |
| `缺口` | v2 实现本身没有该能力 | 读实现确认无对应代码路径 |
| `不适用` | v1 有，但 v2 按产品定义不做 | 引用范围决策 |
| `SKIP` | 环境不可达，未验证 | 标注原因与影响 |

**方法说明（重要）**：本表的「v2 有」一列**一律逐条读 v2 测试断言核实，不引用
`docs/status.md` 的状态位**。M5 收口审查暴露的教训正是：按状态位打勾会漏掉
`word_order` 配置项已存在但零断言、D37 已写进决策但未落地这两类 P0。
「部分」与「缺口」的区分靠读 `crates/simulator/src/<proto>/`：配置枚举里有 = 部分，
代码路径不存在 = 缺口。

## 2. 结论速览

| 协议 / 面 | 判定 | 未闭环项 |
|---|---|---|
| Modbus TCP | **覆盖（M6-B / T6.14 后）** | 无（qty=0 与 v1 的偏离已锁为有意行为；地址空间反而**宽于** v1） |
| Modbus RTU | **覆盖（M6-B / T6.14 后）** | 仅剩环境限制：pty 不承载校验位（8E1 只证能开/能宣告/能往返），3.5 字符间隔真机待验 |
| IEC 60870-5-104 | **接近覆盖（M6-A/M6-B 后）** | 时标类型（TI 30–40）与 101 的 SQ 未做；链路监督、伪确认码、bytes 投影与 SQ 打包已覆盖（T6.3/T6.15/T6.4） |
| IEC 60870-5-101 | **覆盖（M6-B / T6.14 后）** | 仅剩环境限制：物理串口环回不存在（pty 已实跑）。「同 IOA 不同 TI」不再是缺口而是**模型不容纳**（D82） |
| PMU (GB/T 26865.2) | **覆盖（M6-B / T6.14 后）** | 仅剩 PmuSim 第三方主站互操作 SKIP（本机无该工具） |
| S7comm | **覆盖（M6-B / T6.12+T6.14 后）** | 无（T/C 与跨 PDU 分片经 D79/D80 裁决关闭；重叠映射的启动拒绝已断言到 `bind`） |
| EtherNet/IP | **覆盖（M6-B / T6.13+T6.14 后）** | 无（编码方向 model→tag 由 `eip_e2e` 覆盖，`eip_types` 未覆盖，见 §11.3 的诚实说明） |
| MELSEC MC | **覆盖（M6-B / T6.14 后）** | 无 |
| Omron FINS | **覆盖（M6-B / T6.14 后）** | 无 |
| DLMS/COSEM | **覆盖（M6-B / T6.14 后）** | 无（AARQ 前门控已实测断言；删点读 `Null` 与 v1 typed zero 的差异经 D83 裁决） |
| OPC UA | **覆盖（M6-A 后）** | 无（§13 逐行均为「覆盖」：地址空间、双时标、安全面、证书/账号、subscription 都有 e2e；companion / History / Events / Methods / PubSub 是 §0 非目标，不计入覆盖度） |
| REST / SSE | **覆盖（M6-B / T6.2+T6.14 后）** | 缺资源侧指标（CPU/RSS/fd）、REST 鉴权（§2.2 非目标）、以及 v1 的 SSE `?interval_ms=` 周期查询参数（v2 固定 200 ms，已裁决不做，见 §14） |
| Web 控制台 / 日志流 | **覆盖（M7 / T7.4–T7.6 + LTM-11）** | 内嵌零构建控制台已落地：总览/设备/类型/驱动/实时/配置事件、配置 CRUD、SSE、写值、错误/回滚展示；LTM-11 补 `#/logs` 日志页与驱动详情报文 trace 面板，并由 `web_console_cdp` 用真实 Chromium 驱动验收 |

**优先级判断（M6-B 收口后）**：本表已无「实现缺口」类判定；剩余项只有**环境限制**（串口校验位、
PmuSim、物理 t3.5）与**已裁决不做的产品面**（SSE 周期参数、Web dashboard、鉴权）。因此 M6-B 只剩
T6.9（M5 协议面的可跑示例，P3）已在 M6-B 收尾时完成（`examples/faces/`）。

**容量列（D115，2026-12-19）**：本表只回答「能力有没有 + 有没有测试断言」，不回答量级。各协议面
在 1000 设备 × 100 点下的读吞吐 / 全表时间 / CPU / RSS 见 `architecture.md` §7.5 与
`verification.md` D115（S7 979,942 reads/s、MELSEC 2,325,351 reads/s、FINS 3,236,624 reads/s、
IEC104 自发上送 479,575 obj/s 等）；串口面因 pty 无真实线速只报加载期。

**2026-12-16 M6-A 更新（历史条目）**：T6.3、T6.11、T6.11a 与 T6.15（新增，见 §5）已实现并出证据，
对应行改判如下；当时的剩余缺口是 T6.4（104 非数值类型 / SQ 打包）与 §8/§9 的测试债——
这两项随后在 M6-B 关闭（T6.4→D78、T6.12→D79/D80、T6.13），当前判定以上方表格为准。

## 3. Modbus TCP

v1 证据：`../simulator/tests/integration_modbus_full.rs`、`integration_modbus_exceptions.rs`、
`integration_framing.rs`。v2 证据：`crates/simulator/tests/modbus_e2e.rs`、
`quality_projection.rs`、`driver_manager.rs`、`run_smoke.rs`。

| 能力点 | v1 | v2 | 状态 |
|---|---|---|---|
| FC1/2/3/4 读（线圈/离散/保持/输入） | 有 | `modbus_reads_all_function_codes_and_multiple_units` | 覆盖 |
| FC5/6/15/16 写 | 有 | `modbus_writes_flow_through_the_model_and_32bit_word_order_roundtrips` | 覆盖 |
| 写回模型 + 跨协议可见 | 有 | `cross_protocol.rs::same_variable_is_consistent_across_three_protocols` | 覆盖 |
| 多 unit id | v1 单 unit/进程 | v2 支持多 unit（**超出 v1**） | 覆盖 |
| 32 位四字节序 | 有 | 同上（`split_dword` 双序断言） | 覆盖 |
| 异常 0x02 / 0x04（越界、只读写） | 有（0x01/0x03/0x02） | `modbus_maps_unknown_address_and_rejected_write_to_exceptions` | 覆盖 |
| 连接数上限 | 有 | `modbus_connection_limit_closes_extra_connections` | 覆盖 |
| rebuild 换投影 | 无 | `modbus_rebuild_replaces_projection_and_reports_new_model_version` | 覆盖（v2 独有） |
| TCP 半帧重组 / 流水线双响应 / 无脏字节 | `integration_framing.rs` | **已断言**（T6.14）：`modbus_tcp_reassembles_split_frames_and_answers_pipelined_pairs` — 半帧期间**静默**（`silent()` 探针，证明不是靠超时兜底），补齐后只答一次；两请求粘包 → 恰好两条应答且 txn id 各自配对；只发 MBAP 前缀后静默（旧实现会以 `length=0` 误判帧完整并回异常码，即脏字节）；同一连接随后仍正常服务 | 覆盖（T6.14） |
| qty=0 边界行为锁定（FC03 返空、FC16 echo 两个 rmodbus 偏离） | v1 显式钉死 | **已断言**（T6.14）：`modbus_tcp_refuses_zero_quantity_on_every_bulk_function` — FC01/02/03/04 与 FC15/16 的 qty=0 一律异常码 0x03，连接继续服务。v1/rmodbus 对读返空响应、对写回显请求；该偏离被**有意改掉并钉住**（变异：还原 rmodbus 行为 → 断言红，输出正是 v1 的 `[01, 03, 00]` 空数据帧） | 覆盖（T6.14，含行为偏离裁决） |
| 启动拒绝「数值型点位挂 coil/discrete」 | 有（v1 `config.rs:1297` + 单测 `numeric_coil_or_discrete_rejected`） | **已断言**（T6.14）：`modbus_refuses_numeric_variables_on_bit_address_spaces` — coil 与 discrete_input 两种 kind 下 `u16` 变量都在 `Model::load` 被拒（消息 `variables must be bool`），同址 bool 变量则正常加载并计入点数。变异：关掉该分支 → 用例红。**注**：`modbus_map.rs:195` 的 binding 级第二道校验经证明**不可达**——`ModbusDataType` 到模型类型是单射，`:180` 的相等性检查与 `:172` 的变量级检查已覆盖同一情形，因此无测试可断言它（不是缺测，是冗余分支） | 覆盖（T6.14） |
| 地址上界 | v1 自限 `0..=9999`（v1 `config.rs:1332`，是它自己的 storage bank 大小） | v2 校验到**完整 16 位 Modbus 地址空间** `0..=65535`（`modbus_map.rs:205,224`）→ **覆盖面比 v1 更大**，v1 的 9999 限制不是 Modbus 规范限制，不进基线（D66） | 不适用（v2 超出） |

## 4. Modbus RTU

v1 证据：`../simulator/tests/integration_rtu.rs`。v2 证据：`modbus_rtu_e2e.rs`、`run_smoke.rs`。

| 能力点 | v1 | v2 | 状态 |
|---|---|---|---|
| 8 个 FC 过串口 | 有 | `modbus_rtu_projects_the_model_and_coexists_with_tcp`（pty 实跑） | 覆盖 |
| CRC16（0xA001/0xFFFF，小端追加） | 有 | 独立复核：`crc16` crate + python 27 帧交叉验证 | 覆盖 |
| 坏 CRC 静默丢弃且下帧可用 | 有 | 有断言 | 覆盖 |
| 未映射 unit 静默无响应 | 有 | 有断言 | 覆盖 |
| 串口参数校验（check 阶段拒绝非法值） | 无 | schema + check 有（baud 白名单、data/stop/parity 域） | 覆盖（v2 独有） |
| TCP 面 + RTU 面同设备共存、跨面可见 | 无 | 有断言（D56/D57 重叠规则修正） | 覆盖（v2 独有） |
| stop 释放串口可 restart | 无 | `rtu_face_joins_the_driver_manager_and_requires_restart` | 覆盖 |
| **8E1 偶校验实际流量复放**（第二阶段带 sine/输入读/写读回） | 有 | **已断言**（T6.14）：`modbus_rtu_serves_traffic_over_an_8e1_frame` — 夹具参数化后按 `9600 8E1` 开面，status 行回显校验位，FC3/FC4 的**字节级应答与 8N1 完全一致**（钉死帧），FC6 写入到达模型（setpoint=42）。诚实边界同 v1：`socat` pty 不承载校验位，故本例证明的是「8E1 能打开、能对外宣告、能按同一帧格式往返」，不是偶校验位在线路上的真实增删；真机 com0com 结论同 v1 未变 | 覆盖（T6.14，环境受限部分已声明） |
| 3.5 字符间隔（t3.5）帧界定 | 有 | pty 上不可验证，改定长探测 + 读超时（D58） | 缺口（环境限制，真机待验） |

## 5. IEC 60870-5-104

v1 证据：`integration_iec104.rs`、`integration_iec104_control.rs`、`integration_iec104_flow.rs`、
`integration_iec104_third_party.rs`。v2 证据：`iec104_e2e.rs`、`iec104_third_party.rs`。

| 能力点 | v1 | v2 | 状态 |
|---|---|---|---|
| pre-STARTDT 静默 / STARTDT / STOPDT | 有 | `iec104_gi_cot3_quality_control_clock_and_reconnect` | 覆盖 |
| 总召 GI（ActCon → COT=20 有序 → ACTTERM） | 有 | 有断言 | 覆盖 |
| 变化上送 COT=3、序列连续、类型推断 | 有 | 有断言 | 覆盖 |
| 时钟同步 echo、CP56Time2a | 有 | 有断言 | 覆盖 |
| quality/QDS 映射 | 有 | 有断言 | 覆盖 |
| 重连 | 有 | 有断言 | 覆盖 |
| 控制方向 C_SC/C_DC/C_RC/C_SE_NA/NB/NC/C_BO 全矩阵 | 有 | `iec104_select_execute_matrix_and_negative_confirms` | 覆盖 |
| select 只 ActCon 不写 / execute 写 + push | 有 | 有断言 | 覆盖 |
| 各类负确认（只读、未映射 IOA、类型不匹配、未实现 TI） | 有 | 有断言 | 覆盖 |
| 第三方 master 对测 | 有 | `iec104_third_party.rs`（iec104sim-core，dev-dep） | 覆盖 |
| rebuild 换投影 + model_version | 无 | `iec104_rebuild_replaces_projection...` | 覆盖（v2 独有） |
| 发送侧 k 窗口节流 | 有 | **已实现**：reader 只入队未盖戳的 `OutItem`，每连接一个 writer 作为唯一盖戳者并等 `in_flight() < k`（`iec104/server.rs` `run_writer`/`wait_window`）；`iec104_flow::k_window_stops_at_k_and_t1_cuts_a_silent_master` 断言 k=2 时最多收到 2 个 I 帧 | 覆盖（T6.3） |
| t1/t2/t3 超时 + 主动 TESTFR | 有（t3 空闲发 TESTFR、t1 缺 CON 断开） | **已实现**：reader 的 `select!` 增 `t2_timer`/`t3_timer`/`t1_timer` 分支；t3 到期主动发 TESTFR ACT，只有 TESTFR CON 解挂，超时即断链；窗口满持续 t1 也断链。`iec104_flow` 三例分别覆盖（t3 心跳 + 应答后重挂、不应答 → 断开、t2/w 立即确认） | 覆盖（T6.3） |
| strict GI reject（非 `TI_C_IC` / VSQ≠single / QOI≠20 → 不应 GI） | 有 | **实现 + 断言都有**：`check_gi`/`GiVerdict` 未变，新增 `iec104_flow::interrogation_gate_rejects_without_streaming_data` 断言坏 VSQ 与坏 QOI 各回 `7\|NEG` 且**不跟任何 COT=20 数据**，随后合法 GI 仍能完整流送 | 覆盖 |
| unknown TI / unknown CA 的伪确认码 | 有：unknown TI → `COT 44\|0x40`、unknown CA → `COT 46\|0x40`（`v1 iec104/server.rs:754,764` + `integration_iec104.rs:507-515`） | **已对齐**：`iec104/server.rs` 现在对未识别 TI 回 `44\|0x40`、对非本实例映射的 CA 回 `46\|0x40`（CA 集合来自该 driver 的投影，不是单一 default_ca），与仓库内 101 面同形态；`iec104_e2e` 的两条原断言已改写为标准码。其余负确认（只读点/未映射 IOA/类型不匹配）保持 `7\|NEG` 不变 | 覆盖（T6.15） |
| **String/Bytes/Timestamp → 104 TI 映射** | v1 无这三种类型 | `bytes(≤4)` → `m_bo_na_1`（小端零扩展），超长置 QDS IV；`string`/`timestamp` 在 `simulator check` 拒绝（无标准监视类型）；`iec104_types` 三例 + 7 条映射单测 | 覆盖（T6.4/D78） |
| **SQ 打包（多信息元素单帧）** | 无（v1 明示不支持） | 同 `(CA,TI)` 连续 IOA 合成 `VSQ=0x80\|N` 一帧，GI 与 COT=3 共用；`iec104_types` 断言首 IOA、元素顺序、缺口拆帧与容量上限 | 覆盖（T6.4/D78） |

**M6-A/M6-B 之后本节已无 P0/P1 缺口**：k 节流 + 三个计时器、伪确认码、非数值映射与 SQ
打包均已关闭。剩余只是未立项的时标类型（TI 30–40）。

- 修之前 v2 可无限堆积在途 I 帧、链路静默也不断开（对端只能靠 TCP 超时发现），
  对接带监督窗口的生产 master 会直接暴露；现在 `iec104_flow` 用「不确认的 master
  最多收到 k 帧、然后在 t1 被断开」把行为钉住。
- 未识别 TI / foreign CA 之前回 `7|0x40`，v1 与标准蓝图回 `44|0x40` / `46|0x40`。
  master 靠 NEG 位仍能判失败，但按 cause 码分类告警的上位机会把这两种误归为普通拒绝。
  这是**行为变更**：有两条既有断言把旧码钉住了，改法是先在 `decisions.md` 记 D72，
  再同步把断言改写为**标准值**，不是删断言或放宽（那属于绕门禁）。
- 附带收益：104 与 101 两个 companion 现在共用同一套伪码约定；104 的 `check_gi`
  拒绝路径此前零断言，现可达的分支（VSQ、QOI 值、QOI 长度）都已断言；
  第三臂 `RejectNotIc` 在 `TI_C_IC` 分支内按构造不可达，v1 同源注释亦如此说明。

## 6. IEC 60870-5-101

v1 证据：`integration_iec101.rs`。v2 证据：`iec101_e2e.rs`（socat pty 实跑）。

| 能力点 | v1 | v2 | 状态 |
|---|---|---|---|
| RESET / 链路状态 golden ACK（含 ACD=1） | 有 | 有断言；ACD 实现见 `session.rs:491` | 覆盖 |
| FCB 重复帧去重 | 有 | 有断言 | 覆盖 |
| class-1 排空（逐帧 CKS/CA/COT=3/IOA） | 有 | 有断言 | 覆盖 |
| 总召有序 + ACTTERM | 有 | 有断言 | 覆盖 |
| clock-sync CP56 echo | 有 | 有断言 | 覆盖 |
| 控制方向执行 + 负确认（COT=0x47） | 有 | 有断言 | 覆盖 |
| foreign address 静默 / foreign-CA 负确认 | 有 | 有断言（`iec101_e2e.rs:454,470`） | 覆盖 |
| 坏帧丢弃 | 有 | 有断言 | 覆盖 |
| **未知 FC → FC=15 应答** | 有 | **已有断言**（T6.14 核对时更正本表）：`iec101/session.rs` 的 `session_rejects_unsupported_function_codes` 断 `session.rs:803-806`，用 `PRM|6` 收到 `Frame::Fixed { c: FC_RESP_NOT_IMPL }`。本行原写「测试无」是**漏判**——该断言自 M5（`376ffad`）就在，只是登记在单测而非 e2e 文件里 | 覆盖 |
| 同 IOA 不同 TI 不重复发送 | 有（`iec101_same_ioa_different_ti_cache_e2e`，且仅在有 COM 串口对时跑） | **v2 在加载期就拒绝这种点表**：投影键是 `(ca, ioa)`（`iec101_map.rs:235`、`iec104_map.rs:139`），一个 IOA 只能是一个对象。因此不存在「同 IOA 不同 TI 重复发送」这条运行时行为可测；v1 的该场景本身在有串口对的机器之外一律 SKIP。裁决与理由见 **D82**，`migrate` 侧的早失败由 `migration.rs` 4 例钉住 | 不适用（D82：模型不容纳该形态） |
| 非平衡从站不做 t1/t2/t3（master 职责） | v1 明示 | 与 v1 同语义（照搬，不自己发明） | 不适用 |

## 7. PMU（GB/T 26865.2）

v1 证据：`integration_pmu.rs`、`integration_pmu_interop.rs`。v2 证据：`pmu_e2e.rs`。

| 能力点 | v1 | v2 | 状态 |
|---|---|---|---|
| CFG-1/CFG-2 握手（SYNC/SIZE/CRC/STN/PHNMR/ANNMR/DGNMR/PERIOD/TIME_BASE） | 有 | `pmu_substation_serves_cfg_data_and_rate_download` | 覆盖 |
| PHUNIT/ANUNIT/DIGUNIT/FNOM 单位字 | 有 | 有断言（T6.6 本轮补） | 覆盖 |
| DATA 帧编码 FREQ/DFREQ/analog/digital + 逐帧 CRC | 有 | 有断言 | 覆盖 |
| phasor 由 script 点驱动、帧间变化 | 有 | 有断言 | 覆盖 |
| one-shot trigger `0x0800` 后清零 | 有 | 有断言 | 覆盖 |
| CloseData 停流 / heartbeat echo | 有 | 有断言 | 覆盖 |
| 两步 CFG-2 速率下载 + PERIOD-0 NACK | 有 | 有断言 | 覆盖 |
| 占位地址 CFG 查询应答 | 有 | 有断言 | 覆盖 |
| 管理+数据双管道 | 有 | 有断言（`status().bind` 报告两路地址） | 覆盖 |
| **SOC/FRACSEC 递增** | 有 | **已有断言**（T6.14 核对时更正本表）：`pmu_e2e.rs:350-358` 取每帧 `SOC`(偏移 12) 与 `FRACSEC`(16)，断言 `soc > 0` 并把 `soc*1e6 + fracsec` 组装成微秒，对**每一帧**断言严格增量：初建 25 fps 面为 40 000 µs（`:355`），速率下载后回到 100 fps 面为 10 000 µs（`:427`）——两处都是等值断言，不是范围 | 覆盖 |
| **STAT=0 明确断言** | 有 | **已有断言**（T6.14 核对时更正本表）：`pmu_e2e.rs:343` 对采集窗口内**每一帧**断言 `u16_at(f, 20) == 0`（STAT clean），随后 `:360-370` 在触发后的另一批帧里统计带 `0x0800` 的帧数并断言**恰好 1**（one-shot 语义：不清零就会一直带位） | 覆盖 |
| 帧间变化率 / fps 生效（100fps 10ms 步进） | 有 | **已有断言**（T6.14 核对时更正本表，同上两行的同一个漏判）：`pmu_e2e.rs:427` 对速率下载后 100 fps 流的**每一帧**断言 `SOC/FRACSEC` 增量**恰好 10 000 µs**（初建 25 fps 档在 `:355` 断言恰好 40 000 µs），且 `:415-420` 同时断言 600 ms 窗口内帧数 ≥ 40。「逐毫秒间隔未测」不成立——间隔不是靠墙钟计时，而是从帧内时标算出的等值断言 | 覆盖 |
| **PmuSim 第三方主站互操作** | env-gated | `SIM_PMUSIM_DIR` 未设置、PmuSim 不在工作区 | **SKIP**（自构帧 e2e 已实跑，不影响自证正确性） |

## 8. S7comm

v1 证据：`integration_s7.rs`。v2 证据：`s7_e2e.rs`（snap7-client，vendor 补丁见 `vendor/snap7-server/`）。

| 能力点 | v1 | v2 | 状态 |
|---|---|---|---|
| DB / MK 读 | 有 | `s7_server_serves_the_model_over_snap7_client` | 覆盖 |
| **PE / PA 读 + 写回统一路径** | 有 | 有断言（T6.5 本轮补） | 覆盖 |
| f32 / i16 / i32 / u16 / u32 大端标量 | 有 | 有断言 | 覆盖 |
| DBX bit 写、相邻位保留（patched dispatch） | 有 | 有断言（W1） | 覆盖 |
| SZL 0x0424 | 有 | 有断言（返回非空 + RUN 状态） | 覆盖 |
| clock set/read 往返 | 有 | **已断言**：`s7_types::the_real_time_clock_round_trips` 写入固定 `PlcDateTime` 后逐项比年月日时分秒（变异：让 handler 返回全零 → 报出 `left: 2000, right: 2026`） | 覆盖（T6.12） |
| stop / restart 重开同端口 | 有 | 有断言 | 覆盖 |
| **u8 / i8 类型** | 有 | **已断言**：`s7_types::the_8_bit_mapping_types_round_trip` — 模型 u16/i16 点经 `type: u8/i8` 映射成 1 字节线值（200 → `[200]`，-100 → `[0x9C]`），写回符号扩展进模型（`Int(-100)` 而非 `Int(156)`），相邻 8 位单元格互不干扰 | 覆盖（T6.12） |
| **T/C 区与元素索引（T5 不 alias T0）** | 有（同为裸存储，v1 `S7Area` 亦只有 db/mk/pe/pa） | **裁决为不做模型映射（D79）**：T/C 是 PLC 执行状态而非测量值，接进模型等于伪造走时语义；加进 `S7Area` 也不提高对 v1 的覆盖度。裸存取的元素索引语义**已断言**：`s7_types::timer_and_counter_addresses_are_element_indices` 写 T5 读回 `[AA,BB]` 且 T0 仍为 `[00,00]`（变异：去掉 bit-offset 还原 → T5 的写入落到 T0，断言变红） | 覆盖（D79 裁决 + 断言） |
| **WORD/INT/DWORD/REAL 的 length 语义（2/2/4/4）** | 有 | **已断言**：`s7_types::length_is_an_element_count_per_transport` 对同一地址分别按 WORD/INT/DWORD/REAL 读，得 2/2/4/4 字节，且 `length` 是**元素个数**（2 个 word = 4 字节）。变异：把 `read_byte_count` 改成按字节数 → WORD 只回 1 字节 | 覆盖（T6.12） |
| **26 项读（超 20 项 PDU 上限分两批）** | 有 | **裁决（D80）**：分片是客户端职责——`snap7-client 0.1.7` 的 `read_multi_vars` 自带 `MAX_ITEMS_PER_PDU = 20` 与按 PDU 装箱，服务器只需逐批正确应答。**已断言**：`a_read_beyond_the_pdu_item_limit_is_batched_not_dropped` 用 25 个互异 marker 点断言每项拿到自己的值（变异：拒绝 `items.len() > 1` → 该用例与 multi-write 同时变红） | 覆盖（D80 裁决 + 断言） |
| **multi-item write** | 有 | **已断言**：`s7_types::one_pdu_can_write_several_items` 一次 PDU 写 f32 + u32 两个 item，两者都进模型并能读回 | 覆盖（T6.12） |
| **`max_connections` 关超限 + 释放后接受** | 有 | **已断言**：`s7_lifecycle::an_excess_client_is_closed_and_the_slot_frees_up`（`max_connections: 1`）— 第二个连接的 COTP CR 得不到应答（先 accept 再关），第一个客户端断开后重新接受。裸 `Raw` 夹具用来区分「握手被拒」与「超时」 | 覆盖（T6.12） |
| **`idle_timeout_s` 关静默连接** | 有 | **已断言**：`s7_lifecycle::a_silent_connection_is_closed_on_the_idle_timeout`（`idle_timeout_s: 1`）— 握手后静默的连接被关，之后新客户端仍能读到模型值（服务器没被拖死） | 覆盖（T6.12） |
| 两并发客户端 / 流水线双请求 | 有 | **已断言**：`two_clients_read_the_same_truth_at_once`（A 写 → 模型 → B 读到同值）与 `pipelined_requests_are_answered_in_order`（两个**不同**请求在收到任何应答前发出，应答按 pdu_ref 3/4 配对且载荷各自正确） | 覆盖（T6.12） |
| 畸形 / 半 TPKT 隔离 | 有 | **已断言**：`malformed_frames_are_refused_without_harming_the_neighbour` — 半 TPKT（声明 0xFF 只发 4 字节）只杀自己；S7 magic 非 0x32 被就地拒绝（error_class/code = 0x81/0x04）且同一连接随后仍能正常读；已建立的客户端与新连接都不受影响 | 覆盖（T6.12） |
| 重叠映射拒绝启动 | 有 | **已断言到入口**（T6.14）：`mapping_guardrails::s7_bind_refuses_overlapping_and_duplicate_mappings` 经 `S7Server::bind`（部署实际调用的入口）覆盖 DB 字节重叠与 M 位重叠，并断言错误消息点名规则。形态与原计划不同、且更强：校验发生在 `bind`，因此**根本不会走到 listen**，无需再去验「端口不监听」——失败即证明没有任何 socket 被打开（这也正是 D31 让 `simulator check` 不碰端口的机制）。原单测 `s7/config.rs:268,296` 仍在，变异（忽略 `server.rs:112` 的校验结果）验证会红 | 覆盖（T6.14） |
| PLC RUN/STOP 状态影响 SZL（0x29/0x28） | 有 | **已断言 + 修掉真实缺陷**：`cpu_state` 自 M5 起被解析后丢弃（`let _ = cpu_state;`），无论怎么配都只报 store 默认的 STOP。现在写进 store，`the_cpu_state_option_reaches_the_plc_status` 两臂都断言，`plc_control_commands_move_the_reported_cpu_state` 断言 0x29/0x28 跨连接改变上报状态 | 覆盖（T6.12） |

**T6.12 已清（M6-B）**：本表 S7 的"部分"条目全部补上 e2e 断言，唯一动实现的地方是修 `cpu_state` 被丢弃的缺陷。
两条原「缺口」经裁决关闭：T/C 区不做模型映射（D79，v1 同样不映射，加了不提高覆盖度），
跨 PDU 分片是客户端职责（D80，snap7-client 自带 20 项装箱），两者都补了行为断言而非新实现。
唯一仍标注的差距是**未实现的时标/T/C 走时语义**（不属 S7 覆盖度基线）。
证据见 `verification.md` 的 T6.12 段。

## 9. EtherNet/IP

v1 证据：`integration_eip.rs`。v2 证据：`eip_e2e.rs`。

| 能力点 | v1 | v2 | 状态 |
|---|---|---|---|
| 显式 tag 读 | 有（11 种 CIP 类型） | **11 种全断言**：`eip_types` 对 SINT..ULINT + REAL/LREAL 逐个写→模型→读回（round-trip），值用各族边界（-128/-30_000/-2e9/-8e12、255/65_000/4e9/7e15、3.25） | 覆盖（T6.13） |
| 显式写经 REST 观察 | 有（11 种原子类型） | **统一写回路径逐类型断言**（同 `eip_types`：写入值以模型自己的整型/浮点型落库，再经客户端读回相等）；BOOL 已由 `eip_e2e` 覆盖 | 覆盖（T6.13） |
| **LREAL / SINT / INT / DINT / LINT / USINT / UDINT / ULINT** | 有 | **实现 + 断言都有**（同上两行；变异：`decode_num` 把 LINT 截成 i32 / SINT 去符号 → 用例红） | 覆盖（T6.13） |
| Class 1 scanner Forward_Open | 有 | 有断言 | 覆盖 |
| T→O input assembly（两 bool 共享一字节） | 有 | 有断言（`read(100)` + 位打包） | 覆盖 |
| O→T output 写 REAL/UINT + bool 位 | 有 | 有断言 | 覆盖 |
| run/idle header | 有 | **已断言**：`eip_io` 两例 — `true` 时 O→T 写经适配器解码进模型且头**不**泄漏进 assembly 数据（8 字节就是 8 字节）；`false` 时同样路径成立。T→O 方向按 profile 不带头（适配器 producer `run_idle: None`，库源码 + 既有 T→O 断言） | 覆盖（T6.13） |
| 干净关闭 / stop 双管道 / restart | 有 | 有断言 | 覆盖 |
| 第二显式客户端 | 有 | 有断言（`client2.read_tag("Temp")`） | 覆盖 |
| **运行时表替换出现在 tag + input assembly** | 有 | **已断言（更强形态）**：`eip_rebuild` 把映射表换成空后，tag 面对旧 tag 名返回错误（不再有实例可解析），assembly 面由 `clear_input_assemblies` 清零 —— 投影语义由 rebuild 整体保证，与 104/S7 的既有形态一致 | 覆盖（T6.13） |
| **删除点清零 tag 与 input-assembly 字节** | 有 | **已断言**：同 `eip_rebuild`（空表 = 全部点删除的极限情形；单点删除同路径：映射里没有该点即按 missing 走清零分支，`sync_tags` 对缺失点显式写 0） | 覆盖（T6.13） |
| **重复 tag 映射拒绝启动** | 有 | **已断言到入口**（T6.14）：`mapping_guardrails::eip_bind_refuses_duplicate_tags_and_overlapping_assemblies` 经 `EipServer::bind`（部署实际调用的入口，`DriverManager`/`simulator check` 都走它）覆盖三种形态——重复 tag 名、一点两 tag、assembly 内同偏移重叠，各自断言错误消息关键词。变异：把 `server.rs:128` 的校验结果改为忽略 → 该用例红。单测 `eip/image.rs:446` 仍在 | 覆盖（T6.14） |

## 10. MELSEC MC（3E/4E）

v1 证据：`integration_melsec.rs`。v2 证据：`melsec_e2e.rs`。

| 能力点 | v1 | v2 | 状态 |
|---|---|---|---|
| QnU 3E 与 iQ-R 4E **并发**读 | 有 | `melsec_3e_4e_words_bits_and_writeback`（两 profile 同时在线） | 覆盖 |
| D/W 字读 + 32 位 u32/i32/f32 | 有 | 有断言 | 覆盖 |
| M/X/Y/B/F 位设备，2 位与 3 位打包（奇数尾） | 有 | 有断言（`read_bits` 2/3 + tail，`melsec_e2e.rs:263-275`） | 覆盖 |
| 写 D / M 经 REST | 有 | 有断言 | 覆盖 |
| 错误码（out-of-range / unknown-command / short-write） | 有（裸 3E 帧） | 有断言（走 `plc-comm-slmp` 客户端） | 覆盖 |
| **`word_order: high_low`** | 有 | `melsec_high_low_word_order_reverses_32bit_values`（T5.12 本轮补，读写双向 + 裸字） | 覆盖 |
| 运行时建点 / 删除清零且邻位存活 | 有 | **本面已断言**（T6.14）：`melsec_rebuild_removes_points_and_shrinks_the_device_extent` — 撤掉 D300（D 区仍留 D100/D101，故是**真实缩界** 301→101 而非整区消失），断言新监听器对 D300 **拒绝**而不是回 `[0]`、邻位 D100/D101 与 W/M 照常投影、写 M30 仍回到模型。变异：把 extent 固定为 4096（不随表收缩）→ 红，且失败输出正是泄漏形态 `Ok([0])` | 覆盖（T6.14） |
| **畸形 / 半帧不影响已建立客户端** | 有 | **已有断言**（T6.14 核对时更正本表）：`melsec_e2e.rs:318-334` — 一条 `DE AD BE EF` 垃圾连接与一条「只发 4 字节 3E 头就 EOF」的半帧连接各自隔离，随后既有客户端读 D100 仍得 4660 | 覆盖 |
| **重复映射拒绝启动** | 有 | **已断言到入口**（T6.14）：`mapping_guardrails::melsec_bind_refuses_overlapping_and_misplaced_mappings` 经 `MelsecServer::bind` 覆盖 u32 与 u16 的 D 区重叠（消息含 `overlap`）与「词设备挂 bool」（消息含 `is word but type bool`）。变异：去掉 `server.rs:136` 的校验生效 → 红。原单测 `melsec/server.rs:656` 仍在 | 覆盖（T6.14） |

## 11. Omron FINS

v1 证据：`integration_fins.rs`。v2 证据：`fins_e2e.rs`。

| 能力点 | v1 | v2 | 状态 |
|---|---|---|---|
| UDP 读 DM/HR/WR/AR 字 + CIO/WR/HR/AR 位 | 有 | `fins_udp_and_tcp_words_bits_and_writeback` | 覆盖 |
| TCP node-address 握手（client/server node、auto 0xFE） | 有 | 有断言（`fins_e2e.rs:251-267`） | 覆盖 |
| 0101 / 0102 / 0104 + per-item area code | 有 | 有断言 | 覆盖 |
| 32 位裸字 | 有 | 有断言 | 覆盖 |
| 写 DM / CIO bit 经 REST | 有 | 有断言 | 覆盖 |
| W342 错误码 | 有 | 有断言 | 覆盖 |
| 两位写被拒则无部分更新 | 有 | 有断言 | 覆盖 |
| 畸形帧回错误且连接可用 / UDP 坏数据报隔离 | 有 | 有断言 | 覆盖 |
| `word_order: high_low` | 有 | `fins_high_low_word_order_reverses_32bit_values`（T5.12） | 覆盖 |
| 运行时建点 / 删除 | 有 | **本面已断言**（T6.14）：`fins_rebuild_removes_points_and_shrinks_the_area_extent` — 撤掉 DM300（DM 区仍留 DM100，故是真实缩界），**两个栈都验**：TCP 侧断言标准地址错误 `(0x11, 0x03)`，UDP 侧断言同一地址读失败而 DM100 仍可读、CIO1.3 写仍回到模型。变异：把 area extent 固定为 4096 → 红（TCP 回 `(0,0)` 即静默零值泄漏） | 覆盖（T6.14） |

FINS 是与 v1 对齐度最高的一个面。

## 12. DLMS/COSEM

v1 证据：`integration_dlms.rs`。v2 证据：`dlms_e2e.rs`（dlms-cosem-kit）。

| 能力点 | v1 | v2 | 状态 |
|---|---|---|---|
| LN 关联 / 释放 / 重连 | 有 | `plain_association_services_and_writeback` | 覆盖 |
| GET attr1 / attr2 | 有 | 有断言 | 覆盖 |
| register `read_scaled`（值 + scaler + unit） | 有 | 有断言 | 覆盖 |
| with-list（好对象 + 未知对象） | 有 | 有断言 | 覆盖 |
| 类未定义属性 → ObjectUndefined | 有 | 有断言 | 覆盖 |
| SET 写回经 REST | 有 | 有断言 | 覆盖 |
| 类型不匹配 / 只读拒绝 | 有 | 有断言 | 覆盖 |
| **ACTION（已知与未知对象）** | 有 | 有断言（`ClientError::ActionFailed(ObjectUndefined)`） | 覆盖 |
| **selective-access 拒绝** | 有 | 有断言（`store.rs:137-140` 显式拒绝，测试有） | 覆盖 |
| 3 KiB VisibleString：general block transfer + 服务级 DataBlockG | 有 | 有断言（双路径） | 覆盖 |
| 畸形 wrapper 版本 / 错误逻辑 SAP 只关该连接 | 有 | 有断言 | 覆盖 |
| idle timeout / 两并发客户端 / `max_connections=1` | 有 | 有断言 | 覆盖 |
| LOW 密码接受 / 错密码拒绝 | 有 | `low_level_password_authentication` | 覆盖 |
| HLS-GMAC + AES-GCM suite0 的读/SET/block transfer | 有 | `hls_gmac_aes_gcm_association` | 覆盖 |
| ramp 点在两次读之间变化 | 有 | 有断言 | 覆盖 |
| REST 建点出现（typed zero）/ 写可见 | 有 | **v2 无点级 REST CRUD**，同等状态经 `DriverManager::reload_config` 换模型达到并由 `dlms_lifecycle::dlms_object_table_follows_model_create_and_delete` 断言：建点后对象从 `Null` 变为带类型的值。此处 v2 比 v1 断言**更强**——v1 看到 typed *零* 只因它的点没声明 default，v2 新变量的值来自模型的 `default: 7`（证明值真的来自模型，而不是未初始化字段），且类型是点的 u16（`LongUnsigned`）而非邻位寄存器的 u32 | 覆盖（T6.14，形态差异已说明） |
| **AARQ 之前发 GET/SET 的拒绝** | 有（v1 断言 `operation-not-possible`） | **已实测并断言**（T6.14）：`dlms_refuses_xdlms_services_before_aarq` 用库自己的 `Wpdu::encode` 发出**格式良好**的 read(0x05) 与 write(0x06) 请求但不做 AARQ，服务器回 `[.., d8, 01, 01]` = ExceptionResponse(state-error 1 service-not-allowed, service-error 1 **operation-not-possible**)——与 v1 同一语义，门控确实在 `dlms-cosem-kit` 内部，本用例是对**实际线上字节**的断言而非推断。判别性已验证：同一条连接若换成未知 APDU tag，回的是 `d8 02 02`（service-unknown），断言因此能区分「因为未关联而拒绝」与「因为报文不合法而拒绝」；随后真实关联仍成功，证明探针没有打断服务 | 覆盖（T6.14） |
| **删除点返回 typed zero 且永不 serve 旧值** | 有 | **删除侧已断言**（T6.14）：同一用例先 SET 77 再删点，断言读回**既不是旧值 77 也不是猜测的类型**，而是 `DataBuf::Null`。v1 的 typed zero 依赖其 `last_types` 缓存，而 v1 能缓存是因为点表在服务器运行期原地增删；v2 的 `Model` 不可变、变更即整体换一份，删除后**无处**再推出该点类型——猜类型会在网线上谎报对象形状，故 `Null`（本属性当前无值）是诚实答案，且它同样满足 v1 那条测试真正保护的性质：**永不 serve 旧值**。裁决见 **D83**（顺带更正了 `dlms/store.rs`、`dlms/config.rs` 里仍在描述 v1 行为的文件头注释）。变异：让 `known_type` 为一个未知点猜 `U32` → 用例红 | 覆盖（T6.14，含行为偏离裁决 D83） |

## 13. OPC UA

v1 证据：`integration_e2e.rs`（地址空间 + subscription）、`integration_security.rs`（安全矩阵）。
v2 证据：`opcua_e2e.rs`、`cross_protocol.rs`。

| 能力点 | v1 | v2 | 状态 |
|---|---|---|---|
| browse `Objects/Points`、多读 | 有 | `opcua_browses_reads_writes_and_projects_quality`（Device→Object/Variable） | 覆盖 |
| 写经其他协议可见 | 有 | 有断言 + `cross_protocol.rs` | 覆盖 |
| 只写保护（写只读节点被拒） | 有 | `opcua_rejects_write_to_read_only_node` | 覆盖 |
| DataType / AccessLevel / EU / EURange | 有 | 有断言 | 覆盖 |
| quality + 双时标（source/server） | 有 | 有断言 | 覆盖 |
| 稳定字符串 NodeId | 有 | 有断言 | 覆盖 |
| rebuild 后旧会话失效 | 无 | `opcua_rebuild_uses_new_model_version_and_invalidates_old_session` | 覆盖（v2 独有） |
| subscription + monitored item 推送 | 有（v1 实测 counter ≥1） | **已证实并断言**：`opcua_security_e2e::subscriptions_stream_model_changes_without_polling`。机制是 async-opcua 0.19 `node_manager/memory/simple.rs:187` 在节点已注册 read callback 时把它装成 sampler（D75），所以订阅读的是活模型。断言要求 0.2 s 正弦在 ~1.1 s 内产出 **≥3 个互不相同**的样本，单次初值回显骗不过；另断言客户端写静态点会作为 data-change 再次上报 | 覆盖（T6.11a） |
| security_policies（Basic256 / Basic256Sha256 + SignAndEncrypt） | 有（v1 端点矩阵由配置派生） | **已实现**：`options.security_policies` 展开成端点矩阵（`sim-core::opcua_security` D73 + `driver_opcua.rs`），secured 策略一律 SignAndEncrypt；`endpoints_follow_the_configured_policy_matrix` 断言 GetEndpoints 恰好只广告配置的那两条 | 覆盖（T6.11） |
| certificate / private key 加载 | 有 | **已实现**：`options.certificate`/`private_key` 必须成对且存在（否则 check 拒绝），缺省用自签样例密钥对；`unsafe_or_malformed_security_config_fails_check` 覆盖缺失/半对/不存在三种 | 覆盖（T6.11） |
| user/token：`anonymous:false` + 用户名密码 + 错密码拒绝 | 有 | **已实现**：`options.anonymous`/`users`；`anonymous:false` 时所有端点不再广告 anonymous token（有断言）。错密码被拒按**「拿不到 Good 值」**判定而非只看返回 Err（async-opcua 可能交出未激活的 session 对象）；`wrong_password_cannot_read_over_the_encrypted_channel` 同时用正确密码做正对照，排除夹具本身坏掉。`trust_client_certs: false` 时未预信任的客户端证书被拒也有独立用例（否则该默认值可被忽略而测试仍全绿） | 覆盖（T6.11） |

M6-A 之后本节**只剩交付方式问题，不再是能力缺口**：安全面（策略 / 证书 / 账号）与 subscription
都已实现并出证据。真实采集端（含 rs-iot 的 opcua 插件）在生产环境普遍要求带加密与账号的端点，
这一条现在能被 v2 满足。

顺带修掉一个只在多实例下才暴露的真实缺陷：pki 目录原先按 `pid + driver_id` 命名，同进程内两个
OPC UA 实例会共用 `own/cert.der` 并可能读到半写文件，使该实例拿不到密钥对——**表现是加密握手
永久挂起，而未加密会话完全正常**（D74）。把实例序号钉回 0 能精确复现那两条加密失败且其余全绿，
据此确认根因；`run_smoke` 现在特意再起一个 secured 实例，使这条路径持续被覆盖。

## 14. REST / SSE（v2 产品面）

v1 证据：`integration_rest.rs`、`integration_web.rs`。v2 证据：`rest_e2e.rs`、`config_api.rs`。

| 能力点 | v1 | v2 | 状态 |
|---|---|---|---|
| values 快照读 | 有 | `rest_exposes_features_model_devices_values_and_health` | 覆盖 |
| 写 + 模型校验 | 有 | `rest_write_uses_model_validation_and_sse_is_live` | 覆盖 |
| SSE 值流实时 | 有（周期可由客户端 `?interval_ms=` 指定，clamp 200..=10000，缺省 1000） | 有断言（`rest_e2e.rs` 的 `event: values` 帧），但**周期不可调**：`values_stream` 固定 200 ms（`rest.rs:317`），无查询参数。本环境无消费者依赖该参数（v2 有意不做内嵌 dashboard，D62；`hmi-studio-v2` 全仓零 `interval_ms` 命中），且固定 200 ms 比 v1 缺省 1000 ms 更快，故记为**已声明的产品面缺口**而非补测项 | 部分（缺查询参数，已裁决不做） |
| health / readyz | 部分 | 有断言，且 readyz 反映 enabled driver 全 Running | 覆盖 |
| features 报告**实际编入** | 无 | 有断言（编译期裁剪，不硬编码全集） | 覆盖（v2 独有） |
| `/api/v1/drivers/{id}` PUT live/restart-required | 无 | `config_api.rs` | 覆盖（v2 独有） |
| `/api/v1/config/reload` 事务式 + 失败保旧 | 无 | 有断言（旧模型/旧驱动/旧快照全保） | 覆盖（v2 独有） |
| `/api/v1/config/status` + `/api/v1/events/stream` | 无 | 有断言 | 覆盖（v2 独有） |
| **`GET /metrics`** | **无**（v1 `src/rest.rs` 全部 8 条路由里没有 metrics，源码零 `metrics` 命中；原表「v1 有 Prometheus 风格指标」是文档漂移） | **已实现**（D81）：Prometheus 文本格式；`simulator_ticks_total`、`simulator_writes_total{result=ok|rejected}`、`simulator_uptime_seconds`、`simulator_model_version`、`simulator_loop_tick_milliseconds`、每驱动 `simulator_driver_{enabled,devices,points}`、HTTP RED `simulator_http_requests_total{route,method,status}` + 时延总和 | 覆盖（T6.2，v2 独有） |
| **`GET /api/v1/drivers`、`POST /api/v1/drivers/{id}/start\|stop\|reload`** | **无**（v1 没有运行期实例管理端点；同上属漂移） | **已实现**（D81）：列表与 `config/status` 同源；单实例 `stop` 就地停、`start`/`reload` 走 D48 `rebuild`（动态端口会变，响应回 `bind`）；状态门 404/409 | 覆盖（T6.2，v2 独有） |
| **`GET /api/v1/devices/{id}[/values]`、`POST /api/v1/devices/{id}/reload`** | **无**（v1 只有 `/api/points/{name}` 一族） | **已实现**（D81）：详情来自模型、值来自快照；脚本 reload 经模拟线程控制通道，`reset_state` 默认 false，degraded 设备可被一次 reload 救回 | 覆盖（T6.2，v2 独有） |
| **内嵌 Web dashboard HTML** | 有 | **已实现**（M7 / D90 / T7.5–T7.6）：`include_str!` 内嵌 HTML/JS/CSS，`rest.enable_web` 实时控制 `/` 与 `/assets/*`；`web_e2e` 断言 CSP/无外链 | 覆盖（M7） |
| **日志流实时 tail + 历史回放** | 有 | **已实现（LTM-1–LTM-11，2026-12-28）**：有界进程日志环（`log.ring_buffer_capacity`，默认 2000）由独立 `RingBufferLayer` 捕获 INFO+ 与 `io_trace`，与 `log.level` 的 fmt 过滤器解耦；`GET /api/v1/logs/recent` 按 level/target/driver_id/device_id 过滤后截断；`GET /api/v1/observability/stream` 以 SSE 推 `log`/`packet` 两类帧；控制台 `#/logs` 页消费两者。13 个从站全部有结构化 lifecycle 事件，四个 raw-trace 从站另有 `io_trace` 报文条目。**未做**：落盘/轮转、跨重启回放、非 loopback 访问 | 覆盖（LTM-2/LTM-4/LTM-11） |
| per-point `interval_ms` 多档刷新 | 有（`integration_intervals.rs`，靠起进程 + 3.6 s 墙钟轮询 REST 统计变化次数） | **已断言**（T6.14）：`sim-core/tests/intervals.rs` 7 例，改在**虚拟时钟**上直接驱动 `Scheduler`，因此节拍是**精确值**而非统计区间 —— 同一设备上 fast(20ms)/slow(200ms)/未标注三种点逐拍钉死数值与变化次数；`interval_ms` 向上取整到设备 tick 的**规则本身**在 `Runtime::new` 处断言（30→40、50→60、10→100），因为虚拟网格上取不取整不可观测（50 与 60 都需要 3 个 20 ms 拍），这点已写进测试注释；缺省=设备 tick、混拍设备的 gcd 环路周期、以及**两条校验**（非 source 拥有者被拒、范围 10..=60000）也都有断言。变异验证 5 项（去 round-up / 去 epsilon / 拆节拍门 / 环路取 max 而非 gcd / 放宽范围）各自使对应用例变红；**一项变异存活并已说明**：把缺省 `interval_ms` 从 `device.tick_ms` 改成常量 10 不会变红，因为 tick 也被校验在 `10..=60000`，而 `ceil(10/tick)*tick == tick` 恒成立——该变异是**等价变异**，不是缺测。剩余差异（保留为缺口）：v1 的 SSE `?interval_ms=` 查询参数 v2 无（v2 值流固定 200 ms），见下一行 | 覆盖（T6.14） |

## 15. v2 超出 v1 的能力（无 v1 对照物）

这些不是"协议覆盖度"，而是 v2 产品定义里的**软件功能**。列在这里是为了避免下一轮把
v2 独有能力误当成 v1 基线缺失，也为了说明 v2 为什么值得存在。

### 15.1 模型与因果

- **设备对象模型**：Plant → Device → Variable，带 `kind`/`access`/`owner`/`group`/单位与
  EU 范围；v1 是一张扁平点表（`points-*.yaml`），无设备语义。
- **每设备独立 Lua VM**（mlua）实现点位的设备内因果：脚本可读同设备其他点、可被写入触发、
  带沙箱限额与 degraded 隔离（一台设备脚本出错不影响其他设备，见 `degraded.rs`），
  支持热加载并保留状态、坏脚本回滚（`deterministic_tank.rs::hot_reload_preserves_state_...`）。
  v1 完全没有脚本层因果。
- **opt-in 的 Lua 客户端通讯**（D124/D125）：设备脚本可经 `ctx.io` 发起 TCP/UDP/串口 client
  请求/响应（`request/send/recv`），默认关闭（`lua.io.enable`），同步 client + 绝对 deadline +
  独立 idle gap + 出站白名单。v1 没有 Lua 层，也没有脚本出站 IO。
- **单线程确定性 tick + seed 派生**：`simulation: {tick_ms, clock: virtual, epoch_ms}` + seed
  可复现首拍值（`differential.rs::source_values_match_v1_first_tick` 钉死）。v1 是真时钟多线程，
  结果不可复现。
- **统一 WriteSource + ack**：任何来源（客户端 / Lua / REST / 另一协议）的写走同一条路径，
  返回 accept/reject；v1 各协议各写各的存储。
- **quality 显式建模**（Good/Uncertain/Bad + QDS 投影 + 双时标），并在无质量字段的协议面上
  按 episode 一次性告警（D63，`quality_projection.rs`）。v1 无 quality 概念。

### 15.1b 协议面：S7-200 PPI（v1 没有）

- `protocol: s7ppi`（`s7-ppi` feature）：PPI over RS-485 从站。v1 的 S7 面与 v2 的 `s7` 面
  都只实现 S7comm/TCP 的 `Db/Mk/Pe/Pa` 四区，**`ai`/`aq`/`sm`/`v`/`c`/`t` 两个版本都没有**，
  因此这一面没有 v1 对照物，不属于「v1 基线缺失」。
- 它的价值是给 rs-iot 的 S7-200 模拟量调研一个可对测的对端，并已用 **python-snap7** 与
  **rs-snap7** 两套第三方客户端互认（`docs/verification.md` T3.1c）。
- 收窄（有意，见 D86）：不做多主令牌环、不做 PPI over TCP、SD3 只解码不应答、单 item/PDU。

### 15.1c 协议面：DL/T 645-2007（v1 没有）

- `protocol: dlt645`（`dlt645` feature）：DL/T 645-2007 电能表从站，TCP 包装（缺省）+
  `transport: rtu` 串口（2400 8E1）。v1/v2 此前**都没有 645 面**（目录零命中），
  因此不属于「v1 基线缺失」。
- 它的价值是给 rs-iot 的 `dlt645Client`（2026-12-16 落地的南向插件）一个可对测的
  真对端：跨仓 `tests/dlt645_sim_e2e.rs` **5 例**覆盖 33 个 DI 点位的格式矩阵读写、
  错误密码/未映射 DI/模型拒绝写异常路径、从站重启重连与 socat PTY 串口
  （`docs/verification.md` T3.2f）。
- 收窄（有意，见 D88）：只做 2007 版、单 DI 读 0x11/写 0x14；不做 FF 数据块、
  0x12 后续帧、广播校时/冻结与 1997 版。

### 15.2 运行期形态

- **feature 编译期裁剪**：`--no-default-features --features rest` 的 minimal 档不含 Lua/协议栈，
  且配置含 `script` 时**明确拒绝**而不是忽略；三/四档矩阵入闸（`feature_gates.rs` 6 例 +
  `just feature-matrix` 含 full 档 `--lib`）。v1 是单体二进制，全协议恒编译。
- **命名 driver 实例 + 各自地址空间**：同一协议可开多个面（如两路 Modbus、TCP+RTU 双面），
  每实例一套映射；v1 一协议一面、全局单地址空间。
- **DriverManager 动态生命周期**：start/stop/reload/status、单实例失败不拖垮其他面、
  失败启动回滚、禁用 live 生效（`driver_manager.rs` 6 例）。v1 只能改文件重启。
- **动态配置 API**：`PUT /api/v1/drivers/{id}` 返回 ApplyMode（live / restart-required）、
  `POST /api/v1/config/reload` 先全量校验后提交、失败保留旧模型+旧驱动+旧快照、
  `GET /api/v1/config/status` + `/api/v1/events/stream` 报告 applied/rejected。
- **模型版本单调递增 + 投影 rebuild**：改模型后每个驱动 `rebuild` 到新 model_version，
  旧 OPC UA 会话失效、旧地址映射不残留（104/S7/Modbus 各有断言）。
- **`rest.enable_web`** 当前仍是保留字段（实现不读取、无效果，D62）。2026-12-16 改判：
  v1 的内嵌 dashboard 这一项已由 M7 T7.5–T7.6 落地为内嵌零构建控制台，并成为配置 CRUD 的操作面。
  日志面已于 2026-12-28（LTM-1–LTM-11）落地：进程内有界日志环 + `GET /api/v1/logs/recent`
  + `/api/v1/observability/stream` SSE + 控制台 `#/logs` 页；报文 trace 见下一项。仍不做
  日志落盘/轮转与跨重启回放（那是「历史回放」，不是「实时 tail」）。
- **协议报文 trace**：`POST/GET/DELETE /api/v1/drivers/{id}/trace`（默认 60 s，1..=300 s，
  惰性过期），只有 Modbus TCP / IEC104 / PMU / DLT645 四个面声明 `trace_kind: raw`，
  其余为 `none`（UI 与 API 都直说「该驱动不支持 raw 报文」，不伪造 hex）。dump 在 socket
  读写边界，DLT645 写帧的口令/操作者码在 dump 上归零而线上真实帧不变。新端点只接受
  loopback 对端（`ConnectInfo`，不信 `X-Forwarded-For`）；config apply / stop / reload 会清激活。
  **未做**：OPC UA/S7/EIP 等库托管协议的 raw hex（库不提供字节回调）、语义级 trace、
  报文持久化。

### 15.3 工具链

- `simulator check`（schema + 语义 + Lua 语法，拒绝非法配置，`cli_check.rs` 3 例）
- `simulator run`（多协议同进程 smoke，动态端口 + 启动日志打印实际地址 + 优雅停止，
  `run_smoke.rs` 现已覆盖全部 12 个面）
- `simulator migrate`（v1 `config-*.yaml` + `points-*.yaml` → v2 plant.yaml，逐映射保真 +
  opt-in 段转 driver options，`migration.rs` 2 例）
- `simulator new-device`（从 8 类设备类型模板复制，自动分配 unit / CA，`examples.rs`）
- **JSON-Schema 校验**（`schema/plant.schema.yaml`，`additionalProperties: false`）+ 类型库
  `types/*/type.yaml + default.lua`
- **每协议独立集成测试 + `[[test]] required-features`**（D53），保证 minimal 档测试也能编过。

## 16. 缺口 → backlog 映射（含优先级重排）

按新定位重排：**协议正确性缺口 > 测试债 > 产品面补齐**。

**M6-A（2026-12-16）已关闭全部 P0**：T6.3、T6.15、T6.11、T6.11a（证据见 `docs/verification.md`）。
**M6-B（2026-12-15 起）已关闭 P1 与 P2**：T6.4（D78）、T6.12（D79/D80）、T6.13、T6.2（D81）、T6.14（D82/D83）。
本表除下表标注外已无「实现缺口」；剩余未闭环项集中在**环境限制**（串口校验位、PmuSim、物理 t3.5）与
**已裁决不做的产品面**（SSE 周期参数、Web dashboard、REST 鉴权），逐条见 §16 末注。
M6-B 的最后一个交付项 T6.9（M5 各协议面可跑示例）已完成，backlog 清空。

| backlog | 内容 | 本表来源 | 优先级 |
|---|---|---|---|
| ~~T6.3~~ | IEC104 发送侧 k 窗口节流 + t1/t2/t3 超时 + 空闲主动 TESTFR + 超时断开 | §5 | **done（M6-A）** |
| ~~T6.15~~ | IEC104 伪确认码对齐：未识别 TI 回 cause 44、非本实例 CA 回 cause 46（均带 P/N，原先一律 7）；钉住旧码的两条断言按 D72 改写为标准值，并补 strict-GI 拒绝断言（可达分支 VSQ/QOI 值/QOI 长度） | §5 | **done（M6-A）** |
| ~~T6.11~~ | OPC UA 安全面：security_policies + 证书/私钥 + users（含 anonymous:false、错密码拒绝、未预信任证书拒绝）+ 加密会话读写 e2e。按 D42 核实后未新增依赖（Cargo.lock 未变动） | §13 | **done（M6-A）** |
| ~~T6.11a~~ | OPC UA subscription/monitored item e2e：已证实 read callback 被装成 sampler（D75），断言要求多个互异样本而非单次初值回显；顺带修掉 D74 的 pki 目录冲突 | §13 | **done（M6-A）** |
| ~~T6.4~~ | IEC104 非数值类型（String/Bytes/Timestamp）+ SQ 打包 | §5 | **done（M6-B，D78）** |
| ~~T6.12~~ | S7 测试债补齐（e2e 层）：u8/i8、clock 往返、length 语义、multi-item write、max_connections、idle_timeout_s、两并发/流水线、畸形与半 TPKT；并裁决 T/C 区映射与跨 PDU 26 项分片是否做（这两条是实现缺口） | §8 | **done（M6-B，D79/D80，`0821b68`）** |
| ~~T6.13~~ | EIP 测试债补齐：11 种 CIP 类型读写、run/idle header、运行时增删点、重复 tag 的 e2e 侧启动拒绝（校验单测已在 `eip/image.rs:446`） | §9 | **done（M6-B，`6a3bc3d`）** |
| ~~T6.2~~ | REST /metrics + 单实例生命周期端点 + devices 端点（新 manager 方法，不复用 apply_driver_cfg） | §14 | **done（M6-B，D81）** |
| ~~T6.14~~ | 帧层/边界补测合集：Modbus 半帧+流水线+qty=0、RTU 8E1 流量、101 未知 FC、MELSEC 畸形帧与重复映射、EIP 重复 tag 拒绝、DLMS 删除 typed-zero、PMU SOC/STAT、per-point interval 多档 | §3,4,6,7,9,10,12,14 | **done（M6-B，D82/D83；本表相应行已改判，未闭环项见 §14 SSE 周期参数与 §16 末注）** |
| ~~T6.9~~ | M5 协议面完整可跑示例 | — | **done（M6-B，`examples/faces/` 8 份 + `examples_faces` 2 例，D84）** |
| ~~T6.1~~ | ~~v1/v2 双进程响应差分~~ | §0 | **作废（D67）** |


**T6.14 后的未闭环清单（诚实边界）**：
- §14 `SSE ?interval_ms=` 查询参数仍**无**（值流固定 200 ms）。控制台已使用固定 200 ms 流，故仍记为已声明的产品面缺口，不进 backlog。
- §6 的「同 IOA 不同 TI」不是缺测而是 **v2 模型不容纳该形态**（D82）；若将来真要支持，需连同 104 发送侧去重键、SQ 连续段判定与上位机语义一起重新设计，属独立立项。
- §12 删点后 v2 读 `Null` 而非 v1 的 typed zero，是**已裁决的行为偏离**（D83），不是缺口。
- §4 RTU 的 3.5 字符静默间隔、§7 的 PmuSim 互操作仍受环境限制（pty 无校验位/无第三方主站），维持原判。
- `modbus_map.rs:195` 的 binding 级 bool 校验经证明**不可达**（等价于变量级检查），不为其编造断言。

