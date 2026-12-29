#!/usr/bin/env python3
"""把九屏 plant 的 7 设备登记进 rs-iot（devmodel/devreg/inst），供本机联调与打包复用。

前置：simulator-v2 以 examples/plant-demo-ninescreen.yaml 起三从站；
rs-iot 在 BASE 就绪（默认 127.0.0.1:20000；可用 RSIOT_BASE / RSIOT_USER / RSIOT_PASS 覆盖）。
地址与从站逐点对齐（Modbus holding 顺序 / OPC UA ns=2;s=Devices/<devid>/<tag> / IEC104 ca:ioa:sp|nc）。

用法：python3 provision-rsiot-ninescreen.py [--base http://127.0.0.1:20000]
      python3 provision-rsiot-ninescreen.py --emit <plan.json>   # 只导出建库计划（models/devices/instances），不联网
便携包（rsiot-desktop）用 --emit 的产物生成 seed/<name>/manifest.json，由 rsiotctl 在首启时回放。
"""
import argparse, json, os, re, sys, urllib.request, urllib.error, pathlib

SIM = pathlib.Path(__file__).resolve().parent.parent

# 设备 → (type_name, proto, unit/ca)——与 gen-nine-screen-plant.py 的 PLAN 同源
PLAN = [
    ('plant_demo','water_plant','opcua',0), ('pv_model','solar_pv','modbus',1),
    ('genset_model','genset_house','iec104',1), ('meters_model','metering_mdp','modbus',3),
    ('vsd_model','booster_station','iec104',2), ('packaging_model','packaging_line','modbus',2),
    ('wtp','water_plant_wtp','opcua',0),
]
RS_TYPE = {'f32':'float','u16':'uint16','i16':'int16','u32':'uint32','i32':'int32','bool':'bool','u8':'uint8'}

def type_vars(yaml, tname):
    m = re.search(rf'\n  {tname}:\n(.*?)(?=\n  [a-z_]+:\n|\ndevices:)', yaml, re.S)
    lines = [l for l in re.search(r'    variables:\n(.*)', m.group(1), re.S).group(1).splitlines() if l.strip().startswith('- {')]
    return [(re.search(r'id:\s*([a-z0-9_]+)', l).group(1), re.search(r'type:\s*(\w+)', l).group(1)) for l in lines]

def build_plan():
    yaml = (SIM/'examples/plant-demo-ninescreen.yaml').read_text()
    models, devices = [], []
    for devid, tname, proto, unit in PLAN:
        addr = coils = 0; ioa = 1; tags = []
        for tag, ty in type_vars(yaml, tname):
            if proto == 'modbus':
                if ty == 'bool': a = f'coil:{coils}:bool'; coils += 1
                elif ty in ('u16','i16','u8'): a = f'holding:{addr}:{ty}'; addr += 1
                else: a = f'holding:{addr}:f32:ABCD'; addr += 2
            elif proto == 'opcua': a = f'ns=2;s=Devices/{devid}/{tag}'
            else: a = f'{unit}:{ioa}:{"sp" if ty=="bool" else "nc"}'; ioa += 1
            tags.append({'name': tag, 'data_type': RS_TYPE.get(ty,'float'), 'addr': a})
        models.append({'model_id': f'nine-{devid}', 'tags': tags})
        devices.append({'devid': devid, 'model': f'nine-{devid}', 'proto': proto, 'unit': unit})
    # 从站端口 = plant-demo-ninescreen.yaml 的 drivers.*.bind（便携包不改写这些端口，只改 rest.bind）
    instances = [
        {'inst_id':'demo-modbus','app_code':'modbusClient','app_config':{'kind':'tcp','endpoint':'127.0.0.1:25020','period':2},
         'devices':[{'devid':d['devid'],'bind':{'slave_id':str(d['unit'])}} for d in devices if d['proto']=='modbus']},
        {'inst_id':'demo-opcua','app_code':'opcuaClient','app_config':{'endpoint':'opc.tcp://127.0.0.1:24840','security_policy':'none','period':2,'acquisition_mode':'polling'},
         'devices':[{'devid':d['devid'],'bind':{}} for d in devices if d['proto']=='opcua']},
        {'inst_id':'demo-iec104','app_code':'iec104Client','app_config':{'endpoint':'127.0.0.1:24104','period':3},
         'devices':[{'devid':d['devid'],'bind':{}} for d in devices if d['proto']=='iec104']},
    ]
    return models, devices, instances

def plan_json():
    """建库计划的 JSON 形态：instances 直接是 rsiot-desktop seed manifest 的 `{inst_id, object}`。"""
    models, devices, instances = build_plan()
    return {
        'models': models,
        'devices': [{'devid': d['devid'], 'model': d['model'], 'params': {}, 'overrides': {}} for d in devices],
        'instances': [{'inst_id': i['inst_id'], 'object': {
            'inst_name': i['inst_id'], 'app_code': i['app_code'], 'app_type': 'south', 'auto_start': True,
            'host_kind': 'builtin', 'app_config': i['app_config'], 'devices': i['devices']}} for i in instances],
    }

def post(base, tok, path, obj):
    req = urllib.request.Request(base+path, data=json.dumps(obj).encode(),
        headers={'Authorization':'Bearer '+tok,'Content-Type':'application/json'}, method='POST')
    try:
        with urllib.request.urlopen(req) as r:
            raw = r.read(); return r.status, (json.loads(raw) if raw else {})
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode(errors='replace')[:200]

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--base', default=os.environ.get('RSIOT_BASE','http://127.0.0.1:20000'))
    ap.add_argument('--user', default=os.environ.get('RSIOT_USER','admin'))
    ap.add_argument('--pass', dest='pw', default=os.environ.get('RSIOT_PASS','admin'))
    ap.add_argument('--emit', metavar='plan.json', help='只导出建库计划 JSON 到该路径，不联网')
    a = ap.parse_args()
    if a.emit:
        pathlib.Path(a.emit).write_text(json.dumps(plan_json(), ensure_ascii=False, indent=1) + '\n')
        plan = plan_json()
        print(f"plan: {len(plan['models'])} models, {len(plan['devices'])} devices, {len(plan['instances'])} instances → {a.emit}")
        return
    st, body = post(a.base, '', '/api/v1/user/login', {'user_id':a.user,'pass':a.pw})
    tok = body.get('token'); assert tok, f'login failed: {st} {body}'
    models, devices, instances = build_plan()
    for m in models:
        st,_ = post(a.base, tok, '/api/v1/devmodel/set', m)
        if st not in (200,409): print('model', m['model_id'], st); sys.exit(1)
    for d in devices:
        st,b = post(a.base, tok, '/api/v1/devreg/set', {'devid':d['devid'],'model':d['model'],'params':{},'overrides':{}})
        if st != 200: print('devreg', d['devid'], st, b); sys.exit(1)
    for inst in instances:
        obj = {'inst_name':inst['inst_id'],'app_code':inst['app_code'],'app_type':'south','auto_start':True,
               'host_kind':'builtin','app_config':inst['app_config'],'devices':inst['devices']}
        post(a.base, tok, '/api/v1/inst/set', {'inst_id':inst['inst_id'],'object':obj})
        post(a.base, tok, '/api/v1/startinst', {'inst_id':inst['inst_id']})
    print(f'provisioned {len(models)} models, {len(devices)} devices, {len(instances)} instances @ {a.base}')

if __name__ == '__main__':
    main()
