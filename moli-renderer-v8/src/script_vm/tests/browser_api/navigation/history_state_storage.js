async function historyStateStoragePolicy() {
  const module = new WebAssembly.Module(new Uint8Array([0,97,115,109,1,0,0,0]));
  history.replaceState('safe', '');
  navigation.updateCurrentEntry({state: 'safe'});
  const entry = navigation.currentEntry;
  let events = 0;
  navigation.addEventListener('navigate', event => { events++; event.preventDefault(); });
  const errors = [];
  try { history.replaceState(module, ''); errors.push('accepted'); }
  catch (error) { errors.push(error.name); }
  try { navigation.updateCurrentEntry({state: module}); errors.push('accepted'); }
  catch (error) { errors.push(error.name); }
  for (const operation of [() => navigation.navigate('#bad', {state: module}), () => navigation.reload({state: module})]) {
    const result = operation();
    const [committed, finished] = await Promise.all([result.committed.catch(e => e), result.finished.catch(e => e)]);
    errors.push(committed.name, finished.name);
  }
  return {errors, events, entryUnchanged: entry === navigation.currentEntry, history: history.state,
          navigation: navigation.currentEntry.getState() === 'safe', runtimeCloneAllowed: structuredClone(module) instanceof WebAssembly.Module};
}
