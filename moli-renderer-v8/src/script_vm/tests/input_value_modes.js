(() => {
  const rows = [],
    errors = [];
  const types = [
    'hidden',
    'text',
    'search',
    'tel',
    'url',
    'email',
    'password',
    'datetime-local',
    'date',
    'month',
    'week',
    'time',
    'number',
    'range',
    'color',
    'checkbox',
    'radio',
    'file',
    'submit',
    'image',
    'reset',
    'button',
  ];
  const mode = type =>
    type === 'file'
      ? 'filename'
      : ['checkbox', 'radio'].includes(type)
        ? 'default/on'
        : ['hidden', 'submit', 'image', 'reset', 'button'].includes(type)
          ? 'default'
          : 'value';
  const sanitize = (type, value) => {
    if (['text', 'search', 'tel', 'password'].includes(type)) return value.replace(/[\r\n]/g, '');
    if (['url', 'email'].includes(type)) return value.replace(/[\r\n]/g, '').replace(/^[\t\f ]+|[\t\f ]+$/g, '');
    if (type === 'range') return /^\d+$/.test(value) ? String(Math.min(100, Math.max(0, Number(value)))) : '50';
    if (type === 'color') return /^#[0-9a-f]{6}$/i.test(value) ? value.toLowerCase() : '#000000';
    if (type === 'number') return /^\d+$/.test(value) ? value : '';
    if (['date', 'month', 'week', 'time', 'datetime-local', 'file'].includes(type)) return '';
    return value;
  };
  const unitArray = value => Array.from({ length: value.length }, (_, i) => value.charCodeAt(i));
  const record = (label, fn) => {
    try {
      const row = fn();
      rows.push({ label, ...row });
    } catch (error) {
      errors.push({ label, name: error.name, message: error.message });
    }
  };
  const realms = [globalThis, document.getElementById('child').contentWindow];
  for (let realmIndex = 0; realmIndex < realms.length; realmIndex++) {
    const realm = realms[realmIndex];
    for (const [kind, doc] of [
      ['live', realm.document],
      ['windowless', realm.document.implementation.createHTMLDocument('')],
      ['parsed', new realm.DOMParser().parseFromString('<body></body>', 'text/html')],
    ]) {
      record(realmIndex + '/' + kind + '/namespace', () => {
        const input = doc.createElement('input');
        input.setAttributeNS('urn:foreign', 'type', 'checkbox');
        input.setAttributeNS('urn:foreign', 'value', 'foreign');
        const checks = { foreignType: input.type === 'text', foreignDefault: input.defaultValue === '' };
        input.type = 'hidden';
        input.value = 'native\ud83d\ude00';
        checks.typeNamespace =
          input.getAttributeNS(null, 'type') === 'hidden' &&
          input.getAttributeNS('urn:foreign', 'type') === 'checkbox';
        checks.valueNamespace =
          input.value === 'native\ud83d\ude00' &&
          input.defaultValue === 'native\ud83d\ude00' &&
          input.getAttributeNS('urn:foreign', 'value') === 'foreign';
        input.defaultValue = 'low\ufffd';
        checks.defaultNamespace =
          input.value === 'low\ufffd' && input.getAttributeNS('urn:foreign', 'value') === 'foreign';
        input.type = 'invalid\ud83d\ude00';
        checks.typeDomString =
          input.type === 'text' && input.getAttributeNS(null, 'type') === 'invalid\ud83d\ude00';
        return { checks };
      });
      const directionProbe = doc.createElement('input');
      directionProbe.setSelectionRange(0, 0, 'none');
      const noneDirection = directionProbe.selectionDirection;
      for (const type of types)
        for (const payload of ['raw\ud83d\ude00\r\n\u0000\ufffd', '41', '#123456']) {
          record(realmIndex + '/' + kind + '/setter/' + type + '/' + unitArray(payload), () => {
            const input = doc.createElement('input');
            input.type = type;
            input.setAttributeNS(null, 'value', 'seed');
            let error = null;
            try {
              input.value = payload;
            } catch (caught) {
              error = caught;
            }
            const expectedValue = mode(type) === 'filename' ? '' : sanitize(type, payload);
            const expectedAttribute = ['default', 'default/on'].includes(mode(type)) ? payload : 'seed';
            const checks = {
              type: input.type === type,
              value: input.value === expectedValue,
              attribute: input.getAttributeNS(null, 'value') === expectedAttribute,
              defaultValue: input.defaultValue === expectedAttribute,
              error: mode(type) === 'filename' ? error?.name === 'InvalidStateError' : error === null,
            };
            input.setAttributeNS(null, 'value', 'follow');
            checks.attributeFollows = ['default', 'default/on'].includes(mode(type))
              ? input.value === 'follow'
              : input.value === expectedValue;
            const clone = input.cloneNode(true);
            checks.cloneValue = clone.value === input.value;
            checks.cloneDefault = clone.defaultValue === input.defaultValue;
            return { checks };
          });
        }
    }
  }
  globalThis.__uiEventResults = {
    checks: [
      ...rows.map(({ label, checks }) => ({
        label,
        checks,
        passed: Object.values(checks).every(value => value === true),
      })),
      ...errors.map(error => ({ ...error, passed: false })),
    ],
  };
  return __uiEventResults.checks.every(row => row.passed);
})();
