(async () => {
  const result = {checks: 0, failures: []};
  const check = (name, action, expected) => {
    result.checks++;
    try {
      const actual = action();
      if (JSON.stringify(actual) !== JSON.stringify(expected)) result.failures.push({name, actual, expected});
    } catch (error) { result.failures.push({name, error: error.name, message: error.message}); }
  };
  const tick = () => new Promise(resolve => setTimeout(resolve, 0));
  const load = async (node, url) => {
    const loaded = new Promise(resolve => node.onload = resolve);
    node.src = url;
    await loaded;
  };
  const frame = async (owner, url) => {
    const node = owner.createElement('iframe');
    const loaded = new Promise(resolve => node.onload = resolve);
    if (url) node.src = url;
    owner.body.append(node);
    if (url) await loaded;
    return node;
  };
  for (const mode of ['parent-navigation', 'parent-open', 'remove-loaded', 'remove-blank', 'remove-reinsert']) {
    const parent = await frame(document, '/compat/child-dynamic-markup-document?markup=parent');
    const child = await frame(parent.contentDocument, mode === 'remove-blank' ? null : '/compat/child-dynamic-markup-document?markup=child#retained');
    const win = child.contentWindow, doc = child.contentDocument;
    let liveTimerCalls = 0;
    await new Promise(resolve => win.setTimeout(() => { liveTimerCalls++; resolve(); }, 0));
    check(mode + ':live-timer', () => liveTimerCalls, 1);
    if (mode === 'parent-navigation') await load(parent, '/compat/child-dynamic-markup-document?markup=replacement');
    else if (mode === 'parent-open') { parent.contentDocument.open(); parent.contentDocument.close(); }
    else {
      child.remove();
      if (mode === 'remove-reinsert') {
        child.src = '/compat/child-dynamic-markup-document?markup=reinserted';
        const loaded = new Promise(resolve => child.onload = resolve);
        parent.contentDocument.body.append(child);
        await loaded;
      }
    }
    await tick();
    let timerCalls = 0;
    check(mode + ':retired-timer-registration', () => win.setTimeout(() => timerCalls++, 0), 0);
    check(mode + ':retired-source-timer', () => win.setTimeout('globalThis.retiredTimerRan = true', 0), 0);
    check(mode + ':retired-interval', () => win.setInterval(() => timerCalls++, 0), 0);
    check(mode + ':retired-source-interval', () => win.setInterval('globalThis.retiredTimerRan = true', 0), 0);
    await tick();
    check(mode + ':retired-timer-inactive', () => timerCalls, 0);
    if (mode === 'remove-reinsert') {
      check(mode + ':new-window', () => child.contentWindow !== win, true);
      check(mode + ':new-document', () => child.contentWindow.document !== doc, true);
      const replacement = child.contentWindow;
      const timer = replacement.setTimeout(() => liveTimerCalls++, 0);
      check(mode + ':retired-clear', () => {win.clearTimeout(timer); return true;}, true);
      await tick();
      check(mode + ':replacement-timer', () => liveTimerCalls, 2);
    }
    parent.remove();
  }
  return result;
})()
