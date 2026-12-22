(() => {
  function check(node, name, expected) {
    const actual = getComputedStyle(node).getPropertyValue(name);
    if (actual !== expected) {
      throw new Error(node.id + " " + name + " expected " + expected + ", got " + actual);
    }
  }
  function sheet(text) {
    const style = document.head.appendChild(document.createElement("style"));
    style.textContent = text;
    return style;
  }

  document.body.innerHTML = '<div id="target"><i></i></div><b id="next"></b>';
  const target = document.getElementById("target");
  const next = document.getElementById("next");
  const site = sheet(`
    @layer weak, strong;
    #target {
      --tone: initial-value;
      @apply --theme;
      --order: after;
    }
  `);
  const application = site.sheet.cssRules[1].cssRules[0];
  check(target, "--tone", "initial-value");
  const winning = sheet(`
    @layer strong {
      @mixin --theme {
        --tone: strong;
        --order: before;
        & > i { --child: present; }
        & + b { --sibling: present; }
      }
    }
  `);
  const weak = sheet(`
    @layer weak { @mixin --theme { --tone: weak; } }
    @media not all { @mixin --theme { --tone: inactive; } }
  `);
  check(target, "--tone", "strong");
  check(target, "--order", "after");
  check(target.firstElementChild, "--child", "present");
  check(next, "--sibling", "present");
  if (site.sheet.cssRules[1].cssRules[0] !== application || application.cssText !== "@apply --theme;") {
    throw new Error("expansion changed the live @apply rule");
  }
  const definition = winning.sheet.cssRules[0].cssRules[0];
  definition.cssRules[0].style.setProperty("--tone", "updated");
  check(target, "--tone", "updated");
  definition.cssRules[2].style.setProperty("--sibling", "updated");
  check(next, "--sibling", "updated");
  winning.remove();
  check(target, "--tone", "weak");
  check(next, "--sibling", "");
  weak.remove();
  check(target, "--tone", "initial-value");

  sheet(`
    @mixin --outer { @apply --inner { @contents; } }
    @mixin --inner { @contents { --fallback: present; } }
    @mixin --a { --cycle: a; @apply --b; }
    @mixin --b { --cycle: b; @apply --a; --end: reached; }
    #target { @apply --outer { --caller: present; } @apply --a; }
    #next { @apply --inner; }
    i { @apply --inner {} }
  `);
  check(target, "--caller", "present");
  check(target, "--fallback", "");
  check(target.firstElementChild, "--fallback", "");
  check(next, "--fallback", "present");
  check(target, "--cycle", "b");
  check(target, "--end", "reached");

  const shared = new CSSStyleSheet();
  shared.replaceSync("em { --local: missing; @apply --badge; }");
  for (const tone of ["red", "blue", null]) {
    const host = document.body.appendChild(document.createElement("div"));
    const root = host.attachShadow({mode: "open"});
    const item = root.appendChild(document.createElement("em"));
    if (tone) {
      const defs = root.appendChild(document.createElement("style"));
      defs.textContent = "@mixin --badge { --local: " + tone + "; }";
    }
    root.adoptedStyleSheets = [shared];
    check(item, "--local", tone || "missing");
  }
  return "ok";
})()
