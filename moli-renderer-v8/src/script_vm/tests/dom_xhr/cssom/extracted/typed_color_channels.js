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
