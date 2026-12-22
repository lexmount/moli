(() => {
  const shared = new CSSStyleSheet();
  shared.replaceSync("em { --pick: missing; --local: missing; @apply --badge; @apply --outer; }");
  function scope(parent) {
    return parent.appendChild(document.createElement("span")).attachShadow({mode: "open"});
  }
  function style(parent, css) {
    const sheet = parent.appendChild(document.createElement("style"));
    sheet.textContent = css;
    return sheet;
  }
  const doc = style(document.head, "@mixin --badge { --pick: from-doc; }");
  const outer = scope(document.body);
  const inner = scope(outer);
  const other = scope(document.body);
  const outerDef = style(outer, "@mixin --outer { --local: local; }");
  const first = inner.appendChild(document.createElement("em"));
  const second = other.appendChild(document.createElement("em"));
  inner.adoptedStyleSheets = [shared];
  other.adoptedStyleSheets = [shared];

  function check(nested, sibling, local = "local") {
    const actual = [first, second].flatMap(element => {
      const css = getComputedStyle(element);
      return ["--pick", "--local"].map(name => css.getPropertyValue(name));
    });
    const expected = [nested, local, sibling, "missing"];
    if (actual.some((value, i) => value !== expected[i])) {
      throw new Error("expected " + expected + ", got " + actual);
    }
  }

  check("from-doc", "from-doc");
  const local = style(inner, "@layer low { @mixin --badge { --pick: inner; } }");
  check("inner", "from-doc");
  doc.sheet.cssRules[0].cssRules[0].style.setProperty("--pick", "changed");
  check("inner", "changed");
  outerDef.sheet.insertRule("@mixin --badge { --pick: outer; }", 0);
  check("inner", "changed");
  local.remove();
  check("outer", "changed");
  outerDef.sheet.deleteRule(0);
  check("changed", "changed");
  doc.remove();
  check("missing", "missing");
  outerDef.remove();
  check("missing", "missing", "missing");
  return "ok";
})()
