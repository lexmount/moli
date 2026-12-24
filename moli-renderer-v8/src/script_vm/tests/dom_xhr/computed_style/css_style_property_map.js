(() => {
  const equal = (a, b, label) => { if (!Object.is(a, b)) throw new Error(`${label}: ${a} !== ${b}`); };
  const raises = (fn, Type = TypeError) => { try { fn(); } catch (e) { if (e instanceof Type) return; throw e; } throw new Error('expected ' + Type.name); };
  const other = document.getElementById('child').contentWindow;
  const elements = [document.createElement('div'), document.createElementNS('http://www.w3.org/2000/svg', 'g'), document.createElementNS('http://www.w3.org/1998/Math/MathML', 'mi'), document.implementation.createHTMLDocument('').createElement('select')];
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('div { width: 2px; }');
  const rule = sheet.cssRules[0];
  equal(rule.styleMap, rule.styleMap, 'rule SameObject');
  for (const element of elements) equal(element.attributeStyleMap, element.attributeStyleMap, 'inline SameObject');
  equal(Object.getPrototypeOf(StylePropertyMap.prototype), StylePropertyMapReadOnly.prototype, 'interface inheritance');
  raises(() => new StylePropertyMap());
  for (const name of ['set', 'append', 'delete', 'clear']) {
    const descriptor = Object.getOwnPropertyDescriptor(StylePropertyMap.prototype, name);
    equal(descriptor.enumerable && descriptor.writable && descriptor.configurable, true, name + ' descriptor');
    equal(descriptor.value.length, name === 'clear' ? 0 : 1, name + ' arity');
  }
  for (const [style, map] of [...elements.map(el => [el.style, el.attributeStyleMap]), [rule.style, rule.styleMap]]) {
    equal(map instanceof StylePropertyMap, true, 'mutable brand');
    equal(map instanceof StylePropertyMapReadOnly, true, 'base brand');
    map.set('-WEBKIT-USER-SELECT', 'none');
    equal(style.removeProperty('User-Select'), 'none', 'remove through the canonical name');
    style.setProperty('USER-SELECT', 'text');
    map.delete('-webkit-user-select');
    equal(style.userSelect, '', 'delete through an alias');
    map.set('--Mixed', 'first');
    style.setProperty('--mixed', 'second');
    equal(style.removeProperty('--Mixed'), 'first', 'remove only the matching case');
    equal(String(map.get('--mixed')), 'second', 'custom property spelling survives mutation');
    map.delete('--mixed');
    raises(() => map.set('--', 'invalid'));
    raises(() => map.set(' user-select ', 'none'));
    style.cssText = '--first: auto; width: 10px; transition-duration: 1s, 2s;';
    equal([...map.keys()].join('|'), '--first|width|transition-duration', 'declaration order');
    equal(map.size, 3, 'declaration count');
    equal(map.get('--first') instanceof CSSUnparsedValue, true, 'custom type');
    equal(map.get('wIdTh').value, 10, 'unit value');
    equal(map.getAll('transition-duration').map(String).join('|'), '1s|2s', 'list reification');
    equal(map.get('height'), undefined, 'absent property');
    equal(map.has('height'), false, 'absent has');
    map.set('width', other.CSS.px(5));
    equal(style.width, '5px', 'foreign native value');
    const typed = CSS.px(7);
    typed.toString = () => { throw new Error('author toString'); };
    Object.defineProperty(typed, 'value', { get() { throw new Error('author value'); } });
    Object.defineProperty(typed, 'unit', { get() { throw new Error('author unit'); } });
    Object.defineProperty(style, 'setProperty', { configurable: true, value() { throw new Error('author CSSOM method'); } });
    map.set('width', typed);
    equal(style.width, '7px', 'native slots bypass author JS');
    delete style.setProperty;
    map.set('transition-duration', CSS.s(3), '4s, 5s');
    map.append('transition-duration', CSS.s(6));
    equal(map.getAll('transition-duration').map(String).join('|'), '3s|4s|5s|6s', 'set and append');
    const exact = 0.12345678912345678;
    map.set('width', exact + 'px');
    equal(map.get('width').value, exact, 'text setter retains the same precision as a typed input');
    map.set('opacity', '3.1%');
    equal(map.get('opacity').value, 0.031, 'text percent normalized once');
    map.set('order', '-0');
    equal(map.get('order').value, -0, 'signed zero in integer grammar');
    map.set('order', CSS.number(0));
    equal(map.get('order').value, 0, 'clears signed zero');
    map.set('order', CSS.number(-0));
    equal(map.get('order').value, -0, 'typed signed zero');
    map.set('background-size', 'auto, 2.111111111111111px auto');
    equal(map.getAll('background-size')[1].value, 2.111111111111111, 'scalar layer with second auto');
    raises(() => map.set('width', '1e-50'));
    raises(() => map.set('width', '-1e-50px'));
    equal(map.get('width').value, exact, 'underflow rejection is atomic');
    map.clear();
    map.append('transition-duration', { toString() {
      map.set('transition-duration', CSS.s(exact));
      return '3ms';
    }}, CSS.s(5));
    const snapshot = map.getAll('transition-duration');
    equal(snapshot.length, 3, 'append reads the live declaration after argument conversions');
    equal(snapshot[0].value, exact, 'preserve precise existing units');
    equal(snapshot[1].unit, 'ms', 'preserve parsed list units');
    equal(snapshot[2].unit, 's', 'restore the previous unit after a change');
    style.transitionDuration = '2ms, 2ms, 3s';
    for (const values of [map.getAll('transition-duration'), CSSStyleValue.parseAll('transition-duration', style.transitionDuration)]) {
      equal(values[0] === values[1], false, 'equal units get distinct wrappers');
      values[0].value = 9;
      equal(values.map(String).join('|'), '9ms|2ms|3s', 'mutating a list item leaves adjacent units intact');
    }
    equal(map.getAll('transition-duration')[0].value, 2, 'a later read returns a fresh value');
    map.set('transition-duration', 'inherit');
    raises(() => map.append('transition-duration', CSS.s(2)));
    equal(style.transitionDuration, 'inherit', 'CSS-wide append is atomic');
    map.set('transition-duration', 'var(--duration)');
    raises(() => map.append('transition-duration', CSS.s(2)));
    equal(style.transitionDuration, 'var(--duration)', 'pending append is atomic');
    map.set('grid-row-start', new CSSKeywordValue('a b'));
    equal(map.get('grid-row-start').value, 'a b', 'escaped keyword round trip');
    map.set('background-size', CSS.percent(10), '12px 14px');
    map.append('background-size', new CSSKeywordValue('cover'));
    equal(map.getAll('background-size').map(String).join('|'), '10%|12px 14px|cover', 'native list preserves compound layers');
    map.set('width', CSS.px(Number.MAX_VALUE));
    equal(map.get('width').value, Number.MAX_VALUE, 'finite overflow preserves double');
    equal(CSS.supports('width', style.width), true, 'finite overflow serializes valid CSS');
    const infinity = CSS.px(Number.MAX_VALUE).mul(2);
    map.set('width', infinity);
    equal(style.width, 'calc(infinity * 1px)', 'infinite unit writes a calculation');
    map.set('width', infinity.mul(0));
    equal(style.width, 'calc(NaN * 1px)', 'NaN unit writes a calculation');
    map.set('transition-duration', '1s/*', '2s');
    map.append('transition-duration', 'calc(3s', '4s');
    equal(map.getAll('transition-duration').map(v => v.to('s').value).join('|'), '1|2|3|4', 'independent CSS argument boundaries');
    map.set('width', CSS.px(-1));
    equal(map.get('width') instanceof CSSMathSum, true, 'negative width retains calc');
    equal([...map].find(([k]) => k === 'width')[1][0] instanceof CSSMathSum, true, 'iterator retains calc');
    map.set('margin', 'var(--a, 1px)');
    equal(map.get('margin') instanceof CSSUnparsedValue, true, 'pending shorthand');
    map.set('margin-top', '1px');
    equal(map.get('margin'), undefined, 'partly replaced pending shorthand');
    const before = style.cssText;
    for (const [property, values] of [
      ['width', [CSS.deg(0)]], ['width', [CSS.number(0)]], ['width', ['10s']],
      ['width', [CSS.px(1), CSS.px(2)]], ['--x', [CSS.px(1)]],
      ['width', [new CSSKeywordValue('1px')]], ['src', ['url(a)']],
      ['padding', [CSSStyleValue.parse('margin', '1px')]],
      ['transition-duration', ['1s', 'var(--x)']],
    ]) {
      raises(() => map.set(property, ...values));
      equal(style.cssText, before, 'failed set is atomic: ' + property);
    }
    raises(() => map.append('transition-duration', '1s', '2px'));
    raises(() => map.append('width', CSS.px(2)));
    equal(style.cssText, before, 'failed append is atomic');
    map.set('--x', new CSSUnparsedValue(['var(--value, 2px)']));
    equal(map.get('--x') instanceof CSSUnparsedValue, true, 'unparsed custom');
    map.set('width', new CSSUnparsedValue(['var(--value, 2px)']));
    equal(map.get('width') instanceof CSSUnparsedValue, true, 'unparsed standard');
    const ref = new CSSVariableReferenceValue('--ref');
    const unparsed = new CSSUnparsedValue([ref]);
    ref.toString = unparsed.toString = () => { throw Error('author serialization'); };
    for (const name of ['width', 'margin', '--x', 'all']) {
      ref.variable = '--a b';
      map.set(name, unparsed);
      equal(style.getPropertyValue(name), String.raw`var(--a\ b)`, 'reference ' + name);
      ref.variable = '--updated';
      equal(style.getPropertyValue(name), String.raw`var(--a\ b)`, 'snapshot ' + name);
      map.set(name, unparsed);
      equal(style.getPropertyValue(name), 'var(--updated)', 'live reference ' + name);
      map.delete(name);
    }
    ref.variable = '--';
    raises(() => map.set('width', unparsed));
    unparsed[0] = 'var(--token)';
    map.set('width', unparsed);
    equal(style.width, 'var(--token)', 'replacement with text');
    const fallback = new CSSUnparsedValue([]);
    unparsed[0] = new CSSVariableReferenceValue('--size', fallback);
    map.set('width', unparsed);
    equal(style.width, 'var(--size,)', 'explicit empty fallback');
    fallback[0] = '5px';
    map.set('width', unparsed);
    equal(style.width, 'var(--size,5px)', 'edited fallback');
    fallback[0] = unparsed[0];
    raises(() => map.set('width', unparsed));
    equal(style.width, 'var(--size,5px)', 'cyclic write is atomic');
    fallback[0] = '6px';
    map.set('width', unparsed);
    equal(style.width, 'var(--size,6px)', 'repaired fallback');
    map.set('width', new CSSUnparsedValue(['var(', '--token', ')']));
    equal(style.width, 'var(--token)', 'reference spanning string fragments');
    const beforeUnparsed = style.cssText;
    for (const property of ['width', '--x']) {
      const pending = new CSSUnparsedValue(['var(--size, 2px)']);
      raises(() => map.set(property, pending, CSS.px(1)));
      equal(style.cssText, beforeUnparsed, 'failed multi-value write preserves ' + property);
    }
    style.setProperty('width', '9px', 'important');
    map.set('width', '11px');
    equal(style.getPropertyPriority('width'), '', 'typed write removes important');
    map.set('margin', '1px 2px');
    const shorthand = map.get('margin');
    equal(shorthand.constructor, CSSStyleValue, 'opaque shorthand');
    map.delete('margin');
    equal(map.has('margin-top'), false, 'delete expands shorthand');
    map.set('margin', shorthand);
    equal(style.margin, '1px 2px', 'opaque round trip');
    for (const keyword of ['initial', 'inherit', 'unset', 'revert', 'revert-layer']) {
      map.set('margin', new CSSKeywordValue(keyword));
      equal(String(map.get('margin')), keyword, 'CSS-wide shorthand');
    }
    style.width = '12px';
    equal(map.get('width').value, 12, 'CSSOM mutation is live');
    map.clear();
    equal(style.cssText, '', 'clear declaration');
    equal(map.size, 0, 'clear size');
    equal([...map].length, 0, 'empty iterator');
    style.setProperty('all', 'initial', 'important');
    const beforeAll = style.cssText;
    raises(() => map.set('all', CSS.px(1)));
    equal(style.cssText, beforeAll, 'failed all write preserves the declaration');
    equal(style.getPropertyPriority('all'), 'important', 'failed all write preserves priority');
    map.set('all', new CSSKeywordValue('inherit'));
    equal(style.getPropertyPriority('all'), '', 'typed all write resets priority');
    equal(style.getPropertyValue('all'), 'inherit', 'all replacement');
    style.cssText = 'all: initial';
    equal(map.has('transition-duration'), false, 'all stays compact');
    equal(map.get('margin'), undefined, 'all does not synthesize margin');
    map.append('transition-duration', CSS.s(1));
    equal(map.get('transition-duration').value, 1, 'append uses declared items');
    map.clear();
    style.cssText = String.raw`--x\ : 1;`;
    equal(map.has('--x '), true, 'escaped custom name');
    equal(String(map.get('--x ')), '1', 'lookup escaped name');
    map.set('--x ', '2');
    equal(String(map.get('--x ')), '2', 'update escaped name');
    map.delete('--x ');
    for (const property of ['width', 'margin', '--x', 'unknown-property']) {
      raises(() => map.append(property));
    }
    map.append('transition-duration');
    equal(map.size, 0, 'empty append');
    raises(() => map.set('width'));
    style.setProperty('transition-duration', 'inherit', 'important');
    map.append('transition-duration');
    equal(style.transitionDuration, 'inherit', 'empty append preserves the existing value');
    equal(style.getPropertyPriority('transition-duration'), 'important', 'empty append preserves priority');
    raises(() => map.append('filter', 'none'));
    equal(map.has('filter'), false, 'none cannot start a filter list');
    map.append('background-image', 'none', 'none');
    equal(style.backgroundImage, 'none, none', 'none is a valid image layer');
    for (const property of ['counter-increment', 'counter-reset', 'counter-set']) {
      map.append(property);
      map.set(property, 'first 4', 'second 5');
      map.append(property, 'last 9');
      equal(style.getPropertyValue(property), 'first 4 second 5 last 9', property);
    }
    map.append('FiLtEr', 'blur(1px)', 'grayscale(1)');
    equal(style.filter, 'blur(1px) grayscale(1)', 'filters use spaces');
    map.append('filter', 'invert(1) opacity(0.5)');
    equal(style.filter, 'blur(1px) grayscale(1) invert(1) opacity(0.5)', 'append a filter list');
    map.set('filter', 'contrast(2)', 'blur(3px)');
    equal(style.filter, 'contrast(2) blur(3px)', 'replace the filter list');
    for (const invalid of ['blur(1px), grayscale(1)', 'inherit', 'var(--x)', 'none']) {
      raises(() => map.append('filter', 'blur(4px)', invalid));
      equal(style.filter, 'contrast(2) blur(3px)', 'invalid append is atomic');
    }
    map.set('filter', 'none');
    raises(() => map.append('filter', 'blur(4px)'));
    equal(style.filter, 'none', 'cannot append to none');
  }
  const el = elements[0], map = el.attributeStyleMap;
  let conversions = 0;
  const input = { toString() { conversions++; return 'width'; } };
  const revoked = Proxy.revocable(map, {}); revoked.revoke();
  for (const fake of [{}, Object.create(map), new Proxy(map, {}), revoked.proxy]) {
    raises(() => StylePropertyMap.prototype.set.call(fake, input, input));
    raises(() => StylePropertyMapReadOnly.prototype.get.call(fake, input));
  }
  equal(conversions, 0, 'brand before conversions');
  const order = [];
  raises(() => map.set({toString() {order.push('property'); return 'invalid-property';}}, {toString() {order.push('a'); return '1px';}}, {toString() {order.push('b'); return '2px';}}));
  equal(order.join('|'), 'property|a|b', 'convert all union values before validation');
  const marker = {};
  try { map.set('width', {toString() {throw marker;}}); throw new Error('missing conversion exception'); }
  catch (e) { equal(e, marker, 'conversion exception identity'); }
  map.set('width', CSS.percent(12.5));
  try { map.set({toString() {throw marker;}}, CSS.percent(1)); throw new Error('missing property exception'); }
  catch (e) { equal(e, marker, 'property conversion exception identity'); }
  equal(map.get('width').unit, 'percent', 'failed conversion preserves unit');
  equal(map.get('width').value, 12.5, 'failed conversion preserves value');
  raises(() => other.StylePropertyMap.prototype.set.call({}, 'width', '1px'), other.TypeError);
  raises(() => other.StylePropertyMap.prototype.set.call(map, 'width', '1s'), other.TypeError);
  const foreign = other.document.createElement('div');
  foreign.attributeStyleMap.set('width', '2px');
  equal(Object.getPrototypeOf(foreign.attributeStyleMap), other.StylePropertyMap.prototype, 'foreign owner map');
  equal(Object.getPrototypeOf(foreign.attributeStyleMap.get('width')), other.CSSUnitValue.prototype, 'foreign returned value');
  const freshLocal = document.createElement('div');
  const foreignGetter = Object.getOwnPropertyDescriptor(other.HTMLElement.prototype, 'attributeStyleMap').get;
  equal(Object.getPrototypeOf(foreignGetter.call(freshLocal)), StylePropertyMap.prototype, 'borrowed getter owner realm');
  foreign.attributeStyleMap.set('width', '2px');
  equal(Object.getPrototypeOf(StylePropertyMapReadOnly.prototype.get.call(foreign.attributeStyleMap, 'width')), other.CSSUnitValue.prototype, 'borrowed method owner value realm');
  const freshSheet = new CSSStyleSheet(); freshSheet.replaceSync('p { width: 1px; }');
  const foreignRuleGetter = Object.getOwnPropertyDescriptor(other.CSSStyleRule.prototype, 'styleMap').get;
  equal(Object.getPrototypeOf(foreignRuleGetter.call(freshSheet.cssRules[0])), StylePropertyMap.prototype, 'borrowed rule getter owner realm');
  foreign.style.width = 'calc(1px + 2em)';
  const sum = StylePropertyMapReadOnly.prototype.get.call(foreign.attributeStyleMap, 'width');
  equal(Object.getPrototypeOf(sum), other.CSSMathSum.prototype, 'borrowed calculation realm');
  equal(Object.getPrototypeOf(sum.values), other.CSSNumericArray.prototype, 'operand array realm');
  equal(Object.getPrototypeOf(sum.values[0]), other.CSSUnitValue.prototype, 'operand realm');
  const terms = value => Array.from(value.values, term => term.value + term.unit).sort().join(',');
  equal(terms(sum), '1px,2em', 'declared calculation terms');
  sum.values[0].value = 99;
  equal(terms(foreign.attributeStyleMap.get('width')), '1px,2em', 'independent calculation snapshot');
  const NativeMap = StylePropertyMap, NativeUnit = CSSUnitValue;
  try {
    globalThis.StylePropertyMap = globalThis.CSSUnitValue = function() {throw marker;};
    const fresh = document.createElement('div').attributeStyleMap;
    fresh.set('width', '3px');
    equal(Object.getPrototypeOf(fresh), NativeMap.prototype, 'native map constructor');
    equal(Object.getPrototypeOf(fresh.get('width')), NativeUnit.prototype, 'native reification');
  } finally { globalThis.StylePropertyMap = NativeMap; globalThis.CSSUnitValue = NativeUnit; }
  el.style.cssText = 'width: 1px; height: 2px;';
  const iterator = map.keys();
  map.set('opacity', '.5');
  equal([...iterator].join('|'), 'width|height', 'iterator snapshot');
  const receiver = {};
  let visited = 0;
  map.forEach(function(values, key, source) {
    equal(this, receiver, 'forEach thisArg'); equal(source, map, 'forEach map');
    equal(Array.isArray(values), true, 'forEach sequence'); equal(typeof key, 'string', 'forEach key'); visited++;
  }, receiver);
  equal(visited, 3, 'forEach count');
  const records = new MutationObserver(() => {}); records.observe(el, {attributes: true, attributeOldValue: true});
  const old = el.getAttribute('style');
  map.set('width', '4px');
  const changes = records.takeRecords(); records.disconnect();
  equal(changes.length, 1, 'one attribute mutation'); equal(changes[0].oldValue, old, 'attribute old value');
  equal(String(new CSSKeywordValue('1px')), '\\31 px', 'identifier serialization');

  // Specified and computed maps can expose different objects for the same declaration.
  const node = document.body.appendChild(document.createElement('div'));
  const declared = node.attributeStyleMap;
  const computed = node.computedStyleMap();
  const target = document.createElement('div');
  const dest = target.attributeStyleMap;
  node.style.cssText = 'color: rgb(1 2 3); border-top-color: currentColor; column-rule: 2px solid green; transition-property: width';
  equal(declared.get('border-top-color').value, 'currentcolor', 'specified border color');
  const border = computed.get('border-top-color');
  equal(border.constructor, CSSStyleValue, 'computed color type');
  equal(String(border), 'rgb(1, 2, 3)', 'computed border color');
  node.style.color = 'blue';
  declared.set('border-top-color', border);
  equal(node.style.borderTopColor, 'rgb(1, 2, 3)', 'color snapshot survives a foreground change');
  equal(declared.get('transition-property').constructor, CSSStyleValue, 'specified transition');
  equal(computed.get('transition-property').value, 'width', 'computed transition');
  const ruleWidth = declared.get('column-rule-width');
  equal(ruleWidth.constructor, CSSStyleValue, 'shorthand column rule width');
  equal(String(ruleWidth), '2px', 'shorthand column rule text');
  declared.set('column-rule-width', CSS.px(2));
  equal(declared.get('column-rule-width').value, 2, 'specified column rule');
  equal(computed.get('column-rule-width').constructor, CSSStyleValue, 'computed column rule');
  declared.set('shape-image-threshold', CSS.number(0.25));
  raises(() => declared.set('shape-image-threshold', CSS.percent(50)));
  equal(declared.get('shape-image-threshold').value, 0.25, 'invalid threshold is atomic');

  for (const [name, value] of [
    ['writing-mode', 'sideways-lr'], ['break-after', 'recto'], ['font-variant-caps', 'all-small-caps'],
    ['touch-action', 'pan-down'], ['pointer-events', 'bounding-box'], ['display', 'math']
  ]) {
    declared.set(name, new CSSKeywordValue(value));
    equal(declared.get(name).value, value, name);
  }
  node.style.removeProperty('writing-mode');
  equal(getComputedStyle(node).display, 'inline', 'HTML math fallback');
  node.style.touchAction = 'pan-right pan-left';
  equal(declared.get('touch-action').value, 'pan-down', 'invalid pan combination');

  document.body.attributeStyleMap.set('speak', new CSSKeywordValue('never'));
  equal(computed.get('speak').value, 'never', 'inherited speech');
  node.style.speak = 'always';
  equal(computed.get('speak').value, 'always', 'local speech');
  declared.delete('speak');
  equal(computed.get('speak').value, 'never', 'speech after deletion');

  node.style.cssText = 'font-size: 12px';
  declared.set('column-height', CSS.em(2));
  equal(declared.get('column-height').unit, 'em', 'specified column height');
  equal(String(computed.get('column-height')), '24px', 'computed column height');
  node.style.columns = '2 / 10px';
  equal(declared.get('column-height').value, 10, 'columns slash');
  declared.set('column-wrap', new CSSKeywordValue('wrap'));
  node.style.columns = '3';
  for (const name of ['column-height', 'column-wrap']) equal(declared.get(name).value, 'auto', name + ' reset');

  declared.set('border-image-repeat', new CSSKeywordValue('round'));
  equal(declared.get('border-image-repeat').value, 'round', 'repeat keyword');
  equal(computed.get('border-image-repeat').constructor, CSSStyleValue, 'computed repeat pair');
  node.style.borderImageRepeat = 'round';
  equal(declared.get('border-image-repeat').constructor, CSSStyleValue, 'same text clears keyword origin');
  equal(String(declared.get('border-image-repeat')), 'round', 'repeat text');
  declared.set('border-image-repeat', 'round space');
  equal(String(declared.get('border-image-repeat')), 'round space', 'repeat pair');

  declared.set('vertical-align', CSS.px(1.00000000001));
  equal(declared.get('vertical-align').value, 1.00000000001, 'shift precision');
  declared.set('vertical-align', CSS.percent(25));
  equal(computed.get('vertical-align').unit, 'percent', 'computed shift');
  node.style.baselineShift = 'super';
  equal(declared.get('vertical-align').value, 'super', 'shift after longhand mutation');
  declared.set('vertical-align', 'middle 3px');
  equal(declared.get('vertical-align').constructor, CSSStyleValue, 'compound alignment');
  equal(String(declared.get('vertical-align')), 'middle 3px', 'alignment text');

  for (const value of ['repeat(3, 80px) / auto-flow', 'auto-flow dense / repeat(auto-fit, 20px)']) {
    declared.set('grid', value);
    equal(declared.has('grid'), true, 'grid shorthand present');
    dest.set('grid', declared.get('grid'));
    equal(String(dest.get('grid')), value, 'grid writeback');
  }
  dest.set('grid-template-rows', '1px');
  equal(dest.has('grid'), false, 'conflicting template axis');
  for (const name of ['filter', 'backdrop-filter']) {
    declared.set(name, CSSStyleValue.parse(name, 'url(filters.svg#fx) blur(2px)'));
    const text = String(declared.get(name));
    equal(text.includes('filters.svg#fx') && text.endsWith(' blur(2px)'), true, name + ' list');
    equal(CSS.supports(name, 'url(a), blur(2px)'), false, name + ' separator');
  }

  node.style.zoom = '50%';
  const zoom = computed.get('zoom');
  equal(zoom.constructor, CSSStyleValue, 'computed zoom is a property snapshot');
  declared.delete('zoom');
  dest.set('zoom', zoom);
  equal(target.style.zoom, '0.5', 'computed zoom writeback');
  raises(() => dest.set('zoom', CSS.number(1)));

  equal(CSS.supports('grid-auto-rows', '-0fr'), true, 'signed zero flexible track');
  equal(CSS.supports('grid-auto-rows', '-1e-46fr'), false, 'negative flexible track underflow');

  const term = CSS.px(5);
  declared.set('width', new CSSMathSum(term, CSS.percent(10)));
  term.value = 42;
  const snapshotSum = declared.get('width');
  equal(snapshotSum.values[0].value, 5, 'math input is a snapshot');
  snapshotSum.values[0].value = 17;
  equal(declared.get('width').values[0].value, 5, 'fresh math operands on each read');

  node.style.textIndent = 'each-line 5em hanging';
  const indent = declared.get('text-indent');
  equal(indent.constructor, CSSStyleValue, 'specified indent');
  equal(String(indent), '5em hanging each-line', 'indent flags');
  dest.set('text-indent', indent);
  equal(target.style.textIndent, node.style.textIndent, 'indent writeback');
  equal(computed.get('text-indent').constructor, CSSStyleValue, 'computed indent');
  declared.set('text-indent', CSS.px(5));
  equal(declared.get('text-indent').value, 5, 'scalar indent');
  return true;
})()
