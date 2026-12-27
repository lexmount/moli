(() => {
  const rows = [],
    errors = [];
  const types = [
    'hidden',
    'submit',
    'image',
    'reset',
    'button',
    'checkbox',
    'radio',
    'text',
    'search',
    'tel',
    'password',
    'url',
    'email',
    'number',
    'range',
    'color',
    'datetime-local',
    'date',
    'month',
    'week',
    'time',
    'file',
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
    if (['url', 'email'].includes(type))
      return value.replace(/[\r\n]/g, '').replace(/^[\t\f ]+|[\t\f ]+$/g, '');
    if (type === 'range')
      return /^\d+$/.test(value) ? String(Math.min(100, Math.max(0, Number(value)))) : '50';
    if (type === 'color') return /^#[0-9a-f]{6}$/i.test(value) ? value.toLowerCase() : '#000000';
    if (type === 'number') return /^\d+$/.test(value) ? value : '';
    if (['date', 'month', 'week', 'time', 'datetime-local', 'file'].includes(type)) return '';
    return value;
  };
  const read = (type, attribute, internal) =>
    mode(type) === 'value'
      ? internal
      : mode(type) === 'filename'
        ? ''
        : attribute === null
          ? mode(type) === 'default/on'
            ? 'on'
            : ''
          : attribute;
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
      for (const type of types)
        for (const payload of ['41', '#123456']) {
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
            const expectedAttribute = ['default', 'default/on'].includes(mode(type))
              ? payload
              : 'seed';
            const checks = {
              type: input.type === type,
              value: input.value === expectedValue,
              attribute: input.getAttributeNS(null, 'value') === expectedAttribute,
              defaultValue: input.defaultValue === expectedAttribute,
              error:
                mode(type) === 'filename' ? error?.name === 'InvalidStateError' : error === null,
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
  if (errors.length) throw new Error(JSON.stringify(errors[0]));
  const failed = rows.find(row => Object.values(row.checks).includes(false));
  if (failed) throw new Error(JSON.stringify(failed));
  return rows.length;
})();
