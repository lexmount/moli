(() => {
  const element = document.querySelector("div");
  const rule = document.styleSheets[0].cssRules[0];
  const width = "column-rule-width";
  const style = "column-rule-style";
  function check(value, type, text, label) {
    if (Object.getPrototypeOf(value) !== type.prototype || String(value) !== text)
      throw new Error(label + " got " + value.constructor.name + " " + value);
  }

  for (const [map, declaration] of [
    [element.attributeStyleMap, element.style],
    [rule.styleMap, rule.style],
  ]) {
    for (const [property, input, type, text] of [
      [style, new CSSKeywordValue("SOLID"), CSSKeywordValue, "solid"],
      [width, new CSSKeywordValue("thin"), CSSKeywordValue, "thin"],
      [width, CSS.px(7), CSSUnitValue, "7px"],
      [width, CSS.em(-2), CSSMathSum, "calc(-2em)"],
    ]) {
      map.set(property, input);
      check(map.get(property), type, text, "typed write");
      declaration.color = "red";
      check(map.getAll(property)[0], type, text, "unrelated mutation");
      declaration.setProperty(property, text);
      check(map.get(property), CSSStyleValue, text, "identical CSS text");
      const opaque = CSSStyleValue.parse(property, text);
      check(opaque, CSSStyleValue, text, "parsed declaration");
      map.set(property, opaque);
      check(map.get(property), CSSStyleValue, text, "opaque round trip");
      map.set(property, input);
      check(map.get(property), type, text, "typed replacement");
    }
    declaration.columnRule = "2px dashed blue";
    check(map.get(width), CSSStyleValue, "2px", "shorthand width");
    check(map.get(style), CSSStyleValue, "dashed", "shorthand style");
    map.delete(style);
    if (map.get(style) !== undefined) throw new Error("deleted style");
  }

  const specified = element.attributeStyleMap;
  const computed = element.computedStyleMap();
  const keyword = new CSSKeywordValue("dotted");
  specified.set(style, keyword);
  keyword.value = "double";
  check(specified.get(style), CSSKeywordValue, "dotted", "snapshot");
  check(computed.get(style), CSSStyleValue, "dotted", "computed style");
  specified.set(width, CSS.px(-3));
  check(computed.get(width), CSSStyleValue, "0px", "computed clamp");
  check(specified.get(width), CSSMathSum, "calc(-3px)", "specified range");
  specified.set(width, "inherit");
  check(specified.get(width), CSSKeywordValue, "inherit", "CSS-wide keyword");
  specified.set(style, "var(--line)");
  check(specified.get(style), CSSUnparsedValue, "var(--line)", "substitution");
  return "ok";
})()
