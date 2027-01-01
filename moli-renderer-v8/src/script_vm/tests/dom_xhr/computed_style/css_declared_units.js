(() => {
  const check = (ok, label) => { if (!ok) throw new Error(label); };
  const unit = (object, magnitude, name, label) => {
    check(object && object.unit === name && Object.is(object.value, magnitude),
          label + ': expected ' + magnitude + name + ', got ' + object?.value + object?.unit);
  };
  const other = document.getElementById('child').contentWindow;
  const el = document.createElement('div');
  document.body.append(el);
  const detached = document.implementation.createHTMLDocument('').createElement('div');
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('div { width: 2px; }');
  const rule = sheet.cssRules[0];
  for (const [style, map] of [
    [el.style, el.attributeStyleMap],
    [detached.style, detached.attributeStyleMap],
    [rule.style, rule.styleMap],
  ]) {
    for (const n of [3.14, 1.1234567891234567, 1.1234567891234569]) {
      const input = other.CSS.px(n);
      map.set('width', input);
      input.value = 4;
      unit(map.get('width'), n, 'px', 'original double');
      const snapshot = map.getAll('width')[0];
      unit(snapshot, n, 'px', 'getAll');
      snapshot.value = 77;
      style.color = 'blue';
      unit([...map].find(([k]) => k === 'width')[1][0], n, 'px', 'independent snapshot');
    }

    map.set('opacity', CSS.percent(25));
    unit(map.get('opacity'), 25, 'percent', 'retain percentage');
    check(style.opacity === '0.25', 'CSSOM normalization');
    style.setProperty('opacity', '25%');
    unit(map.get('opacity'), 0.25, 'number', 'CSSOM replacement even when f32 is equal');
    map.set('opacity', CSS.percent(25));
    map.set('opacity', '25%');
    unit(map.get('opacity'), 0.25, 'number', 'string replacement');

    const negative = -1.1234567891234567;
    map.set('width', CSS.px(negative));
    unit(map.get('width').values[0], negative, 'px', 'range-restricted width');
    map.set('transition-duration', CSS.s(negative));
    map.append('transition-duration', CSS.s(1));
    unit(map.getAll('transition-duration')[0].values[0], negative, 's', 'range-restricted list');
    map.set('width', CSS.cm(negative));
    unit(map.get('width').values[0], negative * (96 / 2.54), 'px', 'canonicalized negative length');
    map.set('transition-duration', CSS.ms(negative));
    map.append('transition-duration', CSS.s(1));
    unit(map.get('transition-duration').values[0], negative * 0.001, 's', 'canonicalized negative time');
    const matrix = new CSSMatrixComponent(new DOMMatrix());
    matrix.matrix.m11 = NaN;
    const before = style.cssText;
    try {
      map.set('transform', new CSSTransformValue([matrix]));
      throw new Error('invalid matrix accepted');
    } catch (e) {
      check(e.name === 'InvalidStateError', 'preserve native serialization exception');
    }
    check(style.cssText === before, 'failed serialization is atomic');

    const a = 1.1234567891234567, b = 3.1234567891234567;
    map.set('transition-duration', '1s, 2s', CSS.s(a));
    map.append('transition-duration', CSS.ms(b), '5s');
    const times = map.getAll('transition-duration');
    check(times.length === 5, 'list length');
    unit(times[2], a, 's', 'list before append');
    unit(times[3], b, 'ms', 'list after append');
    try { map.append('transition-duration', CSS.s(1), CSS.px(2)); throw new Error('unexpected success'); }
    catch (e) { if (!(e instanceof TypeError)) throw e; }
    unit(map.getAll('transition-duration')[2], a, 's', 'failed append');
    style.transition = 'opacity 2s';
    unit(map.get('transition-duration'), 2, 's', 'shorthand reset');

    map.set('opacity', CSS.percent(25));
    style.cssText = 'opacity: 25%;';
    unit(map.get('opacity'), 0.25, 'number', 'cssText reset');
    map.set('opacity', CSS.percent(25));
    map.delete('opacity');
    check(!map.has('opacity'), 'deletion');
  }

  el.attributeStyleMap.set('opacity', CSS.percent(25));
  unit(el.computedStyleMap().get('opacity'), 0.25, 'number', 'computed value');
  el.setAttribute('style', el.getAttribute('style'));
  unit(el.attributeStyleMap.get('opacity'), 25, 'percent', 'same attribute spelling');
  el.style.cssText = el.style.cssText;
  unit(el.attributeStyleMap.get('opacity'), 0.25, 'number', 'cssText reparses');
  el.attributeStyleMap.set('opacity', CSS.percent(25));
  el.setAttribute('style', 'opacity: 25%');
  unit(el.attributeStyleMap.get('opacity'), 0.25, 'number', 'attribute reset');

  const precise = 1.1234567891234567;
  el.attributeStyleMap.set('width', CSS.px(precise));
  const animation = el.animate({opacity:[0, 1]}, 1000);
  animation.pause();
  animation.currentTime = 500;
  animation.commitStyles();
  unit(el.attributeStyleMap.get('width'), precise, 'px', 'unrelated committed animation');
  check(el.style.opacity === '0.5', 'committed animation property');
  animation.cancel();

  const held = detached.attributeStyleMap;
  held.set('opacity', CSS.percent(25));
  document.adoptNode(detached);
  document.body.append(detached);
  unit(held.get('opacity'), 25, 'percent', 'adoption');

  rule.styleMap.set('width', CSS.px(3.14));
  sheet.deleteRule(0);
  unit(rule.styleMap.get('width'), 3.14, 'px', 'detached rule');
  return true;
})()
