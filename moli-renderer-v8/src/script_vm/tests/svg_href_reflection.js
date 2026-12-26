(() => {
  const checks = [];
  const check = (name, callback) => {
    try { checks.push({name, passed: callback() === true}); }
    catch (error) { checks.push({name, passed: false, error: String(error)}); }
  };
  const ns = 'http://www.w3.org/2000/svg';
  const xlink = 'http://www.w3.org/1999/xlink';
  const child = document.querySelector('iframe').contentWindow;
  const tags = ['a', 'image', 'use', 'textPath', 'pattern', 'script', 'linearGradient', 'radialGradient', 'filter', 'feImage', 'mpath'];
  for (const [world, realm] of [['main', globalThis], ['child', child]]) {
    for (const [documentKind, doc] of [
      ['live', realm.document],
      ['windowless-html', realm.document.implementation.createHTMLDocument('')],
      ['windowless-xml', new realm.DOMParser().parseFromString('<root/>', 'application/xml')],
    ]) {
      for (const tag of tags) {
        const prefix = `${world}/${documentKind}/${tag}/href`;
        const make = () => doc.createElementNS(ns, tag);
        const same = (animated, expected) => animated.baseVal === expected && animated.animVal === expected;
        check(prefix + '/default-empty', () => same(make().href, ''));
        check(prefix + '/attribute-forward-utf16', () => {
          const element = make(), original = element.href;
          element.setAttribute('href', '#read\ud83d\ude00');
          return original === element.href && same(original, '#read\ud83d\ude00');
        });
        check(prefix + '/xlink-fallback', () => {
          const element = make(), original = element.href;
          element.setAttributeNS(xlink, 'xlink:href', '#legacy\ufffd');
          return original === element.href && same(original, '#legacy\ufffd');
        });
        check(prefix + '/href-precedence', () => {
          const element = make(), original = element.href;
          element.setAttributeNS(xlink, 'xlink:href', '#legacy'); element.setAttribute('href', '#current');
          return same(original, '#current');
        });
        check(prefix + '/empty-href-precedence', () => {
          const element = make(), original = element.href;
          element.setAttributeNS(xlink, 'xlink:href', '#legacy'); element.setAttribute('href', '');
          return same(original, '');
        });
        check(prefix + '/remove-href-restores-xlink', () => {
          const element = make(), original = element.href;
          element.setAttributeNS(xlink, 'xlink:href', '#legacy'); element.setAttribute('href', '#current');
          element.removeAttribute('href'); return same(original, '#legacy');
        });
        check(prefix + '/remove-both-restores-empty', () => {
          const element = make(), original = element.href;
          element.setAttributeNS(xlink, 'xlink:href', '#legacy'); element.setAttribute('href', '#current');
          element.removeAttribute('href'); element.removeAttributeNS(xlink, 'href'); return same(original, '');
        });
        check(prefix + '/unqualified-xlink-spelling-ignored', () => {
          const element = make(); element.setAttribute('xlink:href', '#fake'); return same(element.href, '');
        });
        check(prefix + '/wrong-namespace-ignored', () => {
          const element = make(); element.setAttributeNS('urn:wrong', 'other:href', '#fake'); return same(element.href, '');
        });
        for (const state of ['absent','href-only','xlink-only','both']) {
          const setup = () => {
            const element = make();
            if (state === 'href-only' || state === 'both') element.setAttribute('href', '#current');
            if (state === 'xlink-only' || state === 'both') element.setAttributeNS(xlink, 'xlink:href', '#legacy');
            return element;
          };
          check(prefix + '/writeback/' + state, () => {
            const element = setup(), original = element.href;
            original.baseVal = '#written\ud83d\ude00';
            return original === element.href && same(original, '#written\ud83d\ude00') &&
              element.getAttributeNS(state === 'xlink-only' ? xlink : null, 'href') === '#written\ud83d\ude00' &&
              (state !== 'xlink-only' || !element.hasAttribute('href')) &&
              (state !== 'both' || element.getAttributeNS(xlink, 'href') === '#legacy');
          });
          check(prefix + '/single-native-attribute-mutation/' + state, () => {
            const element = setup(), original = element.href;
            const observer = new realm.MutationObserver(() => {});
            observer.observe(element, {attributes: true, attributeOldValue: true});
            try {
              original.baseVal = '#written'; const records = observer.takeRecords();
              const oldValue = state === 'absent' ? null : state === 'xlink-only' ? '#legacy' : '#current';
              return records.length === 1 && records[0].target === element && records[0].attributeName === 'href' &&
                records[0].attributeNamespace === (state === 'xlink-only' ? xlink : null) && records[0].oldValue === oldValue;
            } finally { observer.disconnect(); }
          });
        }
        check(prefix + '/conversion-exception-no-mutation', () => {
          const element = make(), original = element.href, sentinel = {};
          element.setAttribute('href', '#current'); let error;
          try { original.baseVal = {toString() { throw sentinel; }}; } catch (caught) { error = caught; }
          return error === sentinel && element.getAttribute('href') === '#current' && same(original, '#current');
        });
        check(prefix + '/conversion-reselects-namespace', () => {
          const element = make(), original = element.href;
          element.setAttribute('href', '#current'); element.setAttributeNS(xlink, 'xlink:href', '#legacy');
          let conversions = 0;
          original.baseVal = {toString() { conversions++; element.removeAttribute('href'); return '#after'; }};
          return conversions === 1 && !element.hasAttribute('href') &&
            element.getAttributeNS(xlink, 'href') === '#after' && same(original, '#after');
        });
      }
    }
  }
  globalThis.__uiEventResults = {complete: true, total: checks.length, passed: checks.filter(row => row.passed).length, checks};
  return checks.every(row => row.passed);
})();
