(async () => {
  const checks = [];
  async function check(name, test) {
    try { checks.push({name, passed: (await test()) === true}); }
    catch (error) { checks.push({name, passed: false, error: String(error)}); }
  }
  const name = 'cache-keys-array';
  const origin = new URL(location.href).origin;
  const urls = [origin + '/array-first', origin + '/array-second', origin + '/array-third'];
  const bodies = ['first', 'second', 'third'];
  const cache = await caches.open(name);
  for (let i = 0; i < urls.length; i++) {
    await cache.put(urls[i], new Response(bodies[i], {headers: {'x-array': bodies[i]}}));
  }
  let frame;
  const owners = [['main', globalThis, cache]];
  if (typeof document !== 'undefined') {
    frame = document.createElement('iframe');document.body.append(frame);
    const child = frame.contentWindow;
    owners.push(['child', child, await child.caches.open(name)]);
  }
  const poisons = ['setter', 'throwing-setter', 'getter-only', 'readonly-data'];
  async function query(owner, receiver, request, prototype, index, poison) {
    const target = owner[prototype].prototype;
    const previous = Object.getOwnPropertyDescriptor(target, String(index));
    const reason = {arrayPoison: poison};
    let calls = 0, value, error, promise;
    const descriptor = poison === 'readonly-data'
      ? {configurable: true, value: 'inherited-poison', writable: false}
      : poison === 'getter-only'
        ? {configurable: true, get() {calls++; throw reason;}}
        : {configurable: true, set() {calls++; if (poison === 'throwing-setter') throw reason;}};
    Object.defineProperty(target, String(index), descriptor);
    try {
      promise = owner.Cache.prototype.keys.call(receiver, request);
      value = await promise;
    } catch (caught) {error = caught;}
    finally {
      if (previous) Object.defineProperty(target, String(index), previous);
      else delete target[String(index)];
    }
    if (error !== undefined || calls !== 0 || !Array.isArray(value)) return false;
    if (Object.getPrototypeOf(promise) !== owner.Promise.prototype || Object.getPrototypeOf(value) !== owner.Array.prototype) return false;
    if (!Object.isFrozen(value)) return false;
    const expected = request === undefined ? urls : request === urls[1] ? [urls[1]] : [];
    if (value.length !== expected.length) return false;
    for (let i = 0; i < value.length; i++) {
      const own = Object.getOwnPropertyDescriptor(value, String(i));
      if (!own || !own.enumerable || own.writable || own.configurable) return false;
      if (Object.getPrototypeOf(own.value) !== owner.Request.prototype) return false;
      if (own.value.url !== expected[i] || own.value.body !== null || own.value.signal.aborted) return false;
    }
    const length = Object.getOwnPropertyDescriptor(value, 'length');
    return !!length && !length.writable && !length.enumerable && !length.configurable;
  }
  try {
    for (const [realm, owner, receiver] of owners) {
      for (const prototype of ['Array', 'Object']) {
        for (const index of [0, 1]) {
          for (const poison of poisons) {
            for (const [label, request] of [['all', undefined], ['filtered', urls[1]], ['empty', origin + '/absent']]) {
              const key = [realm, label, prototype, index, poison].join('/');
              await check(key, () => query(owner, receiver, request, prototype, index, poison));
            }
          }
        }
      }
    }
  } finally {
    if (frame) frame.remove();
    await caches.delete(name);
  }
  globalThis.__cacheKeyResults = {checks, total: checks.length, complete: true};
})()
