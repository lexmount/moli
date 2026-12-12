// Node 22+. Example: node compiled-resource-reuse.mjs ./moli-before ./moli-after
// JSONL wall times include CDP, loading and execution. Creation of page targets
// is outside the timer. Worker creation is included. Each cohort uses its own URL.
import { strict as assert } from "node:assert";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { createServer } from "node:http";
import { setTimeout as delay } from "node:timers/promises";

const binaries = process.argv.slice(2);
const runs = Number(process.env.RUNS ?? 10);
const functions = Number(process.env.FUNCTIONS ?? 5000);
assert(binaries.length >= 1 && binaries.length <= 2, "Pass before and optionally after binaries");
assert(Number.isSafeInteger(runs) && runs > 0);
assert(Number.isSafeInteger(functions) && functions > 0 && functions <= 50000);
const code = Array.from({ length: functions }, (_, i) =>
  `function f${i}(x){return (x + ${i}) | 0},\n`).join("");
const bundle = `(() => {
  const f = [${code}];
  const sum = f.reduce((n, fn) => n + fn(1), 0);
  if (typeof document === "undefined") postMessage(sum);
  else { globalThis.sum = sum; globalThis.runs = (globalThis.runs || 0) + 1; }
})()`;
const css = Array.from({ length: 6000 }, (_, i) => `.tile-${i}{color:red;padding:3px}`).join("\n");
const fixture = createServer((req, res) => {
  const [type, body] = req.url.endsWith(".js") ? ["text/javascript", bundle]
    : req.url.endsWith(".css") ? ["text/css", css] : ["text/html", "<!doctype html><title>ready</title>"];
  res.writeHead(200, { "Content-Type": type, "Cache-Control": "max-age=600" });
  res.end(body);
}).listen(0, "127.0.0.1");
await once(fixture, "listening");
const url = `http://127.0.0.1:${fixture.address().port}/`;

async function connect(port, child) {
  for (let i = 0; i < 100 && child.exitCode === null; i++) {
    const response = await fetch(`http://127.0.0.1:${port}/json/version`).catch(() => null);
    if (!response) {
      await delay(50);
      continue;
    }
    const socket = new WebSocket((await response.json()).webSocketDebuggerUrl);
    await once(socket, "open");
    let id = 0;
    async function send(method, params = {}, sessionId) {
      const current = ++id;
      return new Promise((resolve, reject) => {
        function received({ data }) {
          const message = JSON.parse(data);
          if (message.id !== current) return;
          clearTimeout(timer);
          socket.removeEventListener("message", received);
          if (message.error) reject(new Error(JSON.stringify(message.error)));
          else resolve(message.result);
        }
        const timer = setTimeout(() => reject(new Error(`${method} timed out`)), 15000);
        socket.addEventListener("message", received);
        socket.send(JSON.stringify({ id: current, method, params, sessionId }));
      });
    }
    return { send, socket };
  }
  throw new Error("Cannot connect to Moli");
}

async function newPage(send) {
  const { targetId } = await send("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
  const evaluate = async (expression) => {
    const { result, exceptionDetails } = await send("Runtime.evaluate",
      { expression, awaitPromise: true, returnByValue: true }, sessionId);
    if (exceptionDetails) throw new Error(JSON.stringify(exceptionDetails));
    return result.value;
  };
  await send("Page.navigate", { url }, sessionId);
  for (let i = 0; i < 100; i++) {
    if (await evaluate('document.title === "ready"')) {
      return { evaluate, close: () => send("Target.closeTarget", { targetId }) };
    }
    await delay(20);
  }
  throw new Error("fixture did not load");
}

function expression(name) {
  if (name === "worker") return `new Promise((resolve, reject) => {
    const w = new Worker("/worker.js");
    w.onmessage = ({ data }) => { w.terminate(); resolve(data); };
    w.onerror = () => reject(new Error("worker failed"));
  })`;
  const link = name.startsWith("css");
  return `new Promise((resolve, reject) => {
    const e = document.createElement("${link ? "link" : "script"}");
    e.onload = () => resolve(${link ? "e.sheet.cssRules.length" : "[sum, runs]"});
    e.onerror = () => reject(new Error("load failed"));
    ${link ? `e.rel = "stylesheet"; e.href = "/${name}.css";` : `e.src = "/${name}.js";`}
    document.head.append(e);
  })`;
}

async function measure(binary, label) {
  const probe = createServer().listen(0, "127.0.0.1");
  await once(probe, "listening");
  const port = probe.address().port;
  await new Promise(resolve => probe.close(resolve));
  const child = spawn(binary, ["serve", "--port", String(port), "--http-no-proxy", "127.0.0.1"],
    { stdio: ["ignore", "ignore", "inherit"] });
  let client;
  try {
    client = await connect(port, child);
    for (const name of ["same-page", "fresh-page", "worker", "css-same-page", "css-fresh-page"]) {
      const shared = name.endsWith("fresh-page") ? null : await newPage(client.send);
      const js = expression(name);
      const sum = functions * (functions + 1) / 2;
      for (let run = 0; run < runs; run++) {
        const page = shared ?? await newPage(client.send);
        const start = performance.now();
        const value = await page.evaluate(js);
        const elapsed = performance.now() - start;
        assert.deepEqual(value, name.startsWith("css") ? 6000
          : name === "worker" ? sum : [sum, shared ? run + 1 : 1]);
        const rss = Number(execFileSync("ps", ["-o", "rss=", "-p", String(child.pid)]));
        console.log(JSON.stringify({ case: name, binary: label, run, elapsed_ms: elapsed,
          rss_kib: rss, source_bytes: name.startsWith("css") ? css.length : bundle.length }));
        if (!shared) await page.close();
      }
      await shared?.close();
    }
  } finally {
    client?.socket.close();
    if (child.exitCode === null) child.kill();
  }
}

try {
  for (const [i, binary] of binaries.entries()) await measure(binary, i ? "after" : "before");
} finally {
  fixture.close();
}
