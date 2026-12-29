(() => {
  const child = document.querySelector('iframe').contentWindow;
  const getter = realm => Object.getOwnPropertyDescriptor(realm.CSSColor.prototype, 'channels').get;
  for (const [owner, other] of [[child, window], [window, child]]) {
    const rgb = owner.CSSColorValue.parse('rgb(10 20 30 / 0.5)');
    const style = owner.document.createElement('div');
    style.attributeStyleMap.set('color', rgb);
    if (String(rgb) !== 'rgb(10 20 30 / 50%)' || style.style.color !== 'rgba(10, 20, 30, 0.5)')
      throw Error('unobserved RGB components');
    const red = Object.getOwnPropertyDescriptor(other.CSSRGB.prototype, 'r').get.call(rgb);
    if (red !== rgb.r || Object.getPrototypeOf(red) !== owner.CSSUnitValue.prototype)
      throw Error('parsed component identity or realm');
    red.value = 40;
    rgb.b = owner.CSS.number(90);
    if (String(rgb) !== 'rgb(40 20 90 / 50%)' || style.style.color !== 'rgba(10, 20, 30, 0.5)')
      throw Error('component edits changed an earlier snapshot');
    style.attributeStyleMap.set('color', rgb);
    if (style.style.color !== 'rgba(40, 20, 90, 0.5)')
      throw Error('mixed observed and unobserved components');

    const alpha = Object.getOwnPropertyDescriptor(other.CSSRGB.prototype, 'alpha');
    const constructed = Object.freeze(Reflect.construct(owner.CSSRGB,
        [rgb.r, rgb.g, rgb.b, rgb.alpha], owner.DOMRect));
    if (alpha.get.call(constructed) !== rgb.alpha)
      throw Error('newTarget must not choose color storage');
    const replacement = other.CSS.percent(25);
    alpha.set.call(constructed, replacement);
    if (alpha.get.call(constructed) !== replacement || rgb.alpha === replacement)
      throw Error('independent fourth component on frozen colors');

    const math = Object.freeze(owner.CSSColorValue.parse('rgb(calc(5 + 5) 20 30)'));
    style.attributeStyleMap.set('color', math);
    const sum = Object.getOwnPropertyDescriptor(other.CSSRGB.prototype, 'r').get.call(math);
    if (math.r !== sum || Object.getPrototypeOf(sum) !== owner.CSSMathSum.prototype ||
        Object.getPrototypeOf(sum.values[0]) !== owner.CSSUnitValue.prototype)
      throw Error('math components must be created once in the color realm');
    sum.values[0].value = 35;
    if (style.style.color !== 'rgb(10, 20, 30)') throw Error('earlier write changed');
    style.attributeStyleMap.set('color', math);
    if (style.style.color !== 'rgb(40, 20, 30)') throw Error('live math edit lost');
    const firstSet = owner.CSSColorValue.parse('rgb(calc(5 + 5) 20 30)');
    const blue = other.CSS.number(80);
    Object.getOwnPropertyDescriptor(other.CSSRGB.prototype, 'b').set.call(firstSet, blue);
    if (firstSet.b !== blue || !(firstSet.r instanceof owner.CSSMathSum))
      throw Error('first operation was a cross-realm setter');
    style.attributeStyleMap.set('color', firstSet);
    if (style.style.color !== 'rgb(10, 20, 80)') throw Error('first assignment lost');

    const a = new owner.CSSColor('display-p3', [1, 0, 0]);
    const b = new owner.CSSColor('srgb', [0, 1, 0]);
    Object.freeze(a);
    const channels = getter(other).call(a);
    const otherChannels = b.channels;
    if (channels !== a.channels || channels === otherChannels ||
        Object.getPrototypeOf(channels) !== owner.Array.prototype)
      throw Error('unexpected channel identity or realm');
    channels[0] = 0.75;
    otherChannels[1] = 0.5;
    if (Object.getPrototypeOf(channels[0]) !== owner.CSSUnitValue.prototype ||
        channels[0].value !== 75 || channels[1].value !== 0 ||
        otherChannels[0].value !== 0 || otherChannels[1].value !== 50)
      throw Error('channel values leaked between arrays or realms');
    const sheets = owner.document.adoptedStyleSheets;
    sheets.push(new owner.CSSStyleSheet());
    if (sheets.length !== 1 || channels.length !== 3)
      throw Error('shared proxy handler applied the wrong element policy');
  }
  return true;
})()
