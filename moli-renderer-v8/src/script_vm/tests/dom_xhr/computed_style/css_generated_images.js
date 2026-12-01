(() => {
  const check = (ok, label) => { if (!ok) throw new Error(label); };
  const throws = (realm, run, label) => {
    let error;
    try { run(); } catch (caught) { error = caught; }
    check(error instanceof realm.TypeError, label);
  };
  const sources = [
    'linear-gradient(to right, red, blue)',
    'radial-gradient(circle at 25% 75%, red, blue)',
    'conic-gradient(from 45deg, red, blue)',
    'repeating-linear-gradient(red 0px, blue 10px)',
    'repeating-radial-gradient(red 0px, blue 10px)',
    'repeating-conic-gradient(red 0deg, blue 30deg)',
    'image-set(url("/one.png") 1x, linear-gradient(red, blue) 2x)',
  ];
  const child = document.querySelector('iframe').contentWindow;
  for (const realm of [window, child]) {
    const element = realm.document.createElement('div');
    realm.document.body.append(element);
    const map = element.attributeStyleMap;
    const computed = element.computedStyleMap();
    const isOpaque = value => Object.getPrototypeOf(value) === realm.CSSStyleValue.prototype;
    const checkValue = (value, text, label) => {
      check(isOpaque(value) && String(value) === text, label + ': ' + String(value));
    };
    for (const property of ['background-image', 'mask-image', 'border-image-source', 'list-style-image']) {
      for (const source of sources) {
        element.style.setProperty(property, source);
        const text = element.style.getPropertyValue(property);
        const parsed = realm.CSSStyleValue.parse(property, source);
        checkValue(parsed, text, 'opaque specified image');
        checkValue(map.get(property), text, 'opaque declared image');
        map.set(property, parsed);
        checkValue(computed.get(property), realm.getComputedStyle(element).getPropertyValue(property), 'opaque computed image');
        throws(realm, () => map.set('width', parsed), 'image value is tied to its property');
      }
    }
    const gradient = sources[0];
    const layers = gradient + ', none, url("/last.png")';
    const parsed = realm.CSSStyleValue.parseAll('background-image', layers);
    check(parsed.length === 1, 'a generated image keeps the entire list opaque');
    checkValue(parsed[0], layers, 'opaque list');
    throws(realm, () => map.set('mask-image', parsed[0]), 'opaque list cannot change property');
    element.style.backgroundImage = gradient;
    map.append('background-image', 'none');
    const declared = map.getAll('background-image');
    check(declared.length === 1, 'appended list stays opaque');
    checkValue(declared[0], gradient + ', none', 'opaque list after append');
    throws(realm, () => map.append('background-image', 'linear-gradient()'), 'invalid appended image');
    check(String(map.get('background-image')) === gradient + ', none', 'failed writes stay atomic');
    check(realm.CSSStyleValue.parse('background-image', 'linear-gradient(var(--color), blue)') instanceof realm.CSSUnparsedValue, 'unresolved variable stays unparsed');
    element.style.color = 'rgb(10, 20, 30)';
    element.style.fontSize = '10px';
    element.style.backgroundImage = 'linear-gradient(currentcolor 1em, blue)';
    const snapshot = computed.get('background-image');
    const before = 'linear-gradient(rgb(10, 20, 30) 10px, rgb(0, 0, 255))';
    checkValue(snapshot, before, 'computed gradient resolves colors and lengths');
    element.style.fontSize = '20px';
    check(String(computed.get('background-image')).includes('20px'), 'computed gradient follows style changes');
    check(String(snapshot) === before, 'previous computed gradient is a snapshot');
    Object.defineProperty(snapshot, 'toString', {value() { throw new Error('author stringifier'); }});
    map.set('background-image', snapshot);
    checkValue(map.get('background-image'), before, 'native writes ignore author stringification');
    const sheet = new realm.CSSStyleSheet();
    sheet.replaceSync('div { background-image: ' + layers + '; }');
    const rule = sheet.cssRules[0];
    checkValue(rule.styleMap.get('background-image'), layers, 'stylesheet rule retains opaque layers');
    if (realm === child) {
      const borrowed = StylePropertyMapReadOnly.prototype.get.call(map, 'background-image');
      checkValue(borrowed, before, 'borrowed map method reifies in the owner realm');
    }
    element.remove();
  }
  return true;
})()
