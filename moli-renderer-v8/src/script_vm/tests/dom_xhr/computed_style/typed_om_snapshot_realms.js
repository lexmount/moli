(() => {
  const child = document.querySelector('iframe').contentWindow;
  const parse = CSSStyleValue.parse;
  const stringify = CSSStyleValue.prototype.toString;
  for (const realm of [child, window, child, window]) {
    const OtherStyle = realm.CSSStyleValue;
    const otherParse = OtherStyle.parse;
    const expected = [OtherStyle.prototype, realm.CSSImageValue.prototype];
    const values = [['color', 'red'], ['background-image', 'url("icon.png")']];
    for (let index = 0; index < values.length; ++index) {
      const args = values[index];
      const first = otherParse(...args);
      Object.setPrototypeOf(first, null);
      const next = otherParse(...args);
      if (first === next || Object.getPrototypeOf(next) !== expected[index] ||
          stringify.call(first) !== args[1] || stringify.call(next) !== args[1]) return false;
    }
    const foreign = parse.call(OtherStyle, 'color', 'blue');
    if (Object.getPrototypeOf(foreign) !== CSSStyleValue.prototype ||
        OtherStyle.prototype.toString.call(foreign) !== 'blue') return false;
  }
  return true;
})()
