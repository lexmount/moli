(() => {
  const checks = [];
  const check = (name, run) => {
    try {
      checks.push({ name, passed: run() === true });
    } catch (error) {
      checks.push({ name, passed: false, error: String(error) });
    }
  };
  const equal = (actual, expected) =>
    actual.length === expected.length && actual.every((value, index) => value === expected[index]);
  const values = ['', 'plain', '\0', '\ufffd', '😀'];
  const observe = (
    w,
    element,
    callback = () => {},
    options = { attributes: true, attributeOldValue: true },
  ) => {
    const observer = new w.MutationObserver(callback);
    observer.observe(element, options);
    return observer;
  };
  const frame = document.getElementById('child');
  for (const [realm, w] of [
    ['main', window],
    ['iframe', frame.contentWindow],
  ]) {
    const writers = [
      ['setAttribute', null, 'data-value', (e, value) => e.setAttribute('data-value', value)],
      [
        'setAttributeNS-null',
        null,
        'data-value',
        (e, value) => e.setAttributeNS(null, 'data-value', value),
      ],
      [
        'setAttributeNS',
        'urn:values',
        'v:data-value',
        (e, value) => e.setAttributeNS('urn:values', 'v:data-value', value),
      ],
      [
        'Attr.value',
        null,
        'data-value',
        (e, value) => {
          e.getAttributeNode('data-value').value = value;
        },
      ],
      [
        'Attr.nodeValue',
        null,
        'data-value',
        (e, value) => {
          e.getAttributeNode('data-value').nodeValue = value;
        },
      ],
      [
        'Attr.textContent',
        null,
        'data-value',
        (e, value) => {
          e.getAttributeNode('data-value').textContent = value;
        },
      ],
      [
        'setAttributeNode',
        null,
        'data-value',
        (e, value) => {
          const attr = e.ownerDocument.createAttribute('data-value');
          attr.value = value;
          e.setAttributeNode(attr);
        },
      ],
      [
        'NamedNodeMap.setNamedItem',
        null,
        'data-value',
        (e, value) => {
          const attr = e.ownerDocument.createAttribute('data-value');
          attr.value = value;
          e.attributes.setNamedItem(attr);
        },
      ],
    ];
    const documents = [
      ['live', w.document],
      ['createHTMLDocument', w.document.implementation.createHTMLDocument('values')],
      ['DOMParser-HTML', new w.DOMParser().parseFromString('<p>values</p>', 'text/html')],
      ['DOMParser-XML', new w.DOMParser().parseFromString('<root/>', 'application/xml')],
      ['createDocument', w.document.implementation.createDocument(null, 'root')],
    ];
    for (const [documentKind, d] of documents) {
      for (const [operation, namespace, qualifiedName, write] of writers) {
        const label = `${realm}/${documentKind}/${operation}`;
        const e = d.createElement('div');
        e.setAttributeNS(namespace, qualifiedName, 'before');
        const observer = observe(w, e);
        for (const [index, value] of values.entries()) {
          write(e, value);
          check(
            `${label}/${index}/native value`,
            () => e.getAttributeNS(namespace, 'data-value') === value,
          );
        }
        const records = observer.takeRecords();
        check(`${label}/old values`, () =>
          equal(
            records.map((r) => r.oldValue),
            ['before', ...values.slice(0, -1)],
          ),
        );
        check(
          `${label}/record metadata`,
          () =>
            records.length === values.length &&
            records.every(
              (r) =>
                r.type === 'attributes' &&
                r.target === e &&
                r.attributeName === 'data-value' &&
                r.attributeNamespace === namespace &&
                r.addedNodes.length === 0 &&
                r.removedNodes.length === 0,
            ),
        );
        e.removeAttributeNS(namespace, 'data-value');
        const removed = observer.takeRecords();
        check(
          `${label}/removal snapshot`,
          () => removed.length === 1 && removed[0].oldValue === values.at(-1),
        );
        e.setAttributeNS(namespace, qualifiedName, 'later');
        const added = observer.takeRecords();
        check(`${label}/addition snapshot`, () => added.length === 1 && added[0].oldValue === null);
        check(`${label}/previous records remain frozen`, () =>
          equal(
            records.map((r) => r.oldValue),
            ['before', ...values.slice(0, -1)],
          ),
        );
        observer.disconnect();
      }
      const e = d.createElement('div'),
        observer = observe(w, e, () => {}, { attributes: true });
      e.setAttribute('data-value', '\ud800');
      e.setAttribute('data-value', '\ud801');
      check(`${realm}/${documentKind}/attributeOldValue disabled`, () =>
        equal(
          observer.takeRecords().map((r) => r.oldValue),
          [null, null],
        ),
      );
      observer.disconnect();
      e.setAttribute('data-value', '\udc00');
      check(
        `${realm}/${documentKind}/disconnect clears recording`,
        () => observer.takeRecords().length === 0,
      );
      const text = d.createTextNode('before');
      const textObserver = observe(w, text, () => {}, {
        characterData: true,
        characterDataOldValue: true,
      });
      for (const value of values) text.data = value;
      check(`${realm}/${documentKind}/characterData control`, () =>
        equal(
          textObserver.takeRecords().map((r) => r.oldValue),
          ['before', ...values.slice(0, -1)],
        ),
      );
      textObserver.disconnect();
    }
    const name = `attribute-values-${realm}`;
    const callbacks = [];
    const C = w.Function(
      'callbacks',
      `return class extends HTMLElement {
      static observedAttributes = ['data-value', 'id', 'style'];
      attributeChangedCallback(...args) { callbacks.push({ receiver: this, args }); }
    }`,
    )(callbacks);
    w.customElements.define(name, C);
    const styled = w.document.createElement(name);
    const beforeStyle = '--value: \ud800;', afterStyle = 'color: blue;';
    styled.setAttribute('style', beforeStyle);
    styled.style.cssText = afterStyle;
    check(`${realm}/CSSOM replaces raw attribute units`, () => styled.getAttribute('style') === afterStyle);
    for (const [operation, namespace, qualifiedName, write] of writers.concat([
      [
        'dataset',
        null,
        'data-value',
        (e, value) => {
          e.dataset.value = value;
        },
      ],
      [
        'id reflection',
        null,
        'id',
        (e, value) => {
          e.id = value;
        },
      ],
    ])) {
      const label = `${realm}/custom element/${operation}`;
      const e = w.document.createElement(name),
        localName = qualifiedName.split(':').at(-1);
      e.setAttributeNS(namespace, qualifiedName, 'before');
      callbacks.length = 0;
      const observer = observe(w, e);
      for (const [index, value] of values.entries()) {
        write(e, value);
        const event = callbacks.at(-1);
        check(
          `${label}/${index}/callback snapshot`,
          () =>
            event?.receiver === e &&
            equal(event.args, [localName, index ? values[index - 1] : 'before', value, namespace]),
        );
        if (operation === 'dataset') {
          check(`${label}/${index}/dataset value`, () => e.dataset.value === value);
          check(
            `${label}/${index}/dataset descriptor`,
            () => Object.getOwnPropertyDescriptor(e.dataset, 'value')?.value === value,
          );
        }
      }
      check(`${label}/callback count`, () => callbacks.length === values.length);
      check(`${label}/observer snapshots`, () =>
        equal(
          observer.takeRecords().map((r) => r.oldValue),
          ['before', ...values.slice(0, -1)],
        ),
      );
      e.removeAttributeNS(namespace, localName);
      check(`${label}/remove callback`, () =>
        equal(callbacks.at(-1)?.args || [], [localName, values.at(-1), null, namespace]),
      );
      observer.disconnect();
    }
    for (const [index, value] of values.entries()) {
      const lateName = `${name}-late-${index}`,
        lateCallbacks = [];
      const e = w.document.createElement(lateName);
      e.setAttribute('data-value', value);
      e.setAttributeNS('urn:values', 'v:data-value', value);
      const Late = w.Function(
        'callbacks',
        `return class extends HTMLElement {
        static observedAttributes = ['data-value'];
        attributeChangedCallback(...args) { callbacks.push(args); }
      }`,
      )(lateCallbacks);
      w.customElements.define(lateName, Late);
      w.customElements.upgrade(e);
      check(
        `${realm}/upgrade/${index}/initial snapshots`,
        () =>
          lateCallbacks.length === 2 &&
          equal(lateCallbacks[0], ['data-value', null, value, null]) &&
          equal(lateCallbacks[1], ['data-value', null, value, 'urn:values']),
      );
    }
  }
  const failed = checks.find((row) => !row.passed);
  if (failed) throw new Error(JSON.stringify(failed));
  return checks.length;
})();
