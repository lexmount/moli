(() => {
  'use strict';
  const equal = (actual, expected, label) => {
    if (!Object.is(actual, expected)) throw new Error(`${label}: ${actual} !== ${expected}`);
  };
  const throws = (callback, constructor, label) => {
    try { callback(); } catch (error) {
      if (error instanceof constructor) return;
      throw new Error(`${label}: wrong exception ${error}`);
    }
    throw new Error(`${label}: did not throw`);
  };
  for (const [source, expected, magnitude, unit] of [
    ['+01.2300e+2px', '123px', 123, 'px'],
    ['1e2em', '100em', 100, 'em'],
    ['1p\\78', '1px', 1, 'px'],
  ]) {
    const dimension = String(CSSStyleValue.parse('width', source));
    equal(dimension, expected, 'serialized dimension ' + source);
    const reparsed = CSSStyleValue.parse('width', dimension);
    equal(reparsed.unit, unit, 'reparsed unit ' + source);
    equal(reparsed.value, magnitude, 'reparsed magnitude ' + source);
  }
  const {parse, parseAll} = CSSStyleValue;
  const stringify = CSSStyleValue.prototype.toString;
  const color = parse('color', 'red');
  const length = CSS.px(4);
  for (const [item, expected] of [
    [color, 'red'], [length, '4px'], [parse('display', 'block'), 'block'],
    [parse('background-image', 'url(pic.png)'), 'url("pic.png")'],
    [parse('width', 'calc(100% - 4px)'), 'calc(100% - 4px)'],
    [parse('width', 'var(--w)'), 'var(--w)'],
    [parse('transform', 'translateX(2px)'), 'translate(2px, 0px)'],
  ]) {
    equal(stringify.call(item), expected, 'base stringifier on ' + item.constructor.name);
  }
  for (const fake of [Object.create(color), new Proxy(color, {})]) {
    throws(() => stringify.call(fake), TypeError, 'unbranded style value');
  }
  Object.setPrototypeOf(color, CSSUnitValue.prototype);
  Object.setPrototypeOf(length, CSSStyleValue.prototype);
  equal(stringify.call(color), 'red', 'opaque value with changed prototype');
  equal(stringify.call(length), '4px', 'unit with changed prototype');
  for (const name of ['parse', 'parseAll']) {
    const descriptor = Object.getOwnPropertyDescriptor(CSSStyleValue, name);
    equal(descriptor.writable && descriptor.enumerable && descriptor.configurable, true, name + ' descriptor');
    equal(descriptor.value.length, 2, name + ' arity');
    equal(descriptor.value.name, name, name + ' function name');
    throws(() => new descriptor.value('width', '1px'), TypeError, name + ' not a constructor');
    throws(() => descriptor.value('width'), TypeError, name + ' missing argument');
    throws(() => descriptor.value(Symbol(), '1px'), TypeError, name + ' property conversion');
    throws(() => descriptor.value('width', Symbol()), TypeError, name + ' value conversion');
  }
  for (const [property, text] of [
    ['', '1px'], ['bad-property', '1px'], [' width', '1px'], ['width ', '1px'],
    ['cssFloat', 'left'], ['backgroundColor', 'red'], ['--', 'red'],
    ['width', '1deg'], ['width', '1px !important'], ['width', '1px;'],
    ['margin', '1px; color: red'], ['display', 'block inline grid'],
    ['font', 'caption !important'], ['font', 'caption, menu'], ['font', '"caption"'],
    ['--custom', ''], ['--custom', ' '], ['--custom', '/**/'],
    ['--custom', 'a;b'], ['--custom', '!important'], ['--custom', ')'],
    ['width', 'var({--x} extra)']
  ]) {
    throws(() => parse(property, text), TypeError, `${property}: ${text}`);
    throws(() => parseAll(property, text), TypeError, `parseAll ${property}: ${text}`);
  }
  const sentinel = new Error('sentinel');
  let order = '';
  try {
    parse({toString() { order += 'p'; return 'bad-property'; }},
          {toString() { order += 'v'; throw sentinel; }});
    throw new Error('expected conversion exception');
  } catch (error) { equal(error, sentinel, 'conversion exception identity'); }
  equal(order, 'pv', 'both arguments converted before grammar validation');
  order = '';
  try {
    parse({toString() { order += 'p'; throw sentinel; }},
          {toString() { order += 'v'; return '1px'; }});
  } catch (error) { equal(error, sentinel, 'property exception identity'); }
  equal(order, 'p', 'property conversion failure short-circuits');

  for (const [property, text, value, unit] of [
    ['WiDtH', '10PX', 10, 'px'], ['width', '0', 0, 'px'],
    ['width', '25%', 25, 'percent'], ['line-height', '2', 2, 'number'],
    ['opacity', '25%', 0.25, 'number'], ['transition-duration', '2s', 2, 's'],
    ['order', '-0', -0, 'number'], ['opacity', '3.1%', 0.031, 'number'],
    ['background-size', '2.111111111111111px auto', 2.111111111111111, 'px'],
    ['width', '3.14px', 3.14, 'px'], ['width', '3.14%', 3.14, 'percent'],
    ['width', '0.123456789123456789px', 0.123456789123456789, 'px'],
    ['line-height', '3.14', 3.14, 'number'], ['opacity', '3.14%', 3.14 * 0.01, 'number'],
    ['width', '/*comment*/1.2345e-2em/**/', 0.012345, 'em'],
    ['width', '.314e1p\\78', 3.14, 'px'], ['width', '1em', 1, 'em']
  ]) {
    const result = parse.call(null, property, text);
    equal(Object.getPrototypeOf(result), CSSUnitValue.prototype, property + ' numeric prototype');
    equal(result.value, value, property + ' numeric value');
    equal(result.unit, unit, property + ' numeric unit');
    equal(result instanceof CSSStyleValue, true, 'numeric inheritance');
  }
  const keyword = parse('width', 'AuTo');
  equal(Object.getPrototypeOf(keyword), CSSKeywordValue.prototype, 'keyword prototype');
  equal(keyword.value, 'auto', 'keyword normalization');
  for (const [property, text] of [['color', 'red'], ['margin', '1px'], ['font-family', 'Arial, serif']]) {
    const result = parse(property, text);
    equal(Object.getPrototypeOf(result), CSSStyleValue.prototype, 'opaque property type');
    equal(String(result), text, 'opaque serialization');
    equal(parseAll(property, text).length, 1, 'opaque property remains one value');
  }
  const map = document.createElement('div').attributeStyleMap;
  for (const value of [parse('-WEBKIT-BORDER-RADIUS', '3px'),
                       ...parseAll('BORDER-RADIUS', '3px')]) {
    map.set('border-radius', value);
    equal(String(map.get('-webkit-border-radius')), '3px', 'parsed alias shares the canonical property');
    throws(() => map.set('padding', value), TypeError, 'opaque association stays property-specific');
  }
  for (const text of ['caption', 'icon', 'menu', 'message-box', 'small-caption', 'status-bar']) {
    const result = parse('font', text.toUpperCase());
    equal(Object.getPrototypeOf(result), CSSStyleValue.prototype, 'system font type');
    equal(String(result), text, 'system font serialization');
    equal(parseAll('font', text).map(String).join('|'), text, 'one system font value');
  }
  equal(String(parse('font', '/* font */ c\\61 ption/**/')), 'caption', 'escaped system font');
  const durations = parseAll('transition-duration', '1s, 2s, 3s');
  equal(Array.isArray(durations), true, 'parseAll sequence is array');
  equal(durations.map(String).join('|'), '1s|2s|3s', 'property-specific list');
  equal(parseAll('transition-duration', '3.14s, 2.718s').map(v => v.value).join('|'), '3.14|2.718', 'list precision');
  equal(String(parse('transition-duration', '1s, 2s')), '1s', 'parse returns first list item');
  const raw = parse('--a b', '  a /*comment*/b  ');
  equal(Object.getPrototypeOf(raw), CSSUnparsedValue.prototype, 'custom property native type');
  equal(raw.length, 1, 'custom property token fragment');
  equal(raw[0], 'a b', 'comments removed and whitespace retained');
  raw[0] = 'changed'; raw[1] = ' suffix';
  equal(Array.from(raw).join(''), 'changed suffix', 'parsed value indexed handlers');
  const ref = parse('width', 'VAR(--A, var(--B))')[0];
  equal(Object.getPrototypeOf(ref), CSSVariableReferenceValue.prototype, 'native reference');
  equal(ref.variable, '--A', 'case-sensitive variable');
  equal(ref.fallback[0], ' ', 'fallback whitespace');
  equal(ref.fallback[1].variable, '--B', 'nested reference');
  equal(ref.fallback[1].fallback, null, 'absent fallback');
  equal(String(parse('width', 'var(--a')), 'var(--a)', 'CSS EOF recovery');
  const unresolved = parse('width', 'var(ordinary)');
  equal(Object.getPrototypeOf(unresolved), CSSUnparsedValue.prototype, 'unresolved var() type');
  equal(unresolved[0], 'var(ordinary)', 'unresolved var() name');
  equal(parseAll('width', 'var(ordinary)').map(String).join('|'), 'var(ordinary)',
        'parseAll preserves an unresolved var() name');
  equal(String(parse('width', 'var(var(--name), {10px})')), 'var(var(--name), {10px})',
        'nested var() name serialization');

  const other = document.getElementById('child').contentWindow;
  const foreignParse = other.CSSStyleValue.parse;
  const foreign = foreignParse('width', 'var(--cross, 1px)');
  equal(Object.getPrototypeOf(foreign), other.CSSUnparsedValue.prototype, 'callee realm return value');
  equal(Object.getPrototypeOf(foreign[0]), other.CSSVariableReferenceValue.prototype, 'callee realm reference');
  equal(Object.getPrototypeOf(foreign[0].fallback), other.CSSUnparsedValue.prototype, 'callee realm fallback');
  const foreignDurations = other.CSSStyleValue.parseAll('transition-duration', '1s, 2ms');
  equal(Object.getPrototypeOf(foreignDurations), other.Array.prototype, 'callee realm array');
  equal(Object.getPrototypeOf(foreignDurations[1]), other.CSSUnitValue.prototype, 'callee realm list item');
  const readUnit = Object.getOwnPropertyDescriptor(CSSUnitValue.prototype, 'unit').get;
  equal(readUnit.call(foreignDurations[0]), 's', 'first cross-realm unit brand');
  equal(readUnit.call(foreignDurations[1]), 'ms', 'second cross-realm unit brand');
  const localDurations = parseAll('transition-duration', '1s, 2ms');
  foreignDurations[0].value = 9;
  equal(localDurations[0].value, 1, 'units are independent across realms');
  equal(Object.getPrototypeOf(localDurations[0]), CSSUnitValue.prototype, 'return to caller realm');
  equal(foreignParse('transition-duration', '1s').value, 1, 'fresh units in a revisited realm');
  throws(() => foreignParse('width', 'invalid'), other.TypeError, 'callee realm parse error');
  throws(() => foreignParse('width', Symbol()), other.TypeError, 'callee realm conversion error');
  equal(CSSStyleValue.prototype.toString.call(foreign), 'var(--cross, 1px)', 'cross-realm brand');

  const saved = [CSSStyleValue, CSSUnitValue, CSSKeywordValue, CSSUnparsedValue, CSSVariableReferenceValue];
  const arrayIndex = Object.getOwnPropertyDescriptor(Array.prototype, '0');
  const savedIterator = Array.prototype[Symbol.iterator];
  try {
    const poison = function() { throw new Error('author constructor or iterator'); };
    globalThis.CSSStyleValue = globalThis.CSSUnitValue = globalThis.CSSKeywordValue = poison;
    globalThis.CSSUnparsedValue = globalThis.CSSVariableReferenceValue = poison;
    Object.defineProperty(Array.prototype, '0', {set: poison, configurable:true});
    Array.prototype[Symbol.iterator] = poison;
    equal(Object.getPrototypeOf(parse('width', '1px')), saved[1].prototype, 'native numeric factory');
    equal(Object.getPrototypeOf(parse('width', 'auto')), saved[2].prototype, 'native keyword factory');
    const safe = parse('--safe', 'var(--x,1px)');
    equal(Object.getPrototypeOf(safe), saved[3].prototype, 'native unparsed factory');
    equal(Object.getPrototypeOf(safe[0]), saved[4].prototype, 'native reference factory');
    equal(safe[0].fallback[0], '1px', 'private fallback elements');
    equal(parseAll('width', '1px')[0].value, 1, 'native result sequence');
  } finally {
    Array.prototype[Symbol.iterator] = savedIterator;
    if (arrayIndex) Object.defineProperty(Array.prototype, '0', arrayIndex);
    else delete Array.prototype[0];
    [globalThis.CSSStyleValue, globalThis.CSSUnitValue, globalThis.CSSKeywordValue,
     globalThis.CSSUnparsedValue, globalThis.CSSVariableReferenceValue] = saved;
  }
  return true;
})()
