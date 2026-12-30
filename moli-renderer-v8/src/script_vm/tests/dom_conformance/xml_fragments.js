(() => {
  const rows = [];
  const check = (name, category, body) => {
    try { rows.push({name, category, passed: body() === true}); }
    catch (error) { rows.push({name, category, passed: false, error: String(error)}); }
  };
  const H = 'http://www.w3.org/1999/xhtml', N = 'http://www.w3.org/2000/xmlns/';
  const realms = [['main', globalThis], ['child', document.querySelector('#child').contentWindow]];
  const sinks = ['range', 'inner', 'outer', 'beforebegin', 'afterbegin', 'beforeend', 'afterend'];
  const makeDocument = (owner, flavor) => flavor === 'impl' ?
    owner.document.implementation.createDocument('urn:root', 'r:Root') :
    new owner.DOMParser().parseFromString(flavor === 'xml' ? '<Root xmlns="urn:root"/>' :
      '<html xmlns="http://www.w3.org/1999/xhtml"/>', flavor === 'xml' ? 'application/xml' : 'application/xhtml+xml');
  const withContext = (doc, settings, body) => {
    const section = doc.createElementNS('urn:local', 'p:Section');
    section.setAttributeNS(N, 'xmlns:p', 'urn:local');
    const context = doc.createElementNS(settings.reset ? null : settings.prefixed ? 'urn:context' : 'urn:outer',
      settings.prefixed ? 'p:Context' : settings.name || 'Context');
    if (settings.reset) context.setAttributeNS(N, 'xmlns', '');
    if (settings.prefixUri) context.setAttributeNS(N, 'xmlns:q', settings.prefixUri);
    section.appendChild(context); doc.documentElement.appendChild(section);
    try { return body(context); }
    finally { doc.documentElement.removeChild(section); }
  };
  const prepare = (owner, callee, doc, context, sink) => {
    const marker = doc.createElementNS('urn:marker', 'Marker'); marker.textContent = 'keep';
    context.appendChild(marker);
    const range = doc.createRange(); range.selectNodeContents(context);
    const inner = Object.getOwnPropertyDescriptor(callee.Element.prototype, 'innerHTML').set;
    const outer = Object.getOwnPropertyDescriptor(callee.Element.prototype, 'outerHTML').set;
    const insert = callee.Element.prototype.insertAdjacentHTML;
    return {
      marker, range,
      invoke(value) {
        if (sink === 'range') {
          const fragment = callee.Range.prototype.createContextualFragment.call(range, value);
          return {nodes: [...fragment.childNodes], fragment};
        }
        if (sink === 'inner') inner.call(context, value);
        else if (sink === 'outer') outer.call(marker, value);
        else insert.call(sink === 'beforebegin' || sink === 'afterend' ? marker : context, sink, value);
        return {nodes: [...context.childNodes].filter(node => node !== marker), fragment: null};
      },
      rejects(value, exceptionName = 'SyntaxError') {
        const before = [...context.childNodes];
        const observer = new owner.MutationObserver(() => {});
        observer.observe(context, {subtree: true, childList: true, attributes: true, characterData: true});
        let error;
        try { this.invoke(value); } catch (caught) { error = caught; }
        const records = observer.takeRecords(); observer.disconnect();
        return error?.name === exceptionName && Object.getPrototypeOf(error) === callee.DOMException.prototype &&
          records.length === 0 && context.childNodes.length === before.length &&
          before.every((node, index) => context.childNodes[index] === node) && marker.textContent === 'keep';
      }
    };
  };
  for (const [ownerName, owner] of realms) for (const flavor of ['impl', 'xml', 'xhtml']) {
    const doc = makeDocument(owner, flavor);
    for (const [calleeName, callee] of realms) for (const sink of sinks) {
      const label = `${calleeName}/${ownerName}/${flavor}/${sink}`;
      const sample = (name, category, body, settings = {}) => check(label+'/'+name, category, () =>
        withContext(doc, settings, context => body(prepare(owner, callee, doc, context, sink), context)));
      sample('predefined and numeric entities', 'valid', ({invoke}) => {
        const {nodes} = invoke('&lt;&amp;&quot;&apos;&gt;&#x1F98A;');
        return nodes.length === 1 && nodes[0].data === '<&\"\'>🦊';
      });
      sample('empty markup', 'valid', ({invoke}) => invoke('').nodes.length === 0);
      sample('conversion exception identity', 'conversion', ({invoke}) => {
        const sentinel = {}; let conversions = 0;
        try {invoke({toString() {conversions++; throw sentinel;}}); return false;}
        catch (error) {return error === sentinel && conversions === 1;}
      });
    }
  }
  for (const [ownerName, owner] of realms) {
    const control = makeDocument(owner, 'impl').documentElement;
    check(ownerName + '/setHTMLUnsafe uses HTML parser in XML documents', 'control', () => {
      control.setHTMLUnsafe('<MixedCase>');
      return control.firstChild.localName === 'mixedcase';
    });
  }
  for (const [ownerName, owner] of realms) for (const flavor of ['impl', 'xml', 'xhtml']) {
    const doc = makeDocument(owner, flavor);
    for (const [calleeName, callee] of realms) {
      const host = doc.createElementNS(H, 'div');
      const shadow = host.attachShadow({mode: 'open'});
      shadow.appendChild(doc.createTextNode('tail'));
      const setter = Object.getOwnPropertyDescriptor(callee.ShadowRoot.prototype, 'innerHTML').set;
      check(calleeName + '/' + ownerName + '/' + flavor + '/ShadowRoot legacy null clears', 'control', () => {
        setter.call(shadow, null);
        return shadow.childNodes.length === 0;
      });
    }
  }
  const failure = rows.find(row => !row.passed);
  if (failure) throw new Error(JSON.stringify(failure));
  return rows.length;
})()
