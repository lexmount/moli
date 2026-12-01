(async () => {
  const source = `
    try {
      const check = (ok, message) => {if (!ok) throw new Error(message);};
      check(typeof CSSImageValue === 'undefined', 'images are Window-only');
      check(typeof CSSStyleValue === 'function', 'base CSS values are exposed');
      check(!('parse' in CSSStyleValue) && !('parseAll' in CSSStyleValue), 'parsing is Window-only');
      postMessage(true);
    } catch (e) {postMessage(String(e));}
  `;
  const url = URL.createObjectURL(new Blob([source], {type: 'text/javascript'}));
  const worker = new Worker(url);
  let timer;
  try {
    const result = await new Promise((resolve, reject) => {
      timer = setTimeout(() => reject(new Error('image worker probe timeout')), 4000);
      worker.onmessage = e => resolve(e.data);
      worker.onerror = e => {e.preventDefault(); reject(new Error(e.message));};
    });
    if (result !== true) throw new Error(result);
    return true;
  } finally {
    clearTimeout(timer);
    worker.terminate();
    URL.revokeObjectURL(url);
  }
})()
