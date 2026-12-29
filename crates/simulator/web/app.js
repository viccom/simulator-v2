import { createGeneration } from '/assets/generation.js';

const $ = (selector, root = document) => root.querySelector(selector);
const $$ = (selector, root = document) => Array.from(root.querySelectorAll(selector));
const view = $('#view');
const alertBox = $('#alert');
const drawer = $('#drawer');
const modal = $('#modal');
const scrim = $('#scrim');

const icon = (name, extra = '') => `<svg viewBox="0 0 24 24" class="${extra}" aria-hidden="true"><use href="#${name}"/></svg>`;

const state = {
  etag: null,
  modelVersion: null,
  bootId: null,
  ready: false,
  features: [],
  model: null,
  simulation: {},
  drivers: [],
  deviceDefs: [],
  values: { devices: {} },
  events: [],
  lastValuesAt: null,
  lastEventsAt: null,
  valuesPaused: false,
  filter: '',
  deviceMode: 'table',
  driverMode: 'table',
  devices: [],
  deviceFilter: { text: '', type: '', status: '' },
  types: [],
  scripts: [],
  protocols: [],
  selectedType: null,
  driversConfig: [],
  liveFilter: { text: '', device: '', quality: '', writable: false },
  liveDeviceQuery: '',
  livePage: 0,
  logs: [],
  logFilter: { level: '', target: '', driver_id: '' },
  trace: { active: [] },
  sse: { values: 'idle', events: 'idle' },
  alert: null,
  editor: null,
  timers: {},
  es: {},
};

const routes = {
  overview: { label: '总览', render: () => renderOverview() },
  devices: { label: '虚拟设备', parent: 'devices', render: (parts) => parts[1] ? renderDeviceDetail(decodeURIComponent(parts[1])) : renderDevices() },
  types: { label: '设备类型', parent: 'types', render: (parts) => parts[1] ? renderTypeDetail(decodeURIComponent(parts[1])) : renderTypes() },
  drivers: { label: '协议从站', parent: 'drivers', render: (parts) => parts[1] ? renderDriverDetail(decodeURIComponent(parts[1])) : renderDrivers() },
  live: { label: '实时数据', render: () => renderLive() },
  logs: { label: '日志', parent: 'logs', render: () => renderLogs() },
  config: { label: '配置与事件', render: () => renderConfig() },
};

function esc(value) {
  return String(value ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

// Simulated analogs arrive with the full f32 expansion (29.48200035095215),
// which no instrument panel shows. Four decimals is well past any real sensor
// resolution here and keeps the live table readable.
const MAX_DECIMALS = 4;

// 协议从站「日志 / 报文」抽屉的容量上限（长时间 SSE 不无界增长，2026-12-28）。
// 报文单条 hex 最多 ~12 KB（后端 MAX_DUMP_BYTES=4096），故报文行数上限远小于日志。
const DRAWER_LOG_MAX = 200;
const DRAWER_PACKET_MAX = 50;
const INLINE_HEX_MAX = 1024; // 单条报文展示的 hex 字符上限（≈512 字节）
const PENDING_LOG_MAX = 400; // flush 周期内 pending 缓冲上限（防高频堆积）
const PENDING_PACKET_MAX = 120;

function fmt(value) {
  if (value === null || value === undefined) return 'null';
  if (typeof value === 'number') return fmtNumber(value);
  if (typeof value === 'object') return JSON.stringify(value);
  return String(value);
}

function fmtNumber(value) {
  if (!Number.isFinite(value)) return String(value);
  if (Number.isInteger(value)) return String(value);
  const rounded = Number(value.toFixed(MAX_DECIMALS));
  if (rounded !== 0) return String(rounded);
  // Never show a live near-zero reading as an exact 0: keep leading digits.
  return String(Number(value.toPrecision(3)));
}

function clock(ms) {
  if (!ms) return '—';
  return new Date(Number(ms)).toLocaleTimeString('zh-CN', { hour12: false });
}

function qualityClass(quality) {
  return quality === 'bad' ? 'bad' : quality === 'uncertain' ? 'uncertain' : 'good';
}

function qualityStatus(quality, label) {
  const cls = quality === 'bad' ? 'bad' : quality === 'uncertain' ? 'uncertain' : 'good';
  const raw = label || quality || 'good';
  const text = typeof raw === 'string' && ['good', 'uncertain', 'bad'].includes(raw.toLowerCase())
    ? raw[0].toUpperCase() + raw.slice(1).toLowerCase()
    : raw;
  return `<span class="status ${cls}"><span class="dot"></span>${esc(text)}</span>`;
}

function runtimeStatus(driver) {
  const stateName = driver.state === 'running' ? 'running' : driver.state === 'failed' ? 'failed' : 'stopped';
  const label = driver.state === 'running' ? 'Running' : driver.state === 'failed' ? 'Failed' : 'Stopped';
  return `<span class="status ${stateName}"><span class="dot"></span>${label}</span>`;
}

function protocolTag(protocol, transport) {
  const normalized = normalizeProtocol({ protocol, options: transport ? { transport } : {} });
  const name = normalized.protocol;
  const effectiveTransport = normalized.transport || transport || '';
  const palette = { modbus: 'blue', opcua: 'teal', s7: 'amber', s7ppi: 'amber', iec104: '', iec101: '', pmu: '', eip: '', melsec: '', fins: '', dlms: '', dlt645: 'amber' };
  return `<span class="tag ${palette[name] || ''}"><span class="dot ${protocolClass(name)}"></span>${esc(name)}${effectiveTransport ? ` · ${esc(effectiveTransport.toUpperCase())}` : ''}</span>`;
}

function protocolClass(protocol) {
  return ['modbus', 'opcua', 's7', 's7ppi', 'dlt645'].includes(protocol) ? `proto-${protocol}` : 'proto-other';
}

function normalizeProtocol(driver) {
  let protocol = driver.protocol || '';
  let transport = driver.options?.transport || driver.transport || '';
  if (protocol === 'modbus-rtu') {
    protocol = 'modbus';
    transport = transport || 'rtu';
  } else if (protocol === 's7-ppi') {
    protocol = 's7ppi';
    transport = transport || 'serial';
  }
  return { protocol, transport };
}

function sourceKind(source) {
  if (!source || typeof source !== 'object') return '';
  return Object.entries(source)
    .filter(([, value]) => value !== null && value !== undefined)
    .map(([key]) => key)
    .join('/');
}

function jsonBlock(value) {
  return `<pre class="code-block">${esc(JSON.stringify(value, null, 2))}</pre>`;
}

function empty(text) {
  return `<div class="empty">${esc(text)}</div>`;
}

function emptyState(text, action = '') {
  return `<div class="panel"><div class="panel-body empty-state-body"><p class="muted">${esc(text)}</p>${action ? `<div class="empty-state-action">${action}</div>` : ''}</div></div>`;
}

function panelHead(title, count, sub, actions) {
  return `<div class="panel-head"><div><div class="panel-title"><h2>${esc(title)}</h2>${count !== undefined ? `<span class="count">${esc(count)}</span>` : ''}</div>${sub ? `<div class="panel-sub">${esc(sub)}</div>` : ''}</div><div class="page-actions">${actions || ''}</div></div>`;
}

function dataTable(headers, rows, emptyText, tableClass = '') {
  const items = rows.filter((row) => String(row ?? '').trim() !== '');
  if (!items.length) return empty(emptyText || '暂无数据');
  const headCells = headers.map((header) => {
    const [label, cls] = Array.isArray(header) ? header : [header, ''];
    return `<th class="${cls || ''}">${esc(label)}</th>`;
  }).join('');
  return `<div class="table-wrap"><table class="data ${tableClass}"><thead><tr>${headCells}</tr></thead><tbody>${items.join('')}</tbody></table></div>`;
}

function setBarWidths(root = document) {
  for (const element of $$('[data-width]', root)) {
    const width = Number(element.dataset.width);
    element.style.width = `${Number.isFinite(width) ? Math.max(0, Math.min(100, width)) : 0}%`;
  }
}

function transportOf(driver) {
  const normalized = normalizeProtocol(driver);
  if (normalized.transport) return normalized.transport;
  if (normalized.protocol === 'iec101' || normalized.protocol === 's7ppi') return 'serial';
  return normalized.protocol ? 'tcp' : '';
}

function qualityCounts() {
  const counts = { good: 0, uncertain: 0, bad: 0, problems: [] };
  for (const [device, variables] of Object.entries(state.values.devices || {})) {
    for (const [variable, value] of Object.entries(variables)) {
      const quality = value.quality || 'good';
      counts[quality] = (counts[quality] || 0) + 1;
      if (quality !== 'good') counts.problems.push({ device, variable, value });
    }
  }
  return counts;
}

function findRuntime(driverId) {
  return state.drivers.find((driver) => driver.id === driverId);
}

/* ---------- header / alerts / overlays ---------- */

function updateHeader() {
  const plant = state.model?.plant || {};
  $('#plant-label').textContent = plant.id || 'plant';
  $('#plant-desc').textContent = plant.name || plant.description || '';
  $('#crumb-plant').textContent = plant.id || 'plant';
  $('#model-chip').textContent = `model ${state.modelVersion ?? '-'}`;
  $('#etag-label').textContent = state.etag || '-';
  $('#conn-etag').textContent = state.etag || '-';
  $('#chip-model').textContent = state.modelVersion ?? '-';
  $('#chip-etag').textContent = state.etag || '-';
  $('#ready-dot').className = `dot ${state.ready ? 'ok' : 'bad'}`;
  $('#ready-label').textContent = state.ready ? 'Ready' : 'Not ready';
  $('#chip-ready').className = `chip hide-sm ${state.ready ? 'ok' : 'bad'}`;
  $('#chip-ready').innerHTML = `<span class="dot"></span>${state.ready ? 'Ready' : 'Not ready'}`;
  for (const kind of ['values', 'events']) {
    const chip = $(`#chip-${kind}`);
    const status = state.sse[kind];
    chip.className = `chip ${status === 'connected' ? '' : status === 'reconnecting' ? 'bad' : 'warn'}`;
    const dotClass = status === 'connected' ? 'ok' : status === 'reconnecting' ? 'bad' : 'warn';
    chip.innerHTML = `<span class="pulse-dot ${dotClass}"></span>${kind}${status === 'connected' ? '' : ` · ${status}`}`;
  }
  const route = routeParts()[0] || 'overview';
  const config = routes[route] || routes.overview;
  $('#crumb-view').textContent = config.label;
  document.title = `simulator-v2 · ${config.label}`;
  $$('.nav-item').forEach((item) => item.classList.toggle('active', item.dataset.nav === (config.parent || route)));
  $('#nav-devices-count').textContent = state.deviceDefs.length || '';
  $('#nav-drivers-count').textContent = state.drivers.length || '';
  $('#nav-types-count').textContent = state.types.length || '';
}

function updateAlert() {
  if (!state.alert) {
    alertBox.classList.add('hidden');
    alertBox.innerHTML = '';
    return;
  }
  const error = state.alert;
  const details = (error.details || []).map((detail) => (typeof detail === 'string'
    ? esc(detail)
    : esc(`${detail.pointer || ''}${detail.message ? ` — ${detail.message}` : ''}`))).join('<br>');
  const references = error.references?.length
    ? `<details class="alert-references"><summary class="mono">${error.references.length} 个引用</summary>${error.references.map((ref) => `<div class="pointer">${esc(ref.kind)} · ${esc(ref.id)} · ${esc(ref.pointer)}</div>`).join('')}</details>`
    : '';
  const extra = [];
  if (error.rollback) extra.push(`rollback: ${error.rollback}`);
  if (error.current_etag) extra.push(`current etag: ${error.current_etag}`);
  if (error.current_model_version !== undefined) extra.push(`current model: ${error.current_model_version}`);
  alertBox.className = `alert-banner ${error.level === 'ok' ? 'ok' : error.level === 'warn' ? '' : 'bad'}`;
  alertBox.innerHTML = `${icon(error.level === 'ok' ? 'i-check' : 'i-alert')}<div class="alert-main"><strong>${esc(error.code || (error.level === 'ok' ? 'OK' : 'Error'))}</strong> ${esc(error.message || '')}${details ? `<div class="mono alert-details">${details}</div>` : ''}${references}${extra.length ? `<div class="muted-small">${esc(extra.join(' · '))}</div>` : ''}
    <div class="page-actions alert-actions"><button class="btn sm" data-action="dismiss-alert">关闭</button><button class="btn sm ghost" data-action="refresh">刷新状态</button>${error.level === 'warn' || error.level === 'bad' ? '<button class="btn sm ghost" data-action="reload-config">重载磁盘配置</button>' : ''}</div></div>`;
  alertBox.classList.remove('hidden');
}

function notify(message, level = 'ok', code = 'saved') {
  state.alert = { level, code, message };
  updateAlert();
}

function notifySave(prefix, result) {
  const apply = result.apply || {};
  const drivers = (apply.drivers || []).map((driver) => `${driver.id}: ${driver.state}${driver.bind ? ` @ ${driver.bind}` : ''}`);
  const warnings = (result.warnings || []).map((warning) => `${warning.code}: ${warning.message || ''}`);
  const details = [
    ...(apply.restart_required ? [`restart_required: ${(apply.restart_reasons || []).join(', ')}`] : []),
    ...drivers,
    ...warnings,
  ];
  state.alert = { code: 'saved', level: 'ok', message: `${prefix} · model ${result.model_version} · etag ${result.etag}`, details };
  updateAlert();
}

function fail(error) {
  state.alert = { ...error, level: 'bad' };
  // A 409 carries the server's live generation. Adopting it through the tracker
  // also invalidates every response still in flight from before this change.
  if (error.current_etag) applyGeneration(null, { etag: error.current_etag }, true);
  updateHeader();
  updateAlert();
}

let toastTimer;
function toast(message) {
  const el = $('#toast');
  el.textContent = message;
  el.classList.add('show');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.classList.remove('show'), 2400);
}

function closeOverlays() {
  drawer.classList.remove('open');
  modal.classList.remove('open');
  scrim.classList.remove('open');
  document.body.classList.remove('locked');
  state.editor = null;
  // 抽屉里可能挂着 observability 实时流；关闭时断开，避免后台泄漏订阅。
  if (typeof closeDrawerStream === 'function') closeDrawerStream();
}

function openDrawer(html, editor) {
  state.editor = editor || null;
  drawer.innerHTML = html;
  drawer.classList.add('open');
  scrim.classList.add('open');
  document.body.classList.add('locked');
}

function openModal(html) {
  modal.innerHTML = html;
  modal.classList.add('open');
  scrim.classList.add('open');
  document.body.classList.add('locked');
}

scrim.addEventListener('click', closeOverlays);
document.addEventListener('keydown', (event) => {
  if (event.key === 'Escape') closeOverlays();
  if (event.key === 'r' && !event.ctrlKey && !event.metaKey && !/INPUT|TEXTAREA|SELECT/.test(document.activeElement?.tagName || '')) {
    event.preventDefault();
    refreshAll();
  }
});

/* ---------- API client ---------- */

// One tracker orders every response against the generation it may not undo.
const generation = createGeneration();

function applyGeneration(token, data, fromServerError) {
  const settled = fromServerError ? generation.adoptServer(data) : generation.apply(token, data);
  if (settled.etag !== null) {
    state.etag = settled.etag;
    state.bootId = settled.bootId;
    state.modelVersion = settled.modelVersion;
  } else if (data && typeof data.model_version === 'number') {
    // A response with no etag (the values stream, /api/v1/model) still observes
    // the live model version. Show it, but it asserts no generation: only an
    // etag feeds If-Match, so it can never strand the operator on a version the
    // server has already moved past.
    state.modelVersion = data.model_version;
  }
  return settled;
}

async function api(path, options = {}) {
  // Writes are serialized on one chain, so a double click or a save racing an
  // event-driven refresh cannot send two If-Match values derived from the same
  // generation.
  if (options.write) return generation.runWrite(() => request(path, options, 'write'));
  return request(path, options, 'read');
}

async function request(path, options, kind) {
  const headers = {};
  if (options.body !== undefined) headers['Content-Type'] = 'application/json';
  if (options.write) {
    if (!state.etag) await refreshStatus();
    headers['If-Match'] = `"${state.etag}"`;
  }
  // Token taken at issue time, which is what makes an "older response" mean
  // "sent earlier", regardless of the order the answers arrive in.
  const token = generation.begin(kind);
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
  applyGeneration(token, data, false);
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
  state.ready = !!status.ready;
  state.features = features.features || [];
  state.model = model;
  state.drivers = drivers.drivers || [];
  state.deviceDefs = devices.devices || [];
  state.values = values;
  state.lastValuesAt = Date.now();
  updateHeader();
}

async function refreshAll() {
  try {
    await refreshStatus();
    await renderRoute();
  } catch (error) {
    fail(error);
  }
}

async function ensureTypes(force = false) {
  if (force || !state.types.length) {
    const data = await api('/api/v1/config/device-types');
    state.types = data.device_types || [];
  }
  if (force || !state.scripts.length) {
    const data = await api('/api/v1/config/scripts');
    state.scripts = data.scripts || [];
  }
  return state.types;
}

async function ensureProtocols(force = false) {
  if (force || !state.protocols.length) {
    const data = await api('/api/v1/config/protocols');
    state.protocols = data.protocols || [];
  }
  return state.protocols;
}

function invalidateConfig() {
  state.types = [];
  state.scripts = [];
  state.protocols = [];
}

/* ---------- routing ---------- */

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
    const config = routes[route] || routes.overview;
    await config.render(parts);
    updateHeader();
  } catch (error) {
    fail(error);
    view.innerHTML = `<div class="panel"><div class="panel-body">加载失败，见上方错误。</div></div>`;
  }
}

$$('.nav-item').forEach((item) => item.addEventListener('click', () => {
  location.hash = `#/${item.dataset.nav}`;
  closeOverlays();
}));
window.addEventListener('hashchange', () => { closeOverlays(); renderRoute(); });

/* ---------- overview ---------- */

async function renderOverview() {
  const [types, plantData] = await Promise.all([ensureTypes(), api('/api/v1/config/plant')]);
  state.simulation = plantData.plant?.simulation || {};
  const quality = qualityCounts();
  const total = quality.good + quality.uncertain + quality.bad;
  const driverStates = { running: 0, failed: 0, stopped: 0 };
  for (const driver of state.drivers) driverStates[driver.state] = (driverStates[driver.state] || 0) + 1;
  const enabledDrivers = state.drivers.filter((driver) => driver.enabled).length;
  const disabledDrivers = state.drivers.length - enabledDrivers;
  const pct = (count) => (total ? (count / total) * 100 : 0).toFixed(1);
  const driverRowsHtml = state.drivers.map((driver) => {
    const normalized = normalizeProtocol(driver);
    return `<tr class="${driver.state === 'failed' ? 'row-bad' : ''}">
      <td><div class="cell-main mono"><a href="#/drivers/${encodeURIComponent(driver.id)}">${esc(driver.id)}</a></div><div class="cell-sub ${driver.state === 'failed' ? 'cell-error' : ''}">${driver.state === 'failed' ? esc(driver.last_error || '运行失败') : esc(transportOf(driver) ? `${normalized.protocol} · ${transportOf(driver).toUpperCase()}` : normalized.protocol)}</div></td>
      <td>${protocolTag(driver.protocol, transportOf(driver))}</td>
      <td>${runtimeStatus(driver)}</td>
      <td class="mono">${esc(driver.bind || '—')}</td>
      <td class="right mono">${driver.devices} / ${driver.points}</td>
      <td><div class="cell-actions">
        <a class="btn icon" href="#/drivers/${encodeURIComponent(driver.id)}" aria-label="详情" title="详情">${icon('i-eye')}</a>
        ${driver.state === 'running'
          ? `<button class="btn icon" data-action="driver-stop" data-id="${esc(driver.id)}" aria-label="停止" title="停止">${icon('i-stop')}</button>`
          : driver.enabled
            ? `<button class="btn icon" data-action="driver-start" data-id="${esc(driver.id)}" aria-label="启动" title="启动">${icon('i-play')}</button>`
            : `<button class="btn icon" data-action="driver-edit" data-id="${esc(driver.id)}" aria-label="编辑" title="编辑">${icon('i-edit')}</button>`}
      </div></td>
    </tr>`;
  }).join('');

  const problemRows = quality.problems.slice(0, 6).map(({ device, variable, value }) => `<div class="quality-item ${qualityClass(value.quality)}"><span class="bar"></span><div><div class="point">${esc(device)}.${esc(variable)}</div><div class="reason">${esc(value.quality)} · ${esc(value.quality_reason || '需要关注')}</div></div><span class="ts">${esc(clock(value.server_ts))}</span></div>`).join('');

  const events = state.events.slice(0, 6).map((event) => `<div class="event-row"><span class="event-time">${esc(clock(event.time))}</span><span><span class="tag ${event.event.startsWith('config') ? 'teal' : event.event.includes('fail') || event.event.includes('reject') ? 'red' : 'blue'}">${esc(event.event)}</span></span><span class="event-msg">${esc(event.driver || '')} ${esc(event.message || '')}</span><span class="event-model">v${event.model_version ?? '—'}</span></div>`).join('');

  view.innerHTML = `
    <div class="page-head">
      <div><div class="eyebrow">Plant / ${esc(state.model?.plant?.id || '-')}</div><h1>总览</h1><p class="page-sub">运行态、协议从站、实时质量与事件的单屏总览</p></div>
      <div class="page-actions"><button class="btn" data-action="refresh">${icon('i-refresh')}刷新</button><button class="btn" data-action="driver-new">${icon('i-plus')}新建从站</button></div>
    </div>
    <div class="kpi-grid">
      <article class="kpi"><div class="kpi-top"><span class="kpi-label">虚拟设备</span><span class="kpi-icon blue">${icon('i-cpu')}</span></div><div class="kpi-value">${state.deviceDefs.length}</div><div class="kpi-foot">${state.deviceDefs.filter((device) => device.enabled).length} 启用 · ${state.deviceDefs.filter((device) => !device.enabled).length} 禁用</div><div class="kpi-meter"><span class="ok" data-width="${state.deviceDefs.length ? (state.deviceDefs.filter((d) => d.enabled).length / state.deviceDefs.length) * 100 : 0}"></span><span class="idle"></span></div></article>
      <article class="kpi"><div class="kpi-top"><span class="kpi-label">协议从站</span><span class="kpi-icon teal">${icon('i-plug')}</span></div><div class="kpi-value">${state.drivers.length}</div><div class="kpi-foot"><span class="dot ok"></span>${driverStates.running} 运行<span class="dot bad"></span>${driverStates.failed} 失败<span class="dot stopped"></span>${disabledDrivers} 禁用</div><div class="kpi-meter"><span class="ok" data-width="${state.drivers.length ? (driverStates.running / state.drivers.length) * 100 : 0}"></span><span class="bad" data-width="${state.drivers.length ? (driverStates.failed / state.drivers.length) * 100 : 0}"></span><span class="idle"></span></div></article>
      <article class="kpi"><div class="kpi-top"><span class="kpi-label">仿真点位</span><span class="kpi-icon">${icon('i-dot-list')}</span></div><div class="kpi-value">${total}</div><div class="kpi-foot">实时 only · SSE 200 ms</div><div class="kpi-meter"><span class="ok" data-width="100"></span></div></article>
      <article class="kpi"><div class="kpi-top"><span class="kpi-label">实时质量</span><span class="kpi-icon green">${icon('i-activity')}</span></div><div class="kpi-value">${quality.good}<small>Good</small></div><div class="kpi-foot"><span class="dot warn"></span>${quality.uncertain} Uncertain<span class="dot bad"></span>${quality.bad} Bad</div><div class="kpi-meter"><span class="ok" data-width="${pct(quality.good)}"></span><span class="warn" data-width="${pct(quality.uncertain)}"></span><span class="bad" data-width="${pct(quality.bad)}"></span></div></article>
    </div>
    <div class="meta-strip">
      <div class="meta-cell"><div class="k">仿真时钟</div><div class="v">${esc(state.simulation.clock || '—')}</div></div>
      <div class="meta-cell"><div class="k">Tick</div><div class="v mono">${esc(state.simulation.tick_ms ?? '—')} ms</div></div>
      <div class="meta-cell"><div class="k">Sim time</div><div class="v mono">${(state.values.sim_time_s ?? 0).toFixed(3)} s</div></div>
      <div class="meta-cell"><div class="k">Time scale</div><div class="v mono">×${esc(state.simulation.time_scale ?? 1)}</div></div>
      <div class="meta-cell"><div class="k">模型版本</div><div class="v">${state.modelVersion ?? '—'} <span class="etag">${esc(state.etag || '-')}</span></div></div>
    </div>
    <div class="stack">
      <section class="panel">
        ${panelHead('驱动运行', state.drivers.length, '配置启用态与运行态分开显示；动态端口以实际 bind 为准', '<a class="btn ghost sm" href="#/drivers">全部从站 ›</a>')}
        ${state.drivers.length ? `<div class="table-wrap"><table class="data compact"><thead><tr><th>从站</th><th>协议 / 传输</th><th>运行态</th><th>实际绑定</th><th class="right">设备 / 点位</th><th class="right">操作</th></tr></thead><tbody>${driverRowsHtml}</tbody></table></div>` : empty('暂无协议从站。新建一个从站开始投影。')}
      </section>
      <div class="overview-pair">
        <section class="panel">
          ${panelHead('实时质量', `${quality.bad + quality.uncertain} 异常`, '从值快照派生，不是设备级 degraded 字段', '<a class="btn ghost sm" href="#/live">实时数据 ›</a>')}
          <div class="panel-body">
            <div class="quality-head"><div class="quality-big">${quality.good}<small>/ ${total} Good</small></div><div class="caption quality-summary">${quality.uncertain} Uncertain<br>${quality.bad} Bad</div></div>
            <div class="quality-bar"><span class="good" data-width="${pct(quality.good)}"></span><span class="uncertain" data-width="${pct(quality.uncertain)}"></span><span class="bad" data-width="${pct(quality.bad)}"></span></div>
            <div class="quality-list">${problemRows || '<div class="caption quality-empty">全部点位 Good。</div>'}</div>
          </div>
        </section>
        <section class="panel">
          ${panelHead('运行事件', '内存 · 200', '来自 /api/v1/events/stream，仅当前页面保留', '<a class="btn ghost sm" href="#/config">配置与事件 ›</a>')}
          <div class="event-list">${events || empty('暂无事件')}</div>
        </section>
      </div>
    </div>`;
  setBarWidths(view);
}

/* ---------- devices ---------- */

function deviceQuality(deviceId) {
  const values = state.values.devices?.[deviceId] || {};
  const entries = Object.values(values);
  if (!entries.length) return { count: 0, bad: 0, uncertain: 0 };
  return {
    count: entries.length,
    bad: entries.filter((value) => value.quality === 'bad').length,
    uncertain: entries.filter((value) => value.quality === 'uncertain').length,
  };
}

function deviceQualityBadge(device) {
  if (!device.enabled) return '<span class="status stopped"><span class="dot"></span>Disabled</span>';
  const quality = deviceQuality(device.id);
  if (quality.bad) return `<span class="status bad"><span class="dot"></span>Bad · ${quality.bad}</span>`;
  if (quality.uncertain) return `<span class="status uncertain"><span class="dot"></span>Uncertain · ${quality.uncertain}</span>`;
  return '<span class="status good"><span class="dot"></span>Good</span>';
}

function matchesDeviceFilter(device) {
  const { text, type, status } = state.deviceFilter;
  if (type && device.type !== type) return false;
  if (status === 'enabled' && !device.enabled) return false;
  if (status === 'disabled' && device.enabled) return false;
  if (status === 'bad') {
    const quality = deviceQuality(device.id);
    if (!quality.bad && !quality.uncertain) return false;
  }
  if (text) {
    const haystack = `${device.id} ${device.name || ''} ${device.type} ${device.script || ''}`.toLowerCase();
    if (!haystack.includes(text.toLowerCase())) return false;
  }
  return true;
}

function deviceTableRow(device) {
  const quality = deviceQuality(device.id);
  return `<tr class="${device.enabled && quality.bad ? 'row-bad' : ''}">
    <td><div class="cell-main mono"><a href="#/devices/${encodeURIComponent(device.id)}">${esc(device.id)}</a></div><div class="cell-sub">${esc(device.name || device.type)} · <span class="tag outline tight">${esc(device.type)}</span></div></td>
    <td><button class="switch ${device.enabled ? 'on' : ''}" role="switch" aria-checked="${device.enabled}" aria-label="启用 ${esc(device.id)}" data-action="device-toggle" data-id="${esc(device.id)}" data-enabled="${device.enabled}"></button></td>
    <td class="mono">${esc(device.script || '—')}</td>
    <td class="mono">${device.tick_ms} ms</td>
    <td class="right mono">${device.variable_count}</td>
    <td><div class="chip-list">${(device.selected_by_drivers || []).map((driver) => `<a class="tag blue" href="#/drivers/${encodeURIComponent(typeof driver === 'string' ? driver : driver.id)}">${esc(typeof driver === 'string' ? driver : driver.id)}</a>`).join('') || '<span class="faint">—</span>'}</div></td>
    <td><div class="chip-list">${(device.mapped_by_drivers || []).map((driver) => `<span class="tag amber">${esc(typeof driver === 'string' ? driver : driver.id)}</span>`).join('') || '<span class="faint">—</span>'}</div></td>
    <td>${deviceQualityBadge(device)}</td>
    <td><div class="cell-actions">
      <a class="btn icon" href="#/devices/${encodeURIComponent(device.id)}" aria-label="详情" title="详情">${icon('i-eye')}</a>
      <button class="btn icon" data-action="device-edit" data-id="${esc(device.id)}" aria-label="编辑" title="编辑">${icon('i-edit')}</button>
      <button class="btn icon danger" data-action="device-delete" data-id="${esc(device.id)}" aria-label="删除" title="删除">${icon('i-trash')}</button>
    </div></td>
  </tr>`;
}

function deviceCard(device) {
  const quality = deviceQuality(device.id);
  return `<article class="device-card">
    <div class="dc-top"><div><div class="dc-id"><a href="#/devices/${encodeURIComponent(device.id)}">${esc(device.id)}</a></div><div class="dc-name">${esc(device.name || '')} · ${esc(device.type)}</div></div><button class="switch ${device.enabled ? 'on' : ''}" role="switch" aria-checked="${device.enabled}" aria-label="启用 ${esc(device.id)}" data-action="device-toggle" data-id="${esc(device.id)}" data-enabled="${device.enabled}"></button></div>
    <div class="dc-stats"><div class="dc-stat"><div class="k">变量</div><div class="v mono">${device.variable_count}</div></div><div class="dc-stat"><div class="k">Tick</div><div class="v mono">${device.tick_ms} ms</div></div><div class="dc-stat"><div class="k">质量</div><div class="v">${deviceQualityBadge(device)}</div></div></div>
    <div class="dc-tags">${(device.selected_by_drivers || []).map((driver) => `<span class="tag blue">${esc(typeof driver === 'string' ? driver : driver.id)}</span>`).join('') || ''}<span class="tag outline mono">${esc(device.script || '—')}</span></div>
    <div class="dc-foot"><span class="caption">选择 ${device.selected_by_drivers?.length || 0} · 映射 ${device.mapped_by_drivers?.length || 0}</span><div class="inline-actions"><a class="btn icon" href="#/devices/${encodeURIComponent(device.id)}" aria-label="详情">${icon('i-eye')}</a><button class="btn icon" data-action="device-edit" data-id="${esc(device.id)}" aria-label="编辑">${icon('i-edit')}</button></div></div>
  </article>`;
}

function deviceResultsHtml(filtered) {
  if (state.deviceMode === 'cards') {
    return `<div class="device-cards">${filtered.map(deviceCard).join('') || empty('没有匹配的设备')}</div>`;
  }
  return `<section class="panel">${dataTable(['设备', '启用', '脚本', 'Tick', ['变量', 'right'], '选择驱动', '映射驱动', '实时质量', ['操作', 'right']], filtered.map(deviceTableRow), '没有匹配的设备')}<div class="panel-foot"><span>显示顺序与声明一致（含 disabled）</span><span>地址分配：modbus unit_id ≤ 247 · iec104 ca ≤ 254</span></div></section>`;
}

async function renderDevices() {
  const [data, types] = await Promise.all([api('/api/v1/config/devices'), ensureTypes()]);
  state.devices = data.devices || [];
  const filtered = state.devices.filter(matchesDeviceFilter);
  const quality = qualityCounts();
  view.innerHTML = `
    <div class="page-head">
      <div><div class="eyebrow">Workspace / Devices</div><h1>虚拟设备</h1><p class="page-sub">设备实例、脚本、协议归属与实时质量 · 共 ${state.devices.length} 台</p></div>
      <div class="page-actions"><button class="btn" data-action="refresh">${icon('i-refresh')}刷新</button><button class="btn" data-action="device-clone">${icon('i-layers')}克隆</button><button class="btn primary" data-action="device-new">${icon('i-plus')}新建设备</button></div>
    </div>
    <div class="toolbar">
      <div class="btn-group" role="group" aria-label="视图切换"><button class="${state.deviceMode === 'table' ? 'active' : ''}" data-action="device-mode" data-mode="table">表格</button><button class="${state.deviceMode === 'cards' ? 'active' : ''}" data-action="device-mode" data-mode="cards">卡片</button></div>
      <label class="searchbox">${icon('i-search')}<span class="sr-only">搜索设备</span><input type="search" id="device-search" placeholder="按 id、名称或脚本过滤…" value="${esc(state.deviceFilter.text)}"></label>
      <select class="select" id="device-type-filter" aria-label="类型过滤"><option value="">全部类型</option>${types.map((type) => `<option value="${esc(type.id)}" ${state.deviceFilter.type === type.id ? 'selected' : ''}>${esc(type.id)}</option>`).join('')}</select>
      <select class="select" id="device-status-filter" aria-label="启用状态"><option value="">全部状态</option><option value="enabled" ${state.deviceFilter.status === 'enabled' ? 'selected' : ''}>仅启用</option><option value="disabled" ${state.deviceFilter.status === 'disabled' ? 'selected' : ''}>仅禁用</option><option value="bad" ${state.deviceFilter.status === 'bad' ? 'selected' : ''}>仅质量异常</option></select>
      <span class="caption push-right" id="device-count-note">${state.devices.length} 台 · ${filtered.length} 匹配 · Good ${quality.good}</span>
    </div>
    <div id="device-results">${deviceResultsHtml(filtered)}</div>`;
  $('#device-search').addEventListener('input', (event) => {
    state.deviceFilter.text = event.target.value;
    const filteredDevices = state.devices.filter(matchesDeviceFilter);
    $('#device-results').innerHTML = deviceResultsHtml(filteredDevices);
    $('#device-count-note').textContent = `${state.devices.length} 台 · ${filteredDevices.length} 匹配 · Good ${quality.good}`;
  });
  $('#device-type-filter').addEventListener('change', (event) => { state.deviceFilter.type = event.target.value; renderDevices(); });
  $('#device-status-filter').addEventListener('change', (event) => { state.deviceFilter.status = event.target.value; renderDevices(); });
}

function openCloneDeviceModal() {
  if (!state.devices.length) {
    toast('暂无可克隆的设备');
    return;
  }
  openModal(`
    <div class="modal-head"><div><h2 id="modal-title">克隆虚拟设备</h2><div class="sub">以选中设备预填新建设备表单，可指定新 id</div></div><button class="btn icon" data-action="close-editor" aria-label="关闭">${icon('i-close')}</button></div>
    <div class="modal-body">
      <label class="field"><span>来源设备</span><select class="select" id="clone-source">${state.devices.map((device) => `<option value="${esc(device.id)}">${esc(device.id)} · ${esc(device.type)}${device.enabled ? '' : ' · disabled'}</option>`).join('')}</select></label>
      <div class="inline-note info">${icon('i-shield')}<span>不新增克隆接口：打开表单后以 <span class="mono">POST /api/v1/config/devices</span> 保存；协议首地址未填时由服务端重新分配。</span></div>
    </div>
    <div class="modal-foot"><button class="btn" data-action="close-editor">取消</button><button class="btn primary" id="confirm-clone">继续</button></div>`);
  $('#confirm-clone').addEventListener('click', async () => {
    try {
      const id = $('#clone-source').value;
      const [detail] = await Promise.all([api(`/api/v1/config/devices/${encodeURIComponent(id)}`), ensureTypes()]);
      closeOverlays();
      openDeviceEditor(null, detail.device);
    } catch (error) {
      fail(error);
    }
  });
}

async function renderDeviceDetail(id) {
  const [data] = await Promise.all([api(`/api/v1/config/devices/${encodeURIComponent(id)}`), ensureTypes()]);
  const device = data.device;
  const runtimeDevice = state.deviceDefs.find((item) => item.id === id);
  const effectiveTick = device.tick_ms ?? runtimeDevice?.tick_ms ?? state.simulation.tick_ms ?? '—';
  const typeDefaultScript = state.types.find((type) => type.id === device.type)?.default_script || null;
  const effectiveScript = device.script || typeDefaultScript;
  const scriptExists = effectiveScript ? state.scripts.some((script) => script.name === effectiveScript) : null;
  const values = state.values.devices?.[id] || {};
  const valuesHtml = (data.effective_variables || []).map((variable) => {
    const value = values[variable.id];
    const writable = variable.owner === 'client' && variable.access === 'RW' && device.enabled;
    return `<tr>
      <td><div class="cell-main mono">${esc(variable.id)}</div><div class="cell-sub">${esc(variable.description || '')}</div></td>
      <td><span class="tag outline mono">${esc(variable.type)}</span> <span class="tag outline">${esc(variable.kind)}</span> <span class="tag ${variable.access === 'RW' ? 'blue' : 'outline'}">${esc(variable.access)}</span></td>
      <td class="mono">${esc(variable.unit || '—')} <span class="muted">${variable.range ? esc(variable.range.join('–')) : ''}</span></td>
      <td>${sourceKind(variable.source) ? `<span class="tag">${esc('source · ' + sourceKind(variable.source))}</span>` : '<span class="faint">—</span>'}</td>
      <td><span class="origin ${esc(variable.origin)}">${esc(variable.origin)}</span></td>
      <td class="right value-cell" data-device-cell data-device-var="${esc(variable.id)}">${value ? esc(fmt(value.value)) : '—'}</td>
      <td><div class="cell-actions">${writable ? `<button class="btn sm" data-action="write-value" data-device="${esc(id)}" data-variable="${esc(variable.id)}">写值</button>` : ''}<button class="btn icon" data-action="variable-edit" data-type="${esc(device.type)}" data-variable="${esc(variable.id)}" aria-label="编辑" title="编辑">${icon('i-edit')}</button></div></td>
    </tr>`;
  }).join('');
  const overrides = Object.keys(device.overrides || {});
  const lua = device.lua || {};
  view.innerHTML = `
    <a class="back-link" href="#/devices">${icon('i-arrow-left')}虚拟设备</a>
    <div class="detail-head">
      <div><div class="title-row"><h1>${esc(device.id)}</h1><span class="tag outline">${esc(device.type)}</span>${device.enabled ? '<span class="status running"><span class="dot"></span>Enabled</span>' : '<span class="status stopped"><span class="dot"></span>Disabled</span>'}</div>
      <div class="sub">${esc(device.name || device.description || '')} · 脚本 <span class="mono">${esc(effectiveScript || '(未设置)')}</span></div></div>
      <div class="page-actions">
        <button class="btn" data-action="device-script-reload" data-id="${esc(id)}">${icon('i-refresh')}重载脚本</button>
        <button class="btn" data-action="device-edit" data-id="${esc(id)}">${icon('i-edit')}编辑设备</button>
        <button class="btn danger-ghost" data-action="device-delete" data-id="${esc(id)}">${icon('i-trash')}删除</button>
      </div>
    </div>
    <div class="detail-meta">
      <span class="meta-chip">脚本 <strong class="mono">${esc(effectiveScript || '(未设置)')}</strong></span>
      <span class="meta-chip">Tick <strong class="mono">${esc(effectiveTick)} ms</strong></span>
      <span class="meta-chip">有效变量 <strong class="mono">${data.effective_variables?.length || 0}</strong></span>
      <span class="meta-chip">选择驱动 <strong class="mono">${(data.selected_by_drivers || []).map((driver) => driver.id).join(', ') || '—'}</strong></span>
      <span class="meta-chip">映射驱动 <strong class="mono">${(data.mapped_by_drivers || []).map((driver) => driver.id).join(', ') || '—'}</strong></span>
    </div>
    <div class="grid main-side">
      <div class="stack">
        <section class="panel">
          ${panelHead('有效变量', data.effective_variables?.length || 0, '类型定义 + 实例 override 合并后的最终结果', '')}
          ${dataTable(['变量', '类型 / 属性', '单位 / 范围', '来源', '归属', ['实时值', 'right'], ['操作', 'right']], [valuesHtml], '无变量')}
          <div class="panel-foot"><span>变量编辑不允许修改 id；owner/access/source 约束由服务端校验。</span><span>实时 only · 无历史</span></div>
        </section>
        <section class="panel">
          ${panelHead('实例 override 与 Lua 覆盖项', '', '仅对当前设备生效，不改变类型定义', '<button class="btn sm" data-action="device-edit" data-id="' + esc(id) + '">编辑覆盖</button>')}
          <div class="panel-body"><div class="split-2">
            <div class="stack sm"><div class="section-label">Overrides</div>${overrides.length ? overrides.map((key) => `<div class="kv"><span class="k mono">${esc(key)}</span><span class="v mono">${esc(JSON.stringify(device.overrides[key]))}</span></div>`).join('') : '<div class="caption">无实例覆盖。</div>'}</div>
            <div class="stack sm"><div class="section-label">Lua 覆盖项</div>${Object.keys(lua).length ? Object.entries(lua).map(([key, value]) => `<div class="kv"><span class="k mono">${esc(key)}</span><span class="v mono">${esc(JSON.stringify(value))}</span></div>`).join('') : '<div class="caption">使用全局 lua 默认值。</div>'}</div>
          </div></div>
        </section>
      </div>
      <div class="stack">
        <section class="panel">
          ${panelHead('实时值与写值', '', 'GET /devices/{id}/values + SSE', '<span class="status good"><span class="dot"></span>SSE live</span>')}
          <div class="panel-body stack xs">
            ${(data.effective_variables || []).map((variable) => {
              const value = values[variable.id];
              const writable = variable.owner === 'client' && variable.access === 'RW' && device.enabled;
              return `<div class="kv"><span class="k mono">${esc(variable.id)}</span><span class="v"><span class="value-cell" data-device-value data-device-var="${esc(variable.id)}">${value ? esc(fmt(value.value)) : '—'}</span> ${esc(variable.unit || '')} <span data-device-quality data-device-var="${esc(variable.id)}">${value ? qualityStatus(value.quality, value.quality) : ''}</span>${writable ? ` <button class="btn sm offset-left" data-action="write-value" data-device="${esc(id)}" data-variable="${esc(variable.id)}">写值</button>` : ''}</span></div>`;
            }).join('') || '<div class="caption">无变量。</div>'}
            <div class="inline-note info mt-8">${icon('i-clock')}<span>仅 owner=client && access=RW 且设备启用时显示写值入口。提交前做类型/范围提示，服务端回执为准。</span></div>
          </div>
        </section>
        <section class="panel">
          ${panelHead('协议归属', '', '配置选择范围 ≠ 实际投影', '<a class="btn ghost sm" href="#/drivers">驱动列表 ›</a>')}
          <div class="panel-body stack sm">
            <div class="kv"><span class="k">selected_by_drivers</span><span class="v"><div class="chip-list">${(data.selected_by_drivers || []).map((driver) => `<a class="tag ${driver.enabled ? 'blue' : 'outline'}" href="#/drivers/${encodeURIComponent(driver.id)}">${esc(driver.id)}</a>`).join('') || '<span class="faint">—</span>'}</div></span></div>
            <div class="kv"><span class="k">mapped_by_drivers</span><span class="v"><div class="chip-list">${(data.mapped_by_drivers || []).map((driver) => `<span class="tag amber">${esc(driver.id)}</span>`).join('') || '<span class="faint">—（走设备 bindings 自动映射）</span>'}</div></span></div>
            <div class="section-label">Bindings</div>
            ${jsonBlock(device.bindings || {})}
            <div class="caption">驱动选择范围包含 disabled 驱动；实际投影以 resolved 为准。</div>
          </div>
        </section>
        <section class="panel">
          ${panelHead('脚本', '', 'MVP 仅选择与重载，不做在线 Lua 编辑')}
          <div class="panel-body stack sm">
            <div class="kv"><span class="k">设备脚本</span><span class="v mono">${esc(device.script || '(类型默认)')}</span></div>
            <div class="kv"><span class="k">类型默认脚本</span><span class="v mono">${esc(typeDefaultScript || '—')}</span></div>
            <div class="kv"><span class="k">文件状态</span><span class="v">${scriptExists === null ? '<span class="faint">未设置脚本</span>' : scriptExists ? '<span class="status good"><span class="dot"></span>存在</span>' : '<span class="status bad"><span class="dot"></span>缺失</span>'}</span></div>
            <label class="check-row"><input type="checkbox" id="reset-state"> reset_state（重载时重置 ctx.state）</label>
            <button class="btn" data-action="device-script-reload" data-id="${esc(id)}">${icon('i-refresh')}重载脚本</button>
          </div>
        </section>
      </div>
    </div>`;
}

/* ---------- device types ---------- */

function typeById(id) {
  return state.types.find((type) => type.id === id);
}

async function renderTypes() {
  await ensureTypes();
  const selected = state.selectedType && typeById(state.selectedType) ? state.selectedType : state.types[0]?.id;
  if (selected) return renderTypeDetail(selected);
  view.innerHTML = `
    <div class="page-head"><div><div class="eyebrow">Workspace / Device types</div><h1>设备类型</h1><p class="page-sub">类型定义、变量模板、默认脚本与引用关系</p></div>
    <div class="page-actions"><button class="btn primary" data-action="type-new">${icon('i-plus')}新建类型</button></div></div>
    ${emptyState('还没有设备类型。创建类型后再派生设备。', '<button class="btn primary" data-action="type-new">新建类型</button>')}`;
}

async function renderTypeDetail(id) {
  const [types, data] = await Promise.all([ensureTypes(), api(`/api/v1/config/device-types/${encodeURIComponent(id)}`)]);
  state.selectedType = id;
  const type = data.device_type;
  const typeList = types.map((item) => `<button class="type-item ${item.id === id ? 'active' : ''}" data-action="type-select" data-id="${esc(item.id)}"><span class="tid">${esc(item.id)}</span><span class="tdesc">${esc(item.description || '')}</span><span class="tmeta">${item.variables?.length || 0} 变量 · ${item.instance_count || 0} 实例 · ${esc(item.default_script || '—')}</span></button>`).join('');
  const variableRows = (type.variables || []).map((variable) => `<tr>
    <td><div class="cell-main mono">${esc(variable.id)}</div><div class="cell-sub">${esc(variable.description || '')}</div></td>
    <td><span class="tag outline mono">${esc(variable.type)}</span></td>
    <td><span class="tag outline">${esc(variable.kind)}</span> <span class="tag ${variable.access === 'RW' ? 'blue' : 'outline'}">${esc(variable.access)}</span></td>
    <td><span class="tag ${variable.owner === 'client' ? 'blue' : variable.owner === 'script' ? 'teal' : ''}">${esc(variable.owner)}</span></td>
    <td class="mono">${esc(variable.unit || '—')}${variable.range ? ` · ${esc(variable.range.join('–'))}` : ''}</td>
    <td>${sourceKind(variable.source) ? `<span class="tag">${esc('source · ' + sourceKind(variable.source))}</span>` : '<span class="faint">—</span>'}</td>
    <td><div class="cell-actions"><button class="btn icon" data-action="variable-edit" data-type="${esc(id)}" data-variable="${esc(variable.id)}" aria-label="编辑">${icon('i-edit')}</button><button class="btn icon danger" data-action="variable-delete" data-type="${esc(id)}" data-variable="${esc(variable.id)}" aria-label="删除">${icon('i-trash')}</button></div></td>
  </tr>`).join('');
  view.innerHTML = `
    <div class="page-head"><div><div class="eyebrow">Workspace / Device types</div><h1>设备类型</h1><p class="page-sub">类型定义、变量模板、默认脚本与引用关系 · ${types.length} 个类型</p></div>
    <div class="page-actions"><button class="btn primary" data-action="type-new">${icon('i-plus')}新建类型</button></div></div>
    <div class="grid side-main">
      <section class="panel">${panelHead('类型库', types.length, '按 id 稳定排序')}<div class="type-list">${typeList}</div></section>
      <section class="panel">
        <div class="panel-head">
          <div><div class="panel-title"><h2 class="mono">${esc(id)}</h2><span class="tag teal">${data.used_by_devices?.length || 0} 个实例</span></div><div class="panel-sub">${esc(type.description || '')}</div></div>
          <div class="page-actions"><button class="btn sm" data-action="type-edit" data-id="${esc(id)}">${icon('i-edit')}编辑类型</button><button class="btn sm danger-ghost" data-action="type-delete" data-id="${esc(id)}" ${data.used_by_devices?.length || data.used_by_drivers?.length ? 'disabled title="被引用，无法删除"' : ''}>${icon('i-trash')}删除</button></div>
        </div>
        <div class="panel-body stack sm">
          <div class="chip-list">
            <span class="meta-chip">默认脚本 <strong class="mono">${esc(type.default_script || '—')}</strong></span>
            <span class="meta-chip">默认 bindings <strong class="mono">${esc(Object.keys(type.bindings || {}).join(' · ') || '—')}</strong></span>
            <span class="meta-chip">被驱动引用 <strong class="mono">${esc((data.used_by_drivers || []).map((driver) => driver.id).join(', ') || '—')}</strong></span>
          </div>
          <section class="panel flat">
            ${panelHead('变量模板', type.variables?.length || 0, '', `<button class="btn primary sm" data-action="variable-new" data-type="${esc(id)}">${icon('i-plus')}添加变量</button>`)}
            ${dataTable(['变量', '类型', 'kind / access', 'owner', '单位 / 范围', '来源', ['操作', 'right']], [variableRows], '无变量')}
            <div class="panel-foot"><span>变量删除会检查实例 override、depends_on、驱动 mapping 与 filter.groups 引用。</span><span>保存后重校验全部实例</span></div>
          </section>
          <div class="inline-note info">${icon('i-shield')}<span><strong>校验约束提示：</strong>owner=client 时 access 只能为 RW；owner=script 时变量由脚本写入；owner=source 需要合法的 source 定义。前端只做即时提示，最终以 422 JSON Pointer 为准。</span></div>
        </div>
      </section>
    </div>`;
}

/* ---------- drivers ---------- */

/// 把报文的空格分隔 hex 串转成 ASCII 预览（不可打印字节显示为 `.`）。
function hexToAscii(hex) {
  const bytes = String(hex || '').split(/\s+/).filter((t) => /^[0-9a-fA-F]{2}$/.test(t));
  return bytes.map((b) => {
    const code = parseInt(b, 16);
    return code >= 32 && code < 127 ? String.fromCharCode(code) : '.';
  }).join('');
}

/// 报文行（方向 / 长度 / 时间 / hex / ascii）——抽屉内紧凑展示，结构对齐 rs-iot v2 报文面。
/// hex 超过 INLINE_HEX_MAX 字符时只渲染前段并标注省略（长帧不撑爆 DOM）。
function packetRowHtml(entry) {
  const f = entry.fields || {};
  const dir = String(f.dir || '').toLowerCase();
  const total = Number(f.total_len);
  const full = String(f.hex || '');
  const len = Number.isFinite(total) && total > 0 ? total : (full ? full.split(/\s+/).length : 0);
  const shown = full.length > INLINE_HEX_MAX ? full.slice(0, INLINE_HEX_MAX) : full;
  const moreBytes = shown === full ? 0 : (full.length - INLINE_HEX_MAX) / 3 | 0;
  return `<div class="dd-packet" data-dir="${esc(dir)}">
    <div class="dd-packet-head">
      <span class="pkt-dir ${dir}">${esc(dir ? dir.toUpperCase() : '—')}</span>
      <span class="pkt-len mono">${len} B</span>
      ${f.pipe ? `<span class="pkt-pipe mono">${esc(f.pipe)}</span>` : ''}
      <span class="pkt-ts mono">${esc(clock(Date.parse(entry.ts) || 0))}</span>
    </div>
    <code class="dd-hex">${esc(shown) || '—'}${moreBytes ? ` <span class="faint">… (+${moreBytes} B)</span>` : ''}</code>
    <span class="dd-ascii mono">${esc(hexToAscii(shown))}${moreBytes ? ' …' : ''}</span>
  </div>`;
}

/// 运行日志行（级别 / 目标 / 消息）——复用日志页的 .log-row 视觉，但抽屉内紧凑。
function ddLogRowHtml(entry) {
  const level = String(entry.level || '').toLowerCase();
  const driver = entry.fields?.driver_id || '';
  return `<div class="dd-log">
    <span class="log-level ${esc(level)}">${esc(entry.level || '')}</span>
    <span class="dd-log-body"><span class="log-target">${esc(entry.target || '')}${driver ? ` · ${esc(driver)}` : ''}</span>
    <span class="log-message">${esc(entry.message || '')}</span></span>
    <span class="log-time">${esc(clock(Date.parse(entry.ts) || 0))}</span>
  </div>`;
}

/// 抽屉内过滤器状态（移植 rs-iot 实例详情抽屉的过滤语义：日志级别 chips + 搜索；
/// 报文方向 chips + hex/ASCII 搜索）。过滤在**已缓冲行**上做，不改后端查询。
const ddFilter = { logLevel: 'all', logQ: '', pktDir: 'all', pktQ: '', pktView: 'hex' };
const DD_LEVELS = [['all', '全部'], ['info', 'Info'], ['warn', 'Warn'], ['error', 'Error']];
const DD_DIRS = [['all', '全部'], ['tx', 'TX'], ['rx', 'RX']];
const DD_VIEWS = [['hex', 'HEX'], ['ascii', 'ASCII']];

/// 一行日志是否通过当前过滤器（级别 + 文本）。级别阈值语义：选 info 显示 info 及以上。
function ddLogPasses(html) {
  if (!ddFilter.logQ) return true;
  return html.textContent.toLowerCase().includes(ddFilter.logQ);
}
/// 按当前过滤器重扫抽屉缓冲（不重新取数，纯前端过滤）。
function applyDrawerFilters() {
  const logsBox = $('#dd-logs');
  if (logsBox) {
    const lvl = ddFilter.logLevel;
    for (const el of logsBox.querySelectorAll('.dd-log')) {
      const level = (el.querySelector('.log-level')?.textContent || '').trim().toLowerCase();
      let ok = ddLogPasses(el);
      if (ok && lvl !== 'all') {
        // 阈值语义：info 命中 info/warn/error；warn 命中 warn/error；error 仅 error。
        const rank = { error: 3, warn: 2, info: 1 }[level] ?? 1;
        const min = { info: 1, warn: 2, error: 3 }[lvl];
        ok = rank >= min;
      }
      el.classList.toggle('hidden', !ok);
    }
  }
  const pktsBox = $('#dd-packets');
  if (pktsBox) {
    // 每次按**当前**过滤条件重算（不能只读插入时的 data-pass，否则切 chip 不生效）。
    for (const el of pktsBox.querySelectorAll('.dd-packet')) {
      const dir = (el.dataset.dir || '').toLowerCase();
      let ok = ddFilter.pktDir === 'all' || dir === ddFilter.pktDir;
      if (ok && ddFilter.pktQ) ok = el.textContent.toLowerCase().includes(ddFilter.pktQ);
      el.classList.toggle('hidden', !ok);
    }
  }
}

/// 打开协议从站「日志 / 报文」抽屉。`tab` 为 'logs' | 'packets'。
/// 数据来自 /api/v1/logs/recent（初始快照）+ /api/v1/observability/stream（实时流）。
async function openDriverDetailDrawer(id, tab = 'logs') {
  const live = findRuntime(id) || {};
  const traceKind = live.trace_kind || 'none';
  // 每次打开抽屉重置过滤器（与 rs-iot 打开实例详情时一致）。
  ddFilter.logLevel = 'all'; ddFilter.logQ = ''; ddFilter.pktDir = 'all'; ddFilter.pktQ = ''; ddFilter.pktView = 'hex';
  // 初次打开时挂实时流（log + packet），关闭抽屉时由 closeOverlays 断开。
  closeDrawerStream();
  openDrawer(`
    <div class="drawer-head">
      <div><div class="eyebrow">Driver · ${esc(live.protocol || '')}</div><h2 class="mono">${esc(id)}</h2>
      <div class="sub">运行日志与通讯报文 · ${traceKind === 'raw' ? '报文 face = raw' : '该协议仅日志'}</div></div>
      <button class="btn icon" data-action="close-editor" aria-label="关闭" title="关闭">${icon('i-close')}</button>
    </div>
    <div class="drawer-body dd-drawer">
      <div class="toolbar">
        <div class="segmented" role="tablist">
          <button class="dd-tab ${tab === 'logs' ? 'active' : ''}" data-action="driver-detail-tab" data-id="${esc(id)}" data-tab="logs">运行日志</button>
          <button class="dd-tab ${tab === 'packets' ? 'active' : ''}" data-action="driver-detail-tab" data-id="${esc(id)}" data-tab="packets">通讯报文</button>
        </div>
        <label class="check-row"><input type="checkbox" id="dd-live" checked> 实时</label>
        <button class="btn sm ghost" data-action="driver-detail-refresh" data-id="${esc(id)}" data-tab="${tab}">${icon('i-refresh')}刷新</button>
      </div>
      <div id="dd-panel-logs" class="dd-panel ${tab === 'logs' ? '' : 'hidden'}">
        <div class="toolbar dd-filter">
          <div class="btn-group" role="group" aria-label="日志级别">${DD_LEVELS.map(([v, l]) => `<button class="${ddFilter.logLevel === v ? 'active' : ''}" data-action="dd-filter-level" data-level="${v}">${l}</button>`).join('')}</div>
          <label class="searchbox">${icon('i-search')}<span class="sr-only">搜索日志</span><input type="search" id="dd-log-search" placeholder="搜索日志…" value=""></label>
        </div>
        <div class="dd-list" id="dd-logs"><div class="faint dd-empty">加载中…</div></div>
      </div>
      <div id="dd-panel-packets" class="dd-panel pkt-view-${ddFilter.pktView} ${tab === 'packets' ? '' : 'hidden'}">
        <div class="dd-trace-bar" id="dd-trace-bar"></div>
        <div class="toolbar dd-filter">
          <div class="btn-group" role="group" aria-label="报文方向">${DD_DIRS.map(([v, l]) => `<button class="${ddFilter.pktDir === v ? 'active' : ''}" data-action="dd-filter-dir" data-dir="${v}">${l}</button>`).join('')}</div>
          <div class="btn-group" role="group" aria-label="报文视图">${DD_VIEWS.map(([v, l]) => `<button class="${ddFilter.pktView === v ? 'active' : ''}" data-action="dd-filter-view" data-view="${v}">${l}</button>`).join('')}</div>
          <label class="searchbox">${icon('i-search')}<span class="sr-only">搜索报文</span><input type="search" id="dd-pkt-search" placeholder="搜索 hex / ASCII…" value=""></label>
        </div>
        <div class="dd-list" id="dd-packets"><div class="faint dd-empty">加载中…</div></div>
      </div>
    </div>`, { driverDetail: id });
  // 过滤输入绑定（搜索框用 input 事件即时过滤）。
  $('#dd-log-search')?.addEventListener('input', (e) => { ddFilter.logQ = e.target.value.trim().toLowerCase(); applyDrawerFilters(); });
  $('#dd-pkt-search')?.addEventListener('input', (e) => { ddFilter.pktQ = e.target.value.trim().toLowerCase(); applyDrawerFilters(); });
  await refreshDriverDrawer(id, tab);
  startDrawerStream(id);
}

/// 拉取并渲染抽屉当前 tab 的快照。
async function refreshDriverDrawer(id, tab) {
  if (tab === 'logs') {
    // 后端排除 io_trace（报文面与日志面共用同一 ring；报文洪流会淹没日志，
    // 故在**后端**按 exclude_target 排除，而非取回后再前端过滤——否则限流后日志被挤空）。
    const logs = await api(`/api/v1/logs/recent?driver_id=${encodeURIComponent(id)}&exclude_target=io_trace&limit=${DRAWER_LOG_MAX}`).catch(() => []);
    const rows = Array.isArray(logs) ? logs : [];
    const box = $('#dd-logs');
    if (box) box.innerHTML = rows.length ? rows.map(ddLogRowHtml).join('') : '<div class="faint dd-empty">暂无日志。</div>';
    applyDrawerFilters();
    return;
  }
  // packets tab：raw 驱动给出激活控制 + 报文列表；none 驱动给出说明。
  const live = findRuntime(id) || {};
  const traceKind = live.trace_kind || 'none';
  const bar = $('#dd-trace-bar');
  if (traceKind !== 'raw') {
    if (bar) bar.innerHTML = '<span class="tag outline">该协议不提供报文面（trace_kind=none）</span>';
    const box = $('#dd-packets');
    if (box) box.innerHTML = '<div class="faint dd-empty">此驱动无裸报文；详细日志见「运行日志」页签。</div>';
    return;
  }
  const [traceData, packets] = await Promise.all([
    api('/api/v1/trace').catch(() => ({ active: [] })),
    api(`/api/v1/logs/recent?target=io_trace&driver_id=${encodeURIComponent(id)}&limit=${DRAWER_PACKET_MAX}`).catch(() => []),
  ]);
  const active = (traceData.active || []).find((e) => e.driver_id === id);
  if (bar) {
    bar.innerHTML = `<span class="kv"><span class="k">trace</span><span class="v mono">${active ? `active · until ${esc(clock(active.deadline_ms))}` : 'off'}</span></span>
      <span class="dd-trace-actions">${active
        ? `<button class="btn sm ghost" data-action="driver-detail-trace-stop" data-id="${esc(id)}">${icon('i-stop')}关闭</button>`
        : `<button class="btn sm" data-action="driver-detail-trace-start" data-id="${esc(id)}">${icon('i-play')}激活 60s</button>`}</span>`;
  }
  const box = $('#dd-packets');
  if (box) {
    const rows = Array.isArray(packets) ? packets : [];
    box.innerHTML = rows.length ? rows.map(packetRowHtml).join('')
      : `<div class="faint dd-empty">暂无报文；${active ? '收发的字节会实时出现在这里。' : '点「激活 60s」后收发字节会进入 io_trace。'}</div>`;
  }
  applyDrawerFilters();
}

/// 抽屉实时流：订阅 observability stream，按 driver_id 过滤，节流合入当前 tab。
///
/// 性能约束（长时间 SSE 不能无界增长，2026-12-28）：
/// - **行数上限**：日志 200 行、报文 50 行（报文单条 hex 最多 ~12 KB，200 行最坏 2.4 MB DOM，
///   故报文上限远小于日志）。超出即从尾部裁掉。
/// - **hex 内联截断**：报文行 hex 超过 INLINE_HEX_MAX 字符时只渲染前段 + `… (+N B)` 提示，
///   完整长度看头部 `total_len`；避免单条大帧撑爆 DOM。
/// - **pending 防御上限**：flush 周期内若事件速率远高于渲染速率，pending 数组只保留**最新 N 条**，
///   防止在两次 flush 之间无限堆积（丢弃的是中间旧帧，符合「最新覆盖」语义）。
let drawerStream = null;
let drawerPendingLogs = [];
let drawerPendingPackets = [];
let drawerFlush = null;
function closeDrawerStream() {
  if (drawerStream) { drawerStream.close(); drawerStream = null; }
  drawerPendingLogs = []; drawerPendingPackets = [];
  if (drawerFlush) { clearTimeout(drawerFlush); drawerFlush = null; }
}

function startDrawerStream(id) {
  const live = findRuntime(id) || {};
  const types = live.trace_kind === 'raw' ? 'log,packet' : 'log';
  const stream = new EventSource(`/api/v1/observability/stream?types=${types}`);
  drawerStream = stream;
  const liveOn = () => $('#dd-live')?.checked !== false;
  const flush = () => {
    drawerFlush = null;
    const logsBox = $('#dd-logs');
    const pktsBox = $('#dd-packets');
    if (drawerPendingLogs.length && logsBox) {
      if (logsBox.querySelector('.dd-empty')) logsBox.innerHTML = '';
      logsBox.insertAdjacentHTML('afterbegin', drawerPendingLogs.slice().reverse().map(ddLogRowHtml).join(''));
      while (logsBox.childElementCount > DRAWER_LOG_MAX) logsBox.removeChild(logsBox.lastElementChild);
    }
    if (drawerPendingPackets.length && pktsBox) {
      if (pktsBox.querySelector('.dd-empty')) pktsBox.innerHTML = '';
      pktsBox.insertAdjacentHTML('afterbegin', drawerPendingPackets.slice().reverse().map(packetRowHtml).join(''));
      while (pktsBox.childElementCount > DRAWER_PACKET_MAX) pktsBox.removeChild(pktsBox.lastElementChild);
    }
    drawerPendingLogs = []; drawerPendingPackets = [];
    // 新插入的行也要遵守当前过滤条件（级别/方向/搜索）。
    applyDrawerFilters();
  };
  const schedule = () => { if (!drawerFlush) drawerFlush = setTimeout(flush, 120); };
  stream.addEventListener('log', (event) => {
    if (!liveOn()) return;
    try {
      const e = JSON.parse(event.data);
      if (e.fields?.driver_id !== id) return;
      drawerPendingLogs.push(e);
      if (drawerPendingLogs.length > PENDING_LOG_MAX) drawerPendingLogs.splice(0, drawerPendingLogs.length - PENDING_LOG_MAX);
      schedule();
    } catch { /* ignore */ }
  });
  stream.addEventListener('packet', (event) => {
    if (!liveOn()) return;
    try {
      const e = JSON.parse(event.data);
      if (e.fields?.driver_id !== id) return;
      drawerPendingPackets.push(e);
      if (drawerPendingPackets.length > PENDING_PACKET_MAX) drawerPendingPackets.splice(0, drawerPendingPackets.length - PENDING_PACKET_MAX);
      schedule();
    } catch { /* ignore */ }
  });
}

// 整行点击 → 打开「日志/报文」抽屉（原行为是进入配置详情）。配置详情仍由操作列的
// eye 按钮进入（见下方），符合「查看配置保留在操作按钮」的诉求。
function driverActionsHtml(driver, live) {
  return `
    <button class="btn icon" data-action="driver-detail" data-id="${esc(driver.id)}" aria-label="日志 / 报文" title="日志 / 报文">${icon('i-dot-list')}</button>
    <button class="btn icon" data-action="driver-config" data-id="${esc(driver.id)}" aria-label="配置详情" title="配置详情">${icon('i-eye')}</button>
    <button class="btn icon" data-action="driver-edit" data-id="${esc(driver.id)}" aria-label="编辑" title="编辑">${icon('i-edit')}</button>
    ${driver.enabled
      ? (live.state === 'running'
          ? `<button class="btn icon" data-action="driver-stop" data-id="${esc(driver.id)}" aria-label="停止" title="停止">${icon('i-stop')}</button>`
          : `<button class="btn icon" data-action="driver-start" data-id="${esc(driver.id)}" aria-label="启动" title="启动">${icon('i-play')}</button>`)
      : `<button class="btn icon danger" data-action="driver-delete" data-id="${esc(driver.id)}" aria-label="删除" title="删除">${icon('i-trash')}</button>`}`;
}

function driverTableRow(driver) {
  const live = findRuntime(driver.id) || {};
  const transport = transportOf(driver);
  return `<tr class="row-click ${live.state === 'failed' ? 'row-bad' : ''}" data-action="driver-detail" data-id="${esc(driver.id)}">
    <td><div class="cell-main mono">${esc(driver.id)}</div><div class="cell-sub ${live.state === 'failed' ? 'cell-error' : ''}">${live.state === 'failed' ? esc(live.last_error || '运行失败') : esc(driver.description || '')}</div></td>
    <td>${protocolTag(driver.protocol, transport)}</td>
    <td><button class="switch ${driver.enabled ? 'on' : ''}" role="switch" aria-checked="${driver.enabled}" aria-label="启用 ${esc(driver.id)}" data-action="driver-toggle" data-id="${esc(driver.id)}" data-enabled="${driver.enabled}"></button></td>
    <td>${live.state ? runtimeStatus(live) : '<span class="faint">—</span>'}</td>
    <td class="mono">${esc(live.bind || driver.bind || '—')}</td>
    <td class="right mono">${live.devices ?? '—'} / ${live.points ?? '—'}</td>
    <td>${live.apply_mode ? `<span class="tag outline">${esc(live.apply_mode)}</span>` : '<span class="faint">—</span>'}</td>
    <td>${live.state === 'failed' ? '<span class="tag red">运行失败</span>' : '<span class="faint">—</span>'}</td>
    <td><div class="cell-actions">${driverActionsHtml(driver, live)}</div></td>
  </tr>`;
}

// 从站卡片：与表格同一套动作（委托解析 closest('[data-action]')，卡内按钮不会
// 连带触发卡片本身的「日志/报文」抽屉），信息位对齐表格列。
function driverCard(driver) {
  const live = findRuntime(driver.id) || {};
  const transport = transportOf(driver);
  const failed = live.state === 'failed';
  return `<article class="entity-card card-click ${failed ? 'card-bad' : ''}" data-action="driver-detail" data-id="${esc(driver.id)}">
    <div class="ec-top"><div><div class="ec-id mono">${esc(driver.id)}</div><div class="ec-name ${failed ? 'cell-error' : ''}">${failed ? esc(live.last_error || '运行失败') : esc(driver.description || '')}</div></div><button class="switch ${driver.enabled ? 'on' : ''}" role="switch" aria-checked="${driver.enabled}" aria-label="启用 ${esc(driver.id)}" data-action="driver-toggle" data-id="${esc(driver.id)}" data-enabled="${driver.enabled}"></button></div>
    <div class="ec-stats"><div class="ec-stat"><div class="k">运行态</div><div class="v">${live.state ? runtimeStatus(live) : '<span class="faint">—</span>'}</div></div><div class="ec-stat"><div class="k">设备 / 点位</div><div class="v mono">${live.devices ?? '—'} / ${live.points ?? '—'}</div></div><div class="ec-stat"><div class="k">应用</div><div class="v">${live.apply_mode ? `<span class="tag outline">${esc(live.apply_mode)}</span>` : '<span class="faint">—</span>'}</div></div></div>
    <div class="ec-tags">${protocolTag(driver.protocol, transport)}${failed ? '<span class="tag red">运行失败</span>' : ''}</div>
    <div class="ec-foot"><span class="caption mono">${esc(live.bind || driver.bind || '—')}</span><div class="inline-actions">${driverActionsHtml(driver, live)}</div></div>
  </article>`;
}

function driverResultsHtml() {
  if (state.driverMode === 'cards') {
    return `<div class="card-grid">${state.driversConfig.map(driverCard).join('') || empty('暂无驱动，点击「新建从站」开始')}</div>`;
  }
  return `<section class="panel">
    ${dataTable(['从站', '协议 / 传输', '配置', '运行态', '实际绑定', ['设备 / 点位', 'right'], '应用', '最近错误', ['操作', 'right']], state.driversConfig.map(driverTableRow), '暂无驱动，点击「新建从站」开始')}
    <div class="panel-foot"><span>配置启用与运行态分离；禁用不等于删除，切换会触发模型事务。</span><span>动态端口以响应中的实际 bind 为准</span></div>
  </section>`;
}

async function renderDrivers() {
  const [data] = await Promise.all([api('/api/v1/config/drivers'), ensureProtocols(), ensureTypes()]);
  state.driversConfig = data.drivers || [];
  const counts = { running: 0, failed: 0, disabled: 0 };
  for (const driver of state.driversConfig) {
    const live = findRuntime(driver.id);
    if (!driver.enabled) counts.disabled += 1;
    else if (live?.state === 'running') counts.running += 1;
    else if (live?.state === 'failed') counts.failed += 1;
  }
  view.innerHTML = `
    <div class="page-head"><div><div class="eyebrow">Workspace / Drivers</div><h1>协议从站</h1><p class="page-sub">协议面、运行态、绑定地址与映射投影 · 配置启用态与运行态分离</p></div>
    <div class="page-actions"><button class="btn" data-action="refresh">${icon('i-refresh')}刷新</button><button class="btn primary" data-action="driver-new">${icon('i-plus')}新建从站</button></div></div>
    <div class="toolbar">
      <div class="btn-group" role="group" aria-label="视图切换"><button class="${state.driverMode === 'table' ? 'active' : ''}" data-action="driver-mode" data-mode="table">表格</button><button class="${state.driverMode === 'cards' ? 'active' : ''}" data-action="driver-mode" data-mode="cards">卡片</button></div>
      <label class="searchbox">${icon('i-search')}<span class="sr-only">搜索从站</span><input type="search" id="driver-search" placeholder="按 id、协议或绑定地址过滤…"></label>
      <span class="caption push-right">${counts.running} Running · ${counts.failed} Failed · ${counts.disabled} Disabled</span>
    </div>
    <div id="driver-results">${driverResultsHtml()}</div>`;
  $('#driver-search').addEventListener('input', (event) => {
    const needle = event.target.value.toLowerCase();
    // 卡片与表格共用同一过滤：按整行文本（id/协议/绑定都在渲染文本里）。
    $$('table.data tbody tr, #driver-results .entity-card').forEach((row) => {
      row.classList.toggle('hidden', !row.textContent.toLowerCase().includes(needle));
    });
  });
}

function mappingInfo(driver, point) {
  // Binding-driven faces (modbus/iec104/iec101/opcua) come back with the address
  // the compiled map actually resolved, so show that verbatim — the console has
  // no way to re-derive auto-allocated IOAs or block bases from the YAML.
  if (point.address) return { address: point.address, type: point.type || '—' };
  const prefix = `/drivers/${driver.id}/`;
  const parts = String(point.pointer || '').startsWith(prefix)
    ? point.pointer.slice(prefix.length).split('/').filter(Boolean)
    : [];
  let row = parts.length ? { options: driver.options || {} } : null;
  for (const part of parts.slice(0, -1)) {
    if (row === null || row === undefined) {
      row = null;
      break;
    }
    row = Array.isArray(row) ? row[Number(part)] : row[part];
  }
  if (row && typeof row === 'object' && !Array.isArray(row)) {
    const labels = [
      ['area', row.area], ['db', row.db], ['byte', row.byte], ['bit', row.bit],
      ['device', row.device], ['address', row.address], ['di', row.di], ['tag', row.tag],
      ['obis', row.obis], ['name', row.name], ['assembly', row.assembly], ['offset', row.offset],
    ].filter(([, value]) => value !== undefined && value !== null && value !== '')
      .map(([key, value]) => `${key} ${value}`);
    const [deviceId, variableId] = String(point.point || '').split('.');
    const definition = variableDefinition(deviceId, variableId);
    return {
      address: labels.join(' · ') || '—',
      type: row.type || row.class_id || point.type || definition?.type || '—',
    };
  }
  const [deviceId, variableId] = String(point.point || '').split('.');
  return { address: '—', type: point.type || variableDefinition(deviceId, variableId)?.type || '—' };
}

async function renderDriverDetail(id) {
  const data = await api(`/api/v1/config/drivers/${encodeURIComponent(id)}`);
  const [traceData, packetData] = await Promise.all([
    api('/api/v1/trace').catch(() => ({ active: [] })),
    api(`/api/v1/logs/recent?target=io_trace&driver_id=${encodeURIComponent(id)}&limit=50`).catch(() => []),
  ]);
  const runtime = findRuntime(id) || {};
  const resolved = data.resolved || {};
  const driver = data.driver;
  const transport = transportOf(driver);
  const warnings = resolved.warnings || [];
  const points = resolved.projected_points || [];
  const mappingRows = points.map((point) => {
    const info = mappingInfo(driver, point);
    return `<tr>
      <td><div class="cell-main mono">${esc(point.point)}</div><div class="cell-sub">${esc(point.source)}</div></td>
      <td class="mono">${esc(info.address)}</td>
      <td><span class="tag outline mono">${esc(info.type)}</span></td>
      <td><span class="status good"><span class="dot"></span>Active</span></td>
      <td class="mono muted">${esc(point.pointer || '—')}</td>
      <td><div class="cell-actions"><button class="btn icon" data-action="driver-edit" data-id="${esc(id)}" aria-label="编辑映射" title="编辑映射">${icon('i-edit')}</button></div></td>
    </tr>`;
  }).join('');
  const warningRows = warnings.map((warning) => `<div class="inline-note warn">${icon('i-alert')}<span><strong>${esc(warning.code)}</strong> · <span class="mono">${esc(warning.pointer || '')}</span><br>${esc(warning.message || '')}</span></div>`).join('');
  const traceKind = runtime.trace_kind || 'none';
  const activeTrace = (traceData.active || []).find((entry) => entry.driver_id === id);
  const packets = Array.isArray(packetData) ? packetData : [];
  const packetRows = packets.map((entry) => {
    const fields = entry.fields || {};
    return `<div class="packet-row"><span>${esc(fields.dir || '—')}</span><span>${esc(fields.pipe || '—')}</span><span class="packet-hex">${esc(fields.hex || '')}</span></div>`;
  }).join('');
  view.innerHTML = `
    <a class="back-link" href="#/drivers">${icon('i-arrow-left')}协议从站</a>
    <div class="detail-head">
      <div><div class="title-row"><h1>${esc(id)}</h1>${protocolTag(driver.protocol, transport)}${runtime.state ? runtimeStatus(runtime) : ''}<button class="switch ${driver.enabled ? 'on' : ''}" role="switch" aria-checked="${driver.enabled}" aria-label="启用 ${esc(id)}" data-action="driver-toggle" data-id="${esc(id)}" data-enabled="${driver.enabled}"></button></div>
      <div class="sub">${esc(driver.description || driver.protocol)} · resolved 从持久化基线计算</div></div>
      <div class="page-actions">
        ${driver.enabled
          ? (runtime.state === 'running'
              ? `<button class="btn" data-action="driver-stop" data-id="${esc(id)}">${icon('i-stop')}停止</button>`
              : `<button class="btn" data-action="driver-start" data-id="${esc(id)}">${icon('i-play')}启动</button>`)
          : ''}
        ${driver.enabled ? `<button class="btn" data-action="driver-reload" data-id="${esc(id)}">${icon('i-refresh')}重载</button>` : ''}
        <button class="btn primary" data-action="driver-edit" data-id="${esc(id)}">${icon('i-edit')}编辑配置</button>
      </div>
    </div>
    <div class="detail-meta">
      <span class="meta-chip">实际绑定 <strong class="mono">${esc(runtime.bind || driver.bind || '—')}</strong></span>
      <span class="meta-chip">设备 <strong class="mono">${runtime.devices ?? '—'}</strong></span>
      <span class="meta-chip">点位 <strong class="mono">${runtime.points ?? '—'}</strong></span>
      <span class="meta-chip">transport <strong class="mono">${esc(resolved.transport || transport || '—')}</strong></span>
      <span class="meta-chip">compiled <strong>${resolved.compiled ? 'true' : 'false'}</strong></span>
    </div>
    <div class="grid main-side">
      <div class="stack">
        <section class="panel">
          ${panelHead('设备选择与投影', '', 'selected → active → projected，区分配置范围与实际投影', '<span class="tag amber">映射型</span>')}
          <div class="panel-body stack">
            <div class="flow-strip">
              <div class="flow-step"><div class="k">Selected</div><div class="v">${(resolved.selected_devices || []).length}</div><div class="s">devices + filter</div></div>
              <div class="flow-step"><div class="k">Active</div><div class="v">${(resolved.active_devices || []).length}</div><div class="s">enabled 子集</div></div>
              <div class="flow-step"><div class="k">Projected</div><div class="v">${(resolved.projected_devices || []).length}</div><div class="s">进入协议投影</div></div>
              <div class="flow-step"><div class="k">Points</div><div class="v">${points.length}</div><div class="s">映射点位</div></div>
            </div>
            <div class="split-2">
              <div class="stack sm"><div class="section-label">selected_devices（含 disabled）</div><div class="chip-list">${(resolved.selected_devices || []).map((device) => `<a class="tag ${resolved.active_devices?.includes(device) ? 'blue' : 'outline'}" href="#/devices/${encodeURIComponent(device)}">${esc(device)}${resolved.active_devices?.includes(device) ? '' : ' · disabled'}</a>`).join('') || '<span class="faint">—</span>'}</div></div>
              <div class="stack sm"><div class="section-label">projected</div><div class="chip-list">${(resolved.projected_devices || []).map((device) => `<span class="tag teal">${esc(device)}</span>`).join('') || '<span class="faint">—</span>'}</div></div>
            </div>
            ${warningRows}
          </div>
        </section>
        <section class="panel">
          ${panelHead('投影点位', points.length, 'resolved.projected_points', `<button class="btn sm" data-action="driver-edit" data-id="${esc(id)}">${icon('i-plus')}添加映射</button>`)}
          ${dataTable(['point', '地址 / 标识', 'type', '状态', 'pointer', ['操作', 'right']], [mappingRows], '无投影点位')}
        </section>
      </div>
      <div class="stack">
        <section class="panel">
          ${panelHead('运行状态', '', '来自 GET /api/v1/drivers')}
          <div class="panel-body stack sm">
            <div class="kv"><span class="k">state</span><span class="v">${runtime.state ? runtimeStatus(runtime) : '—'}</span></div>
            <div class="kv"><span class="k">bind</span><span class="v mono">${esc(runtime.bind || '—')}</span></div>
            <div class="kv"><span class="k">devices（实际）</span><span class="v mono">${runtime.devices ?? '—'}</span></div>
            <div class="kv"><span class="k">points（实际）</span><span class="v mono">${runtime.points ?? '—'}</span></div>
            <div class="kv"><span class="k">apply_mode</span><span class="v">${runtime.apply_mode ? `<span class="tag outline">${esc(runtime.apply_mode)}</span>` : '—'}</span></div>
            <div class="kv"><span class="k">last_error</span><span class="v ${runtime.last_error ? 'mono' : 'faint'}">${esc(runtime.last_error || '—')}</span></div>
            <div class="kv"><span class="k">model_version</span><span class="v mono">${runtime.model_version ?? '—'}</span></div>
          </div>
        </section>
        <section class="panel trace-panel${activeTrace ? ' active' : ''}">
          ${panelHead('报文 Trace', undefined, '仅 running + trace_kind=raw；默认关闭，60s 惰性过期', traceKind === 'raw'
            ? `<div class="trace-actions"><button class="btn sm ghost" data-action="trace-refresh" data-id="${esc(id)}">${icon('i-refresh')}刷新报文</button><button class="btn sm" data-action="trace-start" data-id="${esc(id)}">${icon('i-play')}激活 60s</button><button class="btn sm ghost" data-action="trace-stop" data-id="${esc(id)}">${icon('i-stop')}关闭</button></div>`
            : '<span class="tag outline">仅日志</span>')}
          <div class="panel-body stack sm">
            <div class="trace-state"><span class="kv"><span class="k">trace_kind</span><span class="v mono">${esc(traceKind)}</span></span><span class="kv"><span class="k">active</span><span class="v mono">${activeTrace ? `until ${clock(activeTrace.deadline_ms)}` : 'off'}</span></span></div>
            ${packets.length ? `<div class="packet-list">${packetRows}</div>` : empty(traceKind === 'raw' ? '暂无报文；激活后收发字节会进入 io_trace。' : '该驱动不支持 raw 报文，详细日志见日志页。')}
          </div>
        </section>
        <section class="panel">
          ${panelHead('配置摘要', '', `GET /config/drivers/${id}`)}
          <div class="panel-body stack sm">
            <div class="kv"><span class="k">protocol</span><span class="v">${protocolTag(driver.protocol, transport)}</span></div>
            <div class="kv"><span class="k">devices</span><span class="v mono">${esc(JSON.stringify(driver.devices ?? null))}</span></div>
            <div class="kv"><span class="k">filter</span><span class="v mono">${esc(JSON.stringify(driver.filter ?? null))}</span></div>
            <div class="kv"><span class="k">redacted_fields</span><span class="v">${(data.redacted_fields || []).length ? `${data.redacted_fields.length} 个字段` : 'none'}</span></div>
            <details class="advanced"><summary>查看 options JSON（已脱敏）</summary>${jsonBlock(driver.options || {})}</details>
          </div>
        </section>
        <section class="panel">
          ${panelHead('校验与能力表', '', '纯校验，无端口副作用')}
          <div class="panel-body stack sm">
            <div class="kv"><span class="k">face</span><span class="v"><span class="tag outline mono">${esc(driver.protocol)} / ${esc(resolved.transport || transport || '?')}</span> ${resolved.compiled ? '<span class="status good"><span class="dot"></span>compiled</span>' : '<span class="status bad"><span class="dot"></span>not compiled</span>'}</span></div>
            <button class="btn" data-action="driver-validate" data-id="${esc(id)}">${icon('i-shield')}校验当前配置</button>
          </div>
        </section>
      </div>
    </div>`;
}

/* ---------- live values ---------- */

function variableDefinition(deviceId, variableId) {
  return state.deviceDefs.find((def) => def.id === deviceId)?.variables?.find((def) => def.id === variableId);
}

// The device picker lives in the left rail, so the point filter has to be
// usable *without* the device predicate: the rail shows each device's own match
// count, and folding the selection back into it would zero out every other row.
// Point-level predicate only. Which device is shown is decided by
// `liveGroups()`/`liveSelectedDevice()`, so folding the selection in here twice
// would empty the table whenever the stored name no longer resolves.
function matchesLiveFilter(deviceId, variableId, variable) {
  const { text, quality, writable } = state.liveFilter;
  if (quality) {
    const value = state.values.devices?.[deviceId]?.[variableId];
    if ((value?.quality || 'good') !== quality) return false;
  }
  if (writable && !(variable?.owner === 'client' && variable?.access === 'RW')) return false;
  // The table is one device, so the device prefix in a point name carries no
  // information anymore; searching the bare variable id is what operators type.
  if (text && !`${variableId} ${deviceId}.${variableId}`.toLowerCase().includes(text.toLowerCase())) return false;
  return true;
}

const LIVE_PAGE_SIZE = 100;
const LIVE_TABLE_HEAD = '<tr><th>点位</th><th>值</th><th>质量</th><th>质量原因</th><th>源时标</th><th>服务端时标</th><th>权限</th><th class="right">操作</th></tr>';

/// A live row is only shown when the server has a value for it, so the same
/// predicate drives both the table and the device list's match counters.
function liveVariableMatches(deviceDef, variable) {
  const value = state.values.devices?.[deviceDef.id]?.[variable.id];
  return !!value && matchesLiveFilter(deviceDef.id, variable.id, variable);
}

function liveMatchCount(deviceDef) {
  return (deviceDef.variables || []).filter((variable) => liveVariableMatches(deviceDef, variable)).length;
}

function liveGroups() {
  const device = liveSelectedDevice();
  if (!device) return [];
  const deviceDef = state.deviceDefs.find((item) => item.id === device);
  if (!deviceDef) return [];
  const values = state.values.devices?.[deviceDef.id] || {};
  const variables = (deviceDef.variables || []).filter((variable) => liveVariableMatches(deviceDef, variable));
  return variables.length ? [{ deviceDef, values, variables }] : [];
}

// The view is always exactly one device. With no usable selection (first visit,
// a deleted device, a filter that matches nothing) it falls through to the first
// device with something to show, so the table never mixes devices under one
// aggregated heading.
function liveSelectedDevice() {
  const wanted = state.liveFilter.device;
  if (wanted && state.deviceDefs.some((deviceDef) => deviceDef.id === wanted)) return wanted;
  const first = state.deviceDefs.find((deviceDef) => liveMatchCount(deviceDef) > 0);
  return first ? first.id : '';
}

function liveRailMatches(deviceDef) {
  const needle = state.liveDeviceQuery.trim().toLowerCase();
  if (!needle) return true;
  return `${deviceDef.id} ${deviceDef.type || ''} ${deviceDef.name || ''}`.toLowerCase().includes(needle);
}

// The rail holds every device, so at a few hundred it needs its own filter. It
// stays separate from `liveFilter.text`, which searches points within the
// selected device.
function liveRailFilterHtml() {
  if (state.deviceDefs.length < 10) return '';
  return `<div class="rail-filter"><label class="searchbox">${icon('i-search')}<span class="sr-only">搜索设备</span><input type="search" id="live-device-search" placeholder="搜索设备…" value="${esc(state.liveDeviceQuery)}"></label></div>`;
}

function liveRailHtml() {
  const devices = state.deviceDefs.filter(liveRailMatches);
  // The container keeps its id even when empty, so clearing the query can
  // repopulate it instead of stranding the rail on "no matches".
  const body = state.deviceDefs.length
    ? (devices.length
      ? `<div class="live-device-list" id="live-devices">${liveDeviceItems(devices)}</div>`
      : `<div class="live-device-list" id="live-devices">${empty('没有匹配的设备')}</div>`)
    : `<div class="panel-body">${empty('还没有虚拟设备')}</div>`;
  return `<section class="panel">${panelHead('设备', state.deviceDefs.length, '选择设备查看实时值')}${liveRailFilterHtml()}${body}</section>`;
}

function liveRowHtml(device, values, variable) {
  const value = values[variable.id];
  const writable = variable.owner === 'client' && variable.access === 'RW' && device.enabled;
  return `<tr>
    <td><div class="cell-main mono">${esc(variable.id)}</div><div class="cell-sub">${esc(variable.kind || '')} · ${esc(variable.access)}</div></td>
    <td><span class="live-value" data-value-cell data-value-device="${esc(device.id)}" data-value-var="${esc(variable.id)}">${esc(fmt(value.value))}</span><span class="live-unit">${esc(variable.unit || '')}</span></td>
    <td data-quality-cell data-quality-device="${esc(device.id)}" data-quality-var="${esc(variable.id)}">${qualityStatus(value.quality, value.quality)}</td>
    <td>${value.quality_reason ? `<span class="tag ${value.quality === 'bad' ? 'red' : 'amber'}">${esc(value.quality_reason)}</span>` : '<span class="faint">—</span>'}</td>
    <td class="ts">${esc(clock(value.source_ts))}</td>
    <td class="ts">${esc(clock(value.server_ts))}</td>
    <td>${variable.owner === 'client' ? '<span class="tag blue">client · RW</span>' : `<span class="tag outline">${esc(variable.access)}</span>`}</td>
    <td><div class="cell-actions">${writable ? `<button class="btn sm" data-action="write-value" data-device="${esc(device.id)}" data-variable="${esc(variable.id)}">写值</button>` : '<span class="faint">—</span>'}</div></td>
  </tr>`;
}

function livePage() {
  const [group] = liveGroups();
  const variables = group ? group.variables : [];
  const pages = Math.max(1, Math.ceil(variables.length / LIVE_PAGE_SIZE));
  const page = Math.min(Math.max(state.livePage, 0), pages - 1);
  state.livePage = page;
  const rows = variables
    .slice(page * LIVE_PAGE_SIZE, (page + 1) * LIVE_PAGE_SIZE)
    .map((variable) => liveRowHtml(group.deviceDef, group.values, variable));
  return { rows, pages, page, total: variables.length };
}

function livePagerHtml(view) {
  if (view.pages <= 1) return '<div class="pager" id="live-pager"><span></span><span class="caption">本设备共 ' + view.total + ' 个匹配点位</span></div>';
  return `<div class="pager" id="live-pager">
    <span>第 <strong>${view.page + 1} / ${view.pages}</strong> 页 · 每页 ${LIVE_PAGE_SIZE} · 本设备 <strong>${view.total}</strong> 个匹配点位</span>
    <div class="pager-btns">
      <button class="btn sm" data-action="live-page" data-page="${view.page - 1}" ${view.page === 0 ? 'disabled' : ''}>${icon('i-arrow-left')}上一页</button>
      <button class="btn sm" data-action="live-page" data-page="${view.page + 1}" ${view.page >= view.pages - 1 ? 'disabled' : ''}>下一页${icon('i-chevron')}</button>
    </div>
  </div>`;
}

function liveDeviceItems(devices) {
  const selected = liveSelectedDevice();
  return devices.map((deviceDef) => `<button class="live-device-item ${deviceDef.id === selected ? 'active' : ''}" data-action="live-device" data-id="${esc(deviceDef.id)}" aria-pressed="${deviceDef.id === selected}">
    <span class="ld-top"><span class="ld-id">${esc(deviceDef.id)}</span>${deviceQualityBadge(deviceDef)}</span>
    <span class="ld-meta">${esc(deviceDef.type)} · ${(deviceDef.variables || []).length} 变量 · 匹配 ${liveMatchCount(deviceDef)}</span>
    ${deviceDef.enabled ? '' : '<span class="ld-meta cell-error">设备已禁用</span>'}
  </button>`).join('');
}

function renderLiveBody() {
  const view = livePage();
  $('#live-body').innerHTML = view.rows.join('') || '<tr><td colspan="8" class="faint empty-cell">没有匹配的点位</td></tr>';
  const pager = $('#live-pager');
  if (pager) pager.outerHTML = livePagerHtml(view);
}

// 值单元格按 (设备,变量) 就地更新，不整页重绘；**只遍历当前 DOM 里实际存在的单元格**
// （表按 LIVE_PAGE_SIZE 分页，可见行远少于全量点位），避免每帧对全部变量做 querySelector
// （审查 H3：原实现每 200 ms 对所有设备所有变量逐个 querySelector，全量点位/多设备时是
// 主要卡顿源）。flash 动画合并到下一帧统一触发，去掉逐格 `void offsetWidth` 的强制同步布局。
let flashPending = false;
function scheduleFlash(cells) {
  if (flashPending) return;
  flashPending = true;
  requestAnimationFrame(() => {
    flashPending = false;
    for (const cell of cells) {
      cell.classList.remove('flash');
      cell.classList.add('flash');
    }
  });
}

function updateValueCells() {
  const flashed = [];
  for (const cell of document.querySelectorAll('[data-value-cell]')) {
    const value = state.values.devices?.[cell.dataset.valueDevice ?? '']?.[
      cell.dataset.valueVar ?? ''
    ];
    if (!value) continue;
    cell.textContent = fmt(value.value);
    flashed.push(cell);
  }
  for (const cell of document.querySelectorAll('[data-quality-cell]')) {
    const value = state.values.devices?.[cell.dataset.qualityDevice ?? '']?.[
      cell.dataset.qualityVar ?? ''
    ];
    if (!value) continue;
    cell.innerHTML = qualityStatus(value.quality, value.quality);
  }
  scheduleFlash(flashed);
}

function updateDeviceValueCells(deviceId) {
  const values = state.values.devices?.[deviceId] || {};
  const flashed = [];
  const scope = document.getElementById('view');
  if (!scope) return;
  for (const cell of scope.querySelectorAll('[data-device-cell]')) {
    const value = values[cell.dataset.deviceVar ?? ''];
    if (!value) continue;
    cell.textContent = fmt(value.value);
  }
  for (const cell of scope.querySelectorAll('[data-device-value]')) {
    const value = values[cell.dataset.deviceVar ?? ''];
    if (!value) continue;
    cell.textContent = fmt(value.value);
    flashed.push(cell);
  }
  for (const cell of scope.querySelectorAll('[data-device-quality]')) {
    const value = values[cell.dataset.deviceVar ?? ''];
    if (!value) continue;
    cell.innerHTML = qualityStatus(value.quality, value.quality);
  }
  scheduleFlash(flashed);
}

function livePanelHead() {
  const selected = liveSelectedDevice();
  const selectedDef = selected ? state.deviceDefs.find((deviceDef) => deviceDef.id === selected) : null;
  const [group] = liveGroups();
  const matched = group ? group.variables.length : 0;
  const title = selected
    ? `<h2 class="mono">${esc(selected)}</h2><span class="tag outline">${esc(selectedDef?.type || '')}</span>${selectedDef ? deviceQualityBadge(selectedDef) : ''}<span class="count">${matched} 匹配点位</span>`
    : '<h2>暂无设备</h2>';
  return `<div><div class="panel-title">${title}</div><div class="panel-sub">单设备实时值 · 当前筛选与分页 · 只更新变化单元格${selected ? '' : ' · 请先在左侧选择或启用设备'}</div></div>`;
}

async function renderLive() {
  const quality = qualityCounts();
  const total = quality.good + quality.uncertain + quality.bad;
  const page = livePage();
  view.innerHTML = `
    <div class="page-head"><div><div class="eyebrow">Workspace / Live values</div><h1>实时数据</h1><p class="page-sub">SSE 200 ms · 实时 only（无历史 / 趋势）· 支持写值与流降级 · 小数最多 4 位</p></div>
    <div class="page-actions"><button class="btn" data-action="live-pause">${icon('i-pause')}${state.valuesPaused ? '恢复刷新' : '暂停刷新'}</button></div></div>
    ${state.sse.values !== 'connected' ? `<div class="alert-banner bad">${icon('i-wifi-off')}<div><strong>SSE values 未连接（${esc(state.sse.values)}）</strong>已降级为 2 秒轮询 GET /api/v1/values；恢复后自动停止轮询。</div></div>` : ''}
    <div class="live-stats">
      <span><span class="dot ${state.sse.values === 'connected' ? 'ok' : 'bad'}"></span> SSE <strong>${esc(state.sse.values)}</strong></span><span class="sep"></span>
      <span>last frame <strong>${state.lastValuesAt ? `${((Date.now() - state.lastValuesAt) / 1000).toFixed(1)} s ago` : '—'}</strong></span><span class="sep"></span>
      <span>sim_time <strong class="mono">${(state.values.sim_time_s ?? 0).toFixed(3)} s</strong></span><span class="sep"></span>
      <span>points <strong>${total}</strong></span><span class="sep"></span>
      <span>Good <strong>${quality.good}</strong> · Uncertain <strong>${quality.uncertain}</strong> · Bad <strong class="text-bad">${quality.bad}</strong></span>
    </div>
    <div class="grid side-main">
      ${liveRailHtml()}
      <section class="panel">
        <div class="panel-head" id="live-panel-head">${livePanelHead()}</div>
        <div class="toolbar">
          <label class="searchbox">${icon('i-search')}<span class="sr-only">搜索点位</span><input type="search" id="live-search" placeholder="按设备或变量过滤…" value="${esc(state.liveFilter.text)}"></label>
          <div class="btn-group" role="group" aria-label="质量过滤">${[['', '全部'], ['good', 'Good'], ['uncertain', 'Uncertain'], ['bad', 'Bad']].map(([value, label]) => `<button class="${state.liveFilter.quality === value ? 'active' : ''}" data-action="live-quality" data-quality="${value}">${label}</button>`).join('')}</div>
          <label class="check-row"><input type="checkbox" id="live-writable" ${state.liveFilter.writable ? 'checked' : ''}> 仅 client / RW</label>
        </div>
        <div class="table-wrap live-table-wrap"><table class="data live-table"><thead>${LIVE_TABLE_HEAD}</thead><tbody id="live-body">${page.rows.join('') || '<tr><td colspan="8" class="faint empty-cell">没有匹配的点位</td></tr>'}</tbody></table></div>
        ${livePagerHtml(page)}
        <div class="panel-foot"><span>SSE 帧只带 model_version；版本变化先取 GET /config/status 的新 ETag。</span><span>每页最多 ${LIVE_PAGE_SIZE} 点，表格内滚动</span></div>
      </section>
    </div>
    <p class="caption mt-10">实时 only：本控制台不提供历史库、回填、趋势图或保留策略；写入值以服务端回执为准。</p>`;
  // 增量刷新：保留两个搜索框的焦点与光标，做到逐键即时反馈。整页 renderLive()
  // 会重建 DOM，输入一个字符就丢焦点——所以只重绘受影响的三块：设备栏、面板头、表体。
  // 设备栏重绘要传当前过滤后的列表（liveRailMatches），漏传会让 liveDeviceItems
  // 在 devices.map 上抛异常，连带后续表体更新一起中断（原「搜索无效」的根因）。
  const refresh = () => {
    state.livePage = 0;
    const list = $('#live-devices');
    if (list) {
      const devices = state.deviceDefs.filter(liveRailMatches);
      list.innerHTML = devices.length ? liveDeviceItems(devices) : empty('没有匹配的设备');
    }
    const head = $('#live-panel-head');
    if (head) head.innerHTML = livePanelHead();
    renderLiveBody();
  };
  $('#live-search').addEventListener('input', (event) => { state.liveFilter.text = event.target.value; refresh(); });
  $('#live-writable').addEventListener('change', (event) => { state.liveFilter.writable = event.target.checked; refresh(); });
  // 左栏设备搜索此前从未绑定监听器（输入什么都不生效）；过滤只改设备栏内容，
  // 选中设备与表格不动，因此不走 refresh() 的全量重绘。
  $('#live-device-search')?.addEventListener('input', (event) => {
    state.liveDeviceQuery = event.target.value;
    const list = $('#live-devices');
    if (!list) return;
    const devices = state.deviceDefs.filter(liveRailMatches);
    list.innerHTML = devices.length ? liveDeviceItems(devices) : empty('没有匹配的设备');
  });
}

/* ---------- logs ---------- */

function logRowHtml(entry) {
  const fields = Object.entries(entry.fields || {}).map(([key, value]) => `<span><strong>${esc(key)}</strong>=${esc(value)}</span>`).join('');
  const level = String(entry.level || '').toLowerCase();
  return `<div class="log-row"><span class="log-time" title="${esc(entry.ts || '')}">${esc(entry.ts || '')}</span><span class="log-level ${esc(level)}">${esc(entry.level || '')}</span><span class="log-target" title="${esc(entry.target || '')}">${esc(entry.target || '')}</span><span class="log-message">${esc(entry.message || '')}</span><span class="log-fields">${fields}</span></div>`;
}

// 日志页 SSE 增量：**不再每条事件全量重取 + 整表重建**（审查 M1——报文 trace 打开时事件密集，
// 原实现对每条事件 renderLogs() 会重拉 200 条并重建整个视图，直接卡死）。
// 现在把新条目 prepend 到列表并把列表裁到 200 行；重取仅在「进入页面 / 改过滤 / 手动刷新」时发生。
const LOG_LIST_MAX = 200;
function appendLogRows(entries) {
  const list = $('#log-list');
  if (!list || !entries.length) return;
  const html = entries.map(logRowHtml).join('');
  list.insertAdjacentHTML('afterbegin', html);
  while (list.childElementCount > LOG_LIST_MAX) list.removeChild(list.lastElementChild);
  const count = $('#log-count');
  if (count) count.textContent = String(list.childElementCount);
}

async function renderLogs() {
  const params = new URLSearchParams({ limit: '200' });
  for (const [key, value] of Object.entries(state.logFilter)) {
    if (value) params.set(key, value);
  }
  // 日志与报文分离：ring 里 io_trace（报文）条目默认不进日志页——报文只在
  // 「协议从站 → 日志 / 报文」抽屉展示；只有显式把 target 过滤为 io_trace 时才列出。
  const wantsTrace = (state.logFilter.target || '').split(',').map((s) => s.trim()).includes('io_trace');
  if (!wantsTrace) params.set('exclude_target', 'io_trace');
  const logs = await api(`/api/v1/logs/recent?${params.toString()}`);
  state.logs = Array.isArray(logs) ? logs : [];
  const rows = state.logs.map(logRowHtml).join('');
  view.innerHTML = `
    <div class="page-head"><div><div class="eyebrow">Diagnostics / Logs</div><h1>日志</h1><div class="page-sub">最近 200 条结构化日志 · 报文默认分离至协议从站抽屉 · target 含 io_trace 时显式列出报文</div></div><div class="page-actions"><button class="btn" data-action="logs-refresh">${icon('i-refresh')}刷新</button></div></div>
    <div class="toolbar">
      <select class="select" id="log-level-filter" aria-label="级别"><option value="">全部级别</option><option value="error">Error</option><option value="warn">Warn 及以上</option><option value="info">Info 及以上</option><option value="debug">Debug 及以上</option></select>
      <input class="input" id="log-target-filter" placeholder="target，如 simulator::driver" value="${esc(state.logFilter.target)}">
      <input class="input" id="log-driver-filter" placeholder="driver_id" value="${esc(state.logFilter.driver_id)}">
      <span class="caption">实时流 <span class="mono">/api/v1/observability/stream</span></span>
    </div>
    <section class="panel"><div class="panel-head"><div class="panel-title"><h2>最近日志</h2><span class="count" id="log-count">${state.logs.length}</span></div><div class="panel-sub">日志与报文分离：报文见「协议从站 → 日志 / 报文」抽屉；target 填 io_trace 可显式查看报文条目。</div></div><div class="log-list" id="log-list">${rows}</div></section>`;
  if (!rows) $('#log-list').innerHTML = empty('暂无日志。');
  $('#log-level-filter').value = state.logFilter.level;
  $('#log-level-filter').addEventListener('change', (event) => { state.logFilter.level = event.target.value; renderLogs().catch(fail); });
  for (const [id, key] of [['log-target-filter', 'target'], ['log-driver-filter', 'driver_id']]) {
    $(`#${id}`).addEventListener('change', (event) => { state.logFilter[key] = event.target.value.trim(); renderLogs().catch(fail); });
  }
  if (!state.es.logs) {
    // 只订阅 log：报文（packet/io_trace）与日志已分离，报文在协议从站抽屉实时展示。
    // 显式 target=io_trace 查看报文时用「刷新」按钮取快照，不再让报文洪流触发重取。
    const stream = new EventSource('/api/v1/observability/stream?types=log');
    state.es.logs = stream;
    // 增量 + 节流（审查 M1）。`log` 事件载荷是日志行 → 直接 prepend。
    let pending = [];
    let flushTimer = null;
    const flush = () => {
      flushTimer = null;
      if (routeParts()[0] !== 'logs') { pending = []; return; }
      // 列表与 `/logs/recent` 都是最新在顶；pending 按到达顺序 push（旧→新），
      // 反转后 prepend 才能让最新的一条落在最上。
      appendLogRows(pending.slice().reverse());
      pending = [];
    };
    const schedule = () => { if (!flushTimer) flushTimer = setTimeout(flush, 100); };
    stream.addEventListener('log', (event) => {
      if (routeParts()[0] !== 'logs') return;
      try { pending.push(JSON.parse(event.data)); } catch { return; }
      // 防御上限：flush 周期内只保留最新 N 条，防高频堆积（与抽屉同口径）。
      if (pending.length > PENDING_LOG_MAX) pending.splice(0, pending.length - PENDING_LOG_MAX);
      schedule();
    });
  }
}

/* ---------- config & events ---------- */

async function renderConfig() {
  const plantData = await api('/api/v1/config/plant');
  state.plant = plantData.plant;
  state.simulation = plantData.plant?.simulation || {};
  const bind = state.plant.rest?.bind || '';
  const loopback = /^(127\.|localhost|\[::1\]|::1)/.test(bind);
  const events = state.events.slice(0, 200).map((event) => `<div class="event-row"><span class="event-time">${esc(clock(event.time))}</span><span><span class="tag ${event.event.startsWith('config') ? 'teal' : event.event.includes('fail') || event.event.includes('reject') ? 'red' : 'blue'}">${esc(event.event)}</span></span><span class="event-msg">${esc(event.driver || '')} ${esc(event.message || '')}</span><span class="event-model">v${event.model_version ?? '—'}</span></div>`).join('');
  view.innerHTML = `
    <div class="page-head"><div><div class="eyebrow">System / Config & events</div><h1>配置与事件</h1><p class="page-sub">配置快照、导入导出、外部同步与事件流 · 所有写请求带 If-Match</p></div>
    <div class="page-actions">
      <button class="btn" data-action="plant-download">${icon('i-download')}导出 JSON</button>
      <button class="btn" data-action="plant-import">${icon('i-upload')}导入 JSON</button>
      <button class="btn primary" data-action="reload-config">${icon('i-refresh')}重载磁盘配置</button>
    </div></div>
    ${loopback ? '' : `<div class="alert-banner">${icon('i-alert')}<div><strong>控制台无鉴权能力</strong>当前 rest.bind = <span class="mono">${esc(bind)}</span>（非回环）。请置于带 TLS 与鉴权的反向代理之后。</div></div>`}
    <div class="grid main-side">
      <div class="stack">
        <section class="panel">
          ${panelHead('事件流', '内存 · 最近 200', '/api/v1/events/stream · 不落盘、不做历史', '<button class="btn sm" data-action="events-clear">清空</button>')}
          <div class="event-list" id="config-events">${events || empty('暂无事件')}</div>
        </section>
        <section class="panel">
          ${panelHead('配置快照', '', 'GET /api/v1/config/plant · 脱敏输出')}
          <div class="panel-body stack sm">
            <div class="kv"><span class="k">model_version</span><span class="v mono">${state.modelVersion ?? '—'}</span></div>
            <div class="kv"><span class="k">etag</span><span class="v mono">${esc(state.etag || '—')}</span></div>
            <div class="kv"><span class="k">plant</span><span class="v mono">${esc(state.plant.plant?.id || '—')} · ${state.deviceDefs.length} devices · ${state.drivers.length} drivers</span></div>
            <div class="kv"><span class="k">rest.bind</span><span class="v mono">${esc(bind)}</span></div>
            <div class="kv"><span class="k">rest.enable_web</span><span class="v">${state.plant.rest?.enable_web ? '<span class="status good"><span class="dot"></span>true</span>' : 'false'}</span></div>
            <div class="section-label">redacted_fields</div>
            <div class="pointer-list">${(plantData.redacted_fields || []).map((pointer) => `<span class="pointer">${esc(pointer)}</span>`).join('') || '<span class="caption">none</span>'}</div>
            <details class="advanced"><summary>查看脱敏 plant JSON</summary>${jsonBlock(state.plant)}</details>
          </div>
        </section>
      </div>
      <div class="stack">
        <section class="panel">
          ${panelHead('外部编辑同步', '', 'POST /api/v1/config/reload')}
          <div class="panel-body stack sm">
            <p class="caption">读取磁盘上的 plant 文件并替换基线；递增版本、刷新 ETag、重建驱动，并报告被丢弃的运行期 overlay 与警告。该请求不需要 If-Match。</p>
            <button class="btn" data-action="reload-config">${icon('i-refresh')}重载磁盘配置</button>
          </div>
        </section>
        <section class="panel">
          ${panelHead('边界与安全', '', '前端不隐藏后端能力边界')}
          <div class="panel-body stack sm">
            <div class="kv"><span class="k">用户 / 权限</span><span class="v">无（不做登录 UI）</span></div>
            <div class="kv"><span class="k">历史 / 趋势</span><span class="v">无（实时 only）</span></div>
            <div class="kv"><span class="k">日志 tail</span><span class="v">无</span></div>
            <div class="kv"><span class="k">copy_script</span><span class="v mono">仅 scripts_root/&lt;id&gt;.lua</span></div>
            <div class="inline-note warn">${icon('i-alert')}<span>导入为整份替换：丢失 YAML 注释、全模型重建、<span class="mono">"***"</span> 保留旧秘密、新秘密必须填写。</span></div>
          </div>
        </section>
        <section class="panel">
          ${panelHead('运行期 overlay', '', 'PUT /api/v1/drivers/{id} 的临时覆盖，不写 YAML')}
          <div class="panel-body stack sm">${(state.status?.runtime_overlays || []).length ? state.status.runtime_overlays.map((driver) => `<div class="kv"><span class="k mono">${esc(driver)}</span><span class="v"><span class="tag amber">overlay</span></span></div>`).join('') : '<div class="caption">当前没有运行期 overlay。</div>'}</div>
        </section>
      </div>
    </div>`;
}

/* ---------- editors ---------- */

function scriptsForType(typeId) {
  const names = new Set();
  if (!typeId) return names;
  const type = typeById(typeId);
  if (type?.default_script) names.add(type.default_script);
  for (const script of state.scripts) {
    if ((script.used_by_types || []).includes(typeId)) names.add(script.name);
  }
  for (const device of state.deviceDefs) {
    if (device.type === typeId && device.script) names.add(device.script);
  }
  return names;
}

function scriptOptions(selected, typeId) {
  const preferred = scriptsForType(typeId);
  const rank = (name) => (preferred.has(name) ? 0 : 1);
  const sorted = [...state.scripts].sort((left, right) => rank(left.name) - rank(right.name) || left.name.localeCompare(right.name));
  return sorted.map((script) => {
    const top = rank(script.name) === 0;
    const used = (script.used_by_devices || []).length + (script.used_by_types || []).length;
    return `<option value="${esc(script.name)}" ${script.name === selected ? 'selected' : ''} data-top="${top}">${esc(script.name)}${top ? ' ★' : ''}${used ? ` · ${used} 引用` : ''}</option>`;
  }).join('');
}

function scriptWarning(selected, typeId) {
  if (!selected || !typeId) return '';
  if (scriptsForType(typeId).has(selected)) return '';
  return `<div class="inline-note warn" data-script-warning>${icon('i-alert')}<span><strong>脚本与本类型无关联</strong>该脚本未被类型 <span class="mono">${esc(typeId)}</span> 使用。Lua 通过 ctx:set/ctx:get 按变量 id 访问点位，跨类型挂载可能访问不到点位，连续失败达 fail_threshold 后设备会 degraded。仅在你确认脚本兼容时保存。</span></div>`;
}

function openDeviceEditor(device, cloneFrom) {
  const isNew = !device;
  const source = device || cloneFrom;
  const payload = source
    ? JSON.parse(JSON.stringify(source))
    : { id: '', type: state.types[0]?.id || '', enabled: true };
  for (const key of ['variable_count', 'selected_by_drivers', 'mapped_by_drivers', 'effective_variables']) delete payload[key];
  if (cloneFrom) {
    payload.id = '';
    if (payload.bindings?.modbus) {
      delete payload.bindings.modbus.unit_id;
      if (!Object.keys(payload.bindings.modbus).length) delete payload.bindings.modbus;
    }
    if (payload.bindings?.iec104) {
      delete payload.bindings.iec104.ca;
      delete payload.bindings.iec104.ioa_base;
      if (!Object.keys(payload.bindings.iec104).length) delete payload.bindings.iec104;
    }
  }
  const typeId = payload.type || state.types[0]?.id || '';
  const script = payload.script || '';
  const metadata = [['name', '名称'], ['description', '描述'], ['location', '位置'], ['vendor', '厂商'], ['model', '型号'], ['serial', '序列号'], ['firmware', '固件']];
  openDrawer(`
    <div class="drawer-head"><div><div class="eyebrow">Config / Device</div><h2 id="drawer-title">${isNew ? '新建设备' : `编辑设备 ${esc(payload.id)}`}</h2><div class="sub">从设备类型派生；实例覆盖与绑定写入 PlantFile.devices[]</div></div><button class="btn icon" data-action="close-editor" aria-label="关闭">${icon('i-close')}</button></div>
    <form class="drawer-body" data-editor="device">
      <input type="hidden" name="editor_mode" value="${isNew ? 'create' : 'update'}">
      <input type="hidden" name="original_id" value="${esc(payload.id || '')}">
      <div class="section-label">基本信息</div>
      <div class="form-grid">
        <label class="field"><span>设备 id ${isNew ? '' : '<em>创建后不可改</em>'}</span><input class="input mono" name="id" value="${esc(payload.id || '')}" ${isNew ? '' : 'readonly'}></label>
        <label class="field"><span>类型 ${isNew ? '' : '<em>不可变</em>'}</span><select class="select" name="type" ${isNew ? '' : 'disabled'}>${state.types.map((type) => `<option value="${esc(type.id)}" ${type.id === typeId ? 'selected' : ''}>${esc(type.id)} · ${type.variables?.length || 0} 变量</option>`).join('')}</select></label>
        ${metadata.map(([key, label]) => `<label class="field"><span>${label}</span><input class="input" name="${key}" value="${esc(payload[key] || '')}"></label>`).join('')}
        <label class="field"><span>Tick ms <em>留空用全局</em></span><input class="input mono" name="tick_ms" value="${esc(payload.tick_ms ?? '')}"></label>
        <label class="field"><span>启用</span><div class="check-row field-check"><input type="checkbox" name="enabled" ${payload.enabled !== false ? 'checked' : ''}> 保存后立即参与仿真</div></label>
      </div>
      <div class="section-label">脚本</div>
      <label class="field"><span>脚本 <em>★ = 本类型在用，置顶</em></span><select class="select" name="script" id="device-script-select"><option value="">（类型默认）</option>${scriptOptions(script, typeId)}</select></label>
      <div id="script-warning-slot">${scriptWarning(script, typeId)}</div>
      ${isNew ? `<div class="stack sm">
        <label class="check-row"><input type="checkbox" name="copy_script"> copy_script（从类型模板复制到 <span class="mono" id="copy-script-target">scripts_root/&lt;id&gt;.lua</span>）</label>
        <label class="check-row"><input type="checkbox" name="overwrite_script" disabled> overwrite_script（仅与 copy_script 同用）</label>
        <div class="inline-note info">${icon('i-shield')}<span>自动分配：modbus.unit_id 取现有最大值 +1（≤247）；iec104.ca 取最大值 +1（≤254）。结果在响应 <span class="mono">allocated_bindings</span> 中。</span></div>
      </div>` : ''}
      <div class="section-label">协议绑定</div>
      <label class="field"><span>bindings <em>JSON · 未填地址时服务端自动分配</em></span><textarea class="textarea standard" name="bindings" spellcheck="false">${esc(JSON.stringify(payload.bindings || {}, null, 2))}</textarea></label>
      <div class="section-label">实例覆盖</div>
      <div class="form-grid">
        <label class="field"><span>params <em>JSON</em></span><textarea class="textarea standard" name="params" spellcheck="false">${esc(JSON.stringify(payload.params || {}, null, 2))}</textarea></label>
        <label class="field"><span>overrides <em>JSON</em></span><textarea class="textarea standard" name="overrides" spellcheck="false">${esc(JSON.stringify(payload.overrides || {}, null, 2))}</textarea></label>
      </div>
      <label class="field"><span>Lua 覆盖项 <em>JSON · 可空</em></span><textarea class="textarea short" name="lua" spellcheck="false">${esc(payload.lua ? JSON.stringify(payload.lua, null, 2) : '')}</textarea></label>
      <div class="inline-note warn">${icon('i-alert')}<span>保存会触发全模型重建；被驱动显式选择或映射引用的设备不能删除，仅被过滤器选中时删除会返回 warning。</span></div>
    </form>
    <div class="drawer-foot"><div class="hint">写入带 If-Match；冲突时提示刷新，不自动覆盖。</div><div class="page-actions"><button class="btn" data-action="close-editor">取消</button><button class="btn primary" data-action="device-save">保存设备</button></div></div>
  `, { kind: 'device', isNew, id: payload.id });
  const typeSelect = drawer.querySelector('[name="type"]');
  const scriptSelect = drawer.querySelector('#device-script-select');
  const form = drawer.querySelector('[data-editor="device"]');
  const copyScript = form?.elements.copy_script;
  const overwriteScript = form?.elements.overwrite_script;
  const refreshScripts = () => {
    const selectedScript = scriptSelect.value;
    scriptSelect.innerHTML = `<option value="">（类型默认）</option>${scriptOptions(selectedScript, typeSelect.value)}`;
    if (selectedScript && !state.scripts.some((script) => script.name === selectedScript)) {
      scriptSelect.value = '';
    } else {
      scriptSelect.value = selectedScript;
    }
    $('#script-warning-slot').innerHTML = scriptWarning(scriptSelect.value, typeSelect.value);
  };
  typeSelect.addEventListener('change', refreshScripts);
  scriptSelect.addEventListener('change', () => {
    $('#script-warning-slot').innerHTML = scriptWarning(scriptSelect.value, typeSelect.value);
  });
  if (copyScript) {
    copyScript.addEventListener('change', () => {
      const copying = copyScript.checked;
      scriptSelect.disabled = copying;
      if (overwriteScript) {
        overwriteScript.disabled = !copying;
        if (!copying) overwriteScript.checked = false;
      }
      $('#script-warning-slot').innerHTML = copying ? '' : scriptWarning(scriptSelect.value, typeSelect.value);
    });
  }
  const idInput = form?.elements.id;
  if (idInput && isNew) {
    idInput.addEventListener('input', () => {
      const target = $('#copy-script-target');
      if (target) target.textContent = `scripts_root/${idInput.value.trim() || '<id>'}.lua`;
    });
  }
}

function openTypeEditor(type) {
  const isNew = !type;
  const payload = type ? JSON.parse(JSON.stringify(type)) : { id: '', description: '', default_script: null, variables: [], bindings: {} };
  openDrawer(`
    <div class="drawer-head"><div><div class="eyebrow">Config / Device type</div><h2 id="drawer-title">${isNew ? '新建设备类型' : `编辑类型 ${esc(payload.id)}`}</h2><div class="sub">类型模板与变量定义 · 影响 ${(type?.instance_count) || 0} 个实例</div></div><button class="btn icon" data-action="close-editor" aria-label="关闭">${icon('i-close')}</button></div>
    <form class="drawer-body" data-editor="type">
      <input type="hidden" name="editor_mode" value="${isNew ? 'create' : 'update'}">
      <input type="hidden" name="original_id" value="${esc(payload.id || '')}">
      <div class="form-grid">
        <label class="field"><span>类型 id ${isNew ? '' : '<em>创建后不可改</em>'}</span><input class="input mono" name="id" value="${esc(payload.id || '')}" ${isNew ? '' : 'readonly'}></label>
        <label class="field"><span>描述</span><input class="input" name="description" value="${esc(payload.description || '')}"></label>
      </div>
      <div class="section-label">默认脚本</div>
      <label class="field"><span>default_script <em>★ = 本类型在用，置顶</em></span><select class="select" name="default_script" id="type-script-select"><option value="">（无）</option>${scriptOptions(payload.default_script, payload.id || '')}</select></label>
      <div class="field-hint">保存后成为该类型默认脚本；新类型保存前不会出现在 scripts.used_by_types 中。</div>
      <div class="inline-note info">${icon('i-shield')}<span>类型只在 <span class="mono">types_root/&lt;type&gt;/default.lua</span> 有模板、且 copy_script 时才需要 default_script；留空表示不设默认脚本。</span></div>
      <div class="section-label">默认 bindings <em>JSON</em></div>
      <label class="field"><textarea class="textarea" name="bindings" spellcheck="false">${esc(JSON.stringify(payload.bindings || {}, null, 2))}</textarea></label>
      <div class="section-label">变量 <em>JSON · 变量 id 创建后不可改</em></div>
      <label class="field"><textarea class="textarea extra-tall" name="variables" spellcheck="false">${esc(JSON.stringify(payload.variables || [], null, 2))}</textarea><div class="field-hint">owner=client 时 access 只能为 RW；owner=source 需要 source；保存后服务端重校验全部实例（含 disabled）。</div></label>
      <div class="inline-note warn">${icon('i-alert')}<span>删除类型前需先解除所有设备实例与 filter.types 引用；被引用时服务端返回 409 reference_conflict。</span></div>
    </form>
    <div class="drawer-foot"><div class="hint">写入带 If-Match；422 会给出变量级 JSON Pointer。</div><div class="page-actions"><button class="btn" data-action="close-editor">取消</button><button class="btn primary" data-action="type-save">保存类型</button></div></div>
  `, { kind: 'type', isNew, id: payload.id });
}

function openVariableEditor(typeId, variable) {
  const isNew = !variable;
  const payload = variable ? JSON.parse(JSON.stringify(variable)) : { id: '', type: 'u16', kind: 'measurement', access: 'R', owner: 'source', source: { constant: { value: 0 } } };
  delete payload.origin;
  const types = ['bool', 'i16', 'u16', 'i32', 'u32', 'i64', 'u64', 'f32', 'f64', 'string', 'bytes', 'timestamp'];
  const kinds = ['measurement', 'status', 'control', 'setpoint', 'configuration', 'diagnostic'];
  openDrawer(`
    <div class="drawer-head"><div><div class="eyebrow">Config / Type variable</div><h2 id="drawer-title">${isNew ? '新增变量' : `编辑变量 ${esc(payload.id)}`}</h2><div class="sub">类型 <span class="mono">${esc(typeId)}</span> · 变量 id 创建后不可改</div></div><button class="btn icon" data-action="close-editor" aria-label="关闭">${icon('i-close')}</button></div>
    <form class="drawer-body" data-editor="variable">
      <input type="hidden" name="type_id" value="${esc(typeId)}">
      <input type="hidden" name="editor_mode" value="${isNew ? 'create' : 'update'}">
      <input type="hidden" name="original_id" value="${esc(payload.id || '')}">
      <div class="form-grid">
        <label class="field"><span>变量 id ${isNew ? '' : '<em>不可改</em>'}</span><input class="input mono" name="id" value="${esc(payload.id || '')}" ${isNew ? '' : 'readonly'}></label>
        <label class="field"><span>数据类型</span><select class="select" name="type">${types.map((type) => `<option ${type === payload.type ? 'selected' : ''}>${type}</option>`).join('')}</select></label>
        <label class="field"><span>kind</span><select class="select" name="kind">${kinds.map((kind) => `<option ${kind === payload.kind ? 'selected' : ''}>${kind}</option>`).join('')}</select></label>
        <label class="field"><span>access</span><select class="select" name="access">${['R', 'RW'].map((access) => `<option ${access === payload.access ? 'selected' : ''}>${access}</option>`).join('')}</select></label>
        <label class="field"><span>owner</span><select class="select" name="owner">${['source', 'script', 'client'].map((owner) => `<option ${owner === payload.owner ? 'selected' : ''}>${owner}</option>`).join('')}</select></label>
        <label class="field"><span>单位</span><input class="input" name="unit" value="${esc(payload.unit || '')}"></label>
        <label class="field"><span>范围 min</span><input class="input mono" name="range_min" value="${payload.range ? esc(payload.range[0]) : ''}"></label>
        <label class="field"><span>范围 max</span><input class="input mono" name="range_max" value="${payload.range ? esc(payload.range[1]) : ''}"></label>
        <label class="field"><span>默认值 <em>JSON</em></span><input class="input mono" name="default" value="${payload.default !== undefined && payload.default !== null ? esc(JSON.stringify(payload.default)) : ''}"></label>
        <label class="field"><span>interval_ms</span><input class="input mono" name="interval_ms" value="${esc(payload.interval_ms ?? '')}"></label>
        <label class="field"><span>precision <em>0–18</em></span><input class="input mono" name="precision" value="${esc(payload.precision ?? '')}"></label>
        <label class="field"><span>group</span><input class="input mono" name="group" value="${esc(payload.group || '')}"></label>
      </div>
      <label class="field"><span>source <em>owner=source 时必填 · JSON</em></span><textarea class="textarea short" name="source" spellcheck="false">${esc(payload.source ? JSON.stringify(payload.source, null, 2) : '')}</textarea><div class="field-hint">非法 period_s / min / max 会由纯编译校验返回 422 与 pointer。</div></label>
      <label class="field"><span>描述</span><input class="input" name="description" value="${esc(payload.description || '')}"></label>
      <div class="form-grid">
        <label class="check-row"><input type="checkbox" name="script_override" ${payload.script_override ? 'checked' : ''}> script_override（脚本覆盖 source 值）</label>
        <label class="check-row"><input type="checkbox" name="script_writable" ${payload.script_writable ? 'checked' : ''}> script_writable（脚本可回写 client 变量）</label>
      </div>
      <details class="advanced"><summary>高级字段（enum / depends_on / bindings）</summary>
        <div class="form-grid mt-8">
          <label class="field"><span>enum <em>JSON 数组</em></span><textarea class="textarea standard" name="enum" spellcheck="false">${esc(JSON.stringify(payload.enum || [], null, 2))}</textarea></label>
          <label class="field"><span>depends_on <em>JSON 字符串数组</em></span><textarea class="textarea short" name="depends_on" spellcheck="false">${esc(JSON.stringify(payload.depends_on || [], null, 2))}</textarea></label>
        </div>
        <label class="field mt-8"><span>bindings <em>JSON</em></span><textarea class="textarea standard mono" name="bindings" spellcheck="false">${esc(JSON.stringify(payload.bindings || {}, null, 2))}</textarea></label>
      </details>
      <div class="inline-note info">${icon('i-shield')}<span><strong>约束提示：</strong>owner=client 时 access 只能为 RW；owner=script 由设备脚本写入；owner=source 需合法 source。删除前服务端检查 override / depends_on / mapping / filter.groups 引用。</span></div>
    </form>
    <div class="drawer-foot">${isNew ? '' : `<button class="btn danger-ghost" data-action="variable-delete" data-type="${esc(typeId)}" data-variable="${esc(payload.id)}">${icon('i-trash')}删除变量</button>`}<div class="page-actions"><button class="btn" data-action="close-editor">取消</button><button class="btn primary" data-action="variable-save">保存变量</button></div></div>
  `, { kind: 'variable', isNew, typeId, id: payload.id, original: isNew ? null : payload });
}

function faceFor(protocol, transport) {
  const capability = state.protocols.find((item) => item.id === protocol);
  return capability?.faces?.find((face) => face.transport === transport) || capability?.faces?.[0];
}

function capabilityOf(protocol) {
  return state.protocols.find((item) => item.id === protocol);
}

function optionInput(field, value) {
  const name = `opt_${field.key}`;
  const attrs = `data-option="${esc(field.key)}" ${field.required ? 'required' : ''}`;
  if (field.enum?.length) {
    return `<select class="select" name="${name}" ${attrs}>${field.enum.map((option) => `<option value="${esc(option)}" ${option === value ? 'selected' : ''}>${esc(option)}</option>`).join('')}</select>`;
  }
  if (field.type === 'bool') {
    return `<div class="check-row field-check"><input type="checkbox" name="${name}" ${attrs} ${value ? 'checked' : ''}> ${value ? 'true' : 'false'}</div>`;
  }
  if (['u32', 'u64', 'i32', 'i64', 'f64'].includes(field.type)) {
    return `<input class="input mono" type="number" name="${name}" value="${esc(value ?? '')}" ${attrs} ${field.min !== null && field.min !== undefined ? `min="${field.min}"` : ''} ${field.max !== null && field.max !== undefined ? `max="${field.max}"` : ''}>`;
  }
  if (field.secret) {
    return `<input class="input mono" type="password" name="${name}" value="${esc(value ?? '')}" ${attrs} autocomplete="new-password" placeholder="${value === '***' ? '已配置（保留）' : ''}">`;
  }
  return `<input class="input mono" name="${name}" value="${esc(value ?? '')}" ${attrs}>`;
}

function mappingEditor(field, value) {
  const rows = Array.isArray(value) && value.length ? value : [{}];
  const itemFields = field.item_fields || [];
  return `<div class="mapping-editor" data-mapping="${esc(field.key)}">
    <div class="me-head">${itemFields.map((item) => `<span>${esc(item.key)}${item.required ? ' *' : ''}</span>`).join('')}<span></span></div>
    ${rows.map((row) => `<div class="me-row">${itemFields.map((item) => {
      const list = item.key === 'point' ? ' list="mapping-point-options"' : '';
      return `<input class="input mono" data-mapping-field="${esc(item.key)}" value="${esc(row[item.key] ?? '')}" placeholder="${esc(item.key)}${item.required ? '*' : ''}"${list}>`;
    }).join('')}<button class="btn icon danger" type="button" data-action="mapping-remove" aria-label="删除">${icon('i-trash')}</button></div>`).join('')}
    <div class="me-foot"><button type="button" data-action="mapping-add">+ 添加一行</button></div>
  </div>`;
}

function pointSuggestions() {
  const points = [];
  for (const device of state.deviceDefs) {
    for (const variable of device.variables || []) points.push(`${device.id}.${variable.id}`);
  }
  return points.sort().map((point) => `<option value="${esc(point)}"></option>`).join('');
}

function isTableOption(field) {
  return ['mappings', 'tags'].includes(field.key)
    && field.item_fields?.length > 0
    && field.item_fields.every((item) => !['array', 'object'].includes(item.type));
}

function filterOptionsForFace(options, fromFace, toFace) {
  const fromKeys = new Set((fromFace?.options || []).map((field) => field.key));
  const toKeys = new Set((toFace?.options || []).map((field) => field.key));
  const next = {};
  for (const [key, value] of Object.entries(options || {})) {
    if (key === 'transport') continue;
    if (!fromKeys.has(key) || toKeys.has(key)) next[key] = value;
  }
  return next;
}

function openDriverEditor(driver) {
  const isNew = !driver;
  const payload = driver ? JSON.parse(JSON.stringify(driver)) : { id: '', protocol: 'modbus', enabled: true, bind: '127.0.0.1:0', devices: null, filter: null, options: {}, description: '' };
  const protocol = payload.protocol || 'modbus';
  const capability = capabilityOf(protocol);
  const faces = capability?.faces || [];
  const transport = transportOf(payload) || faces[0]?.transport || 'tcp';
  const face = faces.find((item) => item.transport === transport) || faces[0];
  const mode = payload.devices ? 'explicit' : payload.filter ? (payload.filter.types ? 'types' : 'groups') : 'all';
  const serial = face?.bind?.kind === 'serial';
  const bindValue = payload.bind || '';
  const bindFields = face?.bind?.fields || [];
  const bindOptionKeys = new Set(bindFields.filter((field) => field.key !== 'bind').map((field) => field.key));
  const optionFields = (face?.options || []).filter((field) => field.key !== 'transport' && !bindOptionKeys.has(field.key));
  const simpleOptions = optionFields.filter((field) => !['array', 'object', 'json'].includes(field.type));
  const complexOptions = optionFields.filter((field) => ['array', 'object', 'json'].includes(field.type));
  openDrawer(`
    <div class="drawer-head"><div><div class="eyebrow">Config / Driver</div><h2 id="drawer-title">${isNew ? '新建协议从站' : `编辑从站 ${esc(payload.id)}`}</h2><div class="sub">字段由 GET /config/protocols 能力表驱动；保存由服务端严格校验</div></div><button class="btn icon" data-action="close-editor" aria-label="关闭">${icon('i-close')}</button></div>
    <form class="drawer-body" data-editor="driver" id="driver-form">
      <input type="hidden" name="editor_mode" value="${isNew ? 'create' : 'update'}">
      <input type="hidden" name="original_id" value="${esc(payload.id || '')}">
      <input type="hidden" name="transport" value="${esc(transport)}">
      <datalist id="mapping-point-options">${pointSuggestions()}</datalist>
      <div class="section-label">基本信息</div>
      <div class="form-grid">
        <label class="field"><span>从站 id ${isNew ? '' : '<em>创建后不可改</em>'}</span><input class="input mono" name="id" value="${esc(payload.id || '')}" ${isNew ? '' : 'readonly'}></label>
        <label class="field"><span>启用</span><div class="check-row field-check"><input type="checkbox" name="enabled" ${payload.enabled !== false ? 'checked' : ''}> 保存后立即启动</div></label>
        <label class="field span-2"><span>描述</span><input class="input" name="description" value="${esc(payload.description || '')}"></label>
      </div>
      <div class="section-label">协议与传输</div>
      <div class="form-grid">
        <label class="field"><span>协议</span><select class="select" name="protocol" id="driver-protocol">${state.protocols.map((item) => `<option value="${esc(item.id)}" ${item.id === protocol ? 'selected' : ''}>${esc(item.label)}${item.compiled ? '' : ' · 未编译'}</option>`).join('')}</select></label>
        <div class="field"><span>协议面（face）</span><div class="segmented" id="driver-faces">${faces.map((item) => `<button type="button" data-transport="${esc(item.transport)}" class="${item.transport === transport ? 'active' : ''}" ${item.compiled ? '' : 'disabled title="未编译入当前二进制"'}>${esc(item.transport.toUpperCase())}${item.compiled ? '' : ' · 未编译'}</button>`).join('')}</div><div class="field-hint">单 face 协议省略 options.transport；多 face 写入所选 transport。</div></div>
      </div>
      <div id="face-summary">${face ? `<div class="inline-note ${face.compiled ? 'ok' : 'warn'}">${icon('i-shield')}<span><strong>compiled · ${face.compiled ? 'true' : 'false'}</strong> <span class="mono">${esc(protocol)} / ${esc(face.transport)}</span>${face.compiled ? ' 已编入当前二进制。' : ' 未编入：仅可保存 disabled 配置，启用时服务端返回 422 unsupported_feature。'}</span></div>` : ''}</div>
      <div class="section-label">地址</div>
      <div class="form-grid">
        ${bindFields.map((field) => field.key === 'bind'
          ? `<label class="field span-2"><span>bind <em>${serial ? '串口设备路径' : 'host:port'}${field.required_when_enabled ? ' · 启用时必填' : ''}</em></span><input class="input mono" name="bind" value="${esc(bindValue)}" placeholder="${esc(field.placeholder || '')}"></label>`
          : `<label class="field"><span>${esc(field.key)} <em>TCP host:port</em></span><input class="input mono" name="opt_${esc(field.key)}" data-option="${esc(field.key)}" value="${esc(payload.options?.[field.key] ?? '')}" placeholder="host:port"></label>`).join('')}
      </div>
      <div class="section-label">设备选择</div>
      <div class="segmented" id="driver-select-mode">${[['all', '全部设备'], ['explicit', '显式设备'], ['types', '类型过滤'], ['groups', '组过滤']].map(([value, label]) => `<button type="button" data-mode="${value}" class="${mode === value ? 'active' : ''}">${label}</button>`).join('')}</div>
      <div id="select-explicit" class="select-device-list" ${mode === 'explicit' ? '' : 'hidden'}>${state.deviceDefs.map((device) => `<label class="check-row"><input type="checkbox" name="select_device" value="${esc(device.id)}" ${(payload.devices || []).includes(device.id) ? 'checked' : ''}> ${esc(device.id)} <span class="faint">· ${esc(device.type)}${device.enabled ? '' : ' · disabled'}</span></label>`).join('')}</div>
      <div id="select-types" class="select-device-list" ${mode === 'types' ? '' : 'hidden'}>${state.types.map((type) => `<label class="check-row"><input type="checkbox" name="filter_type" value="${esc(type.id)}" ${(payload.filter?.types || []).includes(type.id) ? 'checked' : ''}> ${esc(type.id)}</label>`).join('')}</div>
      <div id="select-groups" class="select-groups" ${mode === 'groups' ? '' : 'hidden'}><input class="input mono" name="filter_groups" value="${esc((payload.filter?.groups || []).join(', '))}" placeholder="group1, group2"></div>
      <div class="section-label">协议选项</div>
      <div class="form-grid">${simpleOptions.map((field) => `<label class="field"><span>${esc(field.key)} ${field.required ? '<em>必填</em>' : ''}</span>${optionInput(field, payload.options?.[field.key] ?? field.default)}${field.description ? `<div class="field-hint">${esc(field.description)}</div>` : ''}</label>`).join('') || '<div class="caption">该 face 没有声明普通选项。</div>'}</div>
      ${complexOptions.map((field) => {
        const initial = payload.options?.[field.key] !== undefined
          ? payload.options[field.key]
          : field.default !== null && field.default !== undefined
            ? field.default
            : field.example !== null && field.example !== undefined
              ? field.example
              : (field.type === 'array' ? [] : {});
        const editor = isTableOption(field)
          ? mappingEditor(field, payload.options?.[field.key])
          : `<textarea class="textarea standard" name="opt_${esc(field.key)}" data-option="${esc(field.key)}" data-complex="1" spellcheck="false">${esc(JSON.stringify(initial, null, 2))}</textarea>`;
        return `<div class="field"><span>${esc(field.key)} <em>${field.required ? '必填 · ' : ''}${esc(field.type)}</em></span>${editor}<div class="field-hint">${esc(field.description || '')}${field.example ? ' · 示例见能力表' : ''}</div></div>`;
      }).join('')}
      <details class="advanced"><summary>高级 JSON（保留能力表未声明的键）</summary><textarea class="textarea medium" name="extra_options" spellcheck="false">${esc(JSON.stringify(extraOptionsOf(payload.options, face), null, 2))}</textarea></details>
      <div class="inline-note warn">${icon('i-alert')}<span><strong>保存将触发全模型重建</strong>现有协议连接会中断；动态 <span class="mono">:0</span> 端口可能变化，响应 <span class="mono">apply.drivers</span> 会给出实际 bind。</span></div>
    </form>
    <div class="drawer-foot"><div class="hint">保存前纯校验；失败 422 不落盘，应用失败显示 rollback 状态。</div><div class="page-actions"><button class="btn" data-action="close-editor">取消</button><button class="btn primary" data-action="driver-save">保存并应用</button></div></div>
  `, { kind: 'driver', isNew, id: payload.id });
  const form = $('#driver-form');
  const currentDraft = () => ({
    ...payload,
    id: form.elements.id?.value ?? payload.id,
    enabled: form.elements.enabled ? form.elements.enabled.checked : payload.enabled,
    description: form.elements.description?.value ?? payload.description,
    bind: form.elements.bind ? form.elements.bind.value : payload.bind,
  });
  $('#driver-protocol').addEventListener('change', (event) => {
    const next = capabilityOf(event.target.value);
    const nextFace = next?.faces?.[0];
    const draft = currentDraft();
    openDriverEditor({ ...draft, protocol: event.target.value, options: next?.faces?.length > 1 && nextFace ? { transport: nextFace.transport } : {} });
  });
  $('#driver-faces').addEventListener('click', (event) => {
    const button = event.target.closest('[data-transport]');
    if (!button || button.disabled) return;
    const nextFace = faceFor(protocol, button.dataset.transport);
    const draft = currentDraft();
    openDriverEditor({ ...draft, options: { ...filterOptionsForFace(payload.options, face, nextFace), transport: button.dataset.transport } });
  });
  $('#driver-select-mode').addEventListener('click', (event) => {
    const button = event.target.closest('[data-mode]');
    if (!button) return;
    $$('#driver-select-mode button').forEach((item) => item.classList.toggle('active', item === button));
    $('#select-explicit').hidden = button.dataset.mode !== 'explicit';
    $('#select-types').hidden = button.dataset.mode !== 'types';
    $('#select-groups').hidden = button.dataset.mode !== 'groups';
  });
}

function extraOptionsOf(options, face) {
  const declared = new Set((face?.options || []).map((field) => field.key));
  const extra = {};
  for (const [key, value] of Object.entries(options || {})) {
    if (!declared.has(key) && key !== 'transport') extra[key] = value;
  }
  return extra;
}

/* ---------- save / actions ---------- */

function parseJsonField(form, name, fallback) {
  const raw = form.elements[name]?.value?.trim();
  if (!raw) return fallback;
  try {
    return JSON.parse(raw);
  } catch (error) {
    throw { code: 'invalid_json', message: `${name}: ${error.message}` };
  }
}

function formData(form) {
  const data = {};
  for (const element of form.elements) {
    if (!element.name || element.type === 'checkbox' && !element.checked) continue;
    data[element.name] = element.type === 'checkbox' ? true : element.value;
  }
  return data;
}

const NUMERIC_TYPES = new Set(['u32', 'u64', 'i32', 'i64', 'f64']);

function requiredNumber(value, label) {
  const text = String(value ?? '').trim();
  const number = Number(text);
  if (!text || !Number.isFinite(number)) throw { code: 'invalid_value', message: `${label} 必须是数字` };
  return number;
}

async function saveDevice(form) {
  const raw = formData(form);
  const isNew = raw.editor_mode === 'create';
  const payload = {
    id: raw.id.trim(),
    type: raw.type,
    enabled: raw.enabled === true,
  };
  for (const key of ['name', 'description', 'location', 'vendor', 'model', 'serial', 'firmware']) {
    if (raw[key]?.trim()) payload[key] = raw[key].trim();
  }
  if (raw.tick_ms?.trim()) payload.tick_ms = requiredNumber(raw.tick_ms, 'tick_ms');
  if (!(isNew && form.elements.copy_script?.checked) && raw.script) payload.script = raw.script;
  payload.bindings = parseJsonField(form, 'bindings', {});
  payload.params = parseJsonField(form, 'params', {});
  payload.overrides = parseJsonField(form, 'overrides', {});
  const lua = parseJsonField(form, 'lua', null);
  if (lua) payload.lua = lua;
  if (isNew && form.elements.copy_script?.checked) {
    payload.copy_script = true;
    if (form.elements.overwrite_script?.checked) payload.overwrite_script = true;
  }
  const saved = isNew
    ? await api('/api/v1/config/devices', { method: 'POST', body: payload, write: true })
    : await api(`/api/v1/config/devices/${encodeURIComponent(raw.original_id)}`, { method: 'PUT', body: payload, write: true });
  closeOverlays();
  notifySave('设备已保存', saved);
  if (saved.allocated_bindings && Object.keys(saved.allocated_bindings).length) {
    toast(`自动分配地址：${JSON.stringify(saved.allocated_bindings)}`);
  }
  invalidateConfig();
  await refreshStatus();
  location.hash = `#/devices/${encodeURIComponent(payload.id)}`;
  await renderRoute();
}

async function saveType(form) {
  const raw = formData(form);
  const isNew = raw.editor_mode === 'create';
  const payload = {
    description: raw.description?.trim() || null,
    default_script: raw.default_script || null,
    variables: parseJsonField(form, 'variables', []),
    bindings: parseJsonField(form, 'bindings', {}),
  };
  if (isNew) payload.id = raw.id.trim();
  const saved = isNew
    ? await api('/api/v1/config/device-types', { method: 'POST', body: payload, write: true })
    : await api(`/api/v1/config/device-types/${encodeURIComponent(raw.original_id)}`, { method: 'PUT', body: payload, write: true });
  closeOverlays();
  notifySave('类型已保存', saved);
  invalidateConfig();
  await refreshStatus();
  state.selectedType = isNew ? payload.id : raw.original_id;
  location.hash = '#/types';
  await renderRoute();
}

async function saveVariable(form) {
  const raw = formData(form);
  const isNew = raw.editor_mode === 'create';
  const original = !isNew && state.editor?.kind === 'variable' && state.editor.original
    ? JSON.parse(JSON.stringify(state.editor.original))
    : {};
  delete original.origin;
  const payload = {
    ...original,
    id: raw.id.trim(),
    type: raw.type,
    kind: raw.kind,
    access: raw.access,
    owner: raw.owner,
  };
  for (const key of ['unit', 'group', 'description']) {
    if (raw[key]?.trim()) payload[key] = raw[key].trim();
    else delete payload[key];
  }
  if (raw.range_min !== '' || raw.range_max !== '') {
    if (raw.range_min === '' || raw.range_max === '') throw { code: 'invalid_value', message: 'range 需要同时填写 min 和 max' };
    payload.range = [requiredNumber(raw.range_min, 'range.min'), requiredNumber(raw.range_max, 'range.max')];
  } else {
    delete payload.range;
  }
  if (raw.default !== undefined && raw.default !== '') payload.default = parseJsonField(form, 'default', null);
  else delete payload.default;
  if (raw.interval_ms?.trim()) payload.interval_ms = requiredNumber(raw.interval_ms, 'interval_ms');
  else delete payload.interval_ms;
  if (raw.precision?.trim()) payload.precision = requiredNumber(raw.precision, 'precision');
  else delete payload.precision;
  if (raw.source?.trim()) payload.source = parseJsonField(form, 'source', null);
  else delete payload.source;
  payload.enum = parseJsonField(form, 'enum', []);
  payload.depends_on = parseJsonField(form, 'depends_on', []);
  payload.bindings = parseJsonField(form, 'bindings', {});
  payload.script_override = raw.script_override === true;
  payload.script_writable = raw.script_writable === true;
  const saved = isNew
    ? await api(`/api/v1/config/device-types/${encodeURIComponent(raw.type_id)}/variables`, { method: 'POST', body: payload, write: true })
    : await api(`/api/v1/config/device-types/${encodeURIComponent(raw.type_id)}/variables/${encodeURIComponent(raw.original_id)}`, { method: 'PUT', body: payload, write: true });
  closeOverlays();
  notifySave('变量已保存', saved);
  invalidateConfig();
  await refreshStatus();
  await renderRoute();
}

async function saveDriver(form) {
  const raw = formData(form);
  const isNew = raw.editor_mode === 'create';
  const protocol = raw.protocol;
  const capability = capabilityOf(protocol);
  const face = faceFor(protocol, raw.transport);
  const options = {};
  const mappingValues = {};
  for (const element of form.querySelectorAll('[data-option]')) {
    const key = element.dataset.option;
    if (key === 'transport') continue;
    const spec = face?.options?.find((field) => field.key === key);
    let value;
    if (element.type === 'checkbox') {
      options[key] = element.checked;
      continue;
    }
    if (element.value.trim() === '') continue;
    if (element.dataset.complex) {
      try { value = JSON.parse(element.value || 'null'); } catch (error) { throw { code: 'invalid_json', message: `${key}: ${error.message}` }; }
    } else if (NUMERIC_TYPES.has(spec?.type)) value = requiredNumber(element.value, key);
    else value = element.value;
    options[key] = value;
  }
  for (const editor of form.querySelectorAll('[data-mapping]')) {
    const key = editor.dataset.mapping;
    const itemFields = face?.options?.find((field) => field.key === key)?.item_fields || [];
    const rows = [];
    for (const row of editor.querySelectorAll('.me-row')) {
      const entry = {};
      for (const input of row.querySelectorAll('[data-mapping-field]')) {
        const text = input.value.trim();
        if (!text) continue;
        const spec = itemFields.find((item) => item.key === input.dataset.mappingField);
        entry[input.dataset.mappingField] = NUMERIC_TYPES.has(spec?.type)
          ? requiredNumber(text, `${key}.${input.dataset.mappingField}`)
          : text;
      }
      if (Object.keys(entry).length) rows.push(entry);
    }
    if (rows.length) mappingValues[key] = rows;
  }
  const extra = parseJsonField(form, 'extra_options', {});
  Object.assign(options, mappingValues, extra);
  if (capability?.faces?.length > 1 && raw.transport) options.transport = raw.transport;
  const mode = $('#driver-select-mode .active')?.dataset.mode || 'all';
  const payload = {
    id: raw.id.trim(),
    protocol,
    enabled: raw.enabled === true,
    bind: raw.bind?.trim() || null,
    options,
  };
  if (raw.description?.trim()) payload.description = raw.description.trim();
  if (mode === 'explicit') {
    const selected = form.querySelectorAll('[name="select_device"]:checked');
    payload.devices = Array.from(selected).map((input) => input.value);
    if (!payload.devices.length) throw { code: 'validation_error', message: '显式设备模式至少选择一个设备' };
  } else if (mode === 'types') {
    const selected = form.querySelectorAll('[name="filter_type"]:checked');
    payload.filter = { types: Array.from(selected).map((input) => input.value) };
  } else if (mode === 'groups') {
    const groups = (raw.filter_groups || '').split(',').map((group) => group.trim()).filter(Boolean);
    payload.filter = { groups };
  }
  const saved = isNew
    ? await api('/api/v1/config/drivers', { method: 'POST', body: payload, write: true })
    : await api(`/api/v1/config/drivers/${encodeURIComponent(raw.original_id)}`, { method: 'PUT', body: payload, write: true });
  closeOverlays();
  notifySave('从站已保存并应用', saved);
  invalidateConfig();
  await refreshStatus();
  location.hash = `#/drivers/${encodeURIComponent(payload.id)}`;
  await renderRoute();
}

function parseWriteValue(definition, raw) {
  const type = definition?.type;
  const text = String(raw ?? '');
  if (type === 'bool') {
    const normalized = text.trim().toLowerCase();
    if (normalized === 'true' || normalized === '1') return true;
    if (normalized === 'false' || normalized === '0') return false;
    throw { code: 'invalid_value', message: 'bool 需要 true / false / 1 / 0' };
  }
  if (type === 'string') return text;
  if (type === 'bytes') {
    let parsed;
    try { parsed = JSON.parse(text); } catch (error) { throw { code: 'invalid_value', message: `bytes 需要 JSON 数组：${error.message}` }; }
    if (!Array.isArray(parsed)) throw { code: 'invalid_value', message: 'bytes 必须是 JSON 数组' };
    return parsed;
  }
  const trimmed = text.trim();
  if (!trimmed) throw { code: 'invalid_value', message: '写入值不能为空' };
  const number = Number(trimmed);
  if (!Number.isFinite(number)) throw { code: 'invalid_value', message: '写入值必须是数字' };
  if (['i16', 'u16', 'i32', 'u32', 'i64', 'u64', 'timestamp'].includes(type) && !Number.isInteger(number)) {
    throw { code: 'invalid_value', message: `${type} 需要整数` };
  }
  if (definition?.range && (number < definition.range[0] || number > definition.range[1])) {
    throw { code: 'invalid_value', message: `超出范围 ${definition.range[0]} – ${definition.range[1]}` };
  }
  return number;
}

function openWriteModal(deviceId, variableId) {
  const definition = variableDefinition(deviceId, variableId);
  const value = state.values.devices?.[deviceId]?.[variableId];
  openModal(`
    <div class="modal-head"><div><h2 id="modal-title">写值 · ${esc(deviceId)}.${esc(variableId)}</h2><div class="sub">PUT /api/v1/values/{device}/{variable} · 仅 client / RW 且启用设备可写</div></div><button class="btn icon" data-action="close-editor" aria-label="关闭">${icon('i-close')}</button></div>
    <div class="modal-body">
      <div class="kpi-grid write-grid">
        <div class="panel result-cell"><div class="k">当前值</div><div class="v mono">${value ? esc(fmt(value.value)) : '—'}</div></div>
        <div class="panel result-cell"><div class="k">类型</div><div class="v mono">${esc(definition?.type || '?')}</div></div>
        <div class="panel result-cell"><div class="k">范围</div><div class="v mono">${definition?.range ? esc(definition.range.join(' – ')) : '—'}</div></div>
        <div class="panel result-cell"><div class="k">质量</div><div class="result-quality">${value ? qualityStatus(value.quality, value.quality) : '—'}</div></div>
      </div>
      <label class="field"><span>写入值</span><input class="input mono" id="write-input" value="${value ? esc(fmt(value.value)) : ''}"></label>
      <div class="field-hint">提交前按变量类型与 range 做客户端提示；服务端回执为准。403/400/409/503 会显示在上方错误条。</div>
      <div class="inline-note bad hidden" id="write-error"></div>
      <div class="inline-note ok hidden" id="write-ack">${icon('i-check')}<span><strong>写入成功</strong> · <span class="mono" id="write-ack-detail"></span></span></div>
    </div>
    <div class="modal-foot"><button class="btn" data-action="close-editor">取消</button><button class="btn primary" id="btn-write-submit" data-device="${esc(deviceId)}" data-variable="${esc(variableId)}">提交写值</button></div>
  `);
  $('#btn-write-submit').addEventListener('click', async (event) => {
    const { device, variable } = event.target.dataset;
    const input = $('#write-input');
    const errorBox = $('#write-error');
    errorBox.classList.add('hidden');
    errorBox.innerHTML = '';
    const definition = variableDefinition(device, variable);
    let value;
    try {
      value = parseWriteValue(definition, input.value);
    } catch (error) {
      errorBox.innerHTML = `${icon('i-alert')}<span>${esc(error.message)}</span>`;
      errorBox.classList.remove('hidden');
      return;
    }
    try {
      const result = await api(`/api/v1/values/${encodeURIComponent(device)}/${encodeURIComponent(variable)}`, { method: 'PUT', body: { value } });
      $('#write-ack').classList.remove('hidden');
      $('#write-ack-detail').textContent = `ack: ok · 回读 ${fmt(result.value)} · server_ts ${clock(result.server_ts)}`;
      toast('写值成功');
    } catch (error) {
      errorBox.innerHTML = `${icon('i-alert')}<span><strong>${esc(error.code || 'error')}</strong> ${esc(error.message || '')}</span>`;
      errorBox.classList.remove('hidden');
      fail(error);
    }
  });
}

function openImportModal() {
  openModal(`
    <div class="modal-head"><div><h2 id="modal-title">导入 PlantFile JSON</h2><div class="sub">整份替换 · PUT /api/v1/config/plant · 需要 If-Match</div></div><button class="btn icon" data-action="close-editor" aria-label="关闭">${icon('i-close')}</button></div>
    <div class="modal-body">
      <textarea class="textarea mono tall" id="import-json" spellcheck="false">${esc(JSON.stringify(state.plant || {}, null, 2))}</textarea>
      <label class="check-row"><input type="checkbox" id="import-confirm"> 我了解：整份替换、丢失 YAML 注释、全模型重建、"***" 保留旧秘密、新秘密必须填写。</label>
      <div class="inline-note info">${icon('i-shield')}<span>redacted_fields 中的 "***" 会从基线恢复；无法唯一定位时返回 422 secret_placeholder_unresolved。</span></div>
      <div id="import-error"></div>
    </div>
    <div class="modal-foot"><button class="btn" data-action="close-editor">取消</button><button class="btn primary" id="btn-import-apply">校验并替换</button></div>
  `);
  $('#btn-import-apply').addEventListener('click', async () => {
    if (!$('#import-confirm').checked) {
      toast('请先勾选替换确认');
      return;
    }
    let payload;
    try {
      payload = JSON.parse($('#import-json').value);
    } catch (error) {
      $('#import-error').innerHTML = `<div class="error-card"><div class="ec-head"><span class="ec-code">JSON</span> invalid_json</div><div class="ec-body"><div>${esc(error.message)}</div></div></div>`;
      fail({ code: 'invalid_json', message: error.message });
      return;
    }
    try {
      const result = await api('/api/v1/config/plant', { method: 'PUT', body: payload, write: true });
      closeOverlays();
      notifySave('Plant 已导入并应用', result);
      invalidateConfig();
      await refreshStatus();
      await renderRoute();
    } catch (error) {
      $('#import-error').innerHTML = `<div class="error-card"><div class="ec-head"><span class="ec-code">${error.status || ''}</span> ${esc(error.code || 'error')}</div><div class="ec-body">${(error.details || []).map((detail) => `<div><span class="pointer">${esc(detail.pointer || '')}</span> — ${esc(detail.message || '')}</div>`).join('')}<div>未落盘、未改变 model_version；修正后重试。</div></div></div>`;
      fail(error);
    }
  });
}

function confirmDialog({ title, sub, body, confirmLabel, onConfirm, danger = true }) {
  openModal(`
    <div class="modal-head"><div><h2 id="modal-title">${esc(title)}</h2><div class="sub">${esc(sub || '')}</div></div><button class="btn icon" data-action="close-editor" aria-label="关闭">${icon('i-close')}</button></div>
    <div class="modal-body">${body}</div>
    <div class="modal-foot"><button class="btn" data-action="close-editor">取消</button><button class="btn ${danger ? 'danger' : 'primary'}" id="confirm-action">${esc(confirmLabel || '确认')}</button></div>
  `);
  $('#confirm-action').addEventListener('click', async () => {
    try {
      await onConfirm();
    } catch (error) {
      fail(error);
    }
  });
}

async function action(name, data, element) {
  try {
    if (name === 'refresh' || name === 'refresh-status') {
      await refreshAll();
    } else if (name === 'logs-refresh') {
      await renderLogs();
    } else if (name === 'driver-detail') {
      await openDriverDetailDrawer(data.id, 'logs');
    } else if (name === 'driver-config') {
      location.hash = `#/drivers/${encodeURIComponent(data.id)}`;
      await renderRoute();
    } else if (name === 'driver-detail-tab') {
      $$('.dd-panel').forEach((p) => p.classList.add('hidden'));
      $(`#dd-panel-${data.tab}`)?.classList.remove('hidden');
      $$('.dd-tab').forEach((b) => b.classList.toggle('active', b.dataset.tab === data.tab));
      await refreshDriverDrawer(data.id, data.tab);
    } else if (name === 'driver-detail-refresh') {
      await refreshDriverDrawer(data.id, data.tab);
    } else if (name === 'dd-filter-level') {
      ddFilter.logLevel = data.level;
      const group = element.closest('.btn-group');
      group?.querySelectorAll('button').forEach((b) => b.classList.remove('active'));
      element.classList.add('active');
      applyDrawerFilters();
    } else if (name === 'dd-filter-dir') {
      ddFilter.pktDir = data.dir;
      const group = element.closest('.btn-group');
      group?.querySelectorAll('button').forEach((b) => b.classList.remove('active'));
      element.classList.add('active');
      applyDrawerFilters();
    } else if (name === 'dd-filter-view') {
      ddFilter.pktView = data.view;
      const group = element.closest('.btn-group');
      group?.querySelectorAll('button').forEach((b) => b.classList.remove('active'));
      element.classList.add('active');
      const panel = $('#dd-panel-packets');
      if (panel) {
        panel.classList.toggle('pkt-view-ascii', data.view === 'ascii');
        panel.classList.toggle('pkt-view-hex', data.view !== 'ascii');
      }
    } else if (name === 'driver-detail-trace-start') {
      await api(`/api/v1/drivers/${encodeURIComponent(data.id)}/trace`, { method: 'POST', body: { duration_secs: 60 } });
      await refreshDriverDrawer(data.id, 'packets');
    } else if (name === 'driver-detail-trace-stop') {
      await api(`/api/v1/drivers/${encodeURIComponent(data.id)}/trace`, { method: 'DELETE' });
      await refreshDriverDrawer(data.id, 'packets');
    } else if (name === 'trace-start') {
      await api(`/api/v1/drivers/${encodeURIComponent(data.id)}/trace`, { method: 'POST', body: { duration_secs: 60 } });
      await renderDriverDetail(data.id);
    } else if (name === 'trace-stop') {
      await api(`/api/v1/drivers/${encodeURIComponent(data.id)}/trace`, { method: 'DELETE' });
      await renderDriverDetail(data.id);
    } else if (name === 'trace-refresh') {
      await renderDriverDetail(data.id);
    } else if (name === 'dismiss-alert') {
      state.alert = null;
      updateAlert();
    } else if (name === 'close-editor') {
      closeOverlays();
    } else if (name === 'device-mode') {
      state.deviceMode = data.mode;
      await renderDevices();
    } else if (name === 'driver-mode') {
      state.driverMode = data.mode;
      await renderDrivers();
    } else if (name === 'device-new') {
      await ensureTypes();
      openDeviceEditor(null);
    } else if (name === 'device-clone') {
      if (!state.devices.length) {
        const data = await api('/api/v1/config/devices');
        state.devices = data.devices || [];
      }
      await ensureTypes();
      openCloneDeviceModal();
    } else if (name === 'device-edit') {
      const [detail] = await Promise.all([api(`/api/v1/config/devices/${encodeURIComponent(data.id)}`), ensureTypes()]);
      openDeviceEditor(detail.device);
    } else if (name === 'device-save') {
      await saveDevice($('[data-editor="device"]'));
    } else if (name === 'device-toggle') {
      await api(`/api/v1/config/devices/${encodeURIComponent(data.id)}`, { method: 'PATCH', body: { enabled: !(data.enabled === 'true') }, write: true });
      notify(`设备 ${data.id} 已${data.enabled === 'true' ? '禁用' : '启用'} · 全模型重建完成`);
      invalidateConfig();
      await refreshAll();
    } else if (name === 'device-delete') {
      confirmDialog({
        title: `删除设备 · ${data.id}`,
        sub: '删除后不可恢复；被驱动显式引用时服务端返回 409。',
        body: '<div class="inline-note warn">将触发全模型重建，协议连接会短暂中断。</div>',
        confirmLabel: '删除设备',
        onConfirm: async () => {
          await api(`/api/v1/config/devices/${encodeURIComponent(data.id)}`, { method: 'DELETE', write: true });
          closeOverlays();
          notify(`设备 ${data.id} 已删除`);
          invalidateConfig();
          await refreshStatus();
          location.hash = '#/devices';
          await renderRoute();
        },
      });
    } else if (name === 'device-script-reload') {
      const reset = $('#reset-state')?.checked || false;
      const result = await api(`/api/v1/devices/${encodeURIComponent(data.id)}/reload`, { method: 'POST', body: { reset_state: reset } });
      notify(`脚本重载完成 · recovered ${result.recovered ?? 0}`);
      await refreshAll();
    } else if (name === 'type-select') {
      state.selectedType = data.id;
      location.hash = `#/types/${encodeURIComponent(data.id)}`;
      await renderTypeDetail(data.id);
    } else if (name === 'type-new') {
      await ensureTypes();
      openTypeEditor(null);
    } else if (name === 'type-edit') {
      await ensureTypes();
      openTypeEditor(typeById(data.id));
    } else if (name === 'type-save') {
      await saveType($('[data-editor="type"]'));
    } else if (name === 'type-delete') {
      confirmDialog({
        title: `删除类型 · ${data.id}`,
        sub: '被任何设备实例或 filter.types 引用时返回 409 reference_conflict。',
        body: `<div class="inline-note warn">类型下 ${typeById(data.id)?.variables?.length || 0} 个变量将一并删除；引用需先解除。</div>`,
        confirmLabel: '删除类型',
        onConfirm: async () => {
          await api(`/api/v1/config/device-types/${encodeURIComponent(data.id)}`, { method: 'DELETE', write: true });
          closeOverlays();
          notify(`类型 ${data.id} 已删除`);
          invalidateConfig();
          await refreshStatus();
          state.selectedType = null;
          location.hash = '#/types';
          await renderRoute();
        },
      });
    } else if (name === 'variable-new') {
      openVariableEditor(data.type, null);
    } else if (name === 'variable-edit') {
      const [detail] = await Promise.all([api(`/api/v1/config/device-types/${encodeURIComponent(data.type)}`)]);
      openVariableEditor(data.type, (detail.device_type.variables || []).find((item) => item.id === data.variable));
    } else if (name === 'variable-save') {
      await saveVariable($('[data-editor="variable"]'));
    } else if (name === 'variable-delete') {
      confirmDialog({
        title: `删除变量 · ${data.variable}`,
        sub: `类型 ${data.type} · 被实例 override / depends_on / mapping / filter.groups 引用时返回 409。`,
        body: '',
        confirmLabel: '删除变量',
        onConfirm: async () => {
          await api(`/api/v1/config/device-types/${encodeURIComponent(data.type)}/variables/${encodeURIComponent(data.variable)}`, { method: 'DELETE', write: true });
          closeOverlays();
          notify(`变量 ${data.variable} 已删除`);
          invalidateConfig();
          await refreshStatus();
          await renderRoute();
        },
      });
    } else if (name === 'driver-new') {
      await Promise.all([ensureProtocols(), ensureTypes(), refreshStatus()]);
      openDriverEditor(null);
    } else if (name === 'driver-edit') {
      const [detail] = await Promise.all([api(`/api/v1/config/drivers/${encodeURIComponent(data.id)}`), ensureProtocols(), ensureTypes()]);
      openDriverEditor(detail.driver);
    } else if (name === 'driver-save') {
      await saveDriver($('[data-editor="driver"]'));
    } else if (name === 'driver-toggle') {
      await api(`/api/v1/config/drivers/${encodeURIComponent(data.id)}`, { method: 'PATCH', body: { enabled: !(data.enabled === 'true') }, write: true });
      notify(`从站 ${data.id} 已${data.enabled === 'true' ? '禁用' : '启用'} · 仅操作该从站，其他从站不受影响`);
      invalidateConfig();
      await refreshAll();
    } else if (name === 'driver-delete') {
      confirmDialog({
        title: `删除从站 · ${data.id}`,
        sub: '停止实例并从配置移除；触发全模型重建。',
        body: '',
        confirmLabel: '删除从站',
        onConfirm: async () => {
          await api(`/api/v1/config/drivers/${encodeURIComponent(data.id)}`, { method: 'DELETE', write: true });
          closeOverlays();
          notify(`从站 ${data.id} 已删除`);
          invalidateConfig();
          await refreshStatus();
          location.hash = '#/drivers';
          await renderRoute();
        },
      });
    } else if (name === 'driver-start' || name === 'driver-stop' || name === 'driver-reload') {
      const verb = name.split('-')[1];
      await api(`/api/v1/drivers/${encodeURIComponent(data.id)}/${verb}`, { method: 'POST' });
      notify(`driver ${data.id} ${verb} ok`);
      await refreshAll();
    } else if (name === 'driver-validate') {
      const plantData = await api('/api/v1/config/plant');
      const result = await api('/api/v1/config/validate', { method: 'POST', body: plantData.plant });
      notify(`校验通过 · warnings ${(result.warnings || []).length}`, 'ok');
    } else if (name === 'mapping-add') {
      const editor = element.closest('.mapping-editor');
      if (!editor) return;
      const row = editor.querySelector('.me-row');
      if (!row) return;
      const clone = row.cloneNode(true);
      clone.querySelectorAll('input').forEach((input) => { input.value = ''; });
      editor.querySelector('.me-foot').before(clone);
    } else if (name === 'mapping-remove') {
      const row = element.closest('.me-row');
      if (row) row.remove();
    } else if (name === 'live-quality') {
      state.liveFilter.quality = data.quality;
      state.livePage = 0;
      await renderLive();
    } else if (name === 'live-device') {
      state.liveFilter.device = data.id;
      state.livePage = 0;
      await renderLive();
    } else if (name === 'live-page') {
      state.livePage = Number(data.page);
      renderLiveBody();
    } else if (name === 'live-pause') {
      state.valuesPaused = !state.valuesPaused;
      await renderLive();
    } else if (name === 'write-value') {
      openWriteModal(data.device, data.variable);
    } else if (name === 'reload-config') {
      const report = await api('/api/v1/config/reload', { method: 'POST' });
      applyGeneration(null, report, true);
      notify(`已从磁盘重载 · model ${report.model_version} · warnings ${(report.warnings || []).length}`);
      invalidateConfig();
      await refreshAll();
    } else if (name === 'plant-import') {
      if (!state.plant) {
        const plantData = await api('/api/v1/config/plant');
        state.plant = plantData.plant;
      }
      openImportModal();
    } else if (name === 'plant-download') {
      const blob = new Blob([JSON.stringify(state.plant || {}, null, 2)], { type: 'application/json' });
      const url = URL.createObjectURL(blob);
      const anchor = document.createElement('a');
      anchor.href = url;
      anchor.download = `${state.plant?.plant?.id || 'plant'}.json`;
      anchor.click();
      URL.revokeObjectURL(url);
    } else if (name === 'events-clear') {
      state.events = [];
      $('#config-events').innerHTML = empty('暂无事件');
    }
  } catch (error) {
    fail(error);
  }
}

/* ---------- SSE ---------- */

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
      if (routeParts()[0] === 'live') renderLive();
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
  // A values frame carries model_version but no etag, so it observes the live
  // version without being able to establish a generation — the tracker keeps
  // that distinction in one place.
  applyGeneration(null, frame, false);
  if (previous !== null && previous !== state.modelVersion) {
    refreshStatus().then(renderRoute).catch(fail);
    return;
  }
  if (!state.valuesPaused) {
    const route = routeParts();
    if (route[0] === 'live') updateValueCells();
    else if (route[0] === 'devices' && route[1]) updateDeviceValueCells(decodeURIComponent(route[1]));
    else if (route[0] === 'overview') updateOverviewStats();
  }
}

let lastOverviewRender = 0;
function updateOverviewStats() {
  if (Date.now() - lastOverviewRender < 5000) return;
  lastOverviewRender = Date.now();
  if (routeParts()[0] === 'overview') renderOverview().catch(() => {});
}

function onRuntimeEvent(event) {
  state.events.unshift({ ...event, time: Date.now() });
  state.events = state.events.slice(0, 200);
  const list = $('#config-events');
  if (list) {
    list.innerHTML = state.events.slice(0, 200).map((item) => `<div class="event-row"><span class="event-time">${esc(clock(item.time))}</span><span><span class="tag ${item.event.startsWith('config') ? 'teal' : item.event.includes('fail') || item.event.includes('reject') ? 'red' : 'blue'}">${esc(item.event)}</span></span><span class="event-msg">${esc(item.driver || '')} ${esc(item.message || '')}</span><span class="event-model">v${item.model_version ?? '—'}</span></div>`).join('');
  }
  if (event.event.startsWith('config_') || event.event.startsWith('driver_')) {
    refreshStatus().then(() => {
      const route = routeParts()[0];
      if (route === 'overview' || route === 'drivers' || (route === 'devices' && routeParts()[1])) renderRoute();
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
  const form = event.target;
  if (!form.matches('[data-editor]')) return;
  event.preventDefault();
  const kind = form.dataset.editor;
  const save = { device: saveDevice, type: saveType, variable: saveVariable, driver: saveDriver }[kind];
  if (save) save(form).catch(fail);
});

function syncDemoNavLinks() {
  const link = document.getElementById('link-hmi');
  if (!link) return;
  const inUnifiedHost = location.pathname === '/simulator' || location.pathname.startsWith('/simulator/');
  link.hidden = !inUnifiedHost;
  if (inUnifiedHost) link.href = '/hmi/';
}

(async function boot() {
  try {
    syncDemoNavLinks();
    await refreshStatus();
    await renderRoute();
    startSse('values', '/api/v1/values/stream', 'values', onValuesFrame);
    startSse('events', '/api/v1/events/stream', 'runtime', onRuntimeEvent);
  } catch (error) {
    fail(error);
    view.innerHTML = '<div class="panel"><div class="panel-body">无法连接 REST API。请确认 simulator 已启动且 rest.enabled=true。</div></div>';
  }
})();
