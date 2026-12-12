self.onmessage = async () => {
  try {
    const file = await (
      await navigator.storage.getDirectory()
    ).getFileHandle("worker-file", { create: true });
    const h = await file.createSyncAccessHandle();
    const src = new Uint8Array(4096);
    src.fill(71);
    const dst = new Uint8Array(4096);
    h.truncate(65536);
    if (h.write(src, { at: 0 }) !== 4096) throw Error("initial write");
    const out = {};
    let acc = 0;
    for (const [label, count, call, expected] of [
      ["size", 6000, () => h.getSize(), 65536],
      ["read", 6000, () => h.read(dst, { at: 0 }), 4096],
      ["write", 2000, () => h.write(src, { at: 0 }), 4096],
    ]) {
      for (let i = 0; i < 64; i++)
        if (call() !== expected) throw Error("warmup " + label);
      let sum = 0;
      const start = performance.now();
      for (let i = 0; i < count; i++) sum += call();
      out["sync_" + label + "_us"] =
        (1000 * (performance.now() - start)) / count;
      if (sum !== expected * count) throw Error("short " + label);
      acc += sum;
    }
    h.flush();
    if (dst[0] !== 71 || dst[4095] !== 71 || !acc) throw Error("sync readback");
    h.close();
    self.postMessage(out);
  } catch (e) {
    self.postMessage({ error: String(e) + " " + e.stack });
  }
};
