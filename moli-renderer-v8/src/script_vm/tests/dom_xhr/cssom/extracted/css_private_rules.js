(() => {
  function check(actual, expected) {
    if (actual !== expected) {
      throw new Error("expected " + expected + ", got " + actual);
    }
  }

  const sheet = new CSSStyleSheet();
  sheet.replaceSync("div { color: var(--ink, black); @private { --ink <color>: red; } }");
  const owner = sheet.cssRules[0];
  const rule = owner.cssRules[0];
  check(rule instanceof CSSPrivateRule, true);
  check(rule instanceof CSSStyleRule, true);
  const childrenOf = Object.getOwnPropertyDescriptor(CSSGroupingRule.prototype, "cssRules").get;
  check(childrenOf.call(rule), rule.cssRules);
  const selectorOf = Object.getOwnPropertyDescriptor(CSSStyleRule.prototype, "selectorText").get;
  check(selectorOf.call(rule), "");
  let wrongReceiver;
  try {
    selectorOf.call(sheet);
  } catch (e) {
    wrongReceiver = e;
  }
  check(wrongReceiver instanceof TypeError, true);
  check(rule.parentRule, owner);
  check(rule.parentStyleSheet, sheet);
  check(rule.style.parentRule, rule);
  check(rule.cssText, "@private { --ink <color>: red; }");
  rule.selectorText = "span";
  check(rule.selectorText, "");
  check(rule.style[0], "--ink");
  check(rule.style.getPropertyValue("--ink"), "red");

  const root = document.body.appendChild(document.createElement("section")).attachShadow({ mode: "open" });
  const target = root.appendChild(document.createElement("div"));
  root.adoptedStyleSheets = [sheet];
  const color = () => getComputedStyle(target).color;
  check(color(), "rgb(255, 0, 0)");
  rule.style.cssText = "color: white; --bad <length>: no; --ink: blue; --ignored: red !important;";
  check(rule.style.cssText, "--ink: blue;");
  check(color(), "rgb(0, 0, 255)");
  rule.style.setProperty("--ink", "green", "important");
  rule.style.opacity = "0.5";
  check(rule.style.getPropertyPriority("--ink"), "");
  check(rule.style.cssText, "--ink: green;");
  check(color(), "rgb(0, 128, 0)");
  rule.styleMap.set("--ink", "purple");
  check(rule.styleMap.get("--ink").toString(), "purple");
  check(rule.cssText, "@private { --ink: purple; }");
  check(color(), "rgb(128, 0, 128)");
  let error;
  try {
    rule.styleMap.set("margin", "5px");
  } catch (e) {
    error = e;
  }
  check(error instanceof TypeError, true);
  check(getComputedStyle(target).getPropertyValue("--ink"), "");

  const children = rule.cssRules;
  check(rule.insertRule("@media all {}"), 0);
  check(children[0].parentRule, rule);
  rule.deleteRule(0);
  check(children.length, 0);
  owner.deleteRule(0);
  check(color(), "rgb(0, 0, 0)");
  rule.style.setProperty("--ink", "red");
  check(rule.cssText, "@private { --ink: red; }");
  check(color(), "rgb(0, 0, 0)");
  return "ok";
})()
