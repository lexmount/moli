(() => {
  'use strict';
  const equal = (actual, expected, label) => {
    if (!Object.is(actual, expected)) throw new Error(`${label}: ${actual} !== ${expected}`);
  };
  const unit = (value, number, name, realm = globalThis) => {
    equal(Object.getPrototypeOf(value), realm.CSSUnitValue.prototype, 'unit realm');
    equal(value.unit, name, 'unit');
    equal(value.value, number, 'magnitude');
  };
  const raises = (callback, Type = TypeError) => {
    try { callback(); } catch (error) { if (error instanceof Type) return; throw error; }
    throw new Error('missing TypeError');
  };
  const other = document.getElementById('child').contentWindow;
  const detached = document.implementation.createHTMLDocument('').createElement('select');
  const elements = [
    document.createElement('div'),
    document.createElementNS('http://www.w3.org/2000/svg', 'g'),
    document.createElementNS('http://www.w3.org/1998/Math/MathML', 'mi'),
    detached,
  ];
  const sheet = new CSSStyleSheet(); sheet.replaceSync('div {}');
  const foreign = other.document.createElement('div');
  const foreignSheet = new other.CSSStyleSheet(); foreignSheet.replaceSync('div {}');
  const surfaces = [
    ...elements.map(element => [element.style, element.attributeStyleMap, globalThis]),
    [sheet.cssRules[0].style, sheet.cssRules[0].styleMap, globalThis],
    [foreign.style, foreign.attributeStyleMap, other],
    [foreignSheet.cssRules[0].style, foreignSheet.cssRules[0].styleMap, other],
  ];
  for (const [style, map, realm] of surfaces) {
    const first = other.CSS.number(2.125);
    const inputSum = new other.CSSMathSum(first, 3.5);
    StylePropertyMap.prototype.set.call(map, 'order', inputSum);
    const sum = map.get('order');
    equal(Object.getPrototypeOf(sum), realm.CSSMathSum.prototype, 'declared math realm');
    equal(sum.values.length, 2, 'declared operand count');
    unit(sum.values[0], 2.125, 'number', realm);
    unit(sum.values[1], 3.5, 'number', realm);
    first.value = 9;
    sum.values[1].value = 10;
    const iterated = [...map].find(([name]) => name === 'order')[1][0];
    unit(iterated.values[0], 2.125, 'number', realm);
    unit(map.getAll('order')[0].values[1], 3.5, 'number', realm);
    style.color = 'blue';
    equal(map.get('order').values.length, 2, 'unrelated write retains math');
    style.setProperty('order', style.getPropertyValue('order'));
    // Replacing an object expression through CSSOM clears its operand snapshot.
    unit(map.get('order'), 5.625, 'number', realm);
    map.delete('order');
    equal(map.get('order'), undefined, 'math declaration deleted');

    const delay = new CSSMathSum(CSS.s(2), CSS.ms(3));
    const appendedDelay = new CSSMathProduct(CSS.s(4), 2);
    map.set('transition-duration', '1s', delay);
    map.append('transition-duration', appendedDelay);
    const durations = map.getAll('transition-duration');
    equal(durations.length, 3, 'numeric list length');
    unit(durations[0], 1, 's', realm);
    unit(delay.values[1], 3, 'ms');
    unit(durations[1].values[1], 0.003, 's', realm);
    const canonicalDelay = new CSSMathSum(CSS.s(2), CSS.s(0.003));
    equal(durations[1].equals(canonicalDelay), true, 'canonical expression survives append');
    equal(durations[2].equals(appendedDelay), true, 'appended expression is retained');
    map.delete('transition-duration');

    for (const property of ['opacity', 'fill-opacity', 'stroke-opacity', 'flood-opacity', 'stop-opacity', 'shape-image-threshold']) {
      if (property === 'shape-image-threshold') {
        // A percentage is valid CSS text here, but the typed grammar takes a number.
        map.set(property, CSS.number(0.25));
        raises(() => StylePropertyMap.prototype.set.call(map, property, other.CSS.percent(25)));
        unit(map.get(property), 0.25, 'number', realm);
      } else {
        StylePropertyMap.prototype.set.call(map, property, other.CSS.percent(25));
        unit(map.get(property), 25, 'percent', realm);
      }
      equal(style.getPropertyValue(property), '0.25', 'CSSOM normalizes percentages');
      style.setProperty(property, '25%');
      unit(map.get(property), 0.25, 'number', realm);
      map.set(property, '25%');
      unit(map.get(property), 0.25, 'number', realm);
      unit(CSSStyleValue.parse(property, '25%'), 0.25, 'number');
    }
    for (const number of [0, -3.14, 3.14, 200, 1.1234567891234567]) {
      const input = other.CSS.percent(number);
      map.set('opacity', input);
      const snapshot = map.get('opacity');
      unit(snapshot, number, 'percent', realm);
      unit(map.getAll('opacity')[0], number, 'percent', realm);
      unit([...map].find(([name]) => name === 'opacity')[1][0], number, 'percent', realm);
      input.value = 99; snapshot.value = 88;
      unit(map.get('opacity'), number, 'percent', realm);
      style.color = 'red';
      style.setProperty('--fallback', 'var(--other, 2px)');
      style.setProperty('background', 'var(--background)');
      style.setProperty('animation', 'fade 1s');
      unit(map.get('opacity'), number, 'percent', realm);
      style.removeProperty('background');
      equal(style.getPropertyValue('background'), '', 'unparsed shorthand removed');
      unit(map.get('opacity'), number, 'percent', realm);
      style.setProperty('-webkit-transform-origin', '20px 30px 0px');
      style.removeProperty('-webkit-transform-origin');
      equal(style.getPropertyValue('-webkit-transform-origin'), '', 'compatibility property removed');
      unit(map.get('opacity'), number, 'percent', realm);
      style.setProperty('opacity', 'invalid');
      unit(map.get('opacity'), number, 'percent', realm);
    }
    const precise = 1.1234567891234567;
    for (const [property, input] of [['opacity', CSS.number(precise)], ['margin-left', CSS.px(precise)]]) {
      map.set(property, input);
      unit(map.get(property), precise, input.unit, realm);
    }
    style.margin = '2px';
    unit(map.get('margin-left'), 2, 'px', realm);
    map.set('opacity', CSS.percent(25));
    // A valid write replaces the representation even when CSSOM text is unchanged.
    const before = style.cssText;
    style.opacity = '0.25';
    equal(style.cssText, before, 'same serialized value');
    unit(map.get('opacity'), 0.25, 'number', realm);
    const input = CSS.percent(25);
    input.toString = () => { throw new Error('author stringifier'); };
    for (const name of ['value', 'unit']) {
      Object.defineProperty(input, name, {get() { throw new Error('author getter'); }});
    }
    map.set('opacity', input);
    for (const value of [CSS.px(0), new Proxy(CSS.percent(25), {}), Object.create(CSS.percent(25))]) {
      raises(() => StylePropertyMap.prototype.set.call(map, 'opacity', value));
      unit(map.get('opacity'), 25, 'percent', realm);
    }
    raises(() => StylePropertyMap.prototype.append.call(map, 'opacity', CSS.percent(1)));
    raises(() => StylePropertyMap.prototype.set.call(map, 'opacity', CSS.percent(1), CSS.percent(2)));
    unit(map.get('opacity'), 25, 'percent', realm);
    for (const reset of [
      () => { style.opacity = ''; },
      () => style.removeProperty('all'),
      () => map.delete('opacity'),
      () => map.clear(),
      () => { style.cssText = ''; },
    ]) {
      map.set('opacity', CSS.percent(25)); reset();
      equal(map.get('opacity'), undefined, 'deletion drops typed value');
    }
    map.set('opacity', CSS.percent(25)); style.all = 'initial';
    equal(map.get('opacity'), undefined, 'all discards the explicit typed declaration');
    equal(map.has('opacity'), false, 'all stays compact');
    equal(map.get('all').value, 'initial', 'read the replacement from all');
    equal(style.getPropertyValue('opacity'), 'initial', 'CSSOM resolves the implied longhand');
    style.cssText = 'opacity: 25%';
    unit(map.get('opacity'), 0.25, 'number', realm);
  }
  for (const element of elements) {
    element.style.cssText = 'cssFloat: left; -WEBKIT-USER-SELECT: text; --Token: keep;';
    equal(element.style.getPropertyValue('float'), '', 'CSS text rejects IDL accessor spelling');
    equal(element.style.getPropertyValue('user-select'), 'text', 'CSS alias normalization');
    equal(element.style.getPropertyValue('--Token'), 'keep', 'custom property case');
    equal(element.style.getPropertyValue('--token'), '', 'distinct custom property name');
  }
  const element = elements[0];
  const map = element.attributeStyleMap;
  document.body.append(element);
  map.set('column-count', new CSSMathSum(2.125, 3.5));
  equal(map.get('column-count').values.length, 2, 'integer declaration keeps its operands');
  unit(element.computedStyleMap().get('column-count'), 6, 'number');
  map.set('column-count', new CSSMathSum(-2, -3));
  unit(element.computedStyleMap().get('column-count'), 1, 'number');
  map.delete('column-count');
  for (const [number, computed] of [[-25, 0], [25, 0.25], [200, 1]]) {
    map.set('opacity', CSS.percent(number));
    unit(map.get('opacity'), number, 'percent');
    unit(element.computedStyleMap().get('opacity'), computed, 'number');
    equal(Number(getComputedStyle(element).opacity), computed, 'computed CSSOM');
  }
  const observer = new MutationObserver(() => {});
  observer.observe(element, {attributes: true, attributeOldValue: true});
  const oldStyle = element.getAttribute('style');
  map.set('opacity', CSS.percent(25));
  const records = observer.takeRecords(); observer.disconnect();
  equal(records.length, 1, 'one mutation');
  equal(records[0].oldValue, oldStyle, 'old style');
  element.setAttribute('style', 'opacity: 25%');
  unit(map.get('opacity'), 0.25, 'number');
  map.set('opacity', CSS.percent(25));
  unit(element.cloneNode().attributeStyleMap.get('opacity'), 0.25, 'number');
  element.removeAttribute('style');
  equal(map.get('opacity'), undefined, 'removed attribute');
  const heldStyle = detached.style, heldMap = detached.attributeStyleMap;
  heldMap.set('opacity', CSS.percent(25));
  document.adoptNode(detached); document.body.append(detached);
  equal(detached.style, heldStyle, 'style identity survives adoption');
  equal(detached.attributeStyleMap, heldMap, 'map identity survives adoption');
  unit(heldMap.get('opacity'), 25, 'percent');
  detached.setAttribute('style', 'opacity: 50%');
  unit(heldMap.get('opacity'), 0.5, 'number');
  equal(heldStyle.opacity, '0.5', 'held style follows the attribute');
  heldMap.set('opacity', CSS.percent(25));
  unit(detached.computedStyleMap().get('opacity'), 0.25, 'number');
  // Reactions must observe the committed representation and retain any nested write.
  const observed = [];
  const changes = [];
  customElements.define('typed-opacity-reentrant', class extends HTMLElement {
    static get observedAttributes() { return ['style']; }
    attributeChangedCallback(name, before, after) {
      changes.push([before, after]);
      if (before === null) return;
      const value = this.attributeStyleMap.get('opacity');
      observed.push([value.unit, value.value]);
      if (observed.length === 1) this.style.opacity = '0.75';
    }
  });
  const custom = document.createElement('typed-opacity-reentrant');
  custom.attributeStyleMap.set('opacity', CSS.percent(25));
  // Typed OM queues the initial write on the backup reaction queue.
  equal(changes.length, 0, 'no synchronous reaction to the Typed OM write');
  custom.style.width = '1px';
  equal(JSON.stringify(changes), JSON.stringify([
    [null, 'opacity: 0.25;'],
    ['opacity: 0.25;', 'opacity: 0.25; width: 1px;'],
    ['opacity: 0.25; width: 1px;', 'opacity: 0.75; width: 1px;']
  ]), 'queued, synchronous and nested reaction records');
  equal(JSON.stringify(observed), JSON.stringify([['percent', 25], ['number', 0.75]]), 'reentrant observation');
  unit(custom.attributeStyleMap.get('opacity'), 0.75, 'number');
  equal(custom.style.opacity, '0.75', 'reentrant CSSOM value');
  element.remove(); detached.remove();
  return true;
})()
