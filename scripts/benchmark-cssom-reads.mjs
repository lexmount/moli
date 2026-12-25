#!/usr/bin/env node
// Node.js 22+. Compare identically built moli binaries, optionally with a release baseline.
// node scripts/benchmark-cssom-reads.mjs --baseline ./v135 --before ./main --after ./candidate --rounds 11
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { EventEmitter, once } from 'node:events';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import net from 'node:net';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';

const { values } = parseArgs({ options: {
  baseline: { type: 'string' }, before: { type: 'string' }, after: { type: 'string' },
  rounds: { type: 'string', default: '11' }, suite: { type: 'string', default: 'all' },
  output: { type: 'string' },
} });
const rounds = Number(values.rounds);
assert(values.before && values.after, 'Supply --before and --after moli binaries');
assert(Number.isSafeInteger(rounds) && rounds > 0, 'Expected a positive number of rounds');
assert(['all', 'rect', 'css'].includes(values.suite), 'Use --suite all, rect or css');
const labels = values.baseline ? ['baseline', 'before', 'after'] : ['before', 'after'];
const suites = values.suite === 'all' ? ['rect', 'css'] : [values.suite];
const samples = [];

// Serialize the same probe for fetch and CDP. Parsing, navigation and collecting
// the elements are outside the timer. Each evaluation starts with a fresh page.
function measure(kind, count, passes) {
  const nodes = Array.from(document.querySelectorAll('.item'));
  if (nodes.length !== count) throw Error('Unexpected node count');
  let sum = 0;
  const start = performance.now();
  for (let pass = 0; pass < passes; pass++) {
    for (let i = 0; i < nodes.length; i++) {
      if (kind === 'css') {
        const style = getComputedStyle(nodes[i]);
        sum += style.width.length + style.color.length + style.display.length;
      } else {
        const r = nodes[i].getBoundingClientRect();
        sum += (kind === 'geom' ? r.left + r.top : r.x + r.y) + r.width + r.height;
      }
    }
  }
  return { ms: performance.now() - start, sum };
}

function median(numbers) {
  const a = numbers.toSorted((x, y) => x - y);
  return (a[Math.floor((a.length - 1) / 2)] + a[Math.floor(a.length / 2)]) / 2;
}

async function compare(name, run) {
  const times = Object.fromEntries(labels.map(label => [label, []]));
  let sum;
  // Discard one warm-up per binary, then rotate order within paired rounds.
  for (let i = -1; i < rounds; i++) {
    for (let j = 0; j < labels.length; j++) {
      const label = labels[(i + j + labels.length) % labels.length];
      const result = await run(label);
      assert(Number.isFinite(result.ms) && result.ms > 0, name);
      assert(Number.isFinite(result.sum) && result.sum > 0, name);
      sum ??= result.sum;
      assert.equal(result.sum, sum, name + ' ' + label + ' checksum');
      if (i < 0) continue;
      times[label].push(result.ms);
      samples.push({ name, round: i + 1, label, ...result });
    }
  }
  const medians = Object.fromEntries(labels.map(label => [label, median(times[label])]));
  // Compare within each round to reduce sensitivity to host speed changes.
  const changes = times.after.map((ms, i) => (ms / times.before[i] - 1) * 100);
  const faster = changes.filter(delta => delta < 0).length;
  console.log(name, ...labels.map(label => label + '=' + medians[label].toFixed(2) + 'ms'),
    'pairedChange=' + median(changes).toFixed(1) + '%', 'faster=' + faster + '/' + rounds, 'sum=' + sum);
}

async function serve(binary, mode) {
  const listener = net.createServer().listen(0, '127.0.0.1');
  await once(listener, 'listening');
  const { port } = listener.address();
  await new Promise(done => listener.close(done));
  const child = spawn(resolve(binary), ['serve', '--host', '127.0.0.1', '--port', String(port),
    '--log-level', 'error', mode], { stdio: ['ignore', 'ignore', 'inherit'] });
  let socket;
  function close() {
    socket?.close();
    child.kill();
  }
  try {
    await once(child, 'spawn');
    let version;
    for (let i = 0; i < 250 && !version; i++) {
      assert.equal(child.exitCode, null, 'moli serve exited during startup');
      try {
        const response = await fetch('http://127.0.0.1:' + port + '/json/version');
        if (response.ok) version = await response.json();
      } catch { /* Still starting. */ }
      if (!version) await sleep(20);
    }
    assert(version?.webSocketDebuggerUrl, 'Timed out starting moli serve');
    socket = new WebSocket(version.webSocketDebuggerUrl);
    await once(socket, 'open', { signal: AbortSignal.timeout(10_000) });
    const events = new EventEmitter();
    let seq = 0, sessionId;
    socket.onmessage = ({ data }) => {
      const msg = JSON.parse(data);
      if (msg.id) events.emit(String(msg.id), msg);
      else if (msg.sessionId === sessionId) events.emit(msg.method, msg);
    };
    const wait = event => once(events, event, { signal: AbortSignal.timeout(30_000) });
    async function call(method, params = {}) {
      const id = ++seq;
      const reply = wait(String(id));
      socket.send(JSON.stringify({ id, sessionId, method, params }));
      const [msg] = await reply;
      assert(!msg.error, JSON.stringify(msg.error));
      return msg.result;
    }
    const { targetId } = await call('Target.createTarget', { url: 'about:blank' });
    ({ sessionId } = await call('Target.attachToTarget', { targetId, flatten: true }));
    await call('Page.enable');
    async function run(url, expression) {
      await Promise.all([wait('Page.loadEventFired'), call('Page.navigate', { url })]);
      const start = performance.now();
      const response = await call('Runtime.evaluate', { expression, returnByValue: true });
      const wallMs = performance.now() - start;
      assert(!response.exceptionDetails, JSON.stringify(response.exceptionDetails));
      return { ...response.result.value, wallMs };
    }
    return { close, run };
  } catch (error) {
    close();
    throw error;
  }
}

const dir = mkdtempSync(join(tmpdir(), 'moli-cssom-'));
function fixture(count, kind, passes) {
  const file = join(dir, count + '.html');
  writeFileSync(file, '<!doctype html><meta charset=utf-8><style>' +
    '.item{width:72px;height:20px;color:#123456;padding:1px}.item:nth-child(even){color:#789abc}' +
    '</style><body><section>' + '<div class="item">test</div>'.repeat(count) + '</section>');
  return [pathToFileURL(file).href, '(' + measure + ')("' + kind + '",' + count + ',' + passes + ')'];
}
try {
  for (const kind of suites) {
    for (const count of kind === 'rect' ? [500, 2000, 8000] : [2000, 8000]) {
      const [url, script] = fixture(count, kind, 1);
      await compare('fetch ' + kind + ' ' + count, label => JSON.parse(execFileSync(
        resolve(values[label]), ['fetch', '--mock', url, '--eval', script], { encoding: 'utf8', timeout: 30_000 },
      )));
    }
  }
  for (const mode of ['--mock', '--lazy']) {
    const servers = {};
    try {
      for (const label of labels) servers[label] = await serve(values[label], mode);
      for (const suite of suites) {
        const kind = suite === 'rect' ? 'geom' : suite;
        const args = fixture(2000, kind, 8);
        await compare('serve ' + mode + ' ' + kind + ' 2000x8', label => servers[label].run(...args));
      }
    } finally {
      for (const server of Object.values(servers)) server.close();
    }
  }
  if (values.output) writeFileSync(values.output, JSON.stringify({ values, samples }, null, 2) + '\n');
} finally {
  rmSync(dir, { recursive: true, force: true });
}
