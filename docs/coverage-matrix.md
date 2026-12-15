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
- **软件功能** = v2 自身产品定义（设备对象模型、每设备 Lua 因果、feature 裁剪、
  DriverManager 动态生命周期、动态配置、实时 only、单线程确定性、迁移工具、类型库）。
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
| Modbus TCP | 接近覆盖 | 帧层边界、qty=0 偏离、coil 类型校验未测（地址空间反而**宽于** v1） |
| Modbus RTU | 接近覆盖 | 8E1 实际流量未测（参数校验有） |
| IEC 60870-5-104 | **接近覆盖（M6-A/M6-B 后）** | 时标类型（TI 30–40）与 101 的 SQ 未做；链路监督、伪确认码、bytes 投影与 SQ 打包已覆盖（T6.3/T6.15/T6.4） |
| IEC 60870-5-101 | 接近覆盖 | 未知 FC 未测 |
| PMU (GB/T 26865.2) | 接近覆盖 | SOC/FRACSEC 递增未测；PmuSim 互操作 SKIP |
| S7comm | **覆盖（M6-B / T6.12 后）** | 类型/length/多 Item/连接数/空闲超时/并发/流水线/畸形帧均有 e2e；T/C 与跨 PDU 分片经 D79/D80 裁决关闭；顺带修 `cpu_state` 不上报的缺陷 |
| EtherNet/IP | **覆盖（M6-B / T6.13 后）** | 11 种 CIP 类型 round-trip、run/idle 两态、空表 rebuild（= 删点极限）均有 e2e；重复 tag 拒绝已有单测（e2e 侧归 T6.14） |
| MELSEC MC | 接近覆盖 | 畸形/半帧隔离、运行时增删点无 e2e（重叠校验已有单测） |
| Omron FINS | 覆盖最好 | 仅剩运行时增删点无该协议 e2e |
| DLMS/COSEM | 接近覆盖 | AARQ 前请求无门控断言、删除点 typed zero 未测 |
| OPC UA | **接近覆盖（M6-A 后）** | 安全策略/证书/用户账号已实现并有 e2e；subscription 已证实工作（T6.11/T6.11a） |
| REST / SSE | **覆盖（M6-B / T6.2 后）** | `/metrics`、实例生命周期、devices 端点均有 e2e（v2 独有，v1 无这些端点）；缺资源侧指标（CPU/RSS/fd）与 REST 鉴权（后者是 §2.2 非目标） |
| Web 控制台 / 日志流 | **不适用** | v1 有内嵌 dashboard 与日志 tail；v2 有意不做（D62、§15.2） |

**优先级判断**：在新定位下，T6.3 / T6.4（IEC104 链路监督与类型）和
新提的 T6.11（OPC UA 安全面：策略/证书/账号）是**协议正确性缺口**，
排在其余 M6 项之前；S7/EIP 的「部分」是**测试债**（实现已在），补测便宜、收益直接。

**2026-12-16 M6-A 更新**：T6.3、T6.11、T6.11a 与 T6.15（新增，见 §5）已实现并出证据，
对应行改判如下；剩余缺口主要是 T6.4（104 非数值类型 / SQ 打包）与 §8/§9 的测试债。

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
| TCP 半帧重组 / 流水线双响应 / 无脏字节 | `integration_framing.rs` | **实现有**：`driver_modbus.rs:297` `probe_frame` 按 MBAP length 判断不足即等待；测试无 | 部分 |
| qty=0 边界行为锁定（FC03 返空、FC16 echo 两个 rmodbus 偏离） | v1 显式钉死 | 实现分支在（`driver_modbus.rs:373,412,504`），测试无 | 部分 |
| 启动拒绝「数值型点位挂 coil/discrete」 | 有（v1 `config.rs:1297` + 单测 `numeric_coil_or_discrete_rejected`） | **实现有**：`modbus_map.rs:172`（变量级）与 `:195`（binding 级）两道校验；**全仓无断言这两条消息的测试** | 部分 → T6.14 |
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
| **8E1 偶校验实际流量复放**（第二阶段带 sine/输入读/写读回） | 有 | 参数能配、check 通过；**e2e 只用 8N1** | 部分 |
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
| **未知 FC → FC=15 应答** | 有 | **实现有**：`session.rs:308` `_ => FC_RESP_NOT_IMPL`；测试无 | 部分 |
| 同 IOA 不同 TI 不重复发送 | 有 | 去重键含 TI（`pending_selects: (u32, u8)` 同形态），无该场景断言 | 部分 |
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
| **SOC/FRACSEC 递增** | 有 | **实现有**：codec 填时间戳；e2e 未断言跨帧递增 | 部分 |
| **STAT=0 明确断言** | 有 | 常量 `STAT_TRIGGER` 在测试中用于触发位，无「无触发时 STAT=0」断言 | 部分 |
| 帧间变化率 / fps 生效（100fps 10ms 步进） | 有 | fps 与 PERIOD 下载有断言；逐毫秒间隔未测 | 部分 |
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
| 重叠映射拒绝启动 | 有 | **两层都已测**：驱动间重叠 `m1.rs:205` `model_rejects_driver_overlap_and_off`、按面分组 `m1.rs:250`；DB 区间重叠 + 错位 + duplicate 由 `s7/config.rs:268,296` 单测覆盖。仅缺**该协议 e2e**（真起 server 后验端口不监听） | 覆盖（补 e2e → T6.14） |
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
| **重复 tag 映射拒绝启动** | 有 | **实现 + 单测都有**：`eip/config.rs:207` `overlaps`，`eip/image.rs:446` `mappings_validator_catches_overlap_and_bad_assembly`（断言重叠被拒）。缺 e2e 侧的启动拒绝 | 覆盖（补 e2e 归 T6.14） |

## 10. MELSEC MC（3E/4E）

v1 证据：`integration_melsec.rs`。v2 证据：`melsec_e2e.rs`。

| 能力点 | v1 | v2 | 状态 |
|---|---|---|---|
| QnU 3E 与 iQ-R 4E **并发**读 | 有 | `melsec_3e_4e_words_bits_and_writeback`（两 profile 同时在线） | 覆盖 |
| D/W 字读 + 32 位 u32/i32/f32 | 有 | 有断言 | 覆盖 |
| M/X/Y/B/F 位设备，2 位与 3 位打包（奇数尾） | 有 | 有断言（`read_bits` 2/3 + tail，`melsec_e2e.rs:204-247`） | 覆盖 |
| 写 D / M 经 REST | 有 | 有断言 | 覆盖 |
| 错误码（out-of-range / unknown-command / short-write） | 有（裸 3E 帧） | 有断言（走 `plc-comm-slmp` 客户端） | 覆盖 |
| **`word_order: high_low`** | 有 | `melsec_high_low_word_order_reverses_32bit_values`（T5.12 本轮补，读写双向 + 裸字） | 覆盖 |
| 运行时建点 / 删除清零且邻位存活 | 有 | `rebuild` 换投影**已在 Modbus / OPC UA / IEC104 三面 e2e 验证**（`modbus_e2e.rs:282`、`opcua_e2e.rs:315`、`iec104_e2e.rs:482`，后者还断言旧 IOA 不残留）；**MELSEC 本面无** | 部分（机制已证，缺本面 e2e） |
| **畸形 / 半帧不影响已建立客户端** | 有 | 无断言 | 部分 |
| **重复映射拒绝启动** | 有 | **配置层 + 协议层都已测**：`m1.rs:205`（驱动间重叠）、`melsec/server.rs:656` `mappings_validator_catches_overlap_and_misplacement`（D/W 重叠 + 位/词错配）。缺本面 e2e | 覆盖（补 e2e → T6.14） |

## 11. Omron FINS

v1 证据：`integration_fins.rs`。v2 证据：`fins_e2e.rs`。

| 能力点 | v1 | v2 | 状态 |
|---|---|---|---|
| UDP 读 DM/HR/WR/AR 字 + CIO/WR/HR/AR 位 | 有 | `fins_udp_and_tcp_words_bits_and_writeback` | 覆盖 |
| TCP node-address 握手（client/server node、auto 0xFE） | 有 | 有断言（`fins_e2e.rs:238-250`） | 覆盖 |
| 0101 / 0102 / 0104 + per-item area code | 有 | 有断言 | 覆盖 |
| 32 位裸字 | 有 | 有断言 | 覆盖 |
| 写 DM / CIO bit 经 REST | 有 | 有断言 | 覆盖 |
| W342 错误码 | 有 | 有断言 | 覆盖 |
| 两位写被拒则无部分更新 | 有 | 有断言 | 覆盖 |
| 畸形帧回错误且连接可用 / UDP 坏数据报隔离 | 有 | 有断言 | 覆盖 |
| `word_order: high_low` | 有 | `fins_high_low_word_order_reverses_32bit_values`（T5.12） | 覆盖 |
| 运行时建点 / 删除 | 有 | 同 MELSEC：`rebuild` 机制已在 Modbus/OPC UA/104 三面 e2e 证明，**FINS 本面无** | 部分（缺本面 e2e） |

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
| REST 建点出现（typed zero）/ 写可见 | 有 | 有断言 | 覆盖 |
| **AARQ 之前发 GET/SET 的拒绝** | 有（v1 断言 `operation-not-possible`） | v2 未见显式 association 状态门控，行为由 `dlms-cosem-kit` 内部状态机决定，亦无断言 | **缺口**（库层行为需实测）→ T6.14 |
| **删除点返回 typed zero 且永不 serve 旧值** | 有 | 建点侧有断言，删除侧无 | 部分 → T6.14 |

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
| SSE 值流实时 | 有 | 有断言 | 覆盖 |
| health / readyz | 部分 | 有断言，且 readyz 反映 enabled driver 全 Running | 覆盖 |
| features 报告**实际编入** | 无 | 有断言（编译期裁剪，不硬编码全集） | 覆盖（v2 独有） |
| `/api/v1/drivers/{id}` PUT live/restart-required | 无 | `config_api.rs` | 覆盖（v2 独有） |
| `/api/v1/config/reload` 事务式 + 失败保旧 | 无 | 有断言（旧模型/旧驱动/旧快照全保） | 覆盖（v2 独有） |
| `/api/v1/config/status` + `/api/v1/events/stream` | 无 | 有断言 | 覆盖（v2 独有） |
| **`GET /metrics`** | **无**（v1 `src/rest.rs` 全部 8 条路由里没有 metrics，源码零 `metrics` 命中；原表「v1 有 Prometheus 风格指标」是文档漂移） | **已实现**（D81）：Prometheus 文本格式；`simulator_ticks_total`、`simulator_writes_total{result=ok|rejected}`、`simulator_uptime_seconds`、`simulator_model_version`、`simulator_loop_tick_milliseconds`、每驱动 `simulator_driver_{enabled,devices,points}`、HTTP RED `simulator_http_requests_total{route,method,status}` + 时延总和 | 覆盖（T6.2，v2 独有） |
| **`GET /api/v1/drivers`、`POST /api/v1/drivers/{id}/start\|stop\|reload`** | **无**（v1 没有运行期实例管理端点；同上属漂移） | **已实现**（D81）：列表与 `config/status` 同源；单实例 `stop` 就地停、`start`/`reload` 走 D48 `rebuild`（动态端口会变，响应回 `bind`）；状态门 404/409 | 覆盖（T6.2，v2 独有） |
| **`GET /api/v1/devices/{id}[/values]`、`POST /api/v1/devices/{id}/reload`** | **无**（v1 只有 `/api/points/{name}` 一族） | **已实现**（D81）：详情来自模型、值来自快照；脚本 reload 经模拟线程控制通道，`reset_state` 默认 false，degraded 设备可被一次 reload 救回 | 覆盖（T6.2，v2 独有） |
| **内嵌 Web dashboard HTML** | 有 | 不做（见 §15.2） | 不适用 |
| **日志流实时 tail + 历史回放** | 有 | 不做（v2 日志走 stdout/stderr；SSE 只发值与事件） | 不适用（D62：`rest.enable_web` 保留字段、不读取） |
| per-point `interval_ms` 多档刷新 | 有（`integration_intervals.rs`） | v2 有 `step.hold_s` 与 per-source `interval_s`（`source.rs:348-372`），形态不同、语义等价；SSE `?interval_ms=` 查询参数无 | 部分 |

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
- **单线程确定性 tick + seed 派生**：`simulation: {tick_ms, clock: virtual, epoch_ms}` + seed
  可复现首拍值（`differential.rs::source_values_match_v1_first_tick` 钉死）。v1 是真时钟多线程，
  结果不可复现。
- **统一 WriteSource + ack**：任何来源（客户端 / Lua / REST / 另一协议）的写走同一条路径，
  返回 accept/reject；v1 各协议各写各的存储。
- **quality 显式建模**（Good/Uncertain/Bad + QDS 投影 + 双时标），并在无质量字段的协议面上
  按 episode 一次性告警（D63，`quality_projection.rs`）。v1 无 quality 概念。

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
- **`rest.enable_web`** 是保留字段（当前实现不读取、无效果，D62）。v1 的内嵌 dashboard 与
  日志 tail **不在 v2 范围**：v2 的可观测性走 REST/SSE + 结构化 stdout，Web 大屏归 hmi 侧，
  不在仿真器里做 UI。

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
剩余最高优先项是 T6.4（IEC104 非数值类型与 SQ 打包），其次是 §8/§9 的 S7/EIP 测试债。

| backlog | 内容 | 本表来源 | 优先级 |
|---|---|---|---|
| ~~T6.3~~ | IEC104 发送侧 k 窗口节流 + t1/t2/t3 超时 + 空闲主动 TESTFR + 超时断开 | §5 | **done（M6-A）** |
| ~~T6.15~~ | IEC104 伪确认码对齐：未识别 TI 回 cause 44、非本实例 CA 回 cause 46（均带 P/N，原先一律 7）；钉住旧码的两条断言按 D72 改写为标准值，并补 strict-GI 拒绝断言（可达分支 VSQ/QOI 值/QOI 长度） | §5 | **done（M6-A）** |
| ~~T6.11~~ | OPC UA 安全面：security_policies + 证书/私钥 + users（含 anonymous:false、错密码拒绝、未预信任证书拒绝）+ 加密会话读写 e2e。按 D42 核实后未新增依赖（Cargo.lock 未变动） | §13 | **done（M6-A）** |
| ~~T6.11a~~ | OPC UA subscription/monitored item e2e：已证实 read callback 被装成 sampler（D75），断言要求多个互异样本而非单次初值回显；顺带修掉 D74 的 pki 目录冲突 | §13 | **done（M6-A）** |
| ~~T6.4~~ | IEC104 非数值类型（String/Bytes/Timestamp）+ SQ 打包 | §5 | **done（M6-B，D78）** |
| T6.12 | S7 测试债补齐（e2e 层）：u8/i8、clock 往返、length 语义、multi-item write、max_connections、idle_timeout_s、两并发/流水线、畸形与半 TPKT；并裁决 T/C 区映射与跨 PDU 26 项分片是否做（这两条是实现缺口） | §8 | P1 |
| T6.13 | EIP 测试债补齐：11 种 CIP 类型读写、run/idle header、运行时增删点、重复 tag 的 e2e 侧启动拒绝（校验单测已在 `eip/image.rs:446`） | §9 | P1 |
| ~~T6.2~~ | REST /metrics + 单实例生命周期端点 + devices 端点（新 manager 方法，不复用 apply_driver_cfg） | §14 | **done（M6-B，D81）** |
| T6.14 | 帧层/边界补测合集：Modbus 半帧+流水线+qty=0、RTU 8E1 流量、101 未知 FC、MELSEC 畸形帧与重复映射、EIP 重复 tag 拒绝、DLMS 删除 typed-zero、PMU SOC/STAT、per-point interval 多档 | §3,4,6,7,9,10,12,14 | P2 |
| T6.9 | M5 协议面完整可跑示例 | — | P3 |
| ~~T6.1~~ | ~~v1/v2 双进程响应差分~~ | §0 | **作废（D67）** |
