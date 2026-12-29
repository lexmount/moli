(() => {
  function assert(ok, message) { if (!ok) throw new Error(message); }
  function throws(name, operation) {
    try { operation(); } catch (error) {
      assert(error.name === name, 'expected ' + name + ', got ' + error.name);
      return;
    }
    throw new Error('expected ' + name);
  }

  const r = new CSSMathSum(CSS.percent(10), CSS.percent(20));
  const rgb = new CSSRGB(r, 0.5, CSS.number(255), 0.25);
  assert(rgb instanceof CSSColorValue && rgb instanceof CSSStyleValue, 'color inheritance');
  assert(rgb.r === r && rgb.g.value === 50 && rgb.alpha.value === 25, 'RGB components');
  throws('SyntaxError', () => { rgb.r = CSS.px(1); });
  assert(rgb.r === r, 'invalid write preserves the component');
  const element = document.createElement('div');
  element.attributeStyleMap.set('color', rgb);
  assert(element.style.color !== '', 'typed color declaration');
  const live = new CSSRGB(0, 0, 0);
  const green = Object.getOwnPropertyDescriptor(CSSRGB.prototype, 'g');
  Object.setPrototypeOf(live, CSSHSL.prototype);
  green.set.call(live, CSS.number(64));
  assert(green.get.call(live).value === 64, 'native type selects the component grammar');
  throws('TypeError', () => green.set.call(new CSSHSL(10, 0, 0), CSS.number(32)));
  element.attributeStyleMap.set('border', live);
  assert(element.style.borderTopColor === 'rgb(0, 64, 0)' &&
         element.style.borderTopWidth === 'medium', 'shorthand preserves specified defaults');
  element.attributeStyleMap.set('background', live);
  assert(element.style.backgroundPosition === '0% 0%', 'single color resets background position');
  const missing = new CSSKeywordValue('none');
  rgb.r = missing;
  assert(rgb.r === missing && rgb.toString().startsWith('rgb(none'), 'missing component');

  const hsl = CSSColorValue.parse('hsl(195, 100%, 50%)');
  assert(hsl instanceof CSSHSL && hsl.h.unit === 'deg' && hsl.h.value === 195, 'HSL parsing');
  assert(CSSColorValue.parse('#00bfff').b.value === 255, 'RGB parsing');
  throws('SyntaxError', () => CSSColorValue.parse('initial'));
  throws('TypeError', () => new CSSHSL(CSS.px(1), 0.5, 0.5));

  const color = CSSColorValue.parse('color(display-p3 0 0.5 1 / 0.25)');
  assert(color instanceof CSSColor && color.colorSpace.value === 'display-p3', 'predefined space');
  const channels = color.channels;
  assert(Array.isArray(channels) && channels.length === 3 && channels[1].value === 50, 'channels');
  throws('SyntaxError', () => channels.push(CSS.px(2)));
  assert(channels.length === 3 && !Reflect.set(channels, '5', 1), 'dense channels');
  assert(!Reflect.deleteProperty(channels, '0') && !Reflect.set(channels, 'length', 4), 'no holes');
  color.channels = [0.4, CSS.percent(50), 'none'];
  assert(color.channels === channels && channels[0].value === 40 && channels[2].value === 'none',
         'replace contents of the same array');
  Object.defineProperty(channels, '1', { value: 0.3 });
  assert(channels[1].value === 30 && CSSStyleValue.prototype.toString.call(color) ===
         'color(display-p3 40% 30% none / 25%)', 'native serialization after mutation');
  Object.defineProperty(channels, 'label', {
    get() { return this.marker; },
    set(value) { this.marker = value; },
  });
  const derived = Object.create(channels);
  derived.label = 'derived array';
  assert(derived.label === 'derived array' && channels.label === undefined,
         'ordinary property access preserves the receiver');
  assert(!Reflect.preventExtensions(channels), 'the channel list stays extensible');
  channels['01'] = 'ordinary';
  channels[4294967295] = 'also ordinary';
  assert(channels.length === 3 && channels['01'] === 'ordinary' &&
         channels[4294967295] === 'also ordinary', 'canonical array indices only');
  throws('RangeError', () => { channels.length = 1.5; });
  throws('TypeError', () => { color.channels = [0.1, Symbol()]; });
  assert(channels[0].value === 40 && channels.length === 3, 'convert the sequence before clearing');
  throws('SyntaxError', () => { color.channels = [0.25, CSS.px(2)]; });
  assert(channels.length === 1 && channels[0].value === 25, 'rectify in order after clearing');
  assert(!Reflect.set(channels, '1', { toString() { channels.length = 0; return 'none'; } }),
         'reentrant conversion cannot leave holes');
  assert(channels.length === 0 && !(1 in channels), 'no inherited or missing entries');

  const relative = CSSColorValue.parse('rgb(from red calc(r / 2) g b)');
  assert(relative instanceof CSSRGB && relative.r.value === 127.5, 'relative rgb');
  assert(CSSColorValue.parse('color(srgb 1 0 0)') instanceof CSSColor, 'predefined srgb');
  const unresolved = CSSColorValue.parse('rgb(from currentColor r g b)');
  element.attributeStyleMap.set('color', unresolved);
  assert(element.style.color === String(unresolved), 'unresolved origin survives write-back');
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('div {}');
  const rule = sheet.cssRules[0];
  document.body.append(element);
  for (const text of [
    'rgb(calc(100% * 10 / 100) 0 0)',
    'rgb(calc(90% / 3) 0 0)',
    'rgb(calc(1e-40 / 1e-40 * 100) 0 0)',
    'rgb(calc(1e8 - 1 + 3 + 3 - 1e8) 0 0)',
    'rgb(calc(8.82353% + 0%) 0 0)',
    'hwb(60 calc(10) 0%)',
    'hwb(60 min(10, 20) 0%)',
    'hsl(90 calc(30 * 2) 50%)',
    'lab(50 calc(90% - 0.25%) 40)',
    'color(srgb 1e40% 0 0)',
    'color(srgb calc(1e40% / 1e38 / 2) 0 0)',
    'oklch(.5 calc(2e38) 90)',
    'oklch(.5 2e38 90)',
    'lch(50 calc(1e-42 / 180 * 255) 90)',
    'lab(50 1e-42% 0)',
    'hsl(60 0% 8.82353)',
    'lab(50 92.09% 0)',
    'oklab(.5 22.57571% 0)',
    'oklch(.5 calc(0.33798545) 60)',
  ]) {
    const value = CSSColorValue.parse(text);
    element.style.color = '';
    element.style.color = text;
    const expected = element.style.color;
    assert(expected !== '', 'valid CSS ' + text);
    const computed = getComputedStyle(element).color;
    for (const [map, style] of [[element.attributeStyleMap, element.style], [rule.styleMap, rule.style]]) {
      style.color = '';
      map.set('color', value);
      assert(style.color === expected, 'unobserved channel ' + text);
    }
    String(value);
    element.style.color = '';
    element.attributeStyleMap.set('color', value);
    assert(element.style.color === expected && getComputedStyle(element).color === computed,
           'observed channel ' + text);
  }
  const partial = CSSColorValue.parse('rgb(calc(5 + 10) 20 30)');
  const blue = partial.b;
  blue.value = 90;
  element.attributeStyleMap.set('color', partial);
  assert(element.style.color === 'rgb(15, 20, 90)', 'a non-leading edit precedes the first write');
  partial.r.values[0].value = 35;
  assert(element.style.color === 'rgb(15, 20, 90)' && partial.b === blue, 'first write is independent');
  rule.styleMap.set('color', partial);
  assert(rule.style.color === 'rgb(45, 20, 90)', 'subsequent edits preserve the other fields');

  const two = CSSColorValue.parse('rgb(calc(5 + 10) calc(3 + 4) 30)');
  const replacement = CSS.number(13);
  two.g = replacement;
  two.b.value = 60;
  two.alpha = CSS.percent(50);
  assert(String(two).includes('13 60 / 50%') && two.g === replacement, 'serialize partially observed fields');
  element.attributeStyleMap.set('color', two);
  assert(element.style.color === 'rgba(15, 13, 60, 0.5)', 'replaced expression is never restored');

  const white = CSSColorValue.parse('hwb(60 calc(5 + 5) 0%)');
  white.w.values[0].values[0].value = 15;
  element.attributeStyleMap.set('color', white);
  assert(element.style.color === 'rgb(255, 255, 51)', 'editing a projected sum');
  white.w.values[1].value = 0.5;
  element.attributeStyleMap.set('color', white);
  rule.style.color = 'hwb(60 calc(20 * .5%) 0%)';
  assert(element.style.color === rule.style.color, 'editing the conversion factor');
  white.w.values[1].value = 1;
  element.attributeStyleMap.set('color', white);
  assert(element.style.color === 'rgb(255, 255, 51)', 'restoring the conversion factor');
  white.w = new CSSMathProduct(CSS.number(10), CSS.percent(1));
  rule.style.color = 'hwb(60 calc(10 * 1%) 0%)';
  element.attributeStyleMap.set('color', white);
  assert(element.style.color === rule.style.color, 'an authored product keeps both operands');

  const ok = CSSColorValue.parse('oklch(.5 .1 90)');
  ok.c.value = 20;
  rule.style.color = 'oklch(.5 20% 90)';
  element.attributeStyleMap.set('color', ok);
  assert(element.style.color === rule.style.color, 'editing projected chroma');
  const computedChroma = getComputedStyle(element).color;
  ok.c = CSSColorValue.parse('lch(50 calc(15 + 15) 90)').c;
  element.attributeStyleMap.set('color', ok);
  rule.style.color = 'oklch(.5 calc(20%) 90)';
  assert(element.style.color === rule.style.color && getComputedStyle(element).color === computedChroma,
         'using chroma in a different reference range preserves the calculation');
  const axes = CSSColorValue.parse('lab(50 .3% .7%)');
  assert(axes.a.value === .375 && axes.b.value === .875, 'Lab axes retain JS precision');

  const parsed = CSSColorValue.parse('rgb(10% 127.49999 calc(20 + 10) / .25)');
  assert(parsed.r.unit === 'percent' && parsed.r.value === 10, 'percentage channel');
  assert(parsed.g.unit === 'number' && parsed.g.value === 127.49999, 'fractional channel');
  const sum = parsed.b;
  assert(sum instanceof CSSMathSum && sum.values.length === 2 &&
         sum.values[0].value === 20 && sum.values[1].value === 10, 'authored operands');
  assert(parsed.alpha.unit === 'percent' && parsed.alpha.value === 25, 'normalized alpha');
  const turn = CSSColorValue.parse('hsl(.25turn 50% 40%)').h;
  assert(turn.unit === 'turn' && turn.value === .25, 'angle unit');
  for (const [text, key] of [
    ['hsl(calc(10 + 20) 50% 40%)', 'h'],
    ['rgb(10% 0 1 / calc(.1 + .2))', 'alpha'],
    ['lab(50% calc(5% + 5%) 0)', 'a'],
    ['lch(15 calc(11 + 4) 90)', 'c'],
    ['color(display-p3 calc(.1 + .2) 0 0)', 0],
  ]) {
    const color = CSSColorValue.parse(text);
    const target = key === 0 ? color.channels : color;
    const component = target[key];
    target[key] = component;
    assert(target[key] === component && component instanceof CSSMathValue, 'valid channel type ' + text);
    element.style.color = text;
    const expected = element.style.color;
    element.style.color = '';
    element.attributeStyleMap.set('color', color);
    assert(element.style.color === expected && expected !== '', 'channel conversion ' + text);
  }
  const p3 = CSSColorValue.parse('color(display-p3 calc(.1 + .2) 0 0 / calc(.3 + .1))');
  const redChannel = p3.channels[0];
  assert(redChannel instanceof CSSMathProduct && redChannel.values[1].value === 100 &&
         redChannel.values[1].unit === 'percent', 'fraction exposed as an editable percentage');
  redChannel.values[0].values[0].value = .2;
  element.attributeStyleMap.set('color', p3);
  rule.style.color = 'color(display-p3 calc(.2 + .2) 0 0 / calc(.3 + .1))';
  assert(element.style.color === rule.style.color, 'fractional channels retain their source units');
  redChannel.values[1].value = 50;
  element.attributeStyleMap.set('color', p3);
  rule.style.color = 'color(display-p3 calc(20%) 0 0 / calc(.3 + .1))';
  assert(element.style.color === rule.style.color, 'editing the percentage factor changes the unit');
  const convertedHue = CSSColorValue.parse('hsl(calc(10 + 20) 50% 40%)');
  convertedHue.h.values[0].values[0].value = 40;
  element.attributeStyleMap.set('color', convertedHue);
  assert(element.style.color === 'rgb(153, 153, 51)', 'converted hue retains live operands');
  const repeated = CSSColorValue.parse('rgb(10 10 10 / 10%)');
  const fresh = CSSColorValue.parse('rgb(10 10 10 / 10%)');
  const repeatedUnits = [repeated.r, repeated.g, repeated.b, repeated.alpha, fresh.r];
  assert(new Set(repeatedUnits).size === repeatedUnits.length, 'color units are independently mutable');
  repeated.g.value = 20;
  assert(repeatedUnits.map(v => v.value).join() === '10,20,10,10,10', 'editing a single channel');
  assert(repeatedUnits.map(v => v.unit).join() === 'number,number,number,percent,number', 'channel units');
  const missingRgb = CSSColorValue.parse('rgb(none 0% 0%)');
  assert(missingRgb.r.value === 'none' && missingRgb.alpha.value === 100, 'omitted alpha');
  throws('SyntaxError', () => CSSColorValue.parse('rgb(10%, 0, 0)'));
  throws('SyntaxError', () => CSSColorValue.parse('rgb(10% 0 0) red'));
  const source = 'rgb(127.49999 0 0)';
  const fractional = CSSColorValue.parse(source);
  fractional.r.value += .4;
  for (const [map, style] of [[element.attributeStyleMap, element.style], [rule.styleMap, rule.style]]) {
    parsed.g.value = 127.49999;
    sum.values[0].value = 20;
    map.set('color', parsed);
    parsed.g.value += .4;
    sum.values[0].value = 25;
    assert(style.color === 'rgba(26, 127, 30, 0.25)', 'a write snapshots every channel');
    map.set('color', parsed);
    assert(style.color === 'rgba(26, 128, 35, 0.25)', 'a later write sees edits to math leaves');
    map.set('color', fractional);
    assert(style.color === 'rgb(128, 0, 0)', 'edits start from the parsed double');
    style.color = source;
    assert(style.color === 'rgb(127, 0, 0)', 'CSSOM still resolves RGB channels');
    assert(map.get('color').constructor === CSSStyleValue, 'ordinary property read');
  }
  assert(CSSStyleValue.parse('color', source).constructor === CSSStyleValue &&
         element.computedStyleMap().get('color').constructor === CSSStyleValue,
         'only the color parser exposes mutable channels');

  const red = CSS.number(127.49999);
  const exact = new CSSRGB(red, 0, 0);
  assert(String(exact).startsWith('rgb(127.5 '), 'public serialization rounds the component');
  Object.defineProperty(exact, 'toString', { value() { throw new Error('author toString'); } });
  for (const [map, style] of [[element.attributeStyleMap, element.style], [rule.styleMap, rule.style]]) {
    for (const [name, keyword] of [['color', 'GrayText'], ['background-color', 'Canvas']]) {
      const system = CSSColorValue.parse(keyword);
      assert(system.value === keyword.toLowerCase(), 'system color keyword');
      map.set(name, system);
      assert(style.getPropertyValue(name).toLowerCase() === system.value, 'system color write');
      assert(map.get(name).constructor === CSSStyleValue, 'system color property stays opaque');
    }
    red.value = 127.49999;
    map.set('color', exact);
    red.value = 128.50001;
    assert(style.color === 'rgb(127, 0, 0)', 'writes snapshot unrounded components');
    map.set('border-color', exact);
    assert(style.borderTopColor === 'rgb(129, 0, 0)', 'a subsequent shorthand write sees live values');
    map.set('color', new CSSRGB(new CSSMathSum(CSS.number(127.49999), CSS.number(0)), 0, 0));
    assert(style.color === 'rgb(127, 0, 0)', 'unrounded math leaves');
    throws('TypeError', () => map.set('width', exact));
    throws('TypeError', () => map.set('--color', exact));
    throws('TypeError', () => map.set('color', color));
    color.channels = [0.25, 'none', 0];
    throws('TypeError', () => { color.colorSpace.value = ''; });
    assert(color.colorSpace.value === 'display-p3', 'failed keyword setter preserves the value');
    color.colorSpace = '';
    throws('TypeError', () => map.set('color', color));
    color.colorSpace.value = 'lab';
    throws('TypeError', () => map.set('color', color));
    assert(style.color === 'rgb(127, 0, 0)', 'failed writes did not touch the declaration');
    color.colorSpace.value = 'display-p3';
    map.set('color', color);
    assert(style.color === 'color(display-p3 0.25 none 0 / 0.25)', 'predefined color with missing component');
    color.channels = [];
  }
  missing.value = 'invalid';
  throws('TypeError', () => element.attributeStyleMap.set('color', rgb));
  return true;
})()
