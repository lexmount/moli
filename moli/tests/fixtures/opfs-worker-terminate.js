(async () => {
  const source = `
    const handles = [];
    onmessage = async ({ data: name }) => {
      try {
        const root = await navigator.storage.getDirectory();
        const file = await root.getFileHandle('handoff.bin', { create: true });
        const handoff = await file.createSyncAccessHandle();
        if (name === 'b') {
          const bytes = new Uint8Array(1);
          if (handoff.read(bytes, { at: 0 }) !== 1 || bytes[0] !== 65) {
            throw new Error('OPFS handoff lost worker A data');
          }
        }
        handoff.write(new Uint8Array([name === 'a' ? 65 : 66]), { at: 0 });
        handoff.close();
        // Keep pool handles alive until terminate() destroys both realms.
        for (let i = 0; i < 32; ++i) {
          const file = await root.getFileHandle(name + i, { create: true });
          const handle = await file.createSyncAccessHandle();
          handle.write(new Uint8Array([79, 80, 70, 83]));
          handles.push(handle);
        }
        postMessage('ready');
      } catch (error) {
        postMessage('error:' + error.stack);
      }
    };
  `;
  const url = URL.createObjectURL(new Blob([source], { type: 'text/javascript' }));
  async function start(worker, name) {
    await new Promise((resolve, reject) => {
      worker.onmessage = ({ data }) => data === 'ready' ? resolve() : reject(new Error(data));
      worker.onerror = event => reject(new Error(event.message));
      worker.postMessage(name);
    });
  }
  const workerA = new Worker(url);
  const workerB = new Worker(url);
  await start(workerA, 'a');
  await start(workerB, 'b');
  workerA.terminate();
  workerB.terminate();
  return 'opfs-workers-terminated';
})()
