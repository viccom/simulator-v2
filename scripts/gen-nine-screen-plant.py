#!/usr/bin/env python3
"""生成 simulator-v2 九屏演示 plant（7 设备覆盖 9 屏）。
plant_demo/pv_model 的类型沿用既有 plant-demo.yaml（权威、已跑通）；其余 5 个从 HMI 点表生成。
所有位（run/fault/backwash…）按 u16 写（Lua 用 `and 1 or 0`，非真布尔）。"""
import json, re, pathlib

TAGS = json.load(open('/tmp/demo-tags.json'))
SIM = pathlib.Path('/home/ncpe/iot-git/simulator-v2')
existing = (SIM/'examples/plant-demo.yaml').read_text()

def existing_vars(type_name):
    """从既有 plant-demo.yaml 抽某 device_type 的变量行（保留原 type/kind/access）。"""
    m = re.search(rf'\n  {type_name}:\n(.*?)(?=\n  [a-z_]+:\n|\ndevices:)', existing, re.S)
    body = m.group(1)
    head = re.search(r'    (description:.*?default_script:.*?)\n', body, re.S)
    vars_blk = re.search(r'    variables:\n(.*)', body, re.S).group(1)
    lines = [l for l in vars_blk.splitlines() if l.strip().startswith('- {')]
    # 逐行解析 id / type
    parsed = []
    for l in lines:
        mid = re.search(r'id:\s*([a-z0-9_]+)', l)
        mt = re.search(r'type:\s*(\w+)', l)
        parsed.append((mid.group(1), mt.group(1)))
    return head.group(1), parsed

NEW = [
    ('genset_model',    'genset_house',    'genset_model.lua',    'iec104', 1, 'Genset House 因果模型（DSE7320 + 2×HGM9520N）'),
    ('meters_model',    'metering_mdp',    'meters_model.lua',    'modbus', 3, 'MDP-01 电能计量因果模型（PM5560 + 5×PM5100 + 2×PX3）'),
    ('vsd_model',       'booster_station', 'vsd_model.lua',       'iec104', 2, 'Booster 泵站因果模型（2×VLT FC 302 + 2×ACS580）'),
    ('packaging_model', 'packaging_line',  'packaging_model.lua', 'modbus', 2, 'Packaging Line 2 因果模型（S7-1500/NJ501/iQ-R/S7-1200 + G120）'),
    ('wtp',             'water_plant_wtp', 'wtp.lua',             'opcua',  0, 'WTP 市政水厂因果模型（50,000 m³/d，47 点）'),
]
WTP_WRITABLE = {'cl2_dose_sp','clarifier_rake_run','p101a_run','p101b_run','xv101_open','coag_pump_run',
    'flash_mixer_run','sludge_pump_run','cl2_pump_run','p301a_run','p301b_run','p301c_run','air_blower_run',
    'backwash_pump_run','fcv201_pos'}

out=[]; w=out.append
w('# rs-iot ↔ hmi-studio-v2 九屏演示模型（7 设备覆盖 9 屏，2026-12-29）')
w('# 从站分配：Modbus TCP = pv_model(u1)/packaging_model(u2)/meters_model(u3)；')
w('#           OPC UA = plant_demo/wtp（ns=2;s=Devices/<devid>/<tag>）；IEC104 = genset_model(ca1)/vsd_model(ca2)。')
w('# 位点（run/fault/…）按 u16 投影（Lua 写 `and 1 or 0`），数值点 f32。')
w('version: 1')
w('')
w('plant:')
w('  id: hmi-nine-screen-demo')
w('  name: HMI 九屏行业场景演示（7 因果设备）')
w('  description: hmi-studio-v2 行业场景演示九屏的因果模型与协议从站（plant-demo/solar-pv/genset/energy-meters/pump-vsd/packaging-line/wtp×3）')
w('')
w('simulation: { tick_ms: 200, clock: real, seed: 11 }')
w('scripts_root: scripts')
w('lua: { watch: true }')
w('rest: { enabled: true, bind: "127.0.0.1:21030", enable_web: true }')
w('log: { level: info, format: text }')
w('')
w('device_types:')

# 1) plant_demo（OPC UA）——复用既有类型，加设备级 opcua
head, pv_vars = existing_vars('water_plant')
w('  water_plant:')
w('    description: 净水工艺因果模型（TK-101→P-101→FIL-101→TK-102→P-102 + DOS-101）')
w('    default_script: plant_demo.lua')
w('    bindings:')
w('      opcua: {}')
w('    variables:')
for tag, ty in pv_vars:
    w(f'      - {{ id: {tag}, type: {ty}, kind: measurement, access: R, owner: script }}')
w('')

# 2) pv_model（Modbus u1）——复用既有类型，加逐变量 modbus 绑定
head, solar_vars = existing_vars('solar_pv')
regs = sum(2 if t=='f32' else 1 for _,t in solar_vars)
w('  solar_pv:')
w('    description: 光伏光储因果模型（925 kWp + 61 kWh 储能）')
w('    default_script: pv_model.lua')
w('    bindings:')
w('      modbus:')
w(f'        blocks: {{ holding_register: {{ base: 0, size: {regs} }} }}')
w('    variables:')
for tag, ty in solar_vars:
    w(f'      - {{ id: {tag}, type: {ty}, kind: measurement, access: R, owner: script, bindings: {{ modbus: {{ kind: holding_register, type: {ty} }} }} }}')
w('')

# 3) 5 个新设备（bits → u16）
for devid, typ, script, proto, unit, desc in NEW:
    ts = TAGS[devid]
    w(f'  {typ}:')
    w(f'    description: {desc}')
    w(f'    default_script: {script}')
    if proto == 'modbus':
        regs = sum(1 for t in ts)  # 全部 1 寄存器（u16/f32 中 f32 占 2；按下面细分）
        n_f32 = sum(1 for t in ts if not t['bool'] )
        size = n_f32*2 + (len(ts)-n_f32)
        w('    bindings:')
        w('      modbus:')
        w(f'        blocks: {{ holding_register: {{ base: 0, size: {size} }} }}')
    elif proto == 'opcua':
        w('    bindings:')
        w('      opcua: {}')
    else:
        w('    bindings:')
        w(f'      iec104: {{ ca: {unit}, ioa_base: 1 }}')
    w('    variables:')
    for t in ts:
        ty = 'u16' if t['bool'] else 'f32'  # bool 位按 u16 投影（Lua 写 0/1），数值点 f32
        if proto == 'modbus':
            bind = f', bindings: {{ modbus: {{ kind: holding_register, type: {ty} }} }}'
        elif proto == 'iec104':
            acc = 'read_write' if t['tag'] in WTP_WRITABLE else 'read'
            bind = f', bindings: {{ iec104: {{ access: {acc} }} }}'
        else:
            bind = ''
        if devid == 'wtp' and t['tag'] in WTP_WRITABLE:
            w(f'      - {{ id: {t["tag"]}, type: {ty}, kind: setpoint, access: RW, owner: client, script_writable: true{bind} }}')
        else:
            w(f'      - {{ id: {t["tag"]}, type: {ty}, kind: measurement, access: R, owner: script{bind} }}')
    w('')

w('devices:')
w('  - { id: plant_demo, type: water_plant }')
w('  - { id: pv_model, type: solar_pv, bindings: { modbus: { unit_id: 1 } } }')
for devid, typ, script, proto, unit, desc in NEW:
    extra = f', bindings: {{ modbus: {{ unit_id: {unit} }} }}' if proto=='modbus' else ''
    w(f'  - {{ id: {devid}, type: {typ}{extra} }}')
w('')
w('drivers:')
w('  modbus_tcp:')
w('    protocol: modbus')
w('    bind: "127.0.0.1:25020"')
w('    devices: [pv_model, packaging_model, meters_model]')
w('    options: { transport: tcp }')
w('  opcua_server:')
w('    protocol: opcua')
w('    bind: "0.0.0.0:24840"')
w('    devices: [plant_demo, wtp]')
w('  iec104_server:')
w('    protocol: iec104')
w('    bind: "0.0.0.0:24104"')
w('    devices: [genset_model, vsd_model]')
w('')
(SIM/'examples/plant-demo-ninescreen.yaml').write_text('\n'.join(out))
print('written', len(out), 'lines')
