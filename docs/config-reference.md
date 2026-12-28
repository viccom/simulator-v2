# simulator-v2 配置参考

> 面向写 `plant.yaml`、设备类型模板和迁移脚本的人。Schema 是最终权威：
> `schema/plant.schema.yaml`；本文解释字段意图与常见组合。

## 1. 顶层结构

```yaml
version: 1
plant: { id: demo, name: Demo }
simulation: { tick_ms: 100, clock: real, seed: 1 }
scripts_root: scripts
types_root: types
rest: { enabled: true, bind: "127.0.0.1:8080" }
log: { level: info, format: text }
device_types: { ... }
devices: [ ... ]
drivers: { ... }
```

- `version` 只支持 `1`（pre-release）。
- `simulation.clock`：`real` 按墙钟推进；`virtual` 每个 tick 固定推进 `tick_ms`（确定性测试）。
- `simulation.seed`：根种子；随机源按 FNV-1a 派生设备/变量流（D18）。
- `scripts_root`/`types_root`：相对**配置文件所在目录**；不得是绝对路径、不得含 `..`，
  规范化后必须仍位于 plant 文件目录内，指向目录外的符号链接也会被拒绝（D94/C6）。
- `rest.enabled: false` 关闭 REST；禁止用 `bind: "off"` 魔法（D26）。
- `rest.enable_web`：控制台静态页开关（D90 已激活）。`false` 时 `/`、`/assets/*` 返回 404，API 照常；关闭 REST 用 `rest.enabled: false`。
- `rest.console_dir`：可选外置控制台目录（`index.html` + `assets/app.js|app.css|generation.js`）。
  配置后从该目录**现读**（改前端无需重编 Rust），缺失文件 404、不回落内嵌；相对路径按 plant
  文件所在目录解析。缺省（不设）使用 `include_str!` 内嵌控制台（D128）。
- `log.level`：`trace` / `debug` / `info` / `warn` / `error`，默认 `info`。`info` 会显示
  `simulator` / `sim_core` / `sim_lua` 的 info 记录，但**抑制第三方库的 info**（保留其
  warn/error），避免默认打开 async-opcua 等库的生命周期噪声；`debug`/`trace` 会打开完整依赖日志。
- `log.format`：`text` / `json`，默认 `text`。JSON 每条日志一行输出到 **stderr**；
  `[simulator] ...` 的启动/ready/shutdown 行仍留在 stdout，供脚本和测试读取。
  `log.level`/`log.format` 改动需要重启（配置应用时归入 `restart_reasons`）。
- `log.ring_buffer_capacity`：内存结构化日志环容量，默认 `2000`，范围 `1..=100000`。
  只保留最近快照，进程重启清空，不落盘；报文 trace 也占用同一环容量。改动需要重启。

## 2. Device 与 Variable

```yaml
device_types:
  water_meter:
    description: 水表
    default_script: water_meter.lua
    variables:
      - id: flow_m3h
        type: f32
        kind: measurement
        access: R
        owner: source
        unit: "m3/h"
        range: [0, 10]
        source: { sine: { amplitude: 1.5, period_s: 30, offset: 3 } }
        bindings:
          modbus: { kind: holding_register, address: 0, type: f32, byte_order: ab_cd }
          opcua: {}
          iec104: {}

devices:
  - id: wm1
    type: water_meter
    bindings:
      modbus: { unit_id: 1 }
      iec104: { ca: 1, ioa_base: 1 }
```

- `type` 指向 `device_types` 的键；`device_types` 内联在 plant 中，`types/` 只是模板库（D29）。
- 变量 `id` 在设备内唯一；`group` 只是可选分组，不引入 61850 层级。
- `owner/access` 矩阵（D9）：
  - `source` → `R`，必须写 `source`；
  - `script` → `R`，不能写 `source`；
  - `client` → `RW`，可写 `default`。
- `kind`：`measurement/status/control/setpoint/configuration/diagnostic`。
- `type`：`bool/i16/u16/i32/u32/i64/u64/f32/f64/string/bytes/timestamp`。
- `interval_ms` 只对 `owner: source` 有意义，合法范围 `10..=60000`；实际间隔向上取整到设备 tick，
  缺省即设备 `tick_ms`。注意混用不同 `tick_ms` 的设备时，慢设备**第一次**源刷新会晚一个环路步
  （之后逐拍精确），机制见 `architecture.md` §5.3。
- 设备级 `tick_ms` 覆盖全局 tick；Lua `on_tick` 周期同设备 tick。

### 2.1 绑定合并

`bindings` 按 `device_type → device → variable` 深合并（D20）：对象递归、标量/数组替换、
`null` 删除继承键。`unit_id` 只能出现在设备级 `bindings.modbus`（D22）。

### 2.2 Modbus

- 变量级支持 `kind`（`coil/discrete_input/holding_register/input_register`）、
  `address`、`type`、`byte_order`、`scale/offset`。
- 设备/类型级可用 `blocks: { holding_register: { base, size } }`；变量 `address` 相对
  `base`，没有 block 时是绝对地址。
- 32 位类型 `i32/u32/f32` 占两个寄存器；`byte_order: ab_cd|cd_ab|ba_dc|dc_ba`。
- 地址冲突按 `(driver, unit, kind, address)` 拒绝。
- Modbus 是协议族：`drivers.<id>.options.transport: tcp|rtu`（D56）；RTU 的 `bind` 是
  串口路径，参数 `baud/data_bits/stop_bits/parity` 在 `options`。

### 2.3 IEC104 / IEC101

- 设备级：`bindings.iec104.ca`、`ioa_base`；变量级：`ioa`、`asdu_type`、`access`。
- 缺省 CA=1，缺省 IOA 从 1 按声明顺序自动分配；`(ca, ioa)` 冲突拒绝。
- 支持 TI：`m_sp_na_1(1)`、`m_dp_na_1(3)`、`m_st_na_1(5)`、`m_bo_na_1(7)`、
  `m_me_na_1(9)`、`m_me_nb_1(11)`、`m_me_nc_1(13)`；缺省 bool→1，数值→13，
  `bytes`→7（小端零扩展到 32 位 BSI；超过 4 字节发 0 并置 QDS `IV`，不截断）。
- `m_dp_na_1` 绑定接受 `bool`（0/1）或 `u16`（原始 DPI 0..3）；后者用于 v1/rs-iot
  兼容，`u16` 值按低两位上线。
- `string` / `timestamp` 在 104/101 上**加载期拒绝**：这两个协议没有字符串或独立时间值
  监视类型（`simulator check` 报错；时标只出现在 TI 30–40 的 CP56Time2a 里，本服务器未实现）。
- 监视方向自动做 **SQ 打包**（D78）：同 `(CA, TI)` 且 IOA 连续的点合成一帧，`VSQ=0x80|N`，
  只写首个 IOA；单点仍 SQ=0，IOA 有缺口就拆帧。总召与变化上送共用该规则，无需配置。
- 101 用独立 `bindings.iec101` 地址空间（1 字节 CA、独立 IOA）；串口参数在驱动
  `options`（`baud/data_bits/stop_bits/parity/link_addr`）。
- **链路监督**（104 与 101 共用同一套键，T6.3/D69）：`options` 里的
  `t1_ms` / `t2_ms` / `t3_ms` / `k` / `w`，默认 15000 / 10000 / 20000 / 12 / 8
  （与 v1 的秒制默认值等值）。语义：

  | 键 | 含义 |
  |---|---|
  | `k` | 在途未确认 I 帧上限。发送侧每写一批都过这个门，满了就停在该连接自己的队列上 |
  | `w` | 收到 `w` 个 I 帧立即回 S 帧确认；不足则最迟 `t2` 后回 |
  | `t1_ms` | 窗口保持满的上限。超过即**断开该 master**（其他连接不受影响）；也是 TESTFR 应答等待 |
  | `t2_ms` | 延迟确认上限 |
  | `t3_ms` | 入向静默该久则**主动发 TESTFR ACT**；只有 TESTFR CON 算作应答 |

  校验在 `simulator check` 阶段完成，规则 `t2_ms < t1_ms < t3_ms`、`k >= 1`、
  `w <= floor(2k/3)`（k=0 会把发送门在出生时锁死；w 太大则我方确认永远追不上对端发送窗口）。
  这五项属协议栈参数，改动一律 `restart-required`。
  从 v1 迁移时 `iec104.timing` 块（秒制、嵌套）会被展平并换算成毫秒
  （`tests/migration.rs::iec104_timing_seconds_become_millisecond_options`）。
- **未识别 TI 回 `COT 44|P/N`，非本实例映射的 CA 回 `COT 46|P/N`**（与 101 面同形态，D72）。
  其余负确认（只读点、未映射 IOA、类型不匹配、未定义 DCS|RCS）仍是 `COT 7|P/N`。

### 2.3b OPC UA 端点安全（T6.11/D73）

`drivers.<id>.options` 的 OPC UA 安全键（改动一律 `restart-required`）：

| 键 | 默认 | 说明 |
|---|---|---|
| `security_policies` | `[none]` | `none` / `basic128rsa15` / `basic256` / `basic256sha256`，可多条、按声明顺序展开成端点；禁止空列表与重复项 |
| `anonymous` | `true` | 是否提供 anonymous 身份 token |
| `users` | 无 | `[{username, password}]`，用户名不可重复 |
| `certificate` / `private_key` | 无 | 必须成对给出且文件必须存在；缺省时服务端自动生成自签样例密钥对 |
| `trust_client_certs` | `false` | 自动信任任意客户端证书，**仅测试/开发用** |

规则（`simulator check` 阶段拒绝，不是启动后降级）：

- `users` 与「只有 `none`」互斥——口令会在 NoSecurity 通道上明文过线（继承 v1 的 H4 门禁）。
- `anonymous: false` 且 `users` 为空 → 没有任何可用身份，拒绝。
- secured 策略一律 `SignAndEncrypt`（不提供「只签名」这种容易误配的模式）。

```yaml
drivers:
  ua_secure:
    protocol: opcua
    bind: "0.0.0.0:4840"
    devices: [tank2]
    options:
      security_policies: [basic256sha256]
      anonymous: false
      users:
        - { username: simuser, password: change-me }   # 测试/开发占位，勿用于生产
      trust_client_certs: true
```

同一协议可以开多个实例（各自的地址空间与身份），但**同一设备只能属于其中一个**
（M4 的重叠规则按 protocol 面判定）。每个实例使用独立的 pki 目录（D74）。

订阅：每个变量都注册了 read callback，async-opcua 会把它装成 monitored item 的
采样源，因此 subscription/monitored item 直接读到活的模型，无需额外配置（D75）。

### 2.4 S7comm

`drivers.<id>.options.mappings` 是 `point` / `area` / `db` / `byte` / `bit` / `type` 列表，
点引用统一为 `device.variable`。

- `type` 是**线级**类型，可与模型类型不同：`u8` / `i8` 各占 1 字节（模型没有 8 位类型，
  读回时 `i8` 会符号扩展），`bool` 必须带 `bit`，其余按宽度（u16/int 2、u32/dword/real 4）。
- 其余驱动选项：

| 键 | 默认 | 语义 |
|---|---|---|
| `cpu_state` | `run` |  advertised CPU 运行态，经 `get_plc_status`（SZL 0x0424）上报；客户端的 `0x29`/`0x28` 可在运行期改它 |
| `max_connections` | 16 | 超限的连接在握手阶段被关闭；释放后重新接受 |
| `idle_timeout_s` | 300 | 静默连接（握手或请求间无入向字节）在超时后关闭 |

- **TIMER / COUNTER 区不在映射表里**（`area` 只有 `db/mk/pe/pa`，与 v1 相同）：它们用元素
  索引寻址而非字节.位，且没有模型侧值可投影。这两个区仍**可从客户端读写**（vendored store
  的裸存储，`T5` 不会 alias `T0`），只是不由模型驱动。见 D79。

### 2.4b S7-200 PPI（`protocol: s7ppi`，串口）

S7-200 全系列**不说** §2.4 的 S7comm/TCP：它只有 RS-485 编程口，讲 PPI。区码表也不同
（`AI`/`AQ` 模拟量、`V` 变量存储区、`SM` 特殊存储器在 S7comm 里没有对应物），所以
`s7ppi` 是**独立协议**而不是 `s7` 的一个 transport——给 `s7` 写 `transport: rtu` 会被
`check` 拒绝，反之亦然（`feature_gates.rs` 双向钉住）。

`drivers.<id>.options.mappings` 是 `point` / `area` / `byte` / `bit` / `type` 列表，
`bind` 是串口设备路径（`/dev/ttyUSB2`、`COM4`），**必填**（无表 = 无处可投影）。

| `area` | 线码 | 单位 | `type` | S7-200 窗口（`check` 强制） |
|---|---|---|---|---|
| `ai` | 0x06 | 16 位字 | `i16`/`u16` | `byte` 0..=63（AIW0–AIW62，32 通道） |
| `aq` | 0x07 | 16 位字 | `i16`/`u16` | `byte` 0..=31（AQW0–AQW30，16 通道） |
| `c` / `t` | 0x1E / 0x1F | **元素索引**，各占 2 字节 | `i16`/`u16` | `byte` 0..=255 个元素 |
| `v` | 0x84（线上当 DB1） | 字节 | 全部 | 0..=65535 |
| `sm` / `s` | 0x05 / 0x03 | 字节 / 位 | 全部 | `sm` 0..=549、`s` 0..=7 |
| `i` / `q` / `m` | 0x81 / 0x82 / 0x83 | 字节 / 位 | 全部 | 0..=31 |

规则（全部在 `simulator check` 阶段生效，不留到运行时）：

- `ai`/`aq`/`c`/`t` **只接受 16 位字**：往模拟量区映射 `u8`/`f32` 直接拒绝。
- `bool` 必须带 `bit: 0..=7`，非 `bool` 不得带 `bit`。
- 同一 `area` 内地址**不得重叠**；`c`/`t` 的 `byte` 是元素号，实际占线级
  `2*byte .. 2*byte+2`，重叠判定按换算后的字节算。
- 越界按**整字段**判定：`sm` 上 `byte: 549, type: u16` 会因跨过 549 边界被拒。
- 点缺失（模型里没有 `device.variable`）不是加载错误：读 0 并按点告警一次，
  与 §2.4 同规则（REST CRUD 可能在运行期增删点）。

其余驱动选项：

| 键 | 默认 | 语义 |
|---|---|---|
| `station` | 2 | 本从站地址，只有 DA 等于它的帧才被应答；127 被拒（保留/广播值，从站不能冒充整条总线）。改它必须同步改客户端的 `station` |
| `push_ms` | 200（下限 10） | 模型 → 影像的扫描节拍；也是 worker 检查停止标志的间隔 |
| `baud` / `data_bits` / `stop_bits` / `parity` | 9600 / 8 / 1 / **even** | 串口链路。缺省即 PPI 规定的 **8E1**（与 101 一样是协议缺省，Modbus RTU 才是 8N1）；`baud` 走全局白名单，PPI 常用 9600/19200/38400/115200 都在内 |

行为契约（`s7ppi_e2e` / `s7ppi_interop` 逐条钉住）：

- **一次交换三步**：收到 SD2 请求先回单字符 `E5`，master 再发 SD1 轮询（`0x5C`），
  从站才用 SD2（控制字节 `0x08`）交答案。未寻址到自己的帧、以及没有缓存应答的轮询，
  一律**静默**——抢总线会破坏同一网络上的其他节点。
- **重复轮询重发同一 PDU**：master 丢了第一次应答时会以 `0x7C`（FCB 置位）再问一次，
  从站必须把**同一份** PDU 原样重发。
- 只支持单 master / 单从站：**不做令牌环、不做 PPI over TCP、不实现 SD3 服务帧**
  （SD3 只解码、不应答，见 `s7ppi/ppi.rs` 模块注释）。
- 每请求**一个 item**：多 item 读会被拒（回 S7 错误对）而不是只答第一项——静默丢项比
  报错更危险。S7-200 在 PPI 上本来也只协商 1 job/PDU。
- 应答的 transport size 描述**从站发什么**，不是回显请求：字节读与字读都回 `0x04`
  （按位计数），位读回 `0x03`。回显 `0x02`/`0x01` 会被两个参考客户端判为协议错误
  （`docs/verification.md` T3.1c 的变异表记录了这条怎么被抓到）。
- 未映射区/越界读回**条目级**错误码 `0x0A`（PDU 本身仍 OK），与真机一致；
  未知服务回错误对但**照走 E5→轮询**节奏。
- 写路径：先落影像，再经统一 `WriteSource::Protocol` 推给模型；模型拒绝（owner/access）
  时不改写模型，下一拍扫描把影像纠正回来——**模型始终是唯一真相**。

诚实边界：pty 不承载校验位，所以 8E1 在虚拟线上只是**配置与成帧层面**的正确；
真实的 RS-485 时序、碰撞与电气兼容仍需硬件（rs-iot 侧 TODO T3.1c 的剩余部分）。

### 2.4c DL/T 645-2007（`protocol: dlt645`，TCP 缺省 / 串口可选）

中国电能表集抄规约，与 §2.4b 的 PPI 一样是**独立协议**，但 645 有两个传输面：

- **TCP 包装**（缺省）：`bind` 是 `host:port`，示例端口 2404（rs-iot `dlt645Client`
  的缺省端口）；
- **串口**：`options.transport: rtu` 且 `bind` 是设备路径，链路缺省 **2400 8E1**
  （DL/T 645-2007 的标准缺省，与 Modbus RTU 的 8N1 不同）。

`drivers.<id>.options`：

| 键 | 默认 | 语义 |
|---|---|---|
| `station` | `"000000000001"` | 表地址，1..=12 位十进制数字串（左补 0 为 12 位 BCD）。只有地址域等于它的帧才被应答 |
| `password` | `"00000000"` | 写密码 `PA P0 P1 P2`，8 位十六进制。写帧携带的密码与它不等 → `D4 ERR=0x04` |
| `max_connections` | 50 | TCP 面的最大并发连接数 |
| `mappings` | **必填** | `point` / `di` 列表：`point` 是 `device.variable`，`di` 是附录 A 单数据项的 8 位十六进制规范串 `DI3 DI2 DI1 DI0`（如 `00010000` 正向有功总电能、`02010100` A 相电压、`04000402` 表号、`04000103` 最大需量周期）。DI 必须在支持表内且不得重复，否则 `check` 拒绝 |

支持的数据标识族（镜像 rs-iot `dlt645Client`）：电能量（含费率/结算日/组合/关联能量、
5 字节 4 位小数）、最大需量及发生时间（`str` 形如 `"12.3456,2612161930"`）、电压/电流/
功率/功率因数/频率、扩展变量（`02 80 00 xx`）、参变量（BCD 数字串 3/4/5/6/7 字节、
ASCII 4/6/10/16/32 字节、可写 BCD 1/2/3 字节）。**FF 数据块、0x12 后续帧、广播校时/
冻结与 1997 版均不实现。**

行为契约（`dlt645_e2e` 与 rs-iot 跨仓 `dlt645_sim_e2e` 逐条钉住）：

- 读请求 `C=0x11`：正常回 `0x91`（DI 线序回显 + 值字节），未映射/未知/长度错回
  `0xD1 ERR=0x02`；数据域每字节 `+0x33`，CS 从第一个 `68` 累加到数据域末尾。
- 写请求 `C=0x14`：数据域为线序 DI + 密码 4B + 操作者 4B + 值字节；成功回 `0x94`
  空数据域。密码错、只读 DI、模型拒绝（owner/access）→ `0xD4 ERR=0x04`；
  未映射/长度错 → `0xD4 ERR=0x02`。
- **未寻址到本站的帧与未知控制码一律静默**（共享总线，抢答会破坏同网其他节点）；
  坏校验码/坏结束符的候选帧被丢弃后继续重同步。
- 写入经统一 `WriteSource::Protocol` 推给模型并等待 ack；**模型是唯一真相**。

诚实边界：TCP 面验证完整帧交换；串口面在 `socat` pty 上只验证配置与帧层，
pty 不承载校验位，真实 RS-485 的位时序与电气仍需硬件。

### 2.5 EtherNet/IP

`drivers.<id>.options.tags` 是 `point` / `tag` / `type` 列表（显式报文面）；Class 1 面用
`assemblies` + `assembly_points`（`point` / `assembly` / `offset` / 可选 `bit` / `type`）。

- `type` 是 CIP 原子类型，11 种全部经第三方客户端断言过：
  `bool` / `sint` / `int` / `dint` / `lint` / `usint` / `uint` / `udint` / `ulint` /
  `real` / `lreal`（`eip_types`）。模型没有 8/64 位整数时用最近的模型类型，
  **映射类型决定线级宽度与符号**。
- `run_idle_header`（默认 `true`）：适配器是否期待 O→T 帧带 32 位 run/idle 头。
  它只影响 Class 1 的线级解码（`eip_io` 两例：true/false 各自成立），不会把头泄漏进
  assembly 数据；T→O 方向按 Generic Ethernet Module profile 永远不带头。
- `io_tcp_bind` 与 `io_udp_bind` **必须同时给**才会启动 Class 1 面（库的两种 server
  各自绑定一个 socket）；显式报文面用驱动顶层 `bind`，两个面独立端口。
- 重复 tag / assembly 重叠 / 点重复在 `simulator check` 阶段拒绝；重建（rebuild）后
  两面都以新表为准，被清空的映射不会留下旧字节（`eip_rebuild`）。

### 2.6 其他协议

OPC UA 暴露所选设备的全部变量；PMU/MELSEC/FINS/DLMS 的通道/映射表在
`drivers.<id>.options`（`channels` / `objects`）。详细键见 `docs/status.md`
的协议实现记录与各 driver 模块注释。

## 3. 内置源

`source` 必须且只能有 `constant/sine/random/ramp/step/expr` 之一。

| 源 | 字段 |
|---|---|
| `constant` | `value` |
| `sine` | `amplitude`、`period_s`、`offset`、可选 `phase` |
| `random` | `min`、`max`、可选 `seed` |
| `ramp` | `step`、`min`、`max`、可选 `initial` |
| `step` | `values`、可选 `hold_s` |
| `expr` | `expr` |

`expr` 兼容 v1：可用 `t`、`iteration`、`pi`、`e`，以及
`sin/cos/tan/sqrt/abs/ln/exp/floor/ceil/min/max/pow`。

```yaml
source: { expr: "50 + 50 * sin(t / 15)" }
```

点位之间的相关性不要塞进 expr；用 Lua。

## 4. Lua

每台设备一份脚本、一个 VM、一份独立 `ctx.state`（D2）。脚本只允许访问本设备变量。

```lua
function on_init(ctx) end
function on_tick(ctx, dt)
  local a = ctx:get("flow")
  ctx:set("total", (ctx.state.total or 0) + a * dt)
end
function on_write(ctx, tag, value) return true end
```

- 可用 `ctx:get/set/param/now/local_day_sec/set_quality`；禁止 `io/os/debug/package`；出站通讯只有 opt-in 的 `ctx.io`（§4.1）。
- `ctx:local_day_sec()` 返回本机本地时间当日秒数（机器时区），起点取进程启动墙钟，随后随仿真时钟推进；取不到时返回 `nil`。
- `on_write` 返回 `true` 接受；`false/nil` 拒绝。
- 连续失败达到 `fail_threshold`：设备 degraded，保持最后值并置 Bad，写拒绝；
  reload/restart 恢复。
- `params` 放实例差异（额定流量、面积等），不要复制修改脚本。

### 4.1 客户端通讯（`lua.io`，D124/D125）

默认关闭。开启后脚本可在 `on_init`/`on_tick` 内经 `ctx.io` 打开命名的 TCP/UDP/串口
**client** 连接。

完整 API、时序模型、可运行示例与故障排查见 [docs/lua-io.md](lua-io.md)。

```yaml
lua:
  io:
    enable: true
    timeout_ms: 200      # 单次 request/send/recv 的绝对 deadline（1–60000）
    idle_gap_ms: 20      # 收到首字节后判定帧结束的静默间隔（1–60000，运行时 ≤ timeout）
    max_connections: 8   # 每设备命名连接上限（1–64）
    allow: []            # 出站白名单；空 = 不限制
```

`device.lua.io` 可按设备覆盖（例如整厂关闭、单台设备开启）。字段：

| 字段 | 默认 | 说明 |
|---|---:|---|
| `enable` | false | 是否安装 `ctx.io` |
| `timeout_ms` | 200 | 绝对 deadline；也 cap `connect_timeout_ms` |
| `idle_gap_ms` | 20 | 首字节后的帧尾静默间隔 |
| `max_connections` | 8 | 每设备命名连接上限 |
| `allow` | `[]` | 空数组不限制；非空时含 `/` 的条目匹配串口路径，其余匹配 `host:port`，支持 `*`/`?` |

```lua
ctx.io.tcp("plc", { host = "127.0.0.1", port = 502, connect_timeout_ms = 500 })
ctx.io.udp("meter", { host = "127.0.0.1", port = 9000 })
ctx.io.serial("line", { path = "/dev/ttyUSB0", baud = 9600, data_bits = 8,
                        parity = "none", stop_bits = 1 })
local resp, err = ctx.io.request("plc", frame, 100, 20)   -- 失败返回 nil, err
ctx.io.send("plc", frame)
ctx.io.recv("plc", 100, 4096)
ctx.io.close("plc")
ctx.io.connections()
```

- 连接名 1–64 字节；连接存在 Rust 侧注册表（不进 `ctx.state`），热重载保留，
  `reset_state: true` 成功 reload 后关闭。
- `request`/`send` 失败即丢弃该连接，避免迟到回包被下一次请求误收；重连 = 再次同名构造。
- 串口 `open` 在 helper 线程执行，最多等 5s；坏驱动下该线程可能滞留，脚本应退避重连。

## 5. 设备类型库

`types/<type>/type.yaml` + `types/<type>/default.lua` 是模板，不是运行时加载源（D29）。
模板中的 `type.yaml` 形状就是 `device_types.<type>` 的值。

```bash
simulator new-device plant.yaml --type water_meter --id wm1
simulator new-device plant.yaml --type water_meter --id wm2 --copy-script
```

行为：

- 若 `device_types` 还没有该类型：复制模板；默认把 `default.lua` 复制为
  `scripts/<type>.lua`（共享脚本）并把 `default_script` 指向它。
- `--copy-script`：复制为 `scripts/<id>.lua`，设备 `script` 指向它（可独立修改）。
- 自动分配下一个空闲 Modbus `unit_id` 与 IEC104 `ca`（避免同类多设备地址冲突）。
- 新设备**不会**自动加入驱动的显式 `devices` 列表；驱动用 `"*"` 或手工追加。
- plant 会先写临时文件并完成 Model/Lua/Registry 校验，成功后才原子替换。
- 注意：该命令用 `serde_yaml` 重写文件，YAML 注释不会保留；建议先提交/备份。

内置类型：`water_meter`、`gas_meter`、`power_meter`、`env_sensor`、`pressure`、
`pump`、`valve`、`tank`。

## 6. 驱动实例

```yaml
drivers:
  modbus_gw1:
    protocol: modbus
    bind: "0.0.0.0:1502"
    devices: [wm1, wm2]        # 缺省 = 全部；可用 filter.types/groups
    options: { max_connections: 50 }
```

- `enabled: false` 关闭实例；不要写 `bind: "off"`。
- 同一设备在同一 `(protocol, transport)` 面最多属于一个实例（D23/D56）。
- `GET /api/v1/features` 只报告实际编入的驱动；未编入的协议启用时报 Unsupported。
- `POST /api/v1/config/reload` 重新读取当前配置文件；`PUT /api/v1/drivers/{id}` 只允许
  live 兼容变更，`bind/protocol/options/transport` 变更返回 `restart-required`。
- 协议栈参数（`bind`/`protocol`/`transport`/串口参数/`t1_ms`~`w`）改动一律
  `restart-required`；只有 `enabled`/`devices`/`filter` 这类投影选择是 live。
- **REST 产品面已补齐**（T6.2/D81，全部端点见 `docs/architecture.md` §7.3）：
  - `GET /api/v1/drivers` 与 `GET /api/v1/config/status` 同源；
  - `POST /api/v1/drivers/{id}/stop` 就地停单实例（不动邻居）；`start`/`reload` 走 D48
    `rebuild`，`:0` 绑定重绑后地址会变，**响应里的 `bind` 才是实际地址**；未声明 id 404、
    `enabled:false` 与状态不符 409；
  - `POST /api/v1/devices/{id}/reload` 重载该设备 Lua 脚本（`reset_state` 默认 false 保留
    `ctx.state`；degraded 设备可被救回，响应带 `recovered`）；
  - `GET /metrics`：Prometheus 文本，含 HTTP RED（按路由模板打标签）与驱动/写计数。

## 6.1 质量投影（D37/D63）

带质量的协议（OPC UA → StatusCode + 双时标；IEC104 → QDS/CP56Time2a）如实映射 quality。
无质量的协议面（Modbus TCP/RTU、S7、EIP、MELSEC、FINS、PMU、DLMS）**不伪造 quality 字段**：
读取仍返回最后值，但当该点 `quality != good` 时，仿真器按「每个点每次劣化只告警一次」
输出 stderr 告警（恢复 good 后再次劣化会重新告警）。看到该告警说明点位来自 degraded
设备或脚本显式置了 bad/uncertain，协议值不可信。

## 7. v1 迁移

> **默认不迁移（D127）**：无特别说明不做 v1→v2 点表迁移，需要数据直接按 v2 模型写 plant.yaml。
> 本节仅适用于明确有迁移需求的场合。

```bash
simulator migrate <v1-config.yaml> [v1-points.yaml] [--out plant.yaml]
```

省略 points 时读取 v1 config 的 `points_file`。规则见 D60：每个 point 一个 device；
Modbus 地址/字节序、104/101 IOA、PMU 通道、`interval_ms`、`source.script.expr` 保留；
无源点成为客户端可写；协议段缺省端口按 v1 补齐。random 源的值流不逐值一致
（v1 thread_rng vs v2 种子流）。

**迁移会主动拒绝的 v1 形态**（D82）：v1 允许两个 point 共用同一个 101/104 IOA，只要 ASDU 类型
不同；v2 的投影是「一个 `(ca, ioa)` 只对应一个变量」，这种点表在 `simulator check` 阶段就会被拒。
因此 `migrate` 在**生成之前**检查并失败，错误信息点名冲突的两个 point 与 IOA，并提示改地址——
不会先产出一份自己拒收的 plant。该检查只对该伴端**真的会被建成驱动**时生效（v1 的
`iec104.bind: off` 等情况不误报）；自动分配（不写 `ioa:`）的点不参与，因为 v2 分配器只会取空位。

## 8. 校验

```bash
simulator check plant.yaml          # schema + 语义 + Lua dry-run + driver 校验
simulator check plant.yaml --print-model
just schema-check                   # 所有 examples 与 types 模板
just gate-full                      # 全量门禁
```

`check` 与 `run` 走**同一套纯配置解析**（D84/D92）：除了「enabled driver 必须有 bind、
该协议面必须编入」之外，`check` 现在会校验**所有驱动（含 disabled）**的 transport、
bind 形态、options、设备选择与映射表。Modbus TCP、OPC UA、IEC104 使用各自新增的
`validate_config`，不创建监听器；其余协议面的 `bind` 构造器本来就只解析配置。
因此缺 `mappings`、DLMS 对象表非法、EIP assembly 重叠、S7 上误写 `link_addr`
这类问题都会在 `check`/配置保存阶段报出，而不是等到启动时。

同一阶段还会：

- 校验未实例化的 `device_types`（变量 owner/access/source、range/precision/interval、
  `depends_on`、默认脚本存在且可 dry-run）；
- 编译所有 `owner: source` 的 `CompiledSource`，包括 disabled 设备和未使用类型；
- 严格校验能力表声明的 options 类型/范围/枚举；不认识的键直接拒绝，不再静默默认
  （如 `frame`、`word_order`、`cpu_state`、`authentication`、`security`）。

disabled 驱动若使用当前二进制未编入的协议面是合法配置，`check` 输出
`protocol_not_compiled` warning；把它改为 `enabled: true` 则拒绝。监听器仍只在
`start` 创建，所以 `check` 可在无端口/无串口的机器上运行（D31）。
