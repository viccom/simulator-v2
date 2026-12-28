#!/usr/bin/env node
// LTM-11 real-browser acceptance: drive the embedded console through the
// Chrome DevTools Protocol and assert what an operator would actually see.
//
// No test framework, no npm dependency: Node 24 ships a global `WebSocket`, and
// Chromium's `--remote-debugging-port=0` writes the chosen port to
// `<user-data-dir>/DevToolsActivePort`.
//
// Usage:
//   node console-cdp.mjs --base http://127.0.0.1:PORT --chromium /path/to/chrome
//                        [--artifacts DIR]
//
// Exit code 0 and a JSON summary on stdout mean every assertion passed.

import { spawn } from 'node:child_process';
import { mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';

function parseArgs(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i += 2) {
    const key = argv[i].replace(/^--/, '');
    out[key] = argv[i + 1];
  }
  return out;
}

const args = parseArgs(process.argv.slice(2));
if (!args.base || !args.chromium) {
  console.error('usage: console-cdp.mjs --base URL --chromium PATH [--artifacts DIR]');
  process.exit(2);
}
const artifacts = args.artifacts || path.join(os.tmpdir(), `sim-console-cdp-${process.pid}`);
mkdirSync(artifacts, { recursive: true });

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

class Cdp {
  constructor(url) {
    this.ws = new WebSocket(url);
    this.nextId = 1;
    this.pending = new Map();
    this.opened = new Promise((resolve, reject) => {
      this.ws.addEventListener('open', resolve, { once: true });
      this.ws.addEventListener('error', (event) => reject(new Error(`cdp socket: ${event.message || 'error'}`)), { once: true });
    });
    this.ws.addEventListener('message', (event) => {
      const message = JSON.parse(event.data);
      if (message.id && this.pending.has(message.id)) {
        const { resolve, reject } = this.pending.get(message.id);
        this.pending.delete(message.id);
        if (message.error) reject(new Error(`${message.error.message} (${message.error.code})`));
        else resolve(message.result);
      }
    });
  }

  async send(method, params = {}) {
    await this.opened;
    const id = this.nextId++;
    const reply = new Promise((resolve, reject) => this.pending.set(id, { resolve, reject }));
    this.ws.send(JSON.stringify({ id, method, params }));
    return reply;
  }

  async evaluate(expression) {
    const result = await this.send('Runtime.evaluate', {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (result.exceptionDetails) {
      throw new Error(`page threw: ${result.exceptionDetails.text}`);
    }
    return result.result.value;
  }

  /// Poll a page expression until it returns a truthy value.
  async waitFor(expression, timeoutMs = 5000, label = expression) {
    const deadline = Date.now() + timeoutMs;
    let last;
    while (Date.now() < deadline) {
      last = await this.evaluate(expression);
      if (last) return last;
      await sleep(50);
    }
    throw new Error(`timed out waiting for ${label}; last value ${JSON.stringify(last)}`);
  }

  async screenshot(file) {
    const { data } = await this.send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(file, Buffer.from(data, 'base64'));
  }

  close() {
    try { this.ws.close(); } catch { /* already closed */ }
  }
}

/// One Modbus FC=04 read, so the trace has real bytes to show.
function modbusRead(bind) {
  const [host, port] = bind.split(':');
  return new Promise((resolve, reject) => {
    const socket = net.connect({ host, port: Number(port) }, () => {
      socket.write(Buffer.from([0, 1, 0, 0, 0, 6, 1, 4, 0, 0, 0, 1]));
    });
    let reply = Buffer.alloc(0);
    socket.on('data', (chunk) => {
      reply = Buffer.concat([reply, chunk]);
      if (reply.length >= 11) {
        socket.end();
        resolve(reply);
      }
    });
    socket.on('error', reject);
    socket.setTimeout(3000, () => reject(new Error('modbus read timed out')));
  });
}

async function main() {
  const userDataDir = path.join(artifacts, 'profile');
  const chrome = spawn(args.chromium, [
    '--headless=new',
    '--disable-gpu',
    '--remote-debugging-port=0',
    `--user-data-dir=${userDataDir}`,
    '--window-size=1440,1000',
    'about:blank',
  ], { stdio: ['ignore', 'pipe', 'pipe'] });
  let chromeLog = '';
  chrome.stderr.on('data', (chunk) => { chromeLog += chunk.toString(); });

  const cleanup = () => {
    try { chrome.kill('SIGKILL'); } catch { /* gone */ }
  };
  process.on('exit', cleanup);

  // Chromium picks the debugging port itself and records it next to the profile.
  const portFile = path.join(userDataDir, 'DevToolsActivePort');
  let debugPort;
  for (let i = 0; i < 100; i += 1) {
    try {
      debugPort = Number(readFileSync(portFile, 'utf8').split('\n')[0]);
      break;
    } catch {
      await sleep(100);
    }
  }
  if (!debugPort) throw new Error(`chromium never wrote ${portFile}\n${chromeLog}`);

  const targets = await (await fetch(`http://127.0.0.1:${debugPort}/json/list`)).json();
  const page = targets.find((target) => target.type === 'page');
  if (!page) throw new Error('chromium exposed no page target');
  const cdp = new Cdp(page.webSocketDebuggerUrl);

  await cdp.send('Page.enable');
  await cdp.send('Runtime.enable');

  // 1) The logs page renders rows from /api/v1/logs/recent.
  await cdp.send('Page.navigate', { url: `${args.base}/#/logs` });
  await cdp.waitFor("document.querySelectorAll('.log-row').length > 0", 15000, 'logs page rows');
  const logRows = await cdp.evaluate("document.querySelectorAll('.log-row').length");
  const logHeading = await cdp.evaluate("document.querySelector('h1')?.textContent || ''");
  await cdp.screenshot(path.join(artifacts, 'logs.png'));

  // 2) The driver detail page shows trace_kind=raw and can arm a trace.
  await cdp.send('Page.navigate', { url: `${args.base}/#/drivers/mb1` });
  const traceKind = await cdp.waitFor(
    "(() => { const rows = [...document.querySelectorAll('.trace-state .kv')]; const row = rows.find((r) => r.textContent.includes('trace_kind')); return row ? row.querySelector('.v')?.textContent.trim() : ''; })()",
    15000,
    'trace_kind on the driver detail',
  );
  if (traceKind !== 'raw') throw new Error(`expected trace_kind raw, got ${JSON.stringify(traceKind)}`);

  await cdp.evaluate("document.querySelector('[data-action=\"trace-start\"]').click()");
  await cdp.waitFor(
    "document.querySelector('.trace-panel.active') !== null",
    10000,
    'trace panel to show active',
  );

  // 3) Real packets: one FC=04 read, then the packet list must render them.
  const drivers = await (await fetch(`${args.base}/api/v1/drivers`)).json();
  const bind = drivers.drivers.find((driver) => driver.id === 'mb1')?.bind;
  if (!bind) throw new Error('mb1 has no resolved bind');
  const reply = await modbusRead(bind);
  if (reply.length !== 11) throw new Error(`unexpected modbus reply length ${reply.length}`);
  // The detail page renders a snapshot, so an operator refreshes the packet list
  // after generating traffic; assert that control exists and works.
  await cdp.evaluate("document.querySelector('[data-action=\"trace-refresh\"]').click()");
  const packets = await cdp.waitFor(
    "document.querySelectorAll('.packet-row').length >= 2 ? document.querySelectorAll('.packet-row').length : 0",
    10000,
    'packet rows after a Modbus read',
  );
  const packetText = await cdp.evaluate(
    "[...document.querySelectorAll('.packet-row')].map((row) => row.textContent).join('|')",
  );
  if (!packetText.includes('rx') || !packetText.includes('tx')) {
    throw new Error(`packet list must show both directions: ${packetText}`);
  }
  await cdp.screenshot(path.join(artifacts, 'trace-active.png'));

  // 4) Closing the trace flips the panel back to off.
  await cdp.evaluate("document.querySelector('[data-action=\"trace-stop\"]').click()");
  await cdp.waitFor(
    "document.querySelector('.trace-panel.active') === null",
    10000,
    'trace panel to show off',
  );

  cdp.close();
  cleanup();
  console.log(JSON.stringify({
    status: 'ok',
    log_rows: logRows,
    log_heading: logHeading,
    trace_kind: traceKind,
    packets,
    screenshots: [path.join(artifacts, 'logs.png'), path.join(artifacts, 'trace-active.png')],
  }));
}

main().catch((error) => {
  console.error(`console-cdp: ${error.message}`);
  process.exit(1);
});
