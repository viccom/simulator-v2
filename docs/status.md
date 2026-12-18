# simulator-v2 进度账本

> 用途：长任务/上下文压缩后的重定位锚点。每个 task 完成必须更新本文件。
> 规则：状态只有 `pending / in_progress / done / blocked / skipped`；`done` 必须有 `verification.md` 证据。

## 1. 当前状态

| 项 | 值 |
|---|---|
| 当前 milestone | **M1–M7 全部 done**：M7 配置 API + 内嵌控制台（T7.0–T7.7 完成；T7.8 Phase 2 未立项） |
| 当前 task | **D108 容量压测工具箱落盘 + 三档复现 + Modbus 加载期缺陷 done（2026-12-18）**：D101–D107 的容量结论原先只存在于 `/tmp/capbench*` 的一次性夹具，仓库内无可复现入口；现固化为 `scripts/capacity-bench/`（gen_fixture.py 数据集生成器：core / lua 五档 / protocol，REST 与协议 bind 全部 `127.0.0.1:0` 动态端口；bench.py：CPU 只认 `simulant-tick` 线程级 `schedstat`、找不到即报错不降级，点变化用 REST 两次快照逐点比对实测，RSS/threads/fds 采样判泄漏，扫 stderr 判 `instruction limit` 停摆；scenarios.json 10 档带 expect 判据；README 口径 + 8 条踩坑 + 资产分工）。复现验证（release `50317f6`）：core-target 1.000 轮/秒、逐点 100/100、RSS 209 MiB；lua-full-target 1.000 轮/秒、94.80 ms/轮（9.5% 单核）、RSS 286 MiB（D105 记录 95.4–111.3 ms.轮 ≈10.4%）；lua-format-load 94.98 ms/轮 vs D105 的 96.87（**−1.9%**）；IEC104 100K GI 复用仓内主站 best **28.080 ms / 3,561,199 obj/s**（D107 记录 27.987 ms，差 0.3%）；`just gate` EXIT=0。**新缺陷 → T8.6**：modbus 地址表构建随点数接近三次方（5,000 点 = 21s、12,500 点 = 335s、25,000 点 > 900s 未返回；perf `ModbusMap::build` self **99.79%**，`reserve`/`allocate` 每分配一点全量 sort + 线性扫），100K 点夹具推算 >16 小时不可生成，**T8.2 的 modbus 档阻塞**；连带 D101/D107 的 `modbus-100k.yaml` 在当前二进制上已加载失败（`kind` 现为必填），那条 Modbus 复跑结论当前不可复现、保留为历史值。按 §7「不顺手性能优化」本轮只登记证据与根因。详见 decisions.md D108 与 verification.md D108。<br>↓ 上一条：<br>**D107 Lua 改动对协议面影响评估 + 守卫与复跑 done（2026-12-17）**：代码事实——`dc27b81` 未触碰任何协议面，从站全部经 `SimulationState::snapshot()`/`value()` 读快照，被改成 O(1) 的 `Runtime::value/type_of` 无协议调用点。新增守卫：`device_index_consistency` 4 项（四结构同序 + 快照同槽，夹具用非字典序 id；两个变异分别 3/4、4/4 变红）、`ctx_reuse` 追加跨拍句柄语义 1 项（变异 2A/2B 均变红）。复跑（D105+D106 后 release）：Modbus 100K 单请求 0.042ms、四面 22,061–26,276 req/s（基线 23,675，持平）；OPC UA 100K 就绪 1.05s（基线 1.38s）、全扫 399,948、热批 521,859 reads/s（基线 415,858/545,903，判定持平未回退）。**IEC104 100K GI 已验证**（复用 iec104_flow.rs 主站；容量探针默认 ignored：1000×100=100,000 点，暖机 + 5 次 GI 每次都返回 100,000 对象、2086 I 帧，best 27.987ms/3,573,096 obj/s、median 29.549ms/3,384,207 obj/s；修掉主站 `send.rsn` 不推进导致第二条 GI N(R)=0 回退 ack 水位的问题）。just gate EXIT=0（49 目标 309 passed / 1 ignored）。详见 decisions.md D107 与 verification.md D107。<br>↓ 上一条：<br>**D106 T8.1 tracing sink done（2026-12-17）**：`simulator run` 在模型加载后安装一次 tracing subscriber；`log.level` per-target：info 放行第一方 info、第三方 info 压到 warn，debug/trace 打开依赖完整日志；`log.format` text/json 均写 stderr，stdout 的 `[simulator] ...` 启动/ready 行保持不变；`try_init` 同时安装 tracing-log。新增 logging 单测 7 + logging_e2e 真实子进程 3；run_smoke 捕获 opcua_crypto WARN 证明库层日志进入 sink；just gate EXIT=0。详见 decisions.md D106 与 verification.md D106。<br>↓ 上一条：<br>**D105 T8.4 实施 done（2026-12-17）**：ctx API 每 VM 只安装一次、每回调只复制 9 槽包装表；CtxData 持久化并直接持有 DeviceSnapshot，vars/params 不再每拍重建；脚本写集合改为按变量下标的 Vec<Option<ScriptWrite>>，apply_script_writes 直接用下标。同法 1000×100/10 轮/秒：空 on_tick 77.97→20.71 ms、预生成名写 98 点 163.66→74.96、string.format 188.65→96.87，三档均 10.00 轮/秒；目标档 120s soak 0.998–1.000 轮/秒、CPU 平均 104.3 ms/轮（≈10.4%）、RSS 284→293MB 平台；120s 高刷 soak RSS 恒 304MB、0 失败。TDD ctx_reuse 2 + script_writes 3；just gate / gate-full EXIT=0。遗留：高刷 ~53ms 自愿阻塞未定位（需 root）、hook_instr_limit 默认未改。详见 decisions.md D105 与 verification.md D105。<br>↓ 上一条：<br>**D104 T8.4 Lua 固定开销 perf 定位 done（2026-12-17）**：`perf --call-graph dwarf` 只采 simulant-tick 线程 + 五档 schedstat 阶梯，把 D103 反解的每设备每轮约 70 µs 拆开：**约 53% 在 ctx_data 每轮每设备重建两张 100 项表、约 33% 在 ctx::install 重建 ctx 表与 8 个闭包、真正跑脚本本体只约 1%**；无 Lua 档每轮 5.85 ms、空 on_tick 74.1 ms、写 98 点 199.6 ms。**订正 D103 两处**：单次 ctx:set+落库真实为 **0.79 µs**（原 0.3 µs / 230 倍漏了 ×1000 设备，实为 86 倍）；跨档比较统一用线程级 schedstat。对照 skynet/freeioe 攒批策略：本仓写入已批量（take_writes 一次性 apply、每轮只 publish 一次），不是瓶颈；四处可修根因已登记。遗留：高刷档每轮约 53 ms 自愿阻塞未定位（权限受限，需 root）。just gate EXIT=0（289 passed）。详见 decisions.md D104 与 verification.md 同名记录。<br>↓ 上一条：<br>D103 容量口径复核 + Lua 每设备固定开销定位 done（2026-12-17）**：目标口径钉死为 **1000 设备 × 100 点、每秒每点都变化 = 1 轮/秒 = 100,000 点·变化/秒**（`tick_ms: 1000`）。**目标已达成**：Lua 因果 1.000 轮/秒 = 99,997 点·变化/s，单设备 100 点位逐点比对 **100/100 全变**，仿真线程仅 **20.1% CPU**、RSS 863MB 稳定、60s **0 脚本失败**；纯内核 2.0% CPU。**作废先前结论**：早前「Lua 单线程上界 ≈49.5 万点·更新/s 是 100K 点唯一硬瓶颈」把 `tick_ms: 100`（要求 10 轮/秒 = 目标 10 倍的**压力档**）当成了目标档。四档对照（要求 10 轮/秒）：写 98 点 5.01、写 2 点 7.83、**空 `on_tick` 也是 7.83（CPU 仅 60%）**、空回调 200 设备满速 10.00（13.9%）⇒ 上限与脚本写入量无关，真凶是**每设备每轮 ≈70 µs 的 Lua 调用固定开销**（1000 档 76.6 µs、200 档 69.5 µs 线性吻合；单次 `ctx:set` ≈0.3 µs，差 230 倍）。写入量改用**脚本内自增计数器**直读。优化优先级由「并行化 VM」改为「先剖析压低固定开销」，新增 **T8.4（P1）**。`architecture.md` §7.5 已按目标档/压力档重写（含单位定义与逐点验证）。详见 `decisions.md` D103 与 `verification.md` 同名记录。<br>↓ 上一条：<br>**D102 OPC UA 订阅上限修复 + 100K monitored items 压测 done（2026-12-17）**：`driver_opcua` 的 `ServerBuilder` 补 `Limits`——`max_monitored_items_per_sub=0`（不限；原 1000×10 订阅 = 单会话 10K 点）、`max_notifications_per_publish=1000`（匹配 async-opcua 默认 `max_array_length=1000`；此前客户端请求 0 不限量会把 >1000 条通知放进一个数组，默认客户端 `BadDecodingError` 断链、通知恒 0）、`max_queued_notifications=256`（原 20，100K 点每拍 100 条消息会丢 80%）。TDD `opcua_subscription_limits`（1200 项、默认客户端、请求 0）：修复前 0/1200，修复后 1.22s 全到。10 分钟 100K monitored items（1 session × 1 sub，1s sampling/publishing）：创建 100K 1.27s，总通知 56,362,300（~93,937/s），服务端 CPU 37.4–40.2%、RSS 恒 594MB、threads 20 / fds 16，客户端 CPU 6.8–7.7%、RSS 38MB，MemAvailable 26.6–26.7GB，无泄漏/断链。`just gate` EXIT=0；`just gate-full` EXIT=0（108 目标 813 passed）。详见 `decisions.md` D102 与 `verification.md` 同名记录。<br>↓ 上一条：<br>**D101 快照共享 + 协议面读路径修复 done（2026-12-17）**：`SimulationState.snapshot()` 改返回 `Arc<Snapshot>`（O(1)）；`DeviceSnapshot` 缓存共享 `Arc<Vec<String>>` + HashMap 索引；OPC UA 构建/读取、IEC104 GI/变化扫描、IEC101、Modbus 范围索引全部改为一次快照 + O(1) 查找；IEC104 k-window 等待由 5ms 轮询改为 ack 驱动 Notify。实测 100K 点：OPC UA 就绪 1.38s（原 >183s）、批读 41–55 万 reads/s；IEC104 GI 70ms（1.43M obj/s）、自发 49 万 obj/s；Modbus 单请求 0.041ms（23,675 req/s）；内核 100K@10ms ratio 0.999（原 0.545）。`just gate` **EXIT=0**。详见 `decisions.md` D101 与 `verification.md` 同名记录。<br>↓ 上一条：<br>**D100 总览页删除快捷入口并重排 done（2026-12-17）**：`renderOverview` 去掉「快捷入口」面板（入口已由页头「新建从站」+ 各面板页眉跳转覆盖，无损失），剩余三块重排为「驱动运行表整宽 + `.overview-pair` 等高两栏（实时质量 / 运行事件）」，≤1180px 退化单列。演示实机与 151 设备/850 点规模实机 CDP 六档视口复测：两栏 186/186 等高、bottom 齐平、`gapBelowPair: 0`、无横向溢出、console error 0；空态注入后仍等高不塌陷。`web_e2e` 加 3 条守卫（含「不得再出现快捷入口」）并已逐一反证。`just gate` **EXIT=0**。详见 `decisions.md` D100 与 `verification.md` 同名记录。<br>↓ 上一条：<br>**D99 实时页单设备化 done（2026-12-17）**：取消「全部设备」聚合视图，左栏为唯一浏览入口并默认选中第一台有匹配点位的设备；设备数 ≥10 时左栏加设备搜索；点位搜索优先匹配裸变量名；删除分组表头与跨设备分页，分页按本设备计数。实机 151 设备/850 点 + 演示 2 设备双实例 CDP **23/23**（含 500 点宽设备 3 页翻页、rail 空态可恢复、SSE 就地更新、写值弹窗）。详见 `decisions.md` D99 与 `verification.md` 同名记录。<br>↓ 上一条：<br>↓ 上一条：**D98 实时页改版 + 4 位小数 done（2026-12-17）**：`/live` 改为左设备栏 + 右实时表（复用 `grid side-main`），每页 100 点、表体 560px 内滚动 + 表头吸顶，实时值统一 4 位小数；期间发现并修回被重写误删的 `updateValueCells`/`updateDeviceValueCells`，并在 `web_e2e` 加符号守卫。实机 CDP **33/33**、注入探针 `errs=[]`。详见 `decisions.md` D98 与 `verification.md` 同名记录。<br>↓ 上一条：**D97 绑定型投影地址回填 done（2026-12-17）**：`resolved.projected_points` 对 Modbus/IEC104/IEC101/OPC UA 回填编译后的 `address`/`type`，`pointer` 指回 `/devices/{id}/variables/{var}`；前端 `mappingInfo()` 优先显示后端地址。实机 CDP 三面 12/12 检查通过（每面 8 行地址/类型/pointer 齐全）。详见 `decisions.md` D97 与 `verification.md` 同名记录。<br>↓ 上一条：**D96 单面驱动开关修复 done（2026-12-17）**：`PATCH /api/v1/config/drivers/{id}` 改为单面启停（`set_driver_enabled`），不再 `apply_model` 整厂重建；OPC UA / IEC104 accept 任务迁到私有 runtime，`stop()` 等 server 发布端口后再取消，冷启动开关不再 409/500。回归 `tests/toggle_matrix.rs` 4 例（修复前全红）+ `reload_cycle` 5 + `config_crud_e2e` 18 + `instances_api` 8 全绿；`just gate` EXIT=0。详见 `decisions.md` D96 与 `verification.md` 同名记录。<br>↓ 上一条：**D95 同端口 reload 竞态修复 done（2026-12-17）**：`stop()` 必须等端口真正释放才返回（OPC UA/IEC104 等 accept 任务 drop listener；S7/PMU/MELSEC/FINS/DLMS 等 runtime drop 线程结束），`start_driver_set` 中途失败先停已启动的面，单面生命周期失败回写 registry（不再谎报 running）。回归 `tests/reload_cycle.rs` 5 例 + `driver_shutdown` 3 例单测；演示进程 50 次 reload soak 通过。详见 `decisions.md` D95 与 `verification.md` 同名记录。<br>↓ 上一条：**M7 控制台视觉稿落地 done（2026-12-17）**：按已批准视觉稿 `docs/designs/2026-12-17-console-ui-mockup.html` 重构内嵌零构建控制台（总览/设备/类型/驱动/实时/配置事件）；脚本下拉按本类型置顶并标 `★`，未关联脚本给 `data-script-warning`。修复浏览器验收发现的真实缺陷：CSP 内联样式、设备详情 SSE 增量刷新、`dataTable` 表头拆字、映射表 9 列字段截断、串口字段重复、变量高级字段保存丢失、克隆自动地址重分配、`modbus-rtu` 协议名归一化、窄屏溢出。Chromium CDP 验收 **63/63 + 68/68**，CSP 0 违规；五档视口无页面级横向溢出。 |<br>↓ 上一条：**D95 同端口 reload 竞态修复 done（2026-12-17）**：`stop()` 必须等端口真正释放才返回（OPC UA/IEC104 等 accept 任务 drop listener；S7/PMU/MELSEC/FINS/DLMS 等 runtime drop 线程结束），`start_driver_set` 中途失败先停已启动的面，单面生命周期失败回写 registry（不再谎报 running）。回归 `tests/reload_cycle.rs` 5 例 + `driver_shutdown` 3 例单测；演示进程 50 次 reload soak 通过。详见 `decisions.md` D95 与 `verification.md` 同名记录。<br>↓ 上一条：**M7 控制台视觉稿落地 done（2026-12-17）**：按已批准视觉稿 `docs/designs/2026-12-17-console-ui-mockup.html` 重构内嵌零构建控制台（总览/设备/类型/驱动/实时/配置事件）；脚本下拉按本类型置顶并标 `★`，未关联脚本给 `data-script-warning`。修复浏览器验收发现的真实缺陷：CSP 内联样式、设备详情 SSE 增量刷新、`dataTable` 表头拆字、映射表 9 列字段截断、串口字段重复、变量高级字段保存丢失、克隆自动地址重分配、`modbus-rtu` 协议名归一化、窄屏溢出。Chromium CDP 验收 **63/63 + 68/68**，CSP 0 违规；五档视口无页面级横向溢出。 |
| 下一个动作 | **M8 部分完成（2026-12-18；T8.1/T8.4 done，T8.2/T8.3/T8.6 pending）**：T8.1 已完成（D106：tracing sink，info 抑制第三方 info、debug 打开依赖日志，text/json 写 stderr）；T8.2 其余 9 个协议从站的 100K 量级压测（P1：S7/EIP/MELSEC/FINS/DLMS/PMU/IEC101/PPI/DLT645 只有 e2e，无容量结论），其中 **Modbus 100K 点档被 T8.6 阻塞**；T8.3 OPC UA 订阅 ~6% 速率差额归因（P2）；**T8.4 已完成（D105：固定开销 68.25→14.4 us/设备·轮，10 轮/秒三档均达标）**。**T8.5（P3，未排期）已立项：Lua 因果设备分片多 worker 的设计与红线（默认仍单线程，见 implementation-plan.md §13 T8.5）；T8.6（P1）已立项：Modbus 地址表构建超线性，修好并回补容量档。** 工具箱入口：`scripts/capacity-bench/`。见 `implementation-plan.md` §13。<br>↓ 旧条目：<br>Phase 2 候选：Lua 在线编辑、日志 SSE、degraded 查询、按驱动增量应用、模板库管理（T7.8，未立项） |
| 阻塞 | **T8.6（P1，pending）阻塞 T8.2 的 Modbus 100K 点档**：`ModbusMap::build` 每点 sort + 线性扫，实测 25,000 点加载 >900s 未返回，100K 点按指数外推不可用；其余无。 |
| 最近代码提交 | M7：`c23d97c` 设计批准 + D89–D94（T7.0）、`95a5564` C1+C5（T7.1）、`b51b997` C2+C3+C6（T7.2）、`9567551` C4+C7（T7.3）、`8361993` 配置 CRUD + 内嵌控制台（T7.4–T7.6）、`5eb681a` M7 收口与全量门禁、`8ac3848` 总览计数、`6198327` 地址耗尽 422、`6781b83` 契约缺口 + 浏览器验收、`44b944f` 控制台视觉稿落地。M6-B：`0c54436` M5 示例 + D84；`093d0bc` 边界补测 + D82/D83；`3a286be` REST T6.2；`6a3bc3d` EIP T6.13；`0821b68` S7 `cpu_state` + T6.12；`3955ab7` IEC104 非数值映射 + SQ。M6-A：`346647b`、`6ee63fb`。M5：`376ffad` IEC101、`8203a25` PMU、`d41fa61` S7、`7ea0d26` EIP、`f0dc3f4` MELSEC、`1210f9a` FINS、`2781328` DLMS、`981dc64` RTU、`52eead5` migration、`6a8afb2` type library |
| 门禁 | **D107（2026-12-17）**：守卫测试 + 协议复跑；`just gate` **EXIT=0**（49 目标 **309 passed / 0 failed / 1 ignored**，含 device_index_consistency 4、ctx_reuse 3、logging_e2e 3）；release 复跑 Modbus 100K 0.042ms/23.7K req/s、OPC UA 100K 就绪 1.05s/全扫 399,948/热批 521,859 reads/s；IEC104 100K GI **已验证：100,000 对象 / 2086 I 帧 / best 27.987ms / 3,573,096 obj/s（容量探针 ignored）**。<br>↓ 上一条：<br>**D106（2026-12-17）**：T8.1 tracing sink；`just gate` **EXIT=0**；`just gate-full` **EXIT=0**（112 目标 845 passed / 0 failed，full 档 `--lib` 241 passed）；新增 logging 单测 7 + logging_e2e 3；info 下畸形 OPC UA 帧只出库层 ERROR、不出 INFO；debug 出 OPC UA info/debug；run_smoke 捕获 opcua_crypto WARN。<br>↓ 上一条：<br>**D105（2026-12-17）**：T8.4 实施；`just gate` **EXIT=0**；`just gate-full` **EXIT=0**（110 目标 818 passed / 0 failed，full 档 `--lib` 234 passed）；新增 `ctx_reuse` **2 passed** + `script_writes` **3 passed**；120s 高刷 soak 9.972–10.080 轮/秒、RSS 恒 304MB、0 脚本失败；目标档 120s soak 0.998–1.000 轮/秒、CPU 平均 104.3 ms/轮、RSS 平台 293MB。<br>↓ 上一条：<br>**D103（2026-12-17，纯文档/口径订正）**：无代码改动；`just gate` **EXIT=0**（45 个测试目标 289 passed / 0 failed，与 D102 基线一致）；`simulator check` 对三份压测夹具（1000x100 目标档 / 1000x100 压力档 / 200x100 空回调对照）均 ok。<br>↓ 上一条：<br>**D102（2026-12-17）**：`cargo test -j 2 --release -p simulator --features opcua --test opcua_subscription_limits` **1 passed**（修复前 0/1200，修复后 1.22s）；`cargo test -j 2 -p simulator --no-default-features --features rest --no-run` 通过；`just gate` **EXIT=0**（289 passed / 0 failed）；`just gate-full` **EXIT=0**（108 目标 813 passed / 0 failed / 0 ignored）；release 10 分钟 100K 订阅：~93,937 notif/s、server CPU 37.4–40.2%、RSS 恒 594MB、client RSS 38MB、无泄漏。<br>↓ 上一条：<br>**D101（2026-12-17）**：`just gate` **EXIT=0**；`just gate-full` **EXIT=0**（107 个测试目标合计 812 passed）；新增 `snapshot_share` 2 + `modbus_range` 1 + `snapshot_shared` 2 全绿；关键回归 `modbus_e2e` 3 / `iec104_e2e` 8 / `iec104_flow` 10 / `opcua_e2e` 3 / `eip_io`+`eip_rebuild`+`eip_types` 4 全绿；release 基准：内核 100K@10ms 0.999×、OPC UA 100K 就绪 1.38s + 批读 415K–546K/s、IEC104 GI 1.43M obj/s + 自发 491K obj/s、Modbus 100K 23,675 req/s。<br>↓ 上一条：<br>**D100（2026-12-17）**：`just gate` **EXIT=0**（fmt / clippy `-D warnings` / workspace tests / web-test 13 / schema-check ok）；`cargo test -j 2 -p simulator --test web_e2e` **1 passed**（新增 `.overview-pair` CSS 守卫、`overview-pair` JS 守卫、`app.js` 禁止「快捷入口」，三条均已反证会 FAILED）；Chromium CDP 双实例（28080 demo 2 设备 / 28098 bench 151 设备 850 点）六档视口两栏等高对齐、空态不塌陷、`overflowX: false`、console error `none`；`/assets/app.{js,css}` 与磁盘 `diff` 一致。<br>↓ 上一条：<br>**D99（2026-12-17）**：`just gate` **EXIT=0**；`web_e2e` **1 passed**（`liveSelectedDevice` 符号守卫已入清单）；规模实机 Chromium CDP **23 passed / 0 failed**（rail 过滤/空态恢复/单设备分页/无跨设备泄漏/SSE 就地更新），演示实机确认「全部设备」不再出现且写值弹窗可开。<br>↓ 上一条：<br>↓ 上一条：**D98（2026-12-17）**：`just gate` **EXIT=0**；`web_e2e` **1 passed**（新增 8 个必需符号/样式守卫，已双向验证：移除 `function updateValueCells` 立即 FAILED、恢复即通过）；演示实机 Chromium CDP **33 passed / 0 failed**（分栏 14 + 设备选择 4 + 过滤 3 + SSE 2 + 500 点分页 8，console error 0）；`EventSource` 注入探针 40 帧 `errs=[]`、告警条 hidden、DOM 与最新帧一致。<br>↓ 上一条：<br>↓ 上一条：**D97（2026-12-17）**：`just gate` **EXIT=0**；`config_crud_e2e` **18 passed**（含绑定型地址逐字断言 + 契约夹具 `mb1/projected_point` 路径）；`web_e2e` 3 passed、`disabled_projection` 1 passed；演示实机 Chromium CDP **12/12**（`modbus_gw1`/`iec104_main`/`opcua_main` 各 8 行，地址/类型/pointer 非空，console error 0）。<br>↓ 上一条：<br>↓ 上一条：**D96（2026-12-17）**：`cargo test -j 2 -p simulator --test toggle_matrix` **4 passed / 0 failed**（冷启动 3 面 × 3 轮开关 + 冷 enable→立即 disable + 生命周期端点 + 拒绝回滚；修复前 4 例全红）；`--test reload_cycle` **5 passed**、`--test config_crud_e2e` **18 passed**、`--test instances_api` **8 passed**；`just gate` **EXIT=0**（fmt / clippy -D warnings / workspace tests / web-test 13 / schema-check）。<br>↓ 上一条：**D95（2026-12-17）**：三档编译（minimal/default/full）无 error 无 warning；`cargo test -j 2 -p simulator --lib driver_shutdown` **3 passed**；`--test reload_cycle` **5 passed**（修复前 3 例红，逐字复现现场错误）；`just gate` **EXIT=0**；`just gate-full` **EXIT=0**（101 个测试目标 **796 passed / 0 failed / 0 ignored**，full 档 `--lib` **234 passed**）；演示进程 OPC UA `POST /api/v1/drivers/opcua_main/reload` ×50：1 次可重试 409（仅进程启动后首次，冷 poll 不可取消）+ 49 次 200，avg 0.212 s，最终 `ready: true` 全 running。<br>↓ 上一条：**M7 控制台视觉稿落地（2026-12-17）**：`just gate` **EXIT=0**；`just gate-full` **EXIT=0**（gate + m3/m4/m5/m6a/m6b/m7/s7ppi/dlt645/examples e2e + feature-matrix）；full 档 `--lib` **231 passed / 0 failed**；`web_e2e` **1 passed**；`node --check crates/simulator/web/app.js` 通过；Chromium headless + CDP **63/63 + 68/68**，CSP 违规 0、非预期 console error 0；1440/1024/900/860/560 五档视口无页面级横向溢出。 |<br>↓ 上一条：**D95（2026-12-17）**：三档编译（minimal/default/full）无 error 无 warning；`cargo test -j 2 -p simulator --lib driver_shutdown` **3 passed**；`--test reload_cycle` **5 passed**（修复前 3 例红，逐字复现现场错误）；`just gate` **EXIT=0**；`just gate-full` **EXIT=0**（101 个测试目标 **796 passed / 0 failed / 0 ignored**，full 档 `--lib` **234 passed**）；演示进程 OPC UA `POST /api/v1/drivers/opcua_main/reload` ×50：1 次可重试 409（仅进程启动后首次，冷 poll 不可取消）+ 49 次 200，avg 0.212 s，最终 `ready: true` 全 running。<br>↓ 上一条：**M7 控制台视觉稿落地（2026-12-17）**：`just gate` **EXIT=0**；`just gate-full` **EXIT=0**（gate + m3/m4/m5/m6a/m6b/m7/s7ppi/dlt645/examples e2e + feature-matrix）；full 档 `--lib` **231 passed / 0 failed**；`web_e2e` **1 passed**；`node --check crates/simulator/web/app.js` 通过；Chromium headless + CDP **63/63 + 68/68**，CSP 违规 0、非预期 console error 0；1440/1024/900/860/560 五档视口无页面级横向溢出。 |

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
