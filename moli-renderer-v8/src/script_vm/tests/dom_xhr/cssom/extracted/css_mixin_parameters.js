(() => {
  function check(node, property, expected) {
    const actual = getComputedStyle(node).getPropertyValue(property).trim();
    if (actual !== expected) {
      throw new Error(node.id + " " + property + " expected " + expected + ", got " + actual);
    }
  }

  document.body.innerHTML = '<div id="host" data-tone="var(--tone)"><i id="child"></i></div><b id="next"></b>';
  const host = document.getElementById("host");
  const child = document.getElementById("child");
  const next = document.getElementById("next");
  const style = document.head.appendChild(document.createElement("style"));
  style.textContent = `
    @mixin --outer(--size <length>: 3em, --raw: 2em) {
      @apply --inner(var(--size)) { --supplied: var(--size); }
      & > i { --typed: var(--size); --untyped: var(--raw); }
      & + b { --sibling: var(--size, outside); }
    }
    @mixin --inner(--forward, --size: 5px) {
      --passed: var(--forward);
      --local: var(--size);
      @contents;
    }
    @mixin --defaults(--missing, --a: var(--b), --b: var(--a)) {
      --absent: var(--missing, none);
      --cycle: var(--a, broken);
    }
    @mixin --ink(--tone) { color: attr(data-tone type(<color>)); }
    @mixin --paper(--tone) { background-color: attr(data-tone type(<color>)); }
    #host {
      font-size: 10px;
      --input: 2em;
      --size: 99px;
      --missing: public;
      --tone: red;
      @apply --outer(var(--input));
      @apply --defaults;
      @apply --ink(green);
      @apply --paper(blue);
      border-top-color: attr(data-tone type(<color>));
    }
    #child { font-size: 30px; --input: 4em; }
  `;
  const rules = style.sheet.cssRules;
  const definition = rules[0];
  const before = definition.cssText;
  check(host, "--passed", "20px");
  check(host, "--local", "5px");
  check(host, "--supplied", "20px");
  check(host, "--size", "99px");
  check(host, "--absent", "none");
  check(host, "--cycle", "broken");
  check(child, "--typed", "20px");
  check(child, "--untyped", "2em");
  check(next, "--sibling", "outside");
  check(host, "color", "rgb(0, 128, 0)");
  check(host, "background-color", "rgb(0, 0, 255)");
  check(host, "border-top-color", "rgb(255, 0, 0)");

  host.style.setProperty("--input", "invalid");
  check(child, "--typed", "30px");
  host.style.setProperty("--input", "11px");
  check(host, "--passed", "11px");
  check(child, "--typed", "11px");
  check(child, "--raw", "");
  if (Array.from(getComputedStyle(host)).some(name => name.includes("\0") || name === "--forward")) {
    throw new Error("private parameters exposed by computed style");
  }
  if (definition !== rules[0] || definition.cssText !== before || !before.includes("var(--size)")) {
    throw new Error("expansion rewrote the mixin definition");
  }
  return "ok";
})()
