(() => {
  const checks = [];
  const assert = (ok, message) => { if (!ok) throw new Error(message); };
  const check = (name, operation) => {
    try { operation(); checks.push({name, passed:true}); }
    catch (error) { checks.push({name, passed:false, error:String(error)}); }
  };
  if (!document.documentElement) document.appendChild(document.createElement('html'));
  if (!document.body) document.documentElement.appendChild(document.createElement('body'));
  const frame = document.querySelector('iframe') || document.body.appendChild(document.createElement('iframe'));
  const child = frame.contentWindow;
  const detached = document.implementation.createHTMLDocument('');
  const realms = [['main', window], ['child', child]];
  const documents = [['main', document], ['child', child.document], ['windowless', detached]];
  for (const [realmName, realm] of realms) {
    for (const type of ['encrypted', 'waitingforkey']) {
      const name = 'on' + type;
      const descriptor = Object.getOwnPropertyDescriptor(realm.HTMLMediaElement.prototype, name);
      const prefix = realmName + '/' + name;
      check(prefix + '/own descriptor', () => {
        assert(descriptor?.enumerable && descriptor.configurable, 'own enumerable configurable accessor');
        assert(typeof descriptor.get === 'function' && typeof descriptor.set === 'function', 'getter and setter');
        assert(descriptor.get.length === 0 && descriptor.set.length === 1, 'arity');
        assert(descriptor.get.name === 'get ' + name && descriptor.set.name === 'set ' + name, 'names');
        assert(Object.getPrototypeOf(descriptor.get) === realm.Function.prototype, 'getter realm');
      });
      check(prefix + '/interface placement', () => {
        for (const owner of [realm.HTMLElement.prototype, realm.Element.prototype, realm.Document.prototype, realm]) {
          assert(!Object.hasOwn(owner, name), 'not installed on unrelated interface');
        }
        for (const tag of ['audio', 'video']) {
          const media = realm.document.createElement(tag);
          assert(name in media && !Object.hasOwn(media, name), 'inherited by ' + tag);
        }
        assert(!(name in realm.document.createElement('div')), 'not on arbitrary HTMLElement');
      });
    }
  }
  globalThis.__uiEventResults = {complete:true, total:checks.length,
    passed:checks.filter(row => row.passed).length, checks};
  return checks.every(row => row.passed);
})()
