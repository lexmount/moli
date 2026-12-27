(() => {
  const globals = [window, document.getElementById('child').contentWindow];
  const rows = [], errors = [];
  const values = ['pair\uD800\uDC01',
    'replacement\uFFFD', '\t \0 \r\n X\u00A0 \f', '\u000Bv\u000B', ''];
  const normalize = value => value.replace(/[\t\n\f\r ]+/g, ' ').replace(/^ | $/g, '');
  const descriptor = (g, node, key) => {
    for (let object = node; object; object = g.Object.getPrototypeOf(object)) {
      const result = g.Object.getOwnPropertyDescriptor(object, key);
      if (result) return result;
    }
  };
  const record = (label, run) => {
    try { rows.push({label, checks: run()}); }
    catch (error) { errors.push({label, message: String(error)}); }
  };
  for (let realm = 0; realm < globals.length; ++realm) {
    const g = globals[realm], other = globals[1 - realm];
    for (const kind of ['live', 'windowless', 'parsed']) {
      const d = kind === 'live' ? g.document : kind === 'windowless' ?
        g.document.implementation.createHTMLDocument('') :
        new g.DOMParser().parseFromString('<!doctype html><body>', 'text/html');
      for (let index = 0; index < values.length; ++index) {
        const value = values[index], prefix = `${realm}/${kind}/${index}`;
        for (const property of ['value', 'label', 'text']) record(`${prefix}/${property}`, () => {
          const node = d.createElement('option');
          const desc = descriptor(other, other.document.createElement('option'), property);
          let conversions = 0;
          desc.set.call(node, {toString() { ++conversions; return value; }});
          const expected = property === 'text' ? normalize(value) : value;
          const checks = {convertOnce: conversions === 1, getter: desc.get.call(node) === expected,
            inheritedAccessor: !Object.hasOwn(node, property),
            nativeData: property === 'text' ? node.textContent === value : node.getAttribute(property) === value,
            clone: node.cloneNode(true)[property] === expected,
            import: other.document.importNode(node, true)[property] === expected};
          const sentinel = {};
          let error;
          try { desc.set.call(node, {toString() { throw sentinel; }}); } catch (caught) { error = caught; }
          checks.exception = error === sentinel && desc.get.call(node) === expected;
          error = undefined;
          try { desc.set.call(node, g.Symbol()); } catch (caught) { error = caught; }
          checks.symbol = error instanceof other.TypeError && desc.get.call(node) === expected;
          let traps = 0, invalidConversions = 0;
          const author = new g.Proxy(node, {get() { ++traps; }, set() { ++traps; }});
          const revoked = g.Proxy.revocable(node, {}); revoked.revoke();
          checks.receiver = true;
          for (const invalid of [{}, g.Object.create(node), author, revoked.proxy,
            d.createElement('div'), d.createTextNode('')]) {
            let getterError, setterError;
            try { desc.get.call(invalid); } catch (caught) { getterError = caught; }
            try { desc.set.call(invalid, {toString() { ++invalidConversions; return value; }}); }
            catch (caught) { setterError = caught; }
            checks.receiver &&= getterError instanceof other.TypeError && setterError instanceof other.TypeError;
          }
          checks.receiverOrder = traps === 0 && invalidConversions === 0;
          desc.set.call(node, null);
          checks.nullString = desc.get.call(node) === 'null';
          desc.set.call(node, undefined);
          checks.undefinedString = desc.get.call(node) === 'undefined';
          desc.set.call(node, value);
          other.document.adoptNode(node);
          checks.adoption = desc.get.call(node) === expected;
          return checks;
        });
        record(`${prefix}/fallback`, () => {
          const node = d.createElement('option'), expected = normalize(value);
          node.appendChild(d.createTextNode('\t ' + value));
          const span = d.createElement('span');
          span.appendChild(d.createTextNode(' \r\n'));
          node.appendChild(span);
          for (const namespace of ['http://www.w3.org/1999/xhtml', 'http://www.w3.org/2000/svg']) {
            const script = d.createElementNS(namespace, 'script');
            script.textContent = 'ignored\uD800'; node.appendChild(script);
          }
          const checks = {text: node.text === expected, value: node.value === expected,
            label: node.label === expected, clone: node.cloneNode(true).value === expected,
            import: other.document.importNode(node, true).value === expected};
          node.setAttribute('value', value); node.setAttribute('label', value);
          checks.attributeValue = node.value === value;
          checks.attributeLabel = node.label === value;
          node.setAttribute('value', ''); node.setAttribute('label', '');
          checks.emptyAttributes = node.value === '' && node.label === '';
          node.removeAttribute('value'); node.removeAttribute('label');
          checks.fallbackRestored = node.value === expected && node.label === expected;
          return checks;
        });
      }
    }
    for (let index = 0; index < values.length; ++index) record(`${realm}/constructor/${index}`, () => {
      const value = values[index], order = [];
      const node = new other.Option({toString() { order.push('text'); return value; }},
        {toString() { order.push('value'); return value; }}, true, false);
      const textOnly = new g.Option(value), omitted = new g.Option(undefined, undefined);
      return {order: order.join() === 'text,value', owner: node.ownerDocument === other.document,
        prototype: Object.getPrototypeOf(node) === other.HTMLOptionElement.prototype,
        rawText: node.textContent === value, text: node.text === normalize(value),
        value: node.value === value && node.getAttribute('value') === value,
        defaults: node.defaultSelected === true && node.selected === false,
        omittedValue: !textOnly.hasAttribute('value') && textOnly.value === normalize(value),
        omittedArguments: omitted.textContent === '' && !omitted.hasAttribute('value')};
    });
  }
  globalThis.__uiEventResults = {rows, errors, values: values.length,
    passed: errors.length === 0 && rows.every(row => Object.values(row.checks).every(value => value === true))};
  if (!__uiEventResults.passed) {
    throw new Error(JSON.stringify(errors[0] || rows.find(row => Object.values(row.checks).includes(false))));
  }
  return rows.length;
})()
