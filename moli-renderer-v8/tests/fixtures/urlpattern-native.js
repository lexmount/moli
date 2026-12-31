function checkURLPattern(realm) {
  const assert = (condition, message) => { if (!condition) throw new Error(message); };
  const Pattern = realm.URLPattern;
  const expectTypeError = callback => {
    try { callback(); } catch (error) {
      assert(error instanceof realm.TypeError, 'TypeError belongs to the binding realm');
      return;
    }
    throw new Error('expected TypeError');
  };
  assert(typeof Pattern === 'function' && Pattern.length === 0, 'native constructor metadata');
  assert(realm.Function.prototype.toString.call(Pattern).includes('[native code]'), 'native function');
  expectTypeError(() => Pattern());
  expectTypeError(() => new Pattern('/relative'));
  const pattern = new Pattern('https://*.example.test/users/:id');
  const compare = Pattern.compareComponent;
  assert(compare.length === 3 && !('compareComponent' in Pattern.prototype), 'static comparison');
  const named = new URLPattern({ pathname: '/users/:name' });
  Object.defineProperty(named, 'pathname', { get() { throw new Error('author getter'); } });
  assert(compare('pathname', named, pattern) === 0, 'compare private components across realms, ignoring group names');
  assert(compare('pathname', pattern, new Pattern({ pathname: '/users/*' })) === 1, 'segment before full wildcard');
  assert(compare('pathname', new Pattern({ pathname: '/users' }), pattern) === 1, 'end is empty fixed text');
  assert(compare('pathname', new Pattern({ pathname: '/users/:n?' }), pattern) === -1, 'optional group');
  assert(compare('pathname', new Pattern({ pathname: '/users/:n(\\d+)' }), pattern) === 1, 'regexp before segment');
  assert(compare('hostname', new Pattern({ hostname: 'EXAMPLE.test' }), new Pattern({ hostname: 'example.test' })) === 0, 'canonical hosts');
  const path = protocol => new Pattern({protocol, pathname: 'foo/:id'});
  assert(compare('pathname', path('https'), path('urn')) === -1, 'opaque path keeps slash as fixed text');
  expectTypeError(() => compare('pathName', pattern, pattern));
  expectTypeError(() => compare('hash', pattern));
  expectTypeError(() => compare('search', {}, pattern));
  expectTypeError(() => compare('port', pattern, Object.create(Pattern.prototype)));
  let componentConversions = 0;
  expectTypeError(() => compare({ toString() { ++componentConversions; return 'hash'; } }, null, pattern));
  assert(componentConversions === 1, 'convert the component once before validating the pattern arguments');
  const generate = Pattern.prototype.generate;
  assert(generate.length === 2, 'generation metadata');
  const template = new URLPattern({pathname: '/files/{:file}.txt', hostname: ':host.example'});
  assert(generate.call(template, 'pathname', {file:'📄 1'}) === '/files/%F0%9F%93%84%201.txt', 'generate across realms with a suffix');
  assert(generate.call(template, 'hostname', {host:'🍅'}) === 'xn--fi8h.example', 'canonical hostname group');
  assert(new Pattern('custom://test/:name').generate('pathname', {name:'a b'}) === '/a b', 'non-special path group');
  assert(new Pattern({pathname: '/:name'}).generate('pathname', {name:'\ud800'}) === '/%EF%BF%BD', 'USVString substitution');
  assert(new Pattern({pathname: '/:__proto__'}).generate('pathname', {['__proto__']:'ok'}) === '/ok', 'record keys');
  assert(new Pattern({pathname:'/fixed'}).generate('pathname', {}) === '/fixed', 'fixed text');
  for (const [component, value, expected] of [
    ['protocol', 'WsS', 'wss'], ['username', 'u:v', 'u%3Av'], ['password', 'p@ss', 'p%40ss'],
    ['port', '080', '80'], ['search', '?a b#', 'a%20b%23'], ['hash', '#a b', '#a%20b'],
  ]) {
    const single = new Pattern({ [component]: ':value' });
    assert(single.generate(component, {value}) === expected, 'encode ' + component);
  }
  expectTypeError(() => generate.call(template, 'hostname', {host:'a.b'}));
  expectTypeError(() => generate.call(template, 'pathname', {file:'a/b'}));
  expectTypeError(() => generate.call(template, 'pathname', Object.create({file:'inherited'})));
  expectTypeError(() => generate.call(template, 'pathname', null));
  expectTypeError(() => generate.call(template, 'pathname'));
  for (const pathname of ['/:file?', '/{x}+', '/*', '/(foo)', '/([^\\/]+?)']) {
    expectTypeError(() => new Pattern({pathname}).generate('pathname', {file:'abc', 0:'abc'}));
  }
  let reads = 0;
  const groups = { get extra() { ++reads; return 'unused'; }, get file() { ++reads; return 'f'; } };
  expectTypeError(() => generate.call({}, 'pathname', groups));
  expectTypeError(() => generate.call(template, 'pathName', groups));
  assert(reads === 0, 'receiver and component precede record conversion');
  assert(generate.call(template, 'pathname', groups) === '/files/f.txt' && reads === 2, 'read all own groups once');
  assert(pattern.protocol === 'https' && pattern.hostname === '*.example.test', 'canonical component strings');
  assert(pattern.pathname === '/users/:id' && !pattern.hasRegExpGroups, 'named group metadata');
  assert(pattern.test('https://api.example.test/users/42'), 'string match');
  assert(!pattern.test('https://api.example.test/other/42'), 'nonmatching path');
  const match = pattern.exec('/users/42', 'https://api.example.test/');
  assert(match.pathname.groups.id === '42' && match.hostname.groups[0] === 'api', 'component captures');
  assert(match.inputs.length === 2 && match.inputs[0] === '/users/42', 'converted string inputs retained');
  assert(Object.getPrototypeOf(match) === realm.Object.prototype, 'result realm');
  assert(Object.getPrototypeOf(match.pathname.groups) === realm.Object.prototype, 'group record realm');
  assert(Object.keys(match).join(',') === 'hash,hostname,inputs,password,pathname,port,protocol,search,username', 'result dictionary member order');
  assert(Object.keys(match.pathname).join(',') === 'groups,input', 'component dictionary member order');
  const optional = new Pattern({ pathname: '/:id?' });
  assert(Object.hasOwn(optional.exec({ pathname: '' }).pathname.groups, 'id'), 'unmatched group exists');
  assert(optional.exec({ pathname: '' }).pathname.groups.id === undefined, 'unmatched group is undefined');
  assert(optional.exec({ pathname: '/hello' }).pathname.groups.id === 'hello', 'matched optional group');
  const regex = new Pattern({ pathname: '/:id(\\d+)' });
  assert(regex.hasRegExpGroups && regex.test({ pathname: '/123' }), 'custom RegExp group');
  assert(!regex.test({ pathname: '/abc' }), 'custom RegExp rejects');
  const lookahead = new Pattern({ protocol: '(http(?=s)s)', pathname: '/:id' });
  assert(lookahead.test('https://example.test/yes'), 'ECMAScript lookahead also selects special-scheme parsing');
  assert(new Pattern('(http(?=s)s)://example.test/:id').test('https://example.test/yes'), 'constructor string uses the same native protocol matcher');
  assert(new Pattern('foo-bar://example.test/:id').test('foo-bar://example.test/yes'), 'ECMAScript escaping of literal protocol text');
  assert(new Pattern({ protocol: '((?:h?){1000000000})', pathname: '/:id' }).hasRegExpGroups, 'protocol inference uses the bounded native matcher');
  const exhausted = new Pattern({ pathname: '((?:h?){1000000000})' });
  assert(exhausted.test({pathname:'x'}) === false && exhausted.exec({pathname:'x'}) === null, 'native match resource limits remain boolean/null results');
  const sets = new Pattern({pathname:'/([[a-z]--a])'});
  assert(sets.test({pathname:'/z'}) && !sets.test({pathname:'/a'}), 'Unicode set subtraction uses v mode');
  const folded = new Pattern({ pathname: '/:id(abc)' }, { ignoreCase: true });
  assert(folded.test({ pathname: '/ABC' }), 'case-insensitive RegExp');
  assert(new Pattern({ pathname: '/\uD800' }).test({ pathname: '/\uFFFD' }), 'USVString conversion');
  const protoGroup = new Pattern({ pathname: '/:__proto__' }).exec({ pathname: '/value' }).pathname.groups;
  assert(Object.hasOwn(protoGroup, '__proto__') && protoGroup.__proto__ === 'value', 'record defines own data properties');
  assert(new Pattern().test(), 'default empty dictionaries');
  const empty = new Pattern().exec(null);
  assert(Object.keys(empty.inputs[0]).length === 0, 'null converts to empty input dictionary');
  assert(new Pattern().exec('not a URL') === null, 'invalid URL does not match');
  expectTypeError(() => new Pattern().test({}, 'https://example.test/'));
  expectTypeError(() => new Pattern({ pathname: '/(a' }));
  expectTypeError(() => new Pattern({ pathname: '/:id([a)' }));
  const order = [];
  const expectedOrder = ['baseURL', 'hash', 'hostname', 'password', 'pathname', 'port', 'protocol', 'search', 'username'];
  const init = {};
  for (const name of expectedOrder) Object.defineProperty(init, name, {
    get() { order.push(name); return name === 'pathname' ? '/:id' : undefined; }
  });
  new Pattern(init, { get ignoreCase() { order.push('ignoreCase'); return false; } });
  assert(order.join(',') === expectedOrder.concat('ignoreCase').join(','), 'derived dictionary conversion order');
  const sentinel = {};
  let laterRead = false;
  try {
    new Pattern({ get pathname() { throw sentinel; } }, { get ignoreCase() { laterRead = true; } });
    throw new Error('missing conversion error');
  } catch (error) { assert(error === sentinel && !laterRead, 'original getter exception stops later conversion'); }
  const source = { pathname: { toString() { return '/42'; } } };
  const snapshot = new Pattern().exec(source).inputs[0];
  source.pathname = '/changed';
  assert(snapshot.pathname === '/42', 'input is a converted snapshot');
  const orderedInput = new Pattern().exec({protocol:'https', pathname:'/p', hostname:'example.test'}).inputs[0];
  assert(Object.keys(orderedInput).join(',') === 'hostname,pathname,protocol', 'converted input dictionary member order');
  let conversions = 0;
  const value = { toString() { ++conversions; return '/ignored'; } };
  const getter = Object.getOwnPropertyDescriptor(Pattern.prototype, 'pathname').get;
  for (const fake of [{}, Object.create(pattern), new Proxy(pattern, {})]) {
    expectTypeError(() => Pattern.prototype.test.call(fake, { pathname: value }));
    expectTypeError(() => getter.call(fake));
  }
  const revocable = Proxy.revocable(pattern, {});
  revocable.revoke();
  expectTypeError(() => Pattern.prototype.exec.call(revocable.proxy, { pathname: value }));
  assert(conversions === 0, 'receiver validation precedes input conversion');
  class Derived extends Pattern {}
  assert(new Derived() instanceof Derived, 'ordinary subclass construction');
  const originalRegExp = realm.RegExp;
  const originalExec = originalRegExp.prototype.exec;
  const globalDescriptor = Object.getOwnPropertyDescriptor(realm, 'RegExp');
  try {
    originalExec.call(new originalRegExp('(sentinel)'), 'sentinel');
    originalRegExp.prototype.exec = () => { throw new Error('author exec'); };
    Object.defineProperty(realm, 'RegExp', { configurable: true, get() { throw new Error('author RegExp'); } });
    const internal = new Pattern({ pathname: '/:id(\\d+)' });
    assert(internal.exec({ pathname: '/123' }).pathname.groups.id === '123', 'host matching ignores author RegExp');
    assert(originalRegExp.$1 === 'sentinel', 'host matching preserves legacy RegExp statics');
  } finally {
    Object.defineProperty(realm, 'RegExp', globalDescriptor);
    originalRegExp.prototype.exec = originalExec;
  }
  return 'ok';
}
