# simulator-v2 容量压测工具箱

把 2026-12-17/18 散落在 /tmp/capbench* 的临时夹具、手工采样与一次性探针，收敛成
仓库内可复现的一套：方案 + 脚本 + 配置 + 数据集生成器 + 对应代码的实测结论。

口径与结论的权威源不在此：
- 达标口径与当前容量表 -> docs/architecture.md 7.5
- 逐轮实测证据（含订正过程）-> docs/verification.md D101-D108
- 未压测项与待办 -> docs/implementation-plan.md §13（T8.2 压测待办 / T8.6 modbus 加载缺陷）

本目录只负责「怎么把那些数字重新测出来」，以及踩过哪些坑。

## 一、目标口径（先钉住，避免历史误判重演）

```text
1000 台设备 x 每设备 100 点位 = 100,000 点
每秒每个点都必须产生新值  <=>  tick_ms = 1000  <=>  1 轮/秒 = 100,000 点·变化/秒
```

| 单位 | 含义 | 目标值 |
|---|---|---|
| 轮/秒 | 每秒把全厂点表刷几遍 | 1 |
| 点·变化/秒 | 轮/秒 x 100,000 | 100,000 |

两者差 10 万倍，不要混用。

> 历史教训（D103 订正）：早期用 tick_ms=100（= 要求 10 轮/秒，目标的 10 倍**压力档**）
> 测出「Lua 单线程容量边界约 49.5 万点/秒，是 100K 点的瓶颈」并写进文档 —— 那是把
> 压力档当成了目标档。目标档实测轻松 1.000 轮/秒达成。**压力档只用于剖析开销，
> 不得作为达标判据。**

## 二、组成

| 文件 | 职责 |
|---|---|
| gen_fixture.py | 数据集生成器：core / lua / protocol 三类 plant.yaml（lua 档同时写同级 scripts/tank.lua）；protocol 档覆盖全部 12 个协议面（D115） |
| bench.py | 主工装：起进程 -> 等 ready -> 解析动态 REST 端口 -> 预热 -> 按秒采样 -> 优雅停止 -> 写 result.json |
| scenarios.json | 场景矩阵：目标档 + D103/D104 的五档成本阶梯，每档带 expect 判据 |

压测产物（日志 / 结果 JSON / 夹具）只写 --out-root（默认 /tmp/simulator-v2-capacity/），**不入库**。

## 三、用法

`smoke` 会先生成并 `simulator check` 全部 8 种夹具形态（core、四档 Lua、iec104/modbus/opcua），
再各跑一小段 core 与 Lua；它既是安装自检，也是生成器的回归守卫。

```bash
# 前置：必须 release（debug 下的容量数字无意义）
cargo build -j 2 --release

./bench.py list                        # 看场景矩阵
./bench.py smoke                       # 18 种夹具 check + core/lua 两档运行自检（实测约 15s）
./bench.py run --group core            # 达标判据两档（约 2 分钟）
./bench.py run --group extended        # 内核压力档 + 8 个 Lua 阶梯/soak（约 9 分钟）
./bench.py run --scene lua-full-target # 只跑某一档
```

协议面的吞吐**不走 bench.py run**（原因见第五节第 5 条）：

```bash
./bench.py fixture --protocol iec104 --out /tmp/simcap/iec104-100k.yaml
# 该命令会直接打印可执行命令 —— 复用仓内已被测试证明可用的 IEC104 主站
./bench.py fixture --protocol s7 --out /tmp/simcap/s7-100k.yaml          # 其余面同此，打印 protocol_capacity 探针命令
./bench.py fixture --protocol iec104 --tick-ms 100 --push-ms 200 --out /tmp/x.yaml   # 自发上送夹具
```

**协议面的夹具形态（D115 起全部走生成器，不再手写 /tmp 夹具）**：

| 面 | 驱动 id | 映射形态 | 规模上限 |
|---|---|---|---|
| s7 | `s7_1` | 每设备一个 DB，点按 4 字节步长 | 10 万点 |
| melsec | `melsec_1` | D 区按 `index*2` 字排布 | 10 万点 |
| fins | `fins_1..5` | 每节点 200 设备，先 DM 后 CIO | 每节点 DM 32K 字 + CIO 6K 字 |
| eip | `eip_1` | `tags` 一点一 tag | 10 万点 |
| dlms | `dlms_1` | `objects` 一点一 Register，OBIS `0-0:C.D.E*255` | 10 万点 |
| pmu | `pmu_1` | 2000 相量（re/im 配对）+ freq/dfreq | 2000 相量 = 4000 点（`PMU_MAX_CHANNELS`） |
| dlt645 | `dlt645_1` | 2007 能量块 9,152 个 DI | 9,152 点（DI 表上限） |
| s7ppi | `ppi_1` | V 区 4 字节步长 | 16,000 点（V 区 64 KiB） |
| iec101 | `iec101_1` | 变量级 `bindings.iec101` 自动 IOA | 10 万点（需 `--serial-bind` pty） |

注意：映射驱动不能共用设备（`devices: ['*']` 两个驱动会报 `already selected`），FINS 因此每节点
显式列出自己的设备；`options` 带映射表时必须用块风格（行内 `{ ... }` 后不能再缩进 `mappings:`）。

REST 与协议 bind 一律 127.0.0.1:0（动态端口），工装从 [simulator] rest listening on ...
行读实际端口 —— 符合 AGENTS.md 6「不引入固定端口表」，且可与演示实例并发跑。

## 四、测量口径（每条都对应一次历史订正）

| 指标 | 口径 | 为什么必须这样 |
|---|---|---|
| CPU | simulant-tick **线程级** /proc/&lt;pid&gt;/task/&lt;tid&gt;/schedstat run_time 差分 ÷ simulator_ticks_total 差分 | D103 早期混用过进程级 ps pcpu（生命周期均值）与线程级，跨档比较失真；D104 起统一线程级。工装找不到该线程**直接报错**，不降级用进程级 |
| 占用（单核%） | 窗口内线程 CPU 增量 ÷ 窗口墙钟，按**实测**轮速折算 | 用目标轮速折算会让未达标档的占用虚高 |
| 是否真的在变 | REST /api/v1/devices/dev_00000/values 两次快照**逐点比对** | 「脚本里 set 了几次」推不出值是否真变化。首版夹具含 owner: client 的 valve_cmd，模拟器侧不会自变，实际每秒只有 99 点在变（D103 重测） |
| 点位刷新/秒 | 实测轮/秒 × 设备数 × 每设备点数 | **理论点位槽位**，不等于每个值都变了。空 `on_tick` 也会刷新 100,000 个槽位但只有 1/100 个值变化 |
| 抽样变化/秒 | 点位刷新/秒 × 单设备逐点抽样变化比例 | 避免把「点位刷新」误写成「值变化」。分母只抽样 `dev_00000`，故为估算；夹具同构时可用于快速判断，不能替代全设备逐点断言 |
| 轮速 | simulator_ticks_total 每秒差分 | REST 由 runner 在 tick 循环外伺服，不受仿真线程饱和影响 |
| 泄漏 | 每秒采 RSS + task/ 条目数 + fd/ 条目数，看是否持续增长（先爬升后转平台属正常，一直线性增长才判泄漏） | 只看 RSS 会漏掉线程/句柄泄漏 |
| 脚本停摆 | 扫 stderr 日志的 instruction limit / degraded 行 | /metrics **故意不暴露** degraded（rest.rs 的 D63 注释：该计数只在被读到才增长，做成 gauge 会失真）。不能因为没指标就当没问题 |

## 五、踩坑清单（都是实际踩过的）

1. **plant 路径必须给绝对路径**。scripts_root / types_root 是**相对 plant 文件**解析的；
   用相对路径启动会以 `error: io error: No such file or directory` 直接退出。
   注意 `simulator check` **会通过**（check 不加载脚本），所以这是个只有 run 才暴露的坑。
   工装内部已 resolve()。
2. **lua.hook_instr_limit 默认 1,000,000 撑不住「每设备 100 点、每轮全写」**：1000 台设备
   会全部 instruction limit exceeded 停摆，看起来像「性能崩塌」实为脚本被沙箱掐死。
   生成器默认显式写 10,000,000。默认值怎么定仍挂在 implementation-plan 待裁决。
3. **协议投影要写在变量级 bindings**。只在设备级给 iec104: {} 不产生投影点（设备级只提供
   CA/IOA base）。验证投影真建成了：看 simulator check 输出的 iec104_points=
   或 GET /api/v1/drivers 的 points 字段，**不要**只看进程起来了。
4. **tick_ms 不要设成 60s 这类超大值**：stop() 会等一个完整 tick，看起来像卡死。
   工装的优雅停止超时给到 30s 就是这个原因。
5. **协议吞吐探针必须复用仓内主站**（crates/simulator/tests/iec104_flow.rs）。手写主站的
   ack/心跳处理会让**探针自己成为瓶颈**，测出来的是探针不是产品（T8.2 硬约束）。
   实测教训：Master::send_i 若不把 send.rsn 同步为当前 N(R)，第二次 GI 携带 N(R)=0 会把
   服务端 ack 水位倒回，已确认的帧被误判 in-flight，k=12 窗口在 15s 后按 t1 断链。
   GI 测完要**先关主站 socket 再 stop()**，否则服务端卡在排空该连接。
6. **release 档 debug = "line-tables-only"**：perf 归属只有函数级、没有行级；且 release 内联
   会让同一函数在不同负载档的 children 百分比漂移（D104 实测 ctx_data 在两档得 39.6 ms vs
   24.3 ms，理论上应相等）。=> **绝对成本只认 schedstat 差值，perf 百分比只做同档内排序**。
7. `pkill -f "simulator run ..."` 会**匹配到发起命令的 shell 自己**（命令行里含同一字符串），
   表现为莫名 143 退出。手工清理用 pgrep -af 'simulator ru[n]' 括号技巧。
8. 演示实例与压测实例可并存（都是动态端口），但要确认压测机没有其他 CPU 大头在跑，
   否则线程级 CPU 会掺入调度噪声。

## 六、本工具箱的复现验证（2026-12-18，release 50317f6，16 核 / 31 GiB）

工装落地时用三档交叉验证「工具箱测出来的 == 文档记录的」：

| 场景 | 本工装实测 | 文档基线 | 差异 |
|---|---|---|---|
| core-target（1000x100 @ tick 1000ms） | 1.000 轮/秒，逐点 100/100 变化，7.41 ms/轮（0.7% 单核），RSS 209 MiB | D101：ratio 1.00、进程 2.0% CPU、RSS 206 MB | RSS +1%；CPU 口径不同（本文线程级 / 基线进程级），不可直接比 |
| lua-full-target（同上 + Lua 每轮全写） | 1.000 轮/秒，逐点 100/100，94.80 ms/轮（9.5% 单核），RSS 286 MiB | D105：1.000 轮/秒、100/100、95.4-111.3 ms/轮（约 10.4%）、RSS 284→293 MB | 比 D105 soak 下界再低 0.6%；RSS 一致 |
| lua-format-load（tick 100ms 压力档） | 10.033 轮/秒，94.98 ms/轮（95.1% 单核），RSS 295 MiB | D105 档 3：96.87 ms/轮（96.9%） | **-1.9%（略快）**，噪声内 |

结论：工具箱与既有记录同口径可复现（压力档直接复现 D105 表格数字到 1.9% 以内），
三档 instruction limit / degraded / ERROR 日志行均为 0，threads 18 / fds 10 全程零增长。

**T8.6 后的最新全表复测（D110，2026-12-18，release 含 D109 修复）**

| 场景 | 轮/秒 | 点位刷新/秒 | 抽样值变化 | CPU | RSS |
|---|---:|---:|---|---:|---:|
| core-target | 1.000 | 100,000 | 100/100 | 0.7% | 208 MiB |
| lua-full-target | 1.000 | 100,000 | 100/100 | 9.3% | 285 MiB |
| lua-prenames-load（每轮写 98 点） | 10.000 | 1,000,000 | 100/100 | 73.0% | 305 MiB |
| **lua-prenames-soak（120s）** | **10.017** | **1,001,667** | **100/100** | **73.1%** | **305 MiB 恒定** |
| lua-format-load | 10.033 | 1,003,333 | 100/100 | 96.8% | 294 MiB |
| lua-light-load（每轮写 2 点） | 10.033 | 1,003,333 | 2/100 | 25.4% | 287 MiB |
| lua-empty-watch-load | 10.000 | 1,000,000 | 1/100 | 22.1% | 285 MiB |

Lua 因果高刷档 **120 秒 soak 稳定在 10 轮/秒 = 100 万点·变化/秒**（RSS 零增长、0 脚本停摆）。
`lua-prenames-soak` 已加入 `scenarios.json`（extended 组），可随时复跑。

writes_ok / writes_rejected 为 0 是正常的：这两个计数只统计上位机写请求，
不含脚本内部 ctx:set。已实跑验证：下发一次 PUT 写请求后，result=ok 的
simulator_writes_total 由 0 变 1，说明字段解析无误。

## 七、与其他测试资产的分工

| 资产 | 测什么 | 与本工具箱的关系 |
|---|---|---|
| just gate / just gate-full | 正确性（e2e / 单测 / feature matrix） | 压测**不替代**门禁；改核心后两者都要跑 |
| tests/iec104_flow.rs（#[ignore] 容量钩子） | IEC104 100K GI 吞吐 | bench.py fixture 为其生成夹具 |
| tests/opcua_subscription_limits.rs | OPC UA 订阅/解码上限（回归守卫） | 量级压测结论见 D102；守卫项进 gate |
| tests/opcua_sampler_cadence.rs（D114） | OPC UA 采样器 200 ms 节拍回归（100 ms 滑拍） | 守卫项进 gate |
| bench.py run（本工具） | 内核 / Lua 因果的轮速、点变化率、CPU、RSS、泄漏 | §7.5 内核与 Lua 各档的复现入口；协议面吞吐走 fixture + 仓内主站，不经 run |
| tests/opcua_capacity.rs（#[ignore] 容量探针，D111） | OPC UA 100K 读扫描 + 100K monitored items 订阅 | bench.py fixture 为其生成夹具；订阅要对照 D102 口径时夹具用 `--tick-ms 100`；`SIM_OPCUA_CAP_QUEUE_SIZE` 设客户端队列（默认 1，测全量投递用 10） |
| tests/protocol_capacity.rs（#[ignore] 容量探针，D115） | S7 / MELSEC / FINS / EIP / DLMS / DLT645 / PMU 的 100K 读吞吐 + 全进程 CPU/RSS | bench.py fixture 为其生成夹具并打印命令 |
| tests/iec104_flow.rs::capacity_spontaneous_push_keeps_up_with_the_tick（D115） | IEC104 自发上送 obj/s（口径：100K/push_ms 上限） | 夹具 `--tick-ms 100 --push-ms 200` |

## 八、尚未覆盖（不得当作已压测）

- **D115 后的剩余缺口**：EIP / DLMS / DLT645 的**批量读**上限（第三方客户端库没有批量 API，
  现有数字是单请求一点的请求率）；多客户端并发订阅/读取；除 S7（120 s 趋平台）外各面的
  10 分钟 RSS soak；串口面（IEC101 / PPI / Modbus RTU / DLT645 RTU）只有加载期数字——pty 没有
  真实线速，**不可外推到真机**。
- **9 个协议从站面**（S7 / EtherNet-IP / MELSEC / FINS / DLMS / PMU / IEC101 /
  S7-200 PPI / DL/T 645）的 100K 量级吞吐已于 D115 落表（`architecture.md` §7.5）；
  以下为落表过程中的历史记录：
  gen_fixture.py 的 protocol 模式只覆盖 iec104 / modbus / opcua 三面；清单的唯一事实源是
  生成器的 DRIVER_OPTIONS，bench.py 直接从它取 protocol 合法值（此前在本 README 另抄一份、
  写成四面含 iec101，与生成器不一致，直到子进程报错才暴露）：
  · iec104：已用仓内主站测得 100K GI，best 28.080 ms / 3,561,199 obj/s（见 D108）；
  · opcua：已用仓内容量探针测得读全表 542,352 reads/s / 热批 758,326 reads/s；
    订阅 100K 项在 D114 采样器修复后：reads 100,002/s（100%）、`queue_size=10` 通知
    99,819/s（99.8%，首 item `source_ts` 全部 1000 ms）；`queue_size=1` 通知 93.3%
    （客户端队列覆盖）；修复前 D112 94,614 通知/秒（60s，`tick_ms: 1000`）/ D111 90,469（`tick_ms: 100`）；
  · s7 / melsec / fins / eip / dlms / dlt645 / pmu：D115 实测见 `architecture.md` §7.5；
    iec104 自发上送 479,575 obj/s（= 100K/push 上限的 96%）。
  · modbus：100K 点夹具已可生成，`simulator check` 1.05–1.08s（T8.6/D109 修复后）。
  其余九面的 options 形态各不相同（mappings / tags / channels / assembly_points /
  串口 bind），**不用假夹具冒充支持**；需要时按 examples/faces 下的真实形态扩展生成器。
- 100K 点 + Lua + 多协议面**同时在线**的复合场景未测。
- 多客户端并发（订阅/读取）未测（当前全部为本机单客户端）。
- 高刷档每轮墙钟比 CPU 多约 53 ms 的自愿阻塞未定位（需 root）-> T8.4 第二阶段。
- 全部结论为**本机 loopback、单客户端**，不可外推到公网/高 RTT/多客户端；
  串口类受 pty 限制（不承载校验位），不可外推到真机电气。

## 九、工具箱落地时发现的加载期缺陷（已由 T8.6/D109 修复）

旧实现的地址表构建是加载期**接近三次方**（实测指数 ≈2.9）：`simulator check` 5,000 点 = 21s、
12,500 点 = 335s、25,000 点 > 900s 未返回；perf 归属 `ModbusMap::build` self 99.79%
（`reserve`/`allocate` 每分配一点就 sort + 线性扫）。

**已修复（T8.6/D109）**：改为按 `(unit_id, kind)` 的有序区间表 + 二分定位 + 邻接合并，
100K 点 release `simulator check` 为 1.05–1.08s；`modbus_build_scale.rs` 守卫 100K 点构建 < 5s。
临时绕行（按面拆到 ≤5K 点）不再需要。旧 `/tmp` 夹具因 `kind` 必填而失效的问题与性能无关，
其 Modbus 历史数字保留为历史值，当前口径用本工具箱重新生成夹具复测。

详见 `verification.md` D108（发现）与 D109（修复）。
