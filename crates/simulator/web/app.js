const $ = (selector, root = document) => root.querySelector(selector);
const view = $('#view');
const inspector = $('#inspector');
const alertBox = $('#alert');
const featuresBox = $('#features');

const state = {
  etag: null,
  modelVersion: null,
  bootId: null,
  ready: false,
  features: [],
  status: null,
  model: null,
  drivers: [],
  devices: [],
  deviceDefs: [],
  types: [],
  plant: null,
  scripts: [],
  protocols: [],
  values: { devices: {} },
  events: [],
  lastValuesAt: null,
  valuesPaused: false,
  liveFilter: '',
  sse: { values: 'idle', events: 'idle' },
  alert: null,
  editor: null,
  timers: {},
  es: {},
};

function esc(value) {
  return String(value ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

function fmt(value) {
  if (value === null || value === undefined) return 'null';
  if (typeof value === 'object') return JSON.stringify(value);
  return String(value);
}

function time(ms) {
  if (!ms) return '—';
  return new Date(Number(ms)).toLocaleTimeString();
}

function iso(ms) {
  if (!ms) return '—';
  return new Date(Number(ms)).toISOString();
}

function qualityClass(quality) {
  return quality === 'bad' ? 'quality-bad' : quality === 'uncertain' ? 'quality-uncertain' : 'quality-good';
}

function qualityBadge(quality) {
  return `<span class="badge ${quality === 'bad' ? 'bad' : quality === 'uncertain' ? 'warn' : 'ok'}">${esc(quality || 'good')}</span>`;
}

function statusBadge(driver) {
  const cls = driver.state === 'running' ? 'ok' : driver.state === 'failed' ? 'bad' : '';
  return `<span class="badge ${cls}">${esc(driver.state)}</span>`;
}

function jsonBlock(value) {
  return `<pre class="json">${esc(JSON.stringify(value, null, 2))}</pre>`;
}

function section(title, body, actions = '') {
  return `<section class="panel"><div class="panel-head"><h2>${esc(title)}</h2><div class="actions">${actions}</div></div><div class="panel-body">${body}</div></section>`;
}

function table(headers, rows, empty = '暂无数据') {
  if (!rows.length) return `<div class="empty">${esc(empty)}</div>`;
  return `<div class="table-wrap"><table><thead><tr>${headers.map((header) => `<th>${esc(header)}</th>`).join('')}</tr></thead><tbody>${rows.join('')}</tbody></table></div>`;
}

function updateHeader() {
  const plant = state.model?.plant || {};
  $('#plant-label').textContent = [plant.id, plant.name].filter(Boolean).join(' · ') || 'plant';
  $('#model-version').textContent = `model ${state.modelVersion ?? '-'}`;
  $('#etag-label').textContent = state.etag || '-';
  const dot = $('#ready-dot');
  dot.className = `dot ${state.ready ? 'ok' : 'bad'}`;
  for (const [kind, label] of [['values', '#sse-values'], ['events', '#sse-events']]) {
    const el = $(label);
    const status = state.sse[kind];
    el.textContent = `${kind}: ${status}`;
    el.className = `chip ${status === 'connected' ? 'ok' : status === 'reconnecting' ? 'warn' : 'muted'}`;
  }
  featuresBox.innerHTML = state.features.map((feature) => `<span class="chip">${esc(feature)}</span>`).join('');
  document.querySelectorAll('.tabs a').forEach((anchor) => {
    const route = (location.hash.replace(/^#\/?/, '') || 'overview').split('/')[0];
    anchor.classList.toggle('active', anchor.dataset.nav === route);
  });
}

function updateAlert() {
  if (!state.alert) {
    alertBox.classList.add('hidden');
    alertBox.innerHTML = '';
    return;
  }
  const error = state.alert;
  const details = (error.details || []).map((detail) => {
    if (typeof detail === 'string') return esc(detail);
    return esc(`${detail.pointer || ''}${detail.message ? ` — ${detail.message}` : ''}`);
  }).join('<br>');
  const references = error.references ? `<div class="muted-small">references: ${esc(JSON.stringify(error.references))}</div>` : '';
  const extra = [];
  if (error.rollback) extra.push(`rollback: ${error.rollback}`);
  if (error.current_etag) extra.push(`current etag: ${error.current_etag}`);
  if (error.current_model_version !== undefined) extra.push(`current model: ${error.current_model_version}`);
  alertBox.className = `alert ${error.level === 'ok' ? 'alert-ok' : ''}`;
  alertBox.innerHTML = `<strong>${esc(error.code || 'error')}</strong> ${esc(error.message || '')}
    ${details ? `<div class="muted-small">${details}</div>` : ''}
    ${references}
    ${extra.length ? `<div class="muted-small">${esc(extra.join(' · '))}</div>` : ''}
    <div class="alert-actions">
      <button class="button small ghost" data-action="refresh-status">刷新状态</button>
      ${error.level === 'ok' ? '' : '<button class="button small ghost" data-action="reload-config">重载磁盘配置</button>'}
      <button class="button small ghost" data-action="dismiss-alert">关闭</button>
    </div>`;
  alertBox.classList.remove('hidden');
}

function notify(message, level = 'ok') {
  state.alert = { code: level, message, level };
  updateAlert();
}

function notifySave(prefix, result) {
  const apply = result.apply || {};
  const drivers = (apply.drivers || []).map((driver) => `${driver.id}: ${driver.state}${driver.bind ? ` @ ${driver.bind}` : ''}`);
  const warnings = (result.warnings || []).map((warning) => `${warning.code}: ${warning.message || ''}`);
  state.alert = {
    code: 'saved',
    level: 'ok',
    message: `${prefix} · model ${result.model_version} · etag ${result.etag}`,
    details: [
      ...(apply.restart_required ? [`restart_required: ${(apply.restart_reasons || []).join(', ')}`] : []),
      ...drivers,
      ...warnings,
    ],
  };
  updateAlert();
}

function fail(error) {
  state.alert = error;
  if (error.current_etag) state.etag = error.current_etag;
  if (error.current_model_version !== undefined) state.modelVersion = error.current_model_version;
  updateHeader();
  updateAlert();
}

async function api(path, options = {}) {
  const headers = {};
  if (options.body !== undefined) headers['Content-Type'] = 'application/json';
  if (options.write) {
    if (!state.etag) await refreshStatus();
    headers['If-Match'] = `"${state.etag}"`;
  }
  let response;
  try {
    response = await fetch(path, {
      method: options.method || 'GET',
      headers,
      body: options.body === undefined ? undefined : JSON.stringify(options.body),
    });
  } catch (error) {
    throw { code: 'network_error', message: error.message };
  }
  const text = await response.text();
  let data = {};
  try { data = text ? JSON.parse(text) : {}; } catch { data = { error: text }; }
  if (data.etag) state.etag = data.etag;
  if (data.model_version !== undefined) state.modelVersion = data.model_version;
  if (data.boot_id) state.bootId = data.boot_id;
  if (!response.ok) {
    throw {
      ...data,
      status: response.status,
      code: data.code || 'http_error',
      message: data.error || `${response.status} ${response.statusText}`,
    };
  }
  return data;
}

async function refreshStatus() {
  const [status, features, model, drivers, devices, values] = await Promise.all([
    api('/api/v1/config/status'),
    api('/api/v1/features'),
    api('/api/v1/model'),
    api('/api/v1/drivers'),
    api('/api/v1/devices'),
    api('/api/v1/values'),
  ]);
  state.status = status;
  state.etag = status.etag || state.etag;
  state.bootId = status.boot_id || state.bootId;
  state.modelVersion = status.model_version;
  state.ready = !!status.ready;
  state.features = features.features || [];
  state.model = model;
  state.drivers = drivers.drivers || [];
  state.deviceDefs = devices.devices || [];
  state.values = values;
  state.lastValuesAt = Date.now();
  updateHeader();
}

async function ensureTypes() {
  if (!state.types.length) {
    const data = await api('/api/v1/config/device-types');
    state.types = data.device_types || [];
  }
  if (!state.scripts.length) {
    const data = await api('/api/v1/config/scripts');
    state.scripts = data.scripts || [];
  }
  return state.types;
}

async function ensureProtocols() {
  if (!state.protocols.length) {
    const data = await api('/api/v1/config/protocols');
    state.protocols = data.protocols || [];
  }
  return state.protocols;
}

function routeParts() {
  const hash = location.hash.replace(/^#\/?/, '') || 'overview';
  return hash.split('/').filter(Boolean);
}

async function renderRoute() {
  try {
    const parts = routeParts();
    const route = parts[0] || 'overview';
    updateHeader();
    if (!state.status) await refreshStatus();
    view.innerHTML = '<div class="empty">加载中…</div>';
    if (route === 'overview') await renderOverview();
    else if (route === 'devices' && parts[1]) await renderDeviceDetail(decodeURIComponent(parts[1]));
    else if (route === 'devices') await renderDevices();
    else if (route === 'types' && parts[1]) await renderTypeDetail(decodeURIComponent(parts[1]));
    else if (route === 'types') await renderTypes();
    else if (route === 'drivers' && parts[1]) await renderDriverDetail(decodeURIComponent(parts[1]));
    else if (route === 'drivers') await renderDrivers();
    else if (route === 'live') await renderLive();
    else if (route === 'config') await renderConfig();
    else view.innerHTML = '<div class="empty">未知页面</div>';
    updateHeader();
  } catch (error) {
    fail(error);
    view.innerHTML = '<div class="empty">加载失败，见上方错误。</div>';
  }
}

function driverRows(drivers) {
  return drivers.map((driver) => `<tr>
    <td><a href="#/drivers/${encodeURIComponent(driver.id)}">${esc(driver.id)}</a></td>
    <td>${esc(driver.protocol)}</td>
    <td>${driver.enabled ? '<span class="badge ok">enabled</span>' : '<span class="badge">disabled</span>'}</td>
    <td>${statusBadge(driver)}</td>
    <td><code>${esc(driver.bind || '—')}</code></td>
    <td>${driver.devices}</td>
    <td>${driver.points}</td>
    <td>${esc(driver.last_error || '')}</td>
    <td><div class="actions">
      <a class="button small ghost" href="#/drivers/${encodeURIComponent(driver.id)}">详情</a>
      <button class="button small ghost" data-action="driver-reload" data-id="${esc(driver.id)}">重载</button>
    </div></td>
  </tr>`).join('');
}

async function renderOverview() {
  await Promise.all([ensureTypes(), ensureProtocols()]);
  const quality = { good: 0, uncertain: 0, bad: 0, problems: [] };
  for (const [device, variables] of Object.entries(state.values.devices || {})) {
    for (const [variable, value] of Object.entries(variables)) {
      const q = value.quality || 'good';
      quality[q] = (quality[q] || 0) + 1;
      if (q !== 'good') quality.problems.push({ device, variable, value });
    }
  }
  const counts = {
    devices: state.deviceDefs.length,
    drivers: state.drivers.length,
    types: state.types.length || '—',
    scripts: state.scripts.length || '—',
  };
  view.innerHTML = `
    <div class="grid cards">
      <div class="card"><div class="label">Plant</div><div class="value">${esc(state.model?.plant?.id || '—')}</div><div class="muted-small">${esc(state.model?.plant?.name || '')}</div></div>
      <div class="card"><div class="label">Model / ETag</div><div class="value">${state.modelVersion ?? '—'}</div><div class="hash">${esc(state.etag || '—')}</div></div>
      <div class="card"><div class="label">Devices</div><div class="value">${counts.devices}</div><div class="muted-small">${quality.good} good / ${quality.uncertain} uncertain / ${quality.bad} bad</div></div>
      <div class="card"><div class="label">Drivers</div><div class="value">${counts.drivers}</div><div class="muted-small">${state.ready ? 'ready' : 'not ready'}</div></div>
      <div class="card"><div class="label">Simulation</div><div class="value">${state.values.sim_time_s ?? '—'}</div><div class="muted-small">tick ${state.model?.simulation?.tick_ms ?? '—'} ms · ${esc(state.model?.simulation?.clock || '')}</div></div>
      <div class="card"><div class="label">Values frame</div><div class="value">${state.lastValuesAt ? time(state.lastValuesAt) : '—'}</div><div class="muted-small">${state.valuesPaused ? 'paused' : 'live SSE'}</div></div>
    </div>
    <div class="section-title"><h3>驱动运行表</h3><a href="#/drivers">打开协议从站</a></div>
    ${section('Drivers', table(['id', 'protocol', 'config', 'state', 'bind', 'devices', 'points', 'last_error', ''], driverRows(state.drivers)))}
    <div class="split">
      ${section('质量问题', quality.problems.length ? table(['device', 'variable', 'quality', 'value'], quality.problems.slice(0, 20).map(({ device, variable, value }) => `<tr><td>${esc(device)}</td><td>${esc(variable)}</td><td>${qualityBadge(value.quality)} ${esc(value.quality_reason || '')}</td><td>${esc(fmt(value.value))}</td></tr>`)) : '<div class="empty">全部 good</div>')}
      ${section('最近事件', `<div class="event-list" id="overview-events">${eventsHtml(8)}</div>`)}
    </div>`;
}

function eventsHtml(limit = 200) {
  return state.events.slice(0, limit).map((event) => `<div class="event">
    <span class="time">${esc(iso(event.time))}</span>
    <span><span class="badge">${esc(event.event)}</span></span>
    <span>${esc(event.driver || '')} ${esc(event.message || '')} <span class="hash">m${event.model_version ?? '—'}</span></span>
  </div>`).join('') || '<div class="empty">暂无事件</div>';
}

async function renderDevices() {
  const data = await api('/api/v1/config/devices');
  state.devices = data.devices || [];
  const types = await ensureTypes();
  const filter = state.liveFilter || '';
  const rows = state.devices
    .filter((device) => !filter || JSON.stringify(device).toLowerCase().includes(filter.toLowerCase()))
    .map((device) => `<tr>
      <td><a href="#/devices/${encodeURIComponent(device.id)}">${esc(device.id)}</a></td>
      <td>${esc(device.type)}</td>
      <td>${esc(device.name || '')}</td>
      <td>${device.enabled ? '<span class="badge ok">enabled</span>' : '<span class="badge">disabled</span>'}</td>
      <td><code>${esc(device.script || '—')}</code></td>
      <td>${device.tick_ms}</td>
      <td>${device.variable_count}</td>
      <td>${(device.selected_by_drivers || []).map((driver) => `<span class="badge">${esc(typeof driver === 'string' ? driver : driver.id)}</span>`).join(' ')}</td>
      <td><div class="actions">
        <button class="button small ghost" data-action="device-toggle" data-id="${esc(device.id)}" data-enabled="${device.enabled}">${device.enabled ? '禁用' : '启用'}</button>
        <button class="button small ghost" data-action="device-edit" data-id="${esc(device.id)}">编辑</button>
        <button class="button small danger" data-action="device-delete" data-id="${esc(device.id)}">删除</button>
      </div></td>
    </tr>`).join('');
  view.innerHTML = `${section('虚拟设备',
    `<div class="toolbar"><input type="search" placeholder="筛选设备…" data-filter="devices" value="${esc(filter)}"><button class="button" data-action="device-new">新建设备</button><span class="muted-small">类型 ${types.length} 个</span></div>
     ${table(['id', 'type', 'name', 'enabled', 'script', 'tick_ms', 'vars', 'selected_by', ''], [rows], '暂无设备')}`,
    '<a class="button ghost" href="#/overview">总览</a>')}`;
}

async function renderDeviceDetail(id) {
  const data = await api(`/api/v1/config/devices/${encodeURIComponent(id)}`);
  const device = data.device;
  const values = state.values.devices?.[id] || {};
  const vars = (data.effective_variables || []).map((variable) => {
    const value = values[variable.id];
    return `<tr>
      <td>${esc(variable.id)}</td><td>${esc(variable.type)}</td><td>${esc(variable.kind)}</td>
      <td>${esc(variable.owner)} / ${esc(variable.access)}</td><td>${esc(variable.unit || '')}</td>
      <td>${value ? `${esc(fmt(value.value))} ${qualityBadge(value.quality)}` : '<span class="muted">—</span>'}</td>
      <td>${value ? esc(value.quality_reason || '') : ''}</td>
      <td>${variable.owner === 'client' && variable.access === 'RW' && device.enabled ? `<div class="row"><input id="write-${esc(id)}-${esc(variable.id)}" placeholder="value"><button class="button small" data-action="write-value" data-device="${esc(id)}" data-variable="${esc(variable.id)}">写</button></div>` : ''}</td>
    </tr>`;
  }).join('');
  view.innerHTML = `
    <div class="toolbar"><a href="#/devices">← 设备列表</a><button class="button" data-action="device-edit" data-id="${esc(id)}">编辑 JSON</button>
      <button class="button ghost" data-action="device-toggle" data-id="${esc(id)}" data-enabled="${device.enabled}">${device.enabled ? '禁用' : '启用'}</button>
      <button class="button ghost" data-action="device-script-reload" data-id="${esc(id)}">重载脚本</button>
      <button class="button danger" data-action="device-delete" data-id="${esc(id)}">删除</button></div>
    <div class="grid cards">
      <div class="card"><div class="label">id / type</div><div class="value">${esc(device.id)}</div><div class="muted-small">${esc(device.type)}</div></div>
      <div class="card"><div class="label">enabled / tick</div><div class="value">${device.enabled ? 'on' : 'off'}</div><div class="muted-small">${device.tick_ms} ms</div></div>
      <div class="card"><div class="label">script</div><div class="value">${esc(device.script || '—')}</div><div class="muted-small">${esc(device.name || '')}</div></div>
      <div class="card"><div class="label">vars</div><div class="value">${data.effective_variables?.length || 0}</div><div class="muted-small">${data.mapped_by_drivers?.length || 0} mapped drivers</div></div>
    </div>
    <div class="split">
      ${section('有效变量', table(['id', 'type', 'kind', 'owner/access', 'unit', 'value', 'reason', ''], [vars], '无变量'))}
      ${section('归属与绑定', `<div class="stack"><div><strong>selected_by_drivers</strong>${jsonBlock(data.selected_by_drivers || [])}</div><div><strong>mapped_by_drivers</strong>${jsonBlock(data.mapped_by_drivers || [])}</div><div><strong>bindings</strong>${jsonBlock(device.bindings || {})}</div></div>`)}
    </div>`;
}

async function renderTypes() {
  const types = await ensureTypes();
  const rows = types.map((type) => `<tr>
    <td><a href="#/types/${encodeURIComponent(type.id)}">${esc(type.id)}</a></td>
    <td>${esc(type.description || '')}</td><td>${type.variables?.length || 0}</td>
    <td><code>${esc(type.default_script || '—')}</code></td><td>${type.instance_count ?? 0}</td>
    <td>${Object.keys(type.bindings || {}).map((key) => `<span class="badge">${esc(key)}</span>`).join(' ')}</td>
    <td><div class="actions"><button class="button small ghost" data-action="type-edit" data-id="${esc(type.id)}">编辑</button>
      <button class="button small danger" data-action="type-delete" data-id="${esc(type.id)}">删除</button></div></td>
  </tr>`).join('');
  view.innerHTML = section('设备类型', `<div class="toolbar"><button class="button" data-action="type-new">新建类型</button><span class="muted-small">模板库仍由 types/ 文件与 CLI 管理</span></div>${table(['id', 'description', 'vars', 'default_script', 'instances', 'bindings', ''], [rows], '暂无类型')}`);
}

async function renderTypeDetail(id) {
  const data = await api(`/api/v1/config/device-types/${encodeURIComponent(id)}`);
  const type = data.device_type;
  const rows = (type.variables || []).map((variable) => `<tr>
    <td>${esc(variable.id)}</td><td>${esc(variable.type)}</td><td>${esc(variable.kind)}</td>
    <td>${esc(variable.owner)} / ${esc(variable.access)}</td><td>${esc(variable.unit || '')}</td>
    <td>${esc(variable.default ?? '—')}</td><td>${esc(variable.interval_ms ?? '—')}</td>
    <td>${esc(variable.source ? Object.keys(variable.source).join(',') : '—')}</td>
    <td><div class="actions"><button class="button small ghost" data-action="variable-edit" data-type="${esc(id)}" data-variable="${esc(variable.id)}">编辑</button>
      <button class="button small danger" data-action="variable-delete" data-type="${esc(id)}" data-variable="${esc(variable.id)}">删除</button></div></td>
  </tr>`).join('');
  view.innerHTML = `
    <div class="toolbar"><a href="#/types">← 类型列表</a><button class="button" data-action="type-edit" data-id="${esc(id)}">编辑类型 JSON</button>
      <button class="button ghost" data-action="variable-new" data-type="${esc(id)}">新增变量</button>
      <button class="button danger" data-action="type-delete" data-id="${esc(id)}">删除类型</button></div>
    <div class="grid cards"><div class="card"><div class="label">type</div><div class="value">${esc(id)}</div><div class="muted-small">${esc(type.description || '')}</div></div>
      <div class="card"><div class="label">default_script</div><div class="value">${esc(type.default_script || '—')}</div></div>
      <div class="card"><div class="label">used_by_devices</div><div class="value">${data.used_by_devices?.length || 0}</div><div class="muted-small">${esc((data.used_by_devices || []).join(', '))}</div></div>
      <div class="card"><div class="label">used_by_drivers</div><div class="value">${data.used_by_drivers?.length || 0}</div></div></div>
    <div class="section-title"><h3>变量</h3><span class="muted-small">owner/access/source 由服务端校验；422 会给出 JSON Pointer</span></div>
    ${section('Variables', table(['id', 'type', 'kind', 'owner/access', 'unit', 'default', 'interval', 'source', ''], [rows], '无变量'))}
    <div class="section-title"><h3>默认 bindings</h3></div>${section('Bindings', jsonBlock(type.bindings || {}))}`;
}

async function renderDrivers() {
  const data = await api('/api/v1/config/drivers');
  const protocols = await ensureProtocols();
  const runtime = Object.fromEntries(state.drivers.map((driver) => [driver.id, driver]));
  const rows = (data.drivers || []).map((driver) => {
    const live = runtime[driver.id] || {};
    return `<tr>
      <td><a href="#/drivers/${encodeURIComponent(driver.id)}">${esc(driver.id)}</a></td>
      <td>${esc(driver.protocol)}</td><td>${driver.enabled ? '<span class="badge ok">enabled</span>' : '<span class="badge">disabled</span>'}</td>
      <td>${live.state ? statusBadge(live) : '—'}</td><td><code>${esc(live.bind || driver.bind || '—')}</code></td>
      <td>${live.points ?? '—'}</td><td>${esc(live.last_error || '')}</td>
      <td><div class="actions"><button class="button small ghost" data-action="driver-toggle" data-id="${esc(driver.id)}" data-enabled="${driver.enabled}">${driver.enabled ? '禁用' : '启用'}</button>
      <button class="button small ghost" data-action="driver-edit" data-id="${esc(driver.id)}">编辑</button>
      <button class="button small danger" data-action="driver-delete" data-id="${esc(driver.id)}">删除</button></div></td>
    </tr>`;
  }).join('');
  view.innerHTML = section('协议从站', `<div class="toolbar"><button class="button" data-action="driver-new">新建从站</button><span class="muted-small">协议 ${protocols.length} 个；未编译 face 可保存 disabled 配置并显示 warning</span></div>${table(['id', 'protocol', 'config', 'state', 'bind', 'points', 'last_error', ''], [rows], '暂无驱动')}`);
}

async function renderDriverDetail(id) {
  const data = await api(`/api/v1/config/drivers/${encodeURIComponent(id)}`);
  const runtime = state.drivers.find((driver) => driver.id === id);
  const resolved = data.resolved || {};
  view.innerHTML = `
    <div class="toolbar"><a href="#/drivers">← 从站列表</a><button class="button" data-action="driver-edit" data-id="${esc(id)}">编辑 JSON</button>
      <button class="button ghost" data-action="driver-toggle" data-id="${esc(id)}" data-enabled="${data.driver.enabled}">${data.driver.enabled ? '禁用' : '启用'}</button>
      <button class="button ghost" data-action="driver-start" data-id="${esc(id)}">启动</button>
      <button class="button ghost" data-action="driver-stop" data-id="${esc(id)}">停止</button>
      <button class="button ghost" data-action="driver-reload" data-id="${esc(id)}">重载</button>
      <button class="button danger" data-action="driver-delete" data-id="${esc(id)}">删除</button></div>
    <div class="grid cards"><div class="card"><div class="label">runtime</div><div class="value">${runtime ? esc(runtime.state) : '—'}</div><div class="hash">${esc(runtime?.bind || '—')}</div></div>
      <div class="card"><div class="label">selected / active</div><div class="value">${(resolved.selected_devices || []).length} / ${(resolved.active_devices || []).length}</div></div>
      <div class="card"><div class="label">projected</div><div class="value">${(resolved.projected_devices || []).length}</div><div class="muted-small">${(resolved.projected_points || []).length} points</div></div>
      <div class="card"><div class="label">face</div><div class="value">${esc(resolved.transport || '—')}</div><div class="muted-small">${resolved.compiled ? 'compiled' : 'not compiled'}</div></div></div>
    <div class="split">${section('配置', jsonBlock(data.driver))}${section('resolved', `${(resolved.warnings || []).length ? jsonBlock(resolved.warnings) : ''}${jsonBlock(resolved)}`)}</div>
    <div class="section-title"><h3>options（已脱敏）</h3></div>${section('Options', jsonBlock(data.driver.options || {}))}
    <div class="muted-small">redacted_fields: ${esc((data.redacted_fields || []).join(', ') || 'none')}</div>`;
}

function variableDefinition(device, variable) {
  return state.deviceDefs.find((def) => def.id === device)?.variables?.find((def) => def.id === variable);
}

function renderValuesRows(filter = '') {
  const needle = filter.toLowerCase();
  const rows = [];
  for (const deviceDef of state.deviceDefs) {
    const device = deviceDef.id;
    const values = state.values.devices?.[device] || {};
    for (const variable of deviceDef.variables || []) {
      const value = values[variable.id];
      if (!value) continue;
      const text = `${device}.${variable.id}`;
      if (needle && !text.toLowerCase().includes(needle)) continue;
      const writable = variable.owner === 'client' && variable.access === 'RW' && deviceDef.enabled;
      rows.push(`<tr>
        <td>${esc(device)}</td><td>${esc(variable.id)}</td>
        <td data-value-cell="${esc(device)}.${esc(variable.id)}" class="${qualityClass(value.quality)}">${esc(fmt(value.value))}</td>
        <td data-quality-cell="${esc(device)}.${esc(variable.id)}">${qualityBadge(value.quality)}</td>
        <td>${esc(value.quality_reason || '')}</td><td>${esc(iso(value.source_ts))}</td><td>${esc(iso(value.server_ts))}</td>
        <td>${writable ? `<div class="row"><input id="write-${esc(device)}-${esc(variable.id)}" placeholder="value"><button class="button small" data-action="write-value" data-device="${esc(device)}" data-variable="${esc(variable.id)}">写</button></div>` : ''}</td>
      </tr>`);
    }
  }
  return rows.join('');
}

function updateValueCells() {
  for (const [device, variables] of Object.entries(state.values.devices || {})) {
    for (const [variable, value] of Object.entries(variables)) {
      const key = `${device}.${variable}`;
      const cell = document.querySelector(`[data-value-cell="${CSS.escape(key)}"]`);
      if (cell) {
        cell.textContent = fmt(value.value);
        cell.className = qualityClass(value.quality);
      }
      const quality = document.querySelector(`[data-quality-cell="${CSS.escape(key)}"]`);
      if (quality) quality.innerHTML = qualityBadge(value.quality);
    }
  }
}

async function renderLive() {
  view.innerHTML = `<div class="toolbar"><input type="search" placeholder="筛选 device.variable…" data-filter="live" value="${esc(state.liveFilter)}">
    <button class="button ghost" data-action="live-pause">${state.valuesPaused ? '恢复刷新' : '暂停 UI'}</button>
    <span class="muted-small">首帧 ${state.lastValuesAt ? time(state.lastValuesAt) : '—'} · SSE 200 ms · 实时 only</span></div>
    ${section('实时数据', `<div class="table-wrap"><table><thead><tr><th>device</th><th>variable</th><th>value</th><th>quality</th><th>reason</th><th>source_ts</th><th>server_ts</th><th>write</th></tr></thead><tbody id="live-body">${renderValuesRows(state.liveFilter)}</tbody></table></div>`)}`;
}

async function renderConfig() {
  const plantData = await api('/api/v1/config/plant');
  state.plant = plantData.plant;
  const bind = state.plant.rest?.bind || '';
  const loopback = /^(127\.|localhost|\[::1\]|::1)/.test(bind);
  const events = state.events.slice(0, 200).map((event) => `<div class="event"><span class="time">${esc(iso(event.time))}</span><span><span class="badge">${esc(event.event)}</span></span><span>${esc(event.driver || '')} ${esc(event.message || '')}</span></div>`).join('');
  view.innerHTML = `
    <div class="toolbar"><span class="muted-small">model ${state.modelVersion} · etag <code>${esc(state.etag)}</code></span>
      <button class="button ghost" data-action="plant-download">下载脱敏 JSON</button>
      <button class="button ghost" data-action="plant-validate">校验</button>
      <button class="button" data-action="plant-apply">应用</button>
      <button class="button ghost" data-action="reload-config">从磁盘重载</button></div>
    ${loopback ? '' : '<div class="alert">rest.bind 不是回环地址：控制台无鉴权且可修改配置/脚本路径，请置于 TLS/鉴权反向代理后。</div>'}
    <div class="split">
      ${section('Plant JSON（脱敏；"***" 保留已存密钥）', `<form data-editor="plant"><textarea name="json">${esc(JSON.stringify(state.plant, null, 2))}</textarea><div class="form-actions"><button class="button" type="submit">保存并应用</button></div></form><div class="muted-small">redacted_fields: ${esc((plantData.redacted_fields || []).join(', ') || 'none')}</div>`)}
      ${section('事件流（页面内存，最近 200 条）', `<div class="event-list">${events || '<div class="empty">暂无事件</div>'}</div>`)}
    </div>`;
}

function openInspector(title, html, editor) {
  state.editor = editor;
  inspector.innerHTML = `<div class="section-title"><h3>${esc(title)}</h3><button class="button small ghost" data-action="close-editor">关闭</button></div>${html}`;
  inspector.classList.remove('hidden');
  $('.layout').classList.add('with-inspector');
}

function closeInspector() {
  state.editor = null;
  inspector.classList.add('hidden');
  inspector.innerHTML = '';
  $('.layout').classList.remove('with-inspector');
}

function jsonEditor(kind, payload, extra = '') {
  return `<form data-editor="${kind}"><label class="field"><span>JSON</span><textarea name="json">${esc(JSON.stringify(payload, null, 2))}</textarea></label>${extra}<div class="form-actions"><button class="button ghost" type="button" data-action="close-editor">取消</button><button class="button" type="submit">保存</button></div></form>`;
}

function openDeviceEditor(device) {
  const isNew = !device;
  openInspector(isNew ? '新建设备' : `编辑设备 ${device.id}`, jsonEditor('device', device || { id: '', type: state.types[0]?.id || '', enabled: true }, isNew ? '<label class="row"><input type="checkbox" name="copy_script"> 复制类型默认脚本</label><label class="row"><input type="checkbox" name="overwrite_script"> 覆盖已存在脚本</label>' : ''), { isNew, id: device?.id });
}

function openTypeEditor(type) {
  const isNew = !type;
  const payload = type || { id: '', description: '', default_script: null, variables: [], bindings: {} };
  openInspector(isNew ? '新建设备类型' : `编辑类型 ${type.id}`, jsonEditor('type', payload), { isNew, id: type?.id });
}

function openDriverEditor(driver) {
  const isNew = !driver;
  const payload = driver || { id: '', protocol: 'modbus', enabled: false, bind: '127.0.0.1:0', devices: ['*'], options: {} };
  openInspector(isNew ? '新建从站' : `编辑从站 ${driver.id}`, jsonEditor('driver', payload), { isNew, id: driver?.id });
}

function openVariableEditor(type, variable) {
  const payload = variable || { id: '', type: 'u16', kind: 'measurement', access: 'R', owner: 'source', source: { constant: { value: 0 } } };
  openInspector(variable ? `编辑变量 ${variable.id}` : '新增变量', jsonEditor('variable', payload, `<input type="hidden" name="type_id" value="${esc(type)}">`), { type, id: variable?.id });
}

async function saveEditor(form) {
  if (!state.editor) return;
  const kind = form.dataset.editor;
  let payload = JSON.parse(form.elements.json.value);
  let saved = null;
  if (kind === 'device') {
    for (const key of ['variable_count', 'selected_by_drivers', 'mapped_by_drivers']) {
      delete payload[key];
    }
    const isNew = state.editor.isNew;
    if (isNew) {
      if (form.elements.copy_script?.checked) {
        payload.copy_script = true;
        if (form.elements.overwrite_script?.checked) payload.overwrite_script = true;
      }
      saved = await api('/api/v1/config/devices', { method: 'POST', body: payload, write: true });
    } else {
      saved = await api(`/api/v1/config/devices/${encodeURIComponent(state.editor.id)}`, { method: 'PUT', body: payload, write: true });
    }
  } else if (kind === 'type') {
    if (state.editor.isNew) saved = await api('/api/v1/config/device-types', { method: 'POST', body: payload, write: true });
    else saved = await api(`/api/v1/config/device-types/${encodeURIComponent(state.editor.id)}`, { method: 'PUT', body: payload, write: true });
  } else if (kind === 'driver') {
    if (state.editor.isNew) saved = await api('/api/v1/config/drivers', { method: 'POST', body: payload, write: true });
    else saved = await api(`/api/v1/config/drivers/${encodeURIComponent(state.editor.id)}`, { method: 'PUT', body: payload, write: true });
  } else if (kind === 'variable') {
    if (state.editor.id) saved = await api(`/api/v1/config/device-types/${encodeURIComponent(state.editor.type)}/variables/${encodeURIComponent(state.editor.id)}`, { method: 'PUT', body: payload, write: true });
    else saved = await api(`/api/v1/config/device-types/${encodeURIComponent(state.editor.type)}/variables`, { method: 'POST', body: payload, write: true });
  } else if (kind === 'plant') {
    saved = await api('/api/v1/config/plant', { method: 'PUT', body: payload, write: true });
  }
  closeInspector();
  if (saved) notifySave('保存成功', saved);
  state.types = [];
  state.scripts = [];
  await refreshStatus();
  await renderRoute();
}

async function action(name, data, element) {
  try {
    if (name === 'refresh' || name === 'refresh-status') {
      await refreshStatus();
      await renderRoute();
    } else if (name === 'dismiss-alert') {
      state.alert = null;
      updateAlert();
    } else if (name === 'close-editor') {
      closeInspector();
    } else if (name === 'device-new') {
      await ensureTypes();
      openDeviceEditor(null);
    } else if (name === 'device-edit') {
      const detail = await api(`/api/v1/config/devices/${encodeURIComponent(data.id)}`);
      openDeviceEditor(detail.device);
    } else if (name === 'device-toggle') {
      await api(`/api/v1/config/devices/${encodeURIComponent(data.id)}`, { method: 'PATCH', body: { enabled: !(data.enabled === 'true') }, write: true });
      await refreshStatus();
      await renderRoute();
    } else if (name === 'device-delete') {
      if (!confirm(`删除设备 ${data.id}？`)) return;
      await api(`/api/v1/config/devices/${encodeURIComponent(data.id)}`, { method: 'DELETE', write: true });
      location.hash = '#/devices';
      await refreshStatus();
      await renderRoute();
    } else if (name === 'device-script-reload') {
      await api(`/api/v1/devices/${encodeURIComponent(data.id)}/reload`, { method: 'POST', body: { reset_state: false } });
      notify('脚本重载完成');
      await refreshStatus();
      await renderRoute();
    } else if (name === 'type-new') {
      await ensureTypes();
      openTypeEditor(null);
    } else if (name === 'type-edit') {
      const detail = await api(`/api/v1/config/device-types/${encodeURIComponent(data.id)}`);
      openTypeEditor(detail.device_type);
    } else if (name === 'type-delete') {
      if (!confirm(`删除类型 ${data.id}？`)) return;
      await api(`/api/v1/config/device-types/${encodeURIComponent(data.id)}`, { method: 'DELETE', write: true });
      location.hash = '#/types';
      await refreshStatus();
      await renderRoute();
    } else if (name === 'variable-new') {
      openVariableEditor(data.type, null);
    } else if (name === 'variable-edit') {
      const detail = await api(`/api/v1/config/device-types/${encodeURIComponent(data.type)}`);
      const variable = (detail.device_type.variables || []).find((item) => item.id === data.variable);
      openVariableEditor(data.type, variable);
    } else if (name === 'variable-delete') {
      if (!confirm(`删除变量 ${data.variable}？`)) return;
      await api(`/api/v1/config/device-types/${encodeURIComponent(data.type)}/variables/${encodeURIComponent(data.variable)}`, { method: 'DELETE', write: true });
      await refreshStatus();
      await renderRoute();
    } else if (name === 'driver-new') {
      await ensureProtocols();
      openDriverEditor(null);
    } else if (name === 'driver-edit') {
      const detail = await api(`/api/v1/config/drivers/${encodeURIComponent(data.id)}`);
      openDriverEditor(detail.driver);
    } else if (name === 'driver-toggle') {
      await api(`/api/v1/config/drivers/${encodeURIComponent(data.id)}`, { method: 'PATCH', body: { enabled: !(data.enabled === 'true') }, write: true });
      await refreshStatus();
      await renderRoute();
    } else if (name === 'driver-delete') {
      if (!confirm(`删除从站 ${data.id}？这会停止实例并删除配置。`)) return;
      await api(`/api/v1/config/drivers/${encodeURIComponent(data.id)}`, { method: 'DELETE', write: true });
      location.hash = '#/drivers';
      await refreshStatus();
      await renderRoute();
    } else if (name === 'driver-start' || name === 'driver-stop' || name === 'driver-reload') {
      const verb = name.split('-')[1];
      await api(`/api/v1/drivers/${encodeURIComponent(data.id)}/${verb}`, { method: 'POST' });
      notify(`driver ${verb} ok`);
      await refreshStatus();
      await renderRoute();
    } else if (name === 'write-value') {
      const input = document.getElementById(`write-${data.device}-${data.variable}`);
      const definition = variableDefinition(data.device, data.variable);
      let value = input?.value ?? '';
      if (definition?.type === 'bool') value = value === 'true' || value === '1';
      else if (['string', 'bytes'].includes(definition?.type)) value = definition.type === 'bytes' ? JSON.parse(value) : value;
      else value = Number(value);
      await api(`/api/v1/values/${encodeURIComponent(data.device)}/${encodeURIComponent(data.variable)}`, { method: 'PUT', body: { value } });
      notify('写值成功');
    } else if (name === 'live-pause') {
      state.valuesPaused = !state.valuesPaused;
      await renderLive();
    } else if (name === 'reload-config') {
      const report = await api('/api/v1/config/reload', { method: 'POST' });
      state.etag = report.etag || state.etag;
      notify(`已从磁盘重载；warnings ${(report.warnings || []).length}`);
      await refreshStatus();
      await renderRoute();
    } else if (name === 'plant-validate') {
      const form = $('[data-editor="plant"]');
      const payload = JSON.parse(form.elements.json.value);
      const result = await api('/api/v1/config/validate', { method: 'POST', body: payload });
      notify(`校验通过；warnings ${(result.warnings || []).length}`);
    } else if (name === 'plant-apply') {
      const form = $('[data-editor="plant"]');
      const payload = JSON.parse(form.elements.json.value);
      const result = await api('/api/v1/config/plant', { method: 'PUT', body: payload, write: true });
      notifySave('Plant 已保存并应用', result);
      await refreshStatus();
      await renderRoute();
    } else if (name === 'plant-download') {
      const blob = new Blob([JSON.stringify(state.plant, null, 2)], { type: 'application/json' });
      const url = URL.createObjectURL(blob);
      const anchor = document.createElement('a');
      anchor.href = url;
      anchor.download = `${state.plant?.plant?.id || 'plant'}.json`;
      anchor.click();
      URL.revokeObjectURL(url);
    }
  } catch (error) {
    fail(error);
  }
}

function setFilter(kind, value) {
  if (kind === 'live') {
    state.liveFilter = value;
    const body = $('#live-body');
    if (body) body.innerHTML = renderValuesRows(value);
  } else {
    state.liveFilter = value;
    renderDevices().catch(fail);
  }
}

function startSse(kind, url, eventName, onData) {
  let attempt = 0;
  const open = () => {
    state.sse[kind] = attempt ? 'reconnecting' : 'connecting';
    updateHeader();
    const source = new EventSource(url);
    state.es[kind] = source;
    source.onopen = () => {
      attempt = 0;
      state.sse[kind] = 'connected';
      updateHeader();
      if (state.timers[kind]) {
        clearInterval(state.timers[kind]);
        state.timers[kind] = null;
      }
      refreshStatus().catch(fail);
    };
    source.addEventListener(eventName, (event) => {
      try { onData(JSON.parse(event.data)); } catch (error) { fail({ code: 'sse_parse', message: error.message }); }
    });
    source.onerror = () => {
      source.close();
      state.sse[kind] = 'reconnecting';
      updateHeader();
      if (kind === 'values' && !state.timers[kind]) {
        state.timers[kind] = setInterval(() => api('/api/v1/values').then((frame) => onData(frame)).catch(() => {}), 2000);
      }
      const delay = Math.min(30000, 1000 * 2 ** attempt++);
      setTimeout(open, delay);
    };
  };
  open();
}

function onValuesFrame(frame) {
  const previous = state.modelVersion;
  state.values = frame;
  state.lastValuesAt = Date.now();
  if (frame.model_version !== undefined) state.modelVersion = frame.model_version;
  if (previous !== state.modelVersion) {
    refreshStatus().then(renderRoute).catch(fail);
    return;
  }
  if (!state.valuesPaused && (routeParts()[0] === 'live' || routeParts()[0] === 'devices')) updateValueCells();
}

function onRuntimeEvent(event) {
  state.events.unshift({ ...event, time: Date.now() });
  state.events = state.events.slice(0, 200);
  const overview = $('#overview-events');
  if (overview) overview.innerHTML = eventsHtml(8);
  if (event.event.startsWith('config_') || event.event.startsWith('driver_')) {
    refreshStatus().then(() => {
      if (routeParts()[0] === 'overview' || routeParts()[0] === 'drivers') renderRoute();
    }).catch(() => {});
  }
}

document.addEventListener('click', (event) => {
  const target = event.target.closest('[data-action]');
  if (!target) return;
  event.preventDefault();
  action(target.dataset.action, target.dataset, target);
});

document.addEventListener('submit', (event) => {
  if (!event.target.matches('[data-editor]')) return;
  event.preventDefault();
  saveEditor(event.target).catch(fail);
});

document.addEventListener('input', (event) => {
  const kind = event.target.dataset.filter;
  if (kind) setFilter(kind, event.target.value);
});

window.addEventListener('hashchange', () => renderRoute());

(async function boot() {
  try {
    await refreshStatus();
    await renderRoute();
    startSse('values', '/api/v1/values/stream', 'values', onValuesFrame);
    startSse('events', '/api/v1/events/stream', 'runtime', onRuntimeEvent);
  } catch (error) {
    fail(error);
  }
})();
