(() => {
  function check(node, property, expected) {
    const actual = getComputedStyle(node).getPropertyValue(property).trim();
    if (actual !== expected) {
      throw new Error(node.id + " " + property + " expected " + expected + ", got " + actual);
    }
  }

  document.body.innerHTML = '<div id="host"><i id="child"></i><b id="other"></b></div><i id="sibling"></i>';
  const host = document.getElementById("host");
  const child = document.getElementById("child");
  const other = document.getElementById("other");
  const sibling = document.getElementById("sibling");
  const sheet = document.head.appendChild(document.createElement("style"));
  sheet.textContent = `
    @mixin --theme(--arg: var(--color)) {
      @private { --color: blue; }
      --argument: var(--arg);
      --theme: var(--color);
      @contents;
    }
    #host {
      font-size: 10px;
      color: var(--color);
      @private { --color: var(--base); --size <length>: 2em; }
      @private { --base: green; --size: 99px !important; }
      @apply --theme { --contents: var(--color); }
      &.changed { --base: red; --color: red; --size: 17px; }
      & > i { --inherited: var(--size); --ink: var(--color); }
      & > b {
        @media not all { @private { --color: red; } }
        --hidden: var(--color, missing);
      }
      & + i { --outside: var(--size, missing); }
    }
    #host { @private { --color: purple; } background-color: var(--color); }
    #child { font-size: 30px; --external: var(--size, missing); }
    #other {
      @private { --one: var(--two); --two: var(--one); --empty: initial; }
      --cycle: var(--one, invalid);
      --fallback: var(--empty, unset-value);
    }
  `;

  check(host, "color", "rgb(0, 128, 0)");
  check(host, "background-color", "rgb(128, 0, 128)");
  check(host, "--theme", "blue");
  check(host, "--contents", "green");
  check(host, "--argument", "green");
  check(child, "--inherited", "20px");
  check(child, "--external", "missing");
  check(other, "--hidden", "missing");
  check(other, "--cycle", "invalid");
  check(other, "--fallback", "unset-value");
  check(sibling, "--outside", "missing");
  host.classList.add("changed");
  check(child, "--ink", "red");
  check(child, "--inherited", "17px");
  check(host, "--theme", "blue");
  host.classList.remove("changed");
  check(child, "--ink", "green");
  check(child, "--inherited", "20px");

  check(host, "--color", "");
  check(child, "--size", "");
  for (const names of [Array.from(getComputedStyle(host)), Array.from(host.computedStyleMap().keys())]) {
    if (names.some(name => name.includes("\0") || ["--color", "--base", "--size"].includes(name))) {
      throw new Error("private declarations are visible outside the rule");
    }
  }
  const invalid = new CSSStyleSheet();
  invalid.replaceSync("@media all {} @supports (color: red) {}");
  for (const parent of [invalid, invalid.cssRules[0], invalid.cssRules[1]]) {
    let error;
    try {
      parent.insertRule("@private { --name: red; }");
    } catch (e) {
      error = e;
    }
    if (error?.name !== "SyntaxError") {
      throw new Error("expected SyntaxError outside a style block, got " + error?.name);
    }
  }
  return "ok";
})()
