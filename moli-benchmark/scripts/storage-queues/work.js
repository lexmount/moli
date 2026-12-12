async (kind) => {
  const out = {};
  async function measure(key, action) {
    const start = performance.now();
    const res = await action();
    out[key + "_ms"] = performance.now() - start;
    return res;
  }
  function check(condition, msg) {
    if (!condition) throw Error(kind + " " + msg);
  }
  const open = (name, factory = indexedDB) =>
    new Promise((resolve, reject) => {
      const req = factory.open(name, 1);
      req.onupgradeneeded = () => req.result.createObjectStore("objects");
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
  const val = "x".repeat(1024);
  function tx(db, write, build) {
    return new Promise((resolve, reject) => {
      const t = db.transaction("objects", write ? "readwrite" : "readonly");
      const req = build(t.objectStore("objects"));
      t.oncomplete = () => resolve(req && req.result);
      t.onabort = () => reject(t.error || Error("aborted"));
    });
  }
  async function batch(db, n) {
    await tx(db, true, (o) => {
      for (let i = 0; i < n; ++i) o.put(val + i, i);
    });
  }
  function put(cache, i, size) {
    let todo = size;
    const body = new ReadableStream({
      pull(c) {
        if (!todo) {
          c.close();
          return;
        }
        const data = new Uint8Array(Math.min(65536, todo));
        data.fill(65 + i);
        todo -= data.length;
        c.enqueue(data);
      },
    });
    return cache.put("/cache/" + i, new Response(body));
  }
  async function read(cache, i, size) {
    const resp = await cache.match("/cache/" + i);
    check(resp, "cache miss");
    const stream = resp.body.getReader();
    let n = 0;
    for (;;) {
      const { value, done } = await stream.read();
      if (done) break;
      check(
        value[0] === 65 + i && value[value.length - 1] === 65 + i,
        "chunk contents",
      );
      n += value.length;
    }
    check(n === size, "chunk length " + n);
  }
  const repeat = async (n, fn) => {
    for (let i = 0; i < n; ++i) await fn(i);
  };
  async function series(key, n, fn) {
    const samples = [];
    await measure(key, async () => {
      for (let i = 0; i < n; ++i) {
        const t = performance.now();
        await fn(i);
        samples.push(performance.now() - t);
      }
    });
    samples.sort((a, b) => a - b);
    out[key + "_p95_ms"] = samples[Math.ceil(0.95 * n) - 1];
    out[key + "_p99_ms"] = samples[Math.ceil(0.99 * n) - 1];
    out[key + "_ops_s"] = (n * 1000) / out[key + "_ms"];
  }
  const seq = (n) => Array.from({ length: n }, (_, i) => i);
  const buckets = navigator.storageBuckets;
  const checkDb = async (db, count) => {
    const rows = await tx(db, false, (o) => o.getAll());
    check(
      rows.length === count && rows.every((x, i) => x === val + i),
      "idb data",
    );
  };
  if (kind === "buckets") {
    const n = 32;
    await series("create", n, (i) => buckets.open("item-" + i));
    await series("reopen", n, (i) => buckets.open("item-" + i));
    await measure("list", () =>
      repeat(16, async () =>
        check((await buckets.keys()).length === n, "count"),
      ),
    );
    await series("remove", n, (i) => buckets.delete("item-" + i));
    check((await buckets.keys()).length === 0, "delete");
  } else if (kind === "hot") {
    const b = await buckets.open("data");
    const cache = await b.caches.open("assets");
    await cache.put("/hit", new Response("tiny"));
    await series("bucket_keys", 32, async () =>
      check((await buckets.keys())[0] === "data", "bucket"),
    );
    await series("cache_keys", 512, async () =>
      check((await cache.keys()).length === 1, "cache"),
    );
    await series("hit", 512, async () =>
      check(!!(await cache.match("/hit")), "hit"),
    );
    await series("miss", 512, async () =>
      check(!(await cache.match("/miss")), "miss"),
    );
  } else if (kind === "idb") {
    const db = await measure("open", () => open("records"));
    await measure("batch_put", () => batch(db, 1024));
    await measure("getall", () => checkDb(db, 1024));
    const series = async (d, n, write) => {
      const times = [];
      for (let i = 0; i < n; i++) {
        const t = performance.now();
        const result = await tx(d, write, (o) =>
          write ? o.put(val + i, i) : o.get(i),
        );
        times.push(performance.now() - t);
        if (!write) check(result === val + i, "read");
      }
      return times;
    };
    for (let w of [true, false]) {
      const key = w ? "put" : "get";
      const times = await measure(key, () => series(db, 96, w));
      out[key + "_p95_ms"] = times.sort((a, b) => a - b)[91];
      out[key + "_p99_ms"] = times[95];
      out[key + "_ops_s"] = (times.length * 1000) / out[key + "_ms"];
    }
    db.close();
    const dbs = await Promise.all(seq(4).map((i) => open("parallel" + i)));
    for (let w of [true, false]) {
      await measure(w ? "put4" : "get4", () =>
        Promise.all(dbs.map((d) => series(d, 24, w))),
      );
    }
    dbs.forEach((d) => d.close());
  } else if (kind === "seed") {
    await measure("seed", () =>
      repeat(48, async (i) => {
        const db = await open("history" + i);
        await batch(db, 4);
        db.close();
      }),
    );
  } else if (kind === "catalog") {
    await measure("catalog", async () =>
      check((await indexedDB.databases()).length === 48, "catalog"),
    );
    await measure("visit", () =>
      repeat(48, async (i) => {
        const db = await open("history" + i);
        await checkDb(db, 4);
        db.close();
      }),
    );
  } else if (kind === "write" || kind === "writebig") {
    const size = (kind === "write" ? 8 : 24) * 1024 * 1024;
    const c = await measure("open", () => caches.open("assets"));
    await measure("put", () => repeat(4, (i) => put(c, i, size)));
    check((await c.keys()).length === 4, "write count");
  } else if (kind === "cold" || kind === "coldbig") {
    await measure("metadata", async () => {
      const c = await caches.open("assets");
      const names = await c.keys();
      check(
        names.length === 4 &&
          !!(await c.match("/cache/2")) &&
          (await c.matchAll()).length === 4,
        "cold keys and metadata",
      );
    });
  } else if (kind === "read" || kind === "readbig") {
    const size = (kind === "read" ? 8 : 24) * 1024 * 1024;
    const c = await measure("open", () => caches.open("assets"));
    await measure("read", () => repeat(4, (i) => read(c, i, size)));
  } else if (kind === "fanout") {
    const c = await caches.open("assets"),
      ids = seq(48),
      size = 512 * 1024;
    const concurrent = async (key, fn) => {
      const start = performance.now();
      const elapsed = await Promise.all(
        ids.map(async (i) => {
          await fn(c, i, size);
          return performance.now() - start;
        }),
      );
      out[key + "_ms"] = performance.now() - start;
      elapsed.sort((a, b) => a - b);
      out[key + "_p95_ms"] = elapsed[45];
      out[key + "_p99_ms"] = elapsed[47];
      out[key + "_ops_s"] = (elapsed.length * 1000) / out[key + "_ms"];
      out[key + "_p50_ms"] = (elapsed[23] + elapsed[24]) / 2;
    };
    await concurrent("parallel_put", put);
    check((await c.keys()).length === 48, "fanout");
    await concurrent("parallel_read", read);
  } else if (kind === "web" || kind === "reload") {
    const n = 2048,
      passes = 4,
      cookies = 96;
    const edit = (store) => {
      for (let k = 0; k < passes; k++) {
        const str = "a".repeat(256) + "-" + k + "-";
        for (let i = 0; i < n; i++) store.setItem("v" + i, str + i);
      }
    };
    const verify = (store) => {
      check(store.length === n, "storage count " + store.length);
      const str = "a".repeat(256) + "-" + (passes - 1) + "-";
      for (let i = 0; i < n; i++)
        check(store.getItem("v" + i) === str + i, "key " + i);
    };
    if (kind === "web") {
      await measure("local_put", () => edit(localStorage));
      await measure("local_read", () => verify(localStorage));
      await measure("session_put", () => edit(sessionStorage));
      await measure("session_read", () => verify(sessionStorage));
      await measure("cookies_put", () => {
        for (let k = 0; k < passes; k++)
          for (let i = 0; i < cookies; i++)
            document.cookie =
              "c" + i + "=" + k + "-" + i + ";Path=/;Max-Age=86400";
      });
    } else {
      check(sessionStorage.length === 0, "session survived restart");
      await measure("local_restore", () => verify(localStorage));
    }
    await measure("cookies_read", () => {
      const c = new Set(document.cookie.split(/; */));
      for (let i = 0; i < cookies; i++)
        check(c.has("c" + i + "=" + (passes - 1) + "-" + i), "cookie " + i);
    });
  } else if (kind === "async_file") {
    const root = await measure("root", () => navigator.storage.getDirectory());
    const file = await root.getFileHandle("data", { create: true });
    const bytes = new Uint8Array(65536);
    bytes.fill(73);
    const w = await file.createWritable();
    await measure("write", () => repeat(64, () => w.write(bytes)));
    await measure("commit", () => w.close());
    await measure("read", async () => {
      const arr = new Uint8Array(await (await file.getFile()).arrayBuffer());
      check(
        arr.length === 4194304 && arr[0] === 73 && arr[arr.length - 1] === 73,
        "file bytes",
      );
    });
  } else if (kind === "sync_file") {
    const worker = new Worker("/sync.js");
    try {
      const data = await new Promise((ok, fail) => {
        worker.onmessage = (e) =>
          e.data.error ? fail(Error(e.data.error)) : ok(e.data);
        worker.onerror = (e) => fail(Error("worker " + e.message));
        worker.postMessage(0);
      });
      Object.assign(out, data);
    } finally {
      worker.terminate();
    }
  } else if (kind === "service") {
    const reg = await measure("register", () =>
      navigator.serviceWorker.register("/sw.js"),
    );
    await measure("ready", async () =>
      check(!!(await navigator.serviceWorker.ready).active, "ready"),
    );
    out.install_ms = out.register_ms + out.ready_ms;
    check(!!reg, "registration");
    await measure("lookup", () =>
      repeat(64, async () =>
        check(!!(await navigator.serviceWorker.getRegistration()), "lookup"),
      ),
    );
  } else if (kind === "sw_restore" || kind === "sw_unregister") {
    check(
      !!navigator.serviceWorker.controller && document.title === "restored",
      "no controller",
    );
    out.title = document.title;
    out.restore_ms = performance.now();
    const reg = await navigator.serviceWorker.ready;
    if (kind === "sw_unregister")
      await measure("unregister", async () =>
        check(await reg.unregister(), "unregister"),
      );
  } else if (kind === "quota") {
    const c = await caches.open("assets");
    await put(c, 0, 1024 * 1024);
    const db = await open("records");
    await batch(db, 64);
    db.close();
    const root = await navigator.storage.getDirectory();
    const f = await root.getFileHandle("fixture", { create: true });
    const w = await f.createWritable();
    await w.write(val.repeat(64));
    await w.close();
    await measure("estimate", () =>
      repeat(48, async () =>
        check((await navigator.storage.estimate()).usage > 0, "empty quota"),
      ),
    );
  } else if (kind === "mix") {
    const b = await buckets.open("combo");
    const db = await open("db", b.indexedDB);
    const c = await b.caches.open("assets");
    const root = await b.getDirectory();
    await measure("io", () =>
      Promise.all([
        repeat(32, (i) => tx(db, true, (o) => o.put(val + i, i))),
        repeat(8, (i) => put(c, i, 256 * 1024)),
        repeat(8, async (i) => {
          const file = await root.getFileHandle("a" + i, { create: true });
          const w = await file.createWritable();
          await w.write(val.repeat(32));
          await w.close();
        }),
      ]),
    );
    await checkDb(db, 32);
    check((await c.keys()).length === 8, "cache count");
    check(
      (await (await (await root.getFileHandle("a7")).getFile()).text()) ===
        val.repeat(32),
      "file content",
    );
    await measure("estimate", () =>
      repeat(16, async () =>
        check((await b.estimate()).usage > 2000000, "quota"),
      ),
    );
    db.close();
    await measure("remove", () => buckets.delete("combo"));
    check(!(await buckets.keys()).includes("combo"), "delete");
  } else throw Error("unknown " + kind);
  return out;
};
