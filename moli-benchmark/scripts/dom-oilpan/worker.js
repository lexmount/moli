// Measure on the worker thread. Startup and posting results stay outside the timer.
(async expression => {
  const url = URL.createObjectURL(new Blob(['postMessage(' + expression + ')'],
    {type: 'text/javascript'}));
  let worker;
  try {
    worker = new Worker(url);
    return await new Promise((resolve, reject) => {
      worker.onmessage = e => resolve(e.data);
      worker.onerror = e => reject(new Error(e.message || 'Worker failed'));
    });
  } finally {
    worker?.terminate();
    URL.revokeObjectURL(url);
  }
})
