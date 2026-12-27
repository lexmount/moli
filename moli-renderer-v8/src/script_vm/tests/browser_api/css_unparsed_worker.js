(async () => {
  const url = URL.createObjectURL(new Blob([`
    try {
      if ('parse' in CSSStyleValue || 'parseAll' in CSSStyleValue)
        throw new Error('CSSStyleValue parsing is Window-only');
      const value = new CSSUnparsedValue(['red']);
      value[0] = 'blue';
      value[1] = ' suffix';
      if (!(value instanceof CSSStyleValue) || value.length !== 2 ||
          Array.from(value)[0] !== 'blue' || String(value) !== 'blue suffix')
        throw new Error('worker native values');
      const ref = new CSSVariableReferenceValue('--shade', value);
      const outer = new CSSUnparsedValue([ref]);
      if (ref.fallback !== value || String(outer) !== 'var(--shade,blue suffix)')
        throw new Error('worker variable reference');
      value[0] = 'green';
      if (String(outer) !== 'var(--shade,green suffix)') throw new Error('stale worker fallback');
      value[0] = ref;
      if (String(value) !== '' || String(outer) !== '') throw new Error('worker fallback cycle');
      let rejected = false;
      try { new Proxy(value, {}).length; } catch (e) { rejected = e instanceof TypeError; }
      if (!rejected) throw new Error('worker receiver brand');
      postMessage(true);
    } catch (e) { postMessage(String(e)); }
  `], {type: 'text/javascript'}));
  const worker = new Worker(url);
  let timer;
  try {
    const result = await new Promise((resolve, reject) => {
      timer = setTimeout(() => reject(new Error('worker probe timeout')), 4000);
      worker.onmessage = e => resolve(e.data);
      worker.onerror = e => { e.preventDefault(); reject(new Error(e.message)); };
    });
    if (result !== true) throw new Error(result);
    return true;
  } finally {
    clearTimeout(timer);
    worker.terminate();
    URL.revokeObjectURL(url);
  }
})()
