use super::*;

#[test]
fn cssom_all_keeps_overriding_shorthands_with_the_same_variable() {
    let mut vm = new_storage_test_vm("https://cssom-all-pending.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const {style} = document.createElement('div');
  for (const important of ['', ' !important']) {
    style.cssText = 'all: var(--x); margin: var(--x)' + important;
    const check = () => style.getPropertyValue('all') === '' &&
      style.getPropertyValue('margin') === 'var(--x)' &&
      style.getPropertyPriority('margin') === important.trim().slice(1) &&
      style.cssText.includes('margin: var(--x)' + important + ';');
    if (!check()) return 'initial';
    style.setProperty('--unrelated', 'green');
    if (!check()) return 'after unrelated write';
    style.cssText = style.cssText;
    if (!check() || style.getPropertyValue('--unrelated') !== 'green') return 'after round trip';
  }
  return 'ok';
})()
"#,
        )
        .expect("shorthand provenance should survive a cssText round trip");
    assert_eq!(result, "ok");
}

#[test]
fn authored_all_orders_important_declarations_using_the_parsed_count() {
    let mut vm = new_parsed_test_vm(
        "https://cssom-all-importance.test/",
        "<!doctype html><body></body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const element = document.body.appendChild(document.createElement('div'));
  const sheet = new CSSStyleSheet();
  for (const source of [
    'color: red !important; color: blue; all: initial',
    'color: red !important; all: initial; all: initial'
  ]) {
    element.setAttribute('style', source);
    sheet.replaceSync('div { ' + source + ' }');
    for (const style of [element.style, sheet.cssRules[0].style]) {
      const text = style.cssText;
      if (style.color !== 'red' ||
          style.getPropertyPriority('color') !== 'important' ||
          style.getPropertyValue('all') !== '' || !text.includes('color: red !important;')) {
        return JSON.stringify([source, text, style.color, style.getPropertyPriority('color')]);
      }
      const roundTrip = document.createElement('div');
      roundTrip.setAttribute('style', text);
      if (roundTrip.style.color !== 'red' ||
          roundTrip.style.getPropertyPriority('color') !== 'important') return 'after round trip';
    }
    if (getComputedStyle(element).color !== 'rgb(255, 0, 0)') return 'computed color';
  }
  return 'ok';
})()
"#,
        )
        .expect("authored all should preserve surviving important declarations");
    assert_eq!(result, "ok");
}

#[test]
fn mask_composite_alias_preserves_extended_operators_across_declaration_edits() {
    let mut vm = new_storage_html_test_vm("https://mask-composite-contract.test/");
    let result = vm.eval(r#"
(() => {
  let checks = 0; const failures = [];
  const eq = (actual, expected, label) => { checks++; if (actual !== expected) failures.push({label, actual, expected}); };
  const standard = 'mask-composite', alias = '-webkit-mask-composite';
  const extended = ['clear', 'copy', 'source-over', 'source-in', 'source-out', 'source-atop', 'destination-over', 'destination-in', 'destination-out', 'destination-atop', 'xor', 'plus-lighter'];
  const make = source => {
    const doc = source === 'detached' ? document.implementation.createHTMLDocument('') : document;
    const element = doc.createElement('div');
    const sheet = new CSSStyleSheet(); sheet.replaceSync('div {}');
    const style = source === 'rule' ? sheet.cssRules[0].style : element.style;
    return {style, seed(property, value, priority) {
      const text = property + ':' + value + (priority ? ' !important' : '') + ';';
      if (source === 'attribute') element.setAttribute('style', text);
      else if (source === 'cssText' || source === 'rule') style.cssText = text;
      else style.setProperty(alias, value, priority);
    }};
  };
  for (const source of ['method', 'cssText', 'attribute', 'detached', 'rule']) {
    for (const priority of ['', 'important']) {
      for (const value of extended) {
        const base = make(source); base.seed(alias, value, priority);
        const style = base.style, label = [source, priority, alias, value].join(':');
        eq(style.getPropertyValue(standard), value, label + ': standard value');
        eq(style.getPropertyValue(alias), value, label + ': alias value');
        eq(style.getPropertyPriority(standard), priority, label + ': standard priority');
        eq(style.getPropertyPriority(alias), priority, label + ': alias priority');
        eq(style.item(0), standard, label + ': canonical name');
        eq(style.length, 1, label + ': single declaration');
        eq(style.cssText, standard + ': ' + value + (priority ? ' !important' : '') + ';', label + ': canonical cssText');
        const before = style.cssText;
        style.setProperty(alias, 'lighter', priority);
        eq(style.cssText, before, label + ': invalid write atomic');
        style.setProperty(standard, 'source-over');
        eq(style.cssText, before, label + ': standard grammar rejects extended operator');
        style.setProperty(standard, 'exclude');
        eq(style.getPropertyValue(alias), 'exclude', label + ': standard replaces alias');
        eq(style.getPropertyPriority(alias), '', label + ': priority replaced');
        eq(style.removeProperty(alias), 'exclude', label + ': alias removes standard');
        eq(style.length, 0, label + ': shared removal');
      }
    }
    for (const value of ['initial', 'inherit', 'unset', 'revert', 'revert-layer', 'var(--operation)', 'env(test, xor)', 'source-over, xor']) {
      const base = make(source); base.seed(alias, value, 'important');
      const style = base.style, label = source + ': deferred/wide/list:' + value;
      eq(style.getPropertyValue(standard), value, label + ': shared value');
      eq(style.getPropertyValue(alias), value, label + ': alias value');
      eq(style.item(0), standard, label + ': shared name');
      style.setProperty('--tokens', '"mask-composite: untouched;"');
      style.setProperty('border', 'var(--edge)');
      eq(style.getPropertyValue(alias), value, label + ': unrelated mutations preserve node');
      eq(style.getPropertyPriority(alias), 'important', label + ': retained priority');
      eq(style.getPropertyValue('--tokens'), '"mask-composite: untouched;"', label + ': custom tokens');
    }
    const base = make(source); base.seed(alias, 'source-over', '');
    const copy = make(source).style; copy.cssText = base.style.cssText;
    eq(copy.getPropertyValue(standard), '', source + ': standard serialized grammar remains strict');
  }
  for (const keyframes of [false, true]) {
    const sheet = new CSSStyleSheet();
    const body = alias + ': var(--operation, destination-out); --tokens: "mask-composite: untouched;";';
    sheet.replaceSync(keyframes ? '@keyframes spin { from {' + body + '}}' : 'div {' + body + '}');
    const rule = keyframes ? sheet.cssRules[0].cssRules[0] : sheet.cssRules[0];
    eq(rule.cssText.includes('mask-composite: var(--operation, destination-out)'), true, 'unmaterialized rule cssText:' + keyframes);
    eq(rule.style.getPropertyValue(standard), 'var(--operation, destination-out)', 'rule shared variable:' + keyframes);
    eq(rule.style.getPropertyValue('--tokens'), '"mask-composite: untouched;"', 'rule tokens:' + keyframes);
    rule.style.setProperty('color', 'blue');
    eq(rule.style.getPropertyValue(alias), 'var(--operation, destination-out)', 'rule retains native node:' + keyframes);
  }
  for (const source of ['attribute', 'cssText', 'rule']) {
    const element = document.createElement('div');
    const sheet = new CSSStyleSheet(); sheet.replaceSync('div {}');
    const style = source === 'rule' ? sheet.cssRules[0].style : element.style;
    const text = alias + ': source-out !important; border: var(--edge); --tokens: "mask-composite: untouched;";';
    if (source === 'attribute') element.setAttribute('style', text); else style.cssText = text;
    eq(style.getPropertyValue(standard), 'source-out', source + ': raw mixed standard value');
    eq(style.getPropertyValue(alias), 'source-out', source + ': raw mixed alias value');
    eq(style.getPropertyPriority(alias), 'important', source + ': raw mixed priority');
    style.setProperty('--changed', 'yes');
    eq(style.getPropertyValue(alias), 'source-out', source + ': raw mixed mutation');
  }
  return JSON.stringify({checks, failures});
})()
"#).expect("mask composite contract should evaluate");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["checks"], 1825, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}

#[test]
fn cssom_url_equality_keeps_unresolved_urls_and_local_references_distinct() {
    let mut vm = new_storage_html_test_vm("https://cssom-url-identity.test/page");
    let result = vm
        .eval(
            r#"
(() => {
  const detached = document.implementation.createHTMLDocument('').createElement('div');
  const attached = document.body.appendChild(document.createElement('div'));
  const check = (el, before, after, expected, changed) => {
    const observer = new MutationObserver(() => {});
    el.style.backgroundImage = 'url(' + JSON.stringify(before) + ')';
    const oldText = el.getAttribute('style');
    observer.observe(el, { attributes: true, attributeOldValue: true });
    el.style.backgroundImage = 'url(' + JSON.stringify(after) + ')';
    const records = observer.takeRecords();
    observer.disconnect();
    if (el.style.backgroundImage !== 'url(' + JSON.stringify(expected) + ')' ||
        records.length !== Number(changed) ||
        (changed && records[0].oldValue !== oldText)) {
      throw new Error(JSON.stringify([before, after, el.style.backgroundImage, records.length]));
    }
  };
  check(detached, 'first.png', 'second.png', 'second.png', true);
  check(detached, 'second.png', 'second.png', 'second.png', false);
  const absolute = new URL('#paint', document.baseURI).href;
  check(attached, '#paint', absolute, absolute, true);
  check(attached, absolute, '#paint', '#paint', true);
  check(attached, 'a.png', './a.png', 'a.png', false);
  return 'ok';
})()
"#,
        )
        .expect("CSSOM should publish writes when the specified URL identity changes");
    assert_eq!(result, "ok");
}

#[test]
fn detached_grouping_css_text_keeps_namespaced_children() {
    let mut vm = new_storage_test_vm("https://detached-cssom-namespace.test/");
    let result = vm
        .eval(
            r#"
(() => {
  for (const access of [0, 1, 2]) {
    const sheet = new CSSStyleSheet();
    sheet.replaceSync('@namespace svg url("http://www.w3.org/2000/svg"); @media all { svg|rect { color: red; } }');
    const media = sheet.cssRules[1];
    const original = media.cssText;
    if (access === 1) void media.cssRules;
    if (access === 2) void media.cssRules[0];
    sheet.deleteRule(1);
    if (media.cssText !== original || media.cssRules.length !== 1) {
      return JSON.stringify([access, media.cssText, original]);
    }
    media.insertRule('.sibling { color: green; }', 0);
    if (media.cssRules.length !== 2 || !media.cssText.includes('svg|rect { color: red; }')) {
      return media.cssText;
    }
    media.deleteRule(0);
    const child = media.cssRules[0];
    child.style.color = 'blue';
    if (!media.cssText.includes('svg|rect { color: blue; }')) return media.cssText;
  }
  return 'ok';
})()
"#,
        )
        .expect("a detached grouping rule should serialize retained child selectors");
    assert_eq!(result, "ok");
}

#[test]
fn detached_keyframes_css_text_serializes_the_name() {
    let mut vm = new_storage_test_vm("https://detached-cssom-keyframes.test/");
    let result = vm
        .eval(
            r#"
(() => {
  for (const name of ['initial', 'slide show', 'escape.me']) {
    for (const access of [0, 1, 2]) {
      const sheet = new CSSStyleSheet();
      sheet.insertRule(`@keyframes "${name}" { from { opacity: 0; } }`);
      const rule = sheet.cssRules[0];
      if (access === 1) void rule.cssRules;
      if (access === 2) void rule.cssRules[0];
      sheet.deleteRule(0);

      const copy = new CSSStyleSheet();
      copy.insertRule(rule.cssText);
      if (copy.cssRules[0].name !== name || copy.cssRules[0].cssRules.length !== 1) {
        return rule.cssText;
      }

      rule.appendRule('to { opacity: 1; }');
      copy.insertRule(rule.cssText);
      if (rule.name !== name || copy.cssRules[0].name !== name ||
          copy.cssRules[0].cssRules.length !== 2) {
        return rule.cssText;
      }
    }
  }
  return 'ok';
})()
"#,
        )
        .expect("a detached keyframes name should survive serialization and reinsertion");
    assert_eq!(result, "ok");
}

#[test]
fn background_declarations_keep_native_priority_and_pending_cascade_ownership() {
    let mut vm = new_parsed_test_vm(
        "https://background-ownership.test/path/",
        "<!doctype html><body>",
    );
    let source = include_str!("background_declaration_ownership.js");
    let result = vm.eval(&format!("JSON.stringify({source})")).unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert!(result["checks"].as_u64().unwrap() > 1000, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}

#[test]
fn unmaterialized_rules_keep_pending_declarations_when_their_parent_detaches() {
    let mut vm = new_storage_test_vm("https://detached-cssom-child-declarations.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('@media all { .x { margin: var(--gap) !important; margin-top: 1px !important; } .remove {} }');
  const media = sheet.cssRules[0];
  sheet.deleteRule(0);
  media.insertRule('.y { padding: var(--gap) !important; padding-top: 2px !important; }', 0);
  media.deleteRule(2);
  const rule = media.cssRules[1];
  const style = rule.style;
  const inserted = media.cssRules[0].style;
  const retained = style.length === 4 &&
    style.getPropertyValue('margin') === '' &&
    style.getPropertyValue('margin-left') === '' &&
    style.getPropertyPriority('margin-left') === 'important';
  style.setProperty('overflow', 'overlay');
  style.setProperty('--token ', 'green', 'important');
  return retained && media.cssRules.length === 2 &&
    inserted.length === 4 &&
    inserted.getPropertyValue('padding') === '' &&
    inserted.getPropertyPriority('padding-left') === 'important' &&
    style.getPropertyPriority('margin-left') === 'important' &&
    style.getPropertyValue('overflow') === 'overlay' &&
    style.getPropertyValue('--token ') === 'green' &&
    style.getPropertyValue('--token') === '' &&
    style.getPropertyPriority('--token ') === 'important' &&
    media.cssText.includes('overflow: overlay;') &&
    media.cssRules[1].style === style;
})()
"#,
        )
        .expect("a detached rule should retain the typed block of each child");
    assert_eq!(result, "true");
}

#[test]
fn detached_keyframes_structure_edits_keep_pending_declarations() {
    let mut vm = new_storage_test_vm("https://detached-cssom-keyframe-declarations.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const sheet = new CSSStyleSheet();
  sheet.insertRule('@keyframes move { from { margin: var(--gap); margin-top: 1px; } to {} }');
  const frames = sheet.cssRules[0];
  sheet.deleteRule(0);
  frames.appendRule('50% { padding: var(--gap); padding-top: 2px; }');
  frames.deleteRule('to');
  return [
    frames.cssRules.length,
    frames.cssRules[0].style.length,
    frames.cssRules[0].style.marginTop,
    frames.cssRules[1].style.length,
    frames.cssRules[1].style.paddingTop
  ].join('|');
})()
"#,
        )
        .expect("editing detached keyframes should preserve typed declarations");
    assert_eq!(result, "2|4|1px|4|2px");
}

#[test]
fn inline_css_text_preserves_css_whitespace_and_priority_tokens() {
    let mut vm = new_storage_test_vm("https://cssom-tokens.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const {style} = document.createElement('div');
  const cases = [
    ['width: 10px\u00a0; height: 20px;', 'height: 20px;'],
    ['width: 10px !important\u00a0; width: 30px;', 'width: 30px;'],
    ['width\u00a0: 10px; height: 20px;', 'height: 20px;'],
    ['cssFloat: left; float: right;', 'float: right;'],
    ['width: 10px !/**/important/**/; width: 30px;', 'width: 10px !important;'],
    ['--token: \u00a0value\u00a0;', '--token: \u00a0value\u00a0;'],
    ['content: "hello !important', 'content: "hello !important";'],
    ['--Token: [value !important', '--Token: [value !important];'],
  ];
  for (const [source, expected] of cases) {
    style.cssText = source;
    if (style.cssText !== expected) {
      throw new Error(`${JSON.stringify(source)} produced ${JSON.stringify(style.cssText)}`);
    }
  }
  return 'ok';
})()
"#,
        )
        .expect("cssText must preserve CSS tokens before parsing declarations");
    assert_eq!(result, "ok");
}

#[test]
fn cssom_preparsed_write_preserves_mutations_and_custom_element_observations() {
    let mut vm = new_storage_test_vm("https://cssom-preparsed-write.test/");
    assert_eq!(
        vm.eval(include_str!("cssom_preparsed_write.js"))
            .expect("CSSOM writes should preserve callback-visible state"),
        "ok"
    );
}

#[test]
fn reentrant_custom_element_style_reactions_keep_the_latest_declarations() {
    let mut vm = new_storage_html_test_vm("https://cssom-reentrant-style.test/");
    assert_eq!(
        vm.eval(
            r#"
(() => {
  const destination = document.body.appendChild(document.createElement('section'));
  class ReentrantStyle extends HTMLElement {
    static observedAttributes = ['style'];
    attributeChangedCallback(name, oldValue, newValue) {
      if (!this.reenter) return;
      const reenter = this.reenter;
      this.reenter = null;
      this.before = [oldValue, newValue, this.style.width, getComputedStyle(this).width];
      reenter(this);
    }
  }
  customElements.define('reentrant-style', ReentrantStyle);
  const cases = [
    ['property', el => el.style.height = '20px', 'width: 10px; height: 20px;', '10px', '20px'],
    ['cssText', el => el.style.cssText = 'height: 30px', 'height: 30px;', 'auto', '30px'],
    ['remove', el => el.removeAttribute('style'), null, 'auto', 'auto'],
    ['move', el => { destination.append(el); el.style.height = '40px'; },
      'width: 10px; height: 40px;', '10px', '40px'],
  ];
  for (const [label, reenter, expectedText, width, height] of cases) {
    const el = document.body.appendChild(document.createElement('reentrant-style'));
    el.reenter = reenter;
    el.style.width = '10px';
    const actual = [el.before, el.getAttribute('style'), el.style.cssText,
      getComputedStyle(el).width, getComputedStyle(el).height];
    const expected = [[null, 'width: 10px;', '10px', '10px'], expectedText, expectedText ?? '',
      width, height];
    if (JSON.stringify(actual) !== JSON.stringify(expected)) {
      throw new Error(`${label} produced ${JSON.stringify(actual)}`);
    }
  }
  return 'ok';
})()
"#,
        )
        .expect("CSSOM state should be published before style attribute reactions"),
        "ok"
    );
}

#[test]
fn cssom_style_reactions_preserve_nested_attribute_records() {
    let mut vm = new_parsed_test_vm(
        "https://cssom-style-reactions-preserve-nested.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const seen = [];
  class StyleProbe extends HTMLElement {
    static get observedAttributes() { return ['style']; }
    attributeChangedCallback() {
      seen.push(this.style.width);
      if (seen.length === 1) this.style.width = '75px';
    }
  }
  customElements.define('x-style-probe', StyleProbe);
  const node = document.createElement('x-style-probe');
  const observer = new MutationObserver(() => {});
  observer.observe(node, {attributeOldValue: true});
  node.style.setProperty('width', '25px');
  const records = observer.takeRecords();
  return [...seen, records.length, records[0].oldValue === null, records[1].oldValue,
          node.getAttribute('style')].join('|');
})()
"#,
        )
        .expect("retain both style records across a reentrant custom element write");
    assert_eq!(result, "25px|75px|2|true|width: 25px;|width: 75px;");
}

#[test]
fn inline_style_noop_preserves_attribute_text_and_custom_element_reactions() {
    let mut vm = new_storage_html_test_vm("https://cssom-noop.test/");
    assert_eq!(
        vm.eval(r#"
(() => {
  const reactions = [];
  class MutationProbe extends HTMLElement {
    static observedAttributes = ['style'];
    attributeChangedCallback(name, oldValue, newValue) { reactions.push([oldValue, newValue]); }
  }
  customElements.define('mutation-probe', MutationProbe);
  const el = document.body.appendChild(document.createElement('mutation-probe'));
  const observer = new MutationObserver(() => {});
  observer.observe(el, {attributes: true, attributeOldValue: true});
  const check = (name, mutate, expectedText, records, expectedReactions) => {
    mutate();
    const actual = [el.getAttribute('style'), observer.takeRecords().map(r => r.oldValue), reactions.splice(0)];
    if (JSON.stringify(actual) !== JSON.stringify([expectedText, records, expectedReactions])) {
      throw new Error(`${name} produced ${JSON.stringify(actual)}`);
    }
  };
  const raw = 'width:10px;/* original */';
  el.setAttribute('style', raw);
  observer.takeRecords();
  reactions.length = 0;
  check('same width', () => el.style.width = '10px', raw, [], [[raw, raw]]);
  check('same setProperty', () => el.style.setProperty('width', '10px'), raw, [], [[raw, raw]]);
  check('invalid width', () => el.style.width = 'invalid', raw, [], [[raw, raw]]);
  check('missing height', () => el.style.removeProperty('height'), raw, [], [[raw, raw]]);
  check('same setAttribute', () => el.setAttribute('style', raw), raw, [raw], [[raw, raw]]);
  const canonical = 'width: 10px;';
  check('cssText', () => el.style.cssText = canonical, canonical, [raw], [[raw, canonical]]);
  check('same cssText', () => el.style.cssText = canonical, canonical, [canonical], [[canonical, canonical]]);
  el.style.height = '20px';
  el.style.width = '11px';
  if (el.style.cssText !== 'width: 11px; height: 20px;') throw new Error(el.style.cssText);
  el.style.marginLeft = '1px';
  el.style.marginInlineStart = '2px';
  el.style.marginLeft = '1px';
  if (!el.style.cssText.endsWith('margin-inline-start: 2px; margin-left: 1px;') ||
      getComputedStyle(el).marginLeft !== '1px') throw new Error('logical order');
  el.style.backgroundImage = 'url(a.png)';
  const former = el.getAttribute('style');
  el.style.backgroundImage = 'url(./a.png)';
  if (el.getAttribute('style') !== former || !el.style.backgroundImage.includes('"a.png"')) {
    throw new Error('equivalent URLs should preserve the existing spelling');
  }
  return 'ok';
})()
"#)
        .expect("CSSOM must preserve the observable effects of no-op writes"),
        "ok"
    );
}

#[test]
fn detached_css_style_css_text_parses_serializes_and_tracks_order() {
    let mut vm = new_storage_test_vm("https://detached-style-css-text.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<html><body></body></html>', 'text/html');
  const style = doc.createElement('div').style;
  style.cssText = 'color: red; background-image: url("a;b"); margin: 0 !important; broken';
  const afterCssText = [
    style.length,
    style.item(0),
    style.item(1),
    style.item(2),
    style.item(3),
    style.getPropertyValue('color'),
    style.getPropertyValue('background-image'),
    style.getPropertyValue('margin'),
    style.getPropertyPriority('margin'),
    style.cssText
  ].join(',');
  style.setProperty('display', 'none');
  style.setProperty('color', 'blue');
  style.setProperty('opacity', '0.5', 'invalid');
  const removed = style.removeProperty('background-image');
  const afterMutation = [
    style.length,
    style.item(0),
    style.item(1),
    style.item(2),
    style.getPropertyValue('color'),
    style.getPropertyValue('display'),
    style.getPropertyValue('opacity'),
    removed,
    style.cssText
  ].join(',');
  const ownInternalSlotCount = Object.getOwnPropertyNames(style)
    .filter((key) => key.startsWith('__moli'))
    .length;
  const sheet = new CSSStyleSheet();
  sheet.insertRule('.x { color: red; }', 0);
  const ruleStyle = sheet.cssRules[0].style;
  ruleStyle.setProperty('margin-left', '4px', 'important');
  const ruleOwnInternalSlotCount = Object.getOwnPropertyNames(ruleStyle)
    .filter((key) => key.startsWith('__moli'))
    .length;
  const ruleStyleSync = [
    ruleStyle.getPropertyPriority('margin-left'),
    sheet.cssRules[0].cssText.includes('margin-left: 4px !important')
  ].join(',');
  style.cssText = null;
  return [
    afterCssText,
    afterMutation,
    ownInternalSlotCount,
    ruleOwnInternalSlotCount,
    ruleStyleSync,
    style.length,
    style.cssText
  ].join('|');
})()
"#,
        )
        .expect("detached CSSStyleDeclaration cssText should parse and serialize");

    assert_eq!(
        result,
        "6,color,background-image,margin-top,margin-right,red,url(\"a;b\"),0px,important,color: red; background-image: url(\"a;b\"); margin: 0px !important;|6,color,margin-top,margin-right,blue,none,,url(\"a;b\"),color: blue; margin: 0px !important; display: none;|0|0|important,true|0|"
    );
}
#[test]
fn cssom_text_decoration_longhands_reject_invalid_values_and_normalize_valid_ones() {
    let mut vm = new_storage_test_vm("https://cssom-text-decoration.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const style = document.createElement('div').style;
  const lineExposed = 'text-decoration-line' in style && 'textDecorationLine' in style;
  const insetExposed = 'text-decoration-inset' in style && 'textDecorationInset' in style;
  const skipInkExposed = 'text-decoration-skip-ink' in style && 'textDecorationSkipInk' in style;
  const skipSpacesExposed = 'text-decoration-skip-spaces' in style && 'textDecorationSkipSpaces' in style;
  const styleExposed = 'text-decoration-style' in style && 'textDecorationStyle' in style;
  const thicknessExposed = 'text-decoration-thickness' in style && 'textDecorationThickness' in style;
  const underlineOffsetExposed = 'text-underline-offset' in style && 'textUnderlineOffset' in style;
  const underlinePositionExposed = 'text-underline-position' in style && 'textUnderlinePosition' in style;

  style.setProperty('text-decoration-line', 'overline underline');
  const lineCanonical = style.getPropertyValue('text-decoration-line');
  style.setProperty('text-decoration-line', 'underline underline');
  const lineAfterInvalid = style.getPropertyValue('text-decoration-line');
  style.setProperty('text-decoration-line', 'Spelling-Error');
  const spelling = style.getPropertyValue('text-decoration-line');
  style.setProperty('text-decoration-line', 'underline/**/overline');
  const commentWhitespace = style.getPropertyValue('text-decoration-line');

  style.setProperty('text-decoration-style', 'WAVY');
  const styleCanonical = style.getPropertyValue('text-decoration-style');
  style.setProperty('text-decoration-style', 'solid wavy');
  const styleAfterInvalid = style.getPropertyValue('text-decoration-style');

  style.setProperty('text-decoration-skip-ink', 'ALL');
  const skipInkCanonical = style.getPropertyValue('text-decoration-skip-ink');
  style.setProperty('text-decoration-skip-ink', 'auto none');
  const skipInkAfterInvalid = style.getPropertyValue('text-decoration-skip-ink');

  style.setProperty('text-decoration-skip-spaces', 'end start');
  const skipSpacesCanonical = style.getPropertyValue('text-decoration-skip-spaces');
  style.setProperty('text-decoration-skip-spaces', 'all start');
  const skipSpacesAfterInvalid = style.getPropertyValue('text-decoration-skip-spaces');

  style.setProperty('text-decoration-inset', '0px 0px');
  const insetCollapsed = style.getPropertyValue('text-decoration-inset');
  style.setProperty('text-decoration-inset', 'calc(1em / 4) calc(-1ch)');
  const insetMath = style.getPropertyValue('text-decoration-inset');

  style.setProperty('text-decoration-thickness', '10e2');
  const invalidThickness = style.getPropertyValue('text-decoration-thickness');
  style.setProperty('text-decoration-thickness', 'calc(40% - 20px)');
  const mathThickness = style.getPropertyValue('text-decoration-thickness');
  style.setProperty('text-decoration-thickness', 'from-font');
  const fromFont = style.getPropertyValue('text-decoration-thickness');

  style.setProperty('text-underline-offset', 'from-font');
  const invalidOffset = style.getPropertyValue('text-underline-offset');
  style.setProperty('text-underline-offset', 'calc(45% - 0.3em)');
  const mathOffset = style.getPropertyValue('text-underline-offset');
  style.setProperty('text-underline-position', 'right under');
  const underlinePositionCanonical = style.getPropertyValue('text-underline-position');
  style.setProperty('text-underline-position', 'left right');
  const underlinePositionAfterInvalid = style.getPropertyValue('text-underline-position');

  style.setProperty('text-decoration', 'overline from-font dotted green');
  const shorthand = style.getPropertyValue('text-decoration');
  const shorthandLine = style.getPropertyValue('text-decoration-line');
  const shorthandThickness = style.getPropertyValue('text-decoration-thickness');
  const shorthandStyle = style.getPropertyValue('text-decoration-style');
  const shorthandColor = style.getPropertyValue('text-decoration-color');
  style.setProperty('text-decoration', 'double overline underline dotted');
  const shorthandAfterInvalid = style.getPropertyValue('text-decoration');

  const sheet = new CSSStyleSheet();
  sheet.insertRule('div {}');
  const rule = sheet.cssRules[0].style;
  rule.setProperty('text-decoration-line', 'Grammar-Error');
  const ruleLine = rule.getPropertyValue('text-decoration-line');
  rule.setProperty('text-decoration-style', 'dashed');
  const ruleStyle = rule.getPropertyValue('text-decoration-style');
  rule.setProperty('text-decoration-style', 'solid wavy');
  const ruleStyleAfterInvalid = rule.getPropertyValue('text-decoration-style');
  rule.setProperty('text-decoration-skip-ink', 'none');
  const ruleSkipInk = rule.getPropertyValue('text-decoration-skip-ink');
  rule.setProperty('text-decoration-skip-spaces', 'all');
  const ruleSkipSpaces = rule.getPropertyValue('text-decoration-skip-spaces');
  rule.setProperty('text-underline-position', 'right from-font');
  const ruleUnderlinePosition = rule.getPropertyValue('text-underline-position');

  return [
    lineExposed,
    insetExposed,
    skipInkExposed,
    skipSpacesExposed,
    styleExposed,
    thicknessExposed,
    underlineOffsetExposed,
    underlinePositionExposed,
    CSS.supports('text-decoration', 'overline from-font dotted green'),
    CSS.supports('text-decoration', 'double overline underline dotted'),
    CSS.supports('text-decoration-inset', 'calc(1em / 4) calc(-1ch)'),
    CSS.supports('text-decoration-skip-ink', 'all'),
    CSS.supports('text-decoration-skip-ink', 'auto none'),
    CSS.supports('text-decoration-skip-spaces', 'end start'),
    CSS.supports('text-decoration-skip-spaces', 'all start'),
    CSS.supports('text-decoration-style', 'wavy'),
    CSS.supports('text-decoration-style', 'solid wavy'),
    CSS.supports('text-decoration-line', 'spelling-error'),
    CSS.supports('text-decoration-line', 'Grammar-Error'),
    CSS.supports('text-decoration-style', 'blink'),
    CSS.supports('text-underline-position', 'right under'),
    CSS.supports('text-underline-position', 'left right'),
    lineCanonical,
    lineAfterInvalid,
    spelling,
    commentWhitespace,
    skipInkCanonical,
    skipInkAfterInvalid,
    skipSpacesCanonical,
    skipSpacesAfterInvalid,
    insetCollapsed,
    insetMath,
    styleCanonical,
    styleAfterInvalid,
    invalidThickness,
    mathThickness,
    fromFont,
    invalidOffset,
    mathOffset,
    underlinePositionCanonical,
    underlinePositionAfterInvalid,
    shorthand,
    shorthandLine,
    shorthandThickness,
    shorthandStyle,
    shorthandColor,
    shorthandAfterInvalid,
    ruleLine,
    ruleStyle,
    ruleStyleAfterInvalid,
    ruleSkipInk,
    ruleSkipSpaces,
    ruleUnderlinePosition
  ].join('|');
})()
"#,
        )
        .expect("text decoration CSSOM parser probe should evaluate");

    assert_eq!(
        result,
        "true|true|true|true|true|true|true|true|true|false|true|true|false|true|false|true|false|true|true|false|true|false|underline overline|underline overline|spelling-error|underline overline|all|all|start end|start end|0px|calc(0.25em) calc(-1ch)|wavy|wavy||calc(40% - 20px)|from-font||calc(45% - 0.3em)|under right|under right|overline from-font dotted green|overline|from-font|dotted|green|overline from-font dotted green|grammar-error|dashed|dashed|none|all|from-font right"
    );
}
#[test]
fn cssom_text_decoration_paint_and_webkit_text_stroke_parse() {
    let mut vm = new_storage_test_vm("https://cssom-fill-stroke.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const style = document.createElement('div').style;
  const exposed = [
    'text-decoration-fill' in style,
    'textDecorationFill' in style,
    'text-decoration-stroke' in style,
    'textDecorationStroke' in style,
    '-webkit-text-stroke' in style,
    'webkitTextStroke' in style,
    '-webkit-text-stroke-color' in style,
    'webkitTextStrokeColor' in style,
    '-webkit-text-stroke-width' in style,
    'webkitTextStrokeWidth' in style
  ].join(',');

  style.setProperty('text-decoration-fill', 'match-text');
  const fillMatchText = style.getPropertyValue('text-decoration-fill');
  style.setProperty('text-decoration-fill', 'rgb(12, 34, 56)');
  const fillColor = style.textDecorationFill;
  style.setProperty('text-decoration-fill', 'none red');
  const fillAfterInvalid = style.getPropertyValue('text-decoration-fill');

  style.setProperty('text-decoration-stroke', 'context-fill');
  const strokeContext = style.getPropertyValue('text-decoration-stroke');
  style.setProperty('text-decoration-stroke', 'auto');
  const strokeAfterInvalid = style.getPropertyValue('text-decoration-stroke');

  style.setProperty('-webkit-text-stroke', 'green');
  const webkitColorOnly = [
    style.getPropertyValue('-webkit-text-stroke'),
    style.getPropertyValue('-webkit-text-stroke-width'),
    style.getPropertyValue('-webkit-text-stroke-color')
  ].join(',');

  style.setProperty('-webkit-text-stroke', '3px');
  const webkitWidthOnly = [
    style.webkitTextStroke,
    style.webkitTextStrokeWidth,
    style.webkitTextStrokeColor
  ].join(',');

  style.setProperty('-webkit-text-stroke', '1px red');
  const webkitBoth = style.getPropertyValue('-webkit-text-stroke');

  return [
    exposed,
    CSS.supports('text-decoration-fill', 'match-text'),
    CSS.supports('text-decoration-fill', 'none red'),
    CSS.supports('text-decoration-stroke', 'url("https://example.com/") rgb(12, 34, 56)'),
    CSS.supports('-webkit-text-stroke', '1px red'),
    CSS.supports('-webkit-text-stroke', '1px 2px red'),
    fillMatchText,
    fillColor,
    fillAfterInvalid,
    strokeContext,
    strokeAfterInvalid,
    webkitColorOnly,
    webkitWidthOnly,
    webkitBoth
  ].join('|');
})()
"#,
        )
        .expect("fill/stroke CSSOM parser probe should evaluate");

    assert_eq!(
        result,
        "true,true,true,true,true,true,true,true,true,true|true|false|true|true|false|match-text|rgb(12, 34, 56)|rgb(12, 34, 56)|context-fill|context-fill|0px green,0px,green|3px currentcolor,3px,currentcolor|1px red"
    );
}
#[test]
fn cssom_text_shadow_accepts_valid_values_and_rejects_invalid_ones() {
    let mut vm = new_storage_test_vm("https://cssom-text-shadow.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const style = document.createElement('div').style;
  const exposed = 'text-shadow' in style && 'textShadow' in style;

  style.setProperty('text-shadow', 'none');
  const none = style.getPropertyValue('text-shadow');

  style.textShadow = '10px 20px 30px lime';
  const colorLast = style.getPropertyValue('text-shadow');

  style.setProperty('text-shadow', 'calc(1em + 2px) calc(3em + 4px) calc(5em + 6px)');
  const math = style.textShadow;

  style.setProperty('text-shadow', '10px 20px, 30px 40px');
  const list = style.getPropertyValue('text-shadow');

  style.setProperty('text-shadow', '10px 20px -1px');
  const afterInvalid = style.getPropertyValue('text-shadow');

  return [
    exposed,
    CSS.supports('text-shadow', '10px 20px 30px lime'),
    CSS.supports('text-shadow', '10px 20px -1px'),
    none,
    colorLast,
    math,
    list,
    afterInvalid
  ].join('|');
})()
"#,
        )
        .expect("text-shadow CSSOM parser probe should evaluate");

    assert_eq!(
        result,
        "true|true|false|none|lime 10px 20px 30px|calc(1em + 2px) calc(3em + 4px) calc(5em + 6px)|10px 20px, 30px 40px|10px 20px, 30px 40px"
    );
}
#[test]
fn cssom_text_emphasis_properties_parse_and_normalize() {
    let mut vm = new_storage_test_vm("https://cssom-text-emphasis.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const style = document.createElement('div').style;
  const shorthandExposed = 'text-emphasis' in style && 'textEmphasis' in style;
  const colorExposed = 'text-emphasis-color' in style && 'textEmphasisColor' in style;
  const positionExposed = 'text-emphasis-position' in style && 'textEmphasisPosition' in style;
  const styleExposed = 'text-emphasis-style' in style && 'textEmphasisStyle' in style;

  style.setProperty('text-emphasis-style', 'open sesame');
  const emphasisStyle = style.getPropertyValue('text-emphasis-style');
  style.setProperty('text-emphasis-style', 'filled open');
  const emphasisStyleAfterInvalid = style.getPropertyValue('text-emphasis-style');

  style.setProperty('text-emphasis-position', 'right under');
  const emphasisPosition = style.getPropertyValue('text-emphasis-position');
  style.setProperty('text-emphasis-position', 'left right');
  const emphasisPositionAfterInvalid = style.getPropertyValue('text-emphasis-position');

  style.setProperty('text-emphasis', 'dot red');
  const shorthand = style.getPropertyValue('text-emphasis');
  const shorthandStyle = style.getPropertyValue('text-emphasis-style');
  const shorthandColor = style.getPropertyValue('text-emphasis-color');
  style.setProperty('text-emphasis', 'filled open');
  const shorthandAfterInvalid = style.getPropertyValue('text-emphasis');

  const sheet = new CSSStyleSheet();
  sheet.insertRule('div {}');
  const rule = sheet.cssRules[0].style;
  rule.setProperty('text-emphasis-position', 'over left');
  const rulePosition = rule.getPropertyValue('text-emphasis-position');
  rule.setProperty('text-emphasis', 'dot red');
  const ruleStyle = rule.getPropertyValue('text-emphasis-style');
  const ruleColor = rule.getPropertyValue('text-emphasis-color');

  return [
    shorthandExposed,
    colorExposed,
    positionExposed,
    styleExposed,
    CSS.supports('text-emphasis-style', 'open sesame'),
    CSS.supports('text-emphasis-style', 'filled open'),
    CSS.supports('text-emphasis-position', 'right under'),
    CSS.supports('text-emphasis-position', 'left right'),
    CSS.supports('text-emphasis', 'dot red'),
    CSS.supports('text-emphasis', 'filled open'),
    emphasisStyle,
    emphasisStyleAfterInvalid,
    emphasisPosition,
    emphasisPositionAfterInvalid,
    shorthand,
    shorthandStyle,
    shorthandColor,
    shorthandAfterInvalid,
    rulePosition,
    ruleStyle,
    ruleColor
  ].join('|');
})()
"#,
        )
        .expect("text-emphasis CSSOM parser probe should evaluate");

    assert_eq!(
        result,
        "true|true|true|true|true|false|true|false|true|false|open sesame|open sesame|under|under|dot red|dot|red|dot red|over left|dot|red"
    );
}
#[test]
fn css_descriptor_at_rules_serialize_css_text_without_newlines() {
    let mut vm = new_storage_test_vm("https://css-at-rule-newline-serialization.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const sheet = new CSSStyleSheet();
  sheet.insertRule(`@font-face {
    src: local("foo");
    font-family: foo;
    font-weight: bold;
  }`, 0);
  sheet.insertRule(`@counter-style foo {
    system: cyclic;
    symbols: "*";
    suffix: " ";
  }`, 1);
  return [
    sheet.cssRules[0] instanceof CSSFontFaceRule,
    sheet.cssRules[0].cssText.includes('\n'),
    sheet.cssRules[0].cssText,
    sheet.cssRules[1] instanceof CSSCounterStyleRule,
    sheet.cssRules[1].cssText.includes('\n'),
    sheet.cssRules[1].cssText
  ].join('|');
})()
"#,
        )
        .expect("descriptor at-rule cssText newline serialization should evaluate");

    assert_eq!(
        result,
        r#"true|false|@font-face { font-family: foo; src: local("foo"); font-weight: bold; }|true|false|@counter-style foo { system: cyclic; suffix: " "; symbols: "*"; }"#
    );
}
#[test]
fn detached_css_style_item_uses_webidl_index_conversion() {
    let mut vm = new_storage_test_vm("https://detached-style-item-conversion.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<html><body></body></html>', 'text/html');
  const style = doc.createElement('div').style;
  style.cssText = 'color: red; background-color: blue;';
  function probe(callback) {
    try {
      return callback();
    } catch (error) {
      return 'throw:' + error.name;
    }
  }
  return [
    probe(() => style.item()),
    probe(() => style.item(undefined)),
    probe(() => style.item(null)),
    probe(() => style.item(NaN)),
    probe(() => style.item('1')),
    probe(() => style.item(-1)),
    probe(() => style.item(99)),
    probe(() => style.item(Symbol()))
  ].join('|');
})()
"#,
        )
        .expect("detached CSSStyleDeclaration item conversion should evaluate");

    assert_eq!(
        result,
        "throw:TypeError|color|color|color|background-color|||throw:TypeError"
    );
}
#[test]
fn detached_css_style_methods_parse_webidl_arguments() {
    let mut vm = new_storage_test_vm("https://detached-style-webidl-args.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<html><body></body></html>', 'text/html');
  const style = doc.createElement('div').style;
  function probe(callback) {
    try {
      return callback();
    } catch (error) {
      return 'throw:' + error.name;
    }
  }
  style.setProperty('color', 'red');
  const removed = style.setProperty('color', null);
  style.setProperty('margin', '1px', null);
  style.setProperty('display', 'none', 'IMPORTANT');
  return [
    removed,
    style.getPropertyValue('color'),
    style.getPropertyValue('margin'),
    style.getPropertyPriority('margin'),
    style.getPropertyPriority('display'),
    probe(() => style.setProperty('opacity', '0.5', Symbol())),
    probe(() => style.getPropertyValue(Symbol())),
    style.getPropertyValue('opacity')
  ].join('|');
})()
"#,
        )
        .expect("detached CSSStyleDeclaration WebIDL args should evaluate");

    assert_eq!(result, "||1px||important|throw:TypeError|throw:TypeError|");
}
#[test]
fn detached_css_style_named_properties_sync_with_declaration_store() {
    let mut vm = new_storage_test_vm("https://detached-style-named-properties.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<html><body></body></html>', 'text/html');
  const style = doc.createElement('div').style;
  style.backgroundColor = 'rgb(0 128 0 / 50%)';
  style.marginTop = '4px';
  style.cssFloat = 'left';
  style['border-top'] = '1px solid red';
  const afterNamedSet = [
    style.length,
    style.item(0),
    style.item(1),
    style.item(2),
    style.item(3),
    style.item(4),
    style.item(5),
    style.getPropertyValue('background-color'),
    style.getPropertyValue('margin-top'),
    style.getPropertyValue('float'),
    style.getPropertyValue('border-top'),
    style.backgroundColor,
    style.marginTop,
    style.cssFloat,
    style.borderTop,
    style.cssText
  ].join(',');
  style.setProperty('background-color', 'blue');
  style.cssText = 'padding-left: 2px; z-index: 10;';
  const afterCssText = [
    style.length,
    style.item(0),
    style.item(1),
    style.paddingLeft,
    style.zIndex,
    style.getPropertyValue('padding-left'),
    style.getPropertyValue('z-index'),
    style.backgroundColor
  ].join(',');
  return [afterNamedSet, afterCssText].join('|');
})()
"#,
        )
        .expect("detached CSSStyleDeclaration named properties should sync");

    assert_eq!(
        result,
        "6,background-color,margin-top,float,border-top-width,border-top-style,border-top-color,rgba(0, 128, 0, 0.5),4px,left,1px solid red,rgba(0, 128, 0, 0.5),4px,left,1px solid red,background-color: rgba(0, 128, 0, 0.5); margin-top: 4px; float: left; border-top: 1px solid red;|2,padding-left,z-index,2px,10,2px,10,"
    );
}
#[test]
fn detached_css_text_setter_uses_stylo_declaration_block_semantics() {
    let mut vm = new_storage_test_vm("https://detached-style-pdb-csstext.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<html><body></body></html>', 'text/html');
  const style = doc.createElement('div').style;
  style.cssText = 'color: invalid; color: red !important; padding: 1px 2px; width: 0;';
  const canonical = [
    style.length,
    style.item(0),
    style.item(1),
    style.getPropertyValue('color'),
    style.getPropertyPriority('color'),
    style.getPropertyValue('padding-left'),
    style.getPropertyValue('padding'),
    style.getPropertyValue('width'),
    style.cssText
  ].join('|');

  style.cssText = 'display: block; width: 0; display: flex;';
  const duplicate = [
    style.length,
    Array.from({ length: style.length }, (_, index) => style.item(index)).join(','),
    style.display,
    style.width,
    style.cssText
  ].join('|');

  style.cssText = '--token: value; width: calc(7px * up); -webkit-text-fill-color: red; padding: calc(calc(1px)) 2px;';
  const pdbFirst = [
    style.length,
    Array.from({ length: style.length }, (_, index) => style.item(index)).join(','),
    style.getPropertyValue('--token'),
    style.getPropertyValue('width'),
    style.getPropertyValue('-webkit-text-fill-color'),
    style.getPropertyValue('padding'),
    style.cssText
  ].join('|');

  return [canonical, duplicate, pdbFirst].join('/');
})()
"#,
        )
        .expect("detached CSSStyleDeclaration cssText setter should use Stylo declarations");

    assert_eq!(
        result,
        "6|padding-top|padding-right|red|important|2px|1px 2px|0px|padding: 1px 2px; width: 0px; color: red !important;/2|width,display|flex|0px|width: 0px; display: flex;/6|--token,-webkit-text-fill-color,padding-top,padding-right,padding-bottom,padding-left|value||red|calc(1px) 2px|--token: value; -webkit-text-fill-color: red; padding: calc(1px) 2px;"
    );
}
#[test]
fn inline_css_text_expands_background_and_preserves_compatibility_shorthands() {
    let mut vm = new_storage_test_vm("https://inline-style-pdb-preserved-shorthand.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const style = document.createElement('div').style;
  style.cssText = 'color: red; background: blue';
  const background = [
    style.length,
    style.item(0),
    Array.from(style).filter(name => name !== 'color').sort().join('/'),
    style.getPropertyValue('background'),
    style.getPropertyValue('background-color'),
    style.cssText
  ].join(',');

  style.cssText = 'background: url(http://example.com/image.png)';
  const url = style.getPropertyValue('background');

  style.cssText = '';
  style.gap = '10px 10px';
  const namedGap = [
    style.length,
    style.item(0),
    style.item(1),
    style.getPropertyValue('gap'),
    style.gap,
    style.cssText
  ].join(',');
  style.cssText = '';
  style.setProperty('gap', '10px 10px');
  const methodGap = [
    style.length,
    style.item(0),
    style.item(1),
    style.getPropertyValue('gap'),
    style.gap,
    style.cssText
  ].join(',');

  style.cssText = '';
  style.rowGap = '567px';
  style.columnGap = '567px';
  style.rowGap = '1234';
  style.setProperty('column-gap', '1234');
  const gapUnitlessRejection = [
    style.length,
    style.item(0),
    style.item(1),
    style.rowGap,
    style.columnGap,
    style.getPropertyValue('row-gap'),
    style.getPropertyValue('column-gap'),
    style.cssText
  ].join(',');

  style.cssText = '';
  style.scrollMarginTop = '0';
  style.scrollPaddingBottom = '0';
  style.columnWidth = '0';
  style.columnRuleWidth = '0';
  style.shapeMargin = '0';
  const structuredCompatSerializers = [
    style.length,
    Array.from({ length: style.length }, (_, index) => style.item(index)).join('/'),
    style.scrollMarginTop,
    style.scrollPaddingBottom,
    style.columnWidth,
    style.columnRuleWidth,
    style.shapeMargin,
    style.getPropertyValue('scroll-margin-top'),
    style.getPropertyValue('scroll-padding-bottom'),
    style.getPropertyValue('column-width'),
    style.getPropertyValue('column-rule-width'),
    style.getPropertyValue('shape-margin'),
    style.cssText
  ].join(',');

  style.cssText = '';
  style.scrollSnapAlign = 'start start';
  const scrollSnapAlign = [
    style.length,
    style.item(0),
    style.scrollSnapAlign,
    style.getPropertyValue('scroll-snap-align'),
    style.cssText
  ].join(',');

  style.cssText = '';
  style.overflowX = 'overlay';
  style.overflowY = 'hidden';
  const overflowOverlay = [
    style.overflow,
    style.overflowX,
    style.overflowY
  ].join(',');

  return [
    background,
    url,
    namedGap,
    methodGap,
    gapUnitlessRejection,
    [
      CSS.supports('scroll-margin-top', '0'),
      CSS.supports('scroll-padding-bottom', '0'),
      CSS.supports('column-width', '0'),
      CSS.supports('column-rule-width', '0'),
      CSS.supports('shape-margin', '0'),
      CSS.supports('scroll-snap-align', 'start start'),
      CSS.supports('scroll-snap-align', 'start invalid'),
      structuredCompatSerializers
    ].join(','),
    scrollSnapAlign,
    overflowOverlay
  ].join('|');
})()
"#,
        )
        .expect("inline preserved shorthand style probe should evaluate");

    assert_eq!(
        result,
        r#"10,color,background-attachment/background-clip/background-color/background-image/background-origin/background-position-x/background-position-y/background-repeat/background-size,blue,blue,color: red; background: blue;|url("http://example.com/image.png")|2,row-gap,column-gap,10px,10px,gap: 10px;|2,row-gap,column-gap,10px,10px,gap: 10px;|2,row-gap,column-gap,567px,567px,567px,567px,gap: 567px;|true,true,true,true,true,true,false,5,scroll-margin-top/scroll-padding-bottom/column-width/column-rule-width/shape-margin,0px,0px,0px,0px,0px,0px,0px,0px,0px,0px,scroll-margin-top: 0px; scroll-padding-bottom: 0px; column-width: 0px; column-rule-width: 0px; shape-margin: 0px;|1,scroll-snap-align,start,start,scroll-snap-align: start;|overlay hidden,overlay,hidden"#
    );
}
#[test]
fn detached_css_property_writes_use_stylo_declaration_block_semantics() {
    let mut vm = new_storage_test_vm("https://detached-style-pdb-property-writes.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<html><body></body></html>', 'text/html');
  const style = doc.createElement('div').style;
  style.width = '10px';
  style.width = 'bad';
  const invalidWidthPreservesOldValue = style.width;
  style.setProperty('width', '0');
  style.backgroundColor = 'not-a-color';
  const invalidColor = style.backgroundColor;
  style.backgroundColor = 'rgb(0 128 0 / 50%)';
  style.setProperty('padding', '1px 2px');
  return [
    invalidWidthPreservesOldValue,
    style.width,
    invalidColor,
    style.backgroundColor,
    style.getPropertyValue('padding-left'),
    style.getPropertyValue('padding'),
    style.cssText
  ].join('|');
})()
"#,
        )
        .expect("detached CSSStyleDeclaration property writes should use Stylo declarations");

    assert_eq!(
        result,
        "10px|0px||rgba(0, 128, 0, 0.5)|2px|1px 2px|width: 0px; background-color: rgba(0, 128, 0, 0.5); padding: 1px 2px;"
    );
}
#[test]
fn detached_css_property_queries_use_stylo_declaration_block_lookup() {
    let mut vm = new_storage_test_vm("https://detached-style-pdb-property-query.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<html><body></body></html>', 'text/html');
  const style = doc.createElement('div').style;
  style.setProperty('overflow', 'hidden visible', 'important');
  return [
    style.length,
    Array.from({ length: style.length }, (_, index) => style.item(index)).join(','),
    style.getPropertyValue('overflow'),
    style.getPropertyPriority('overflow'),
    style.getPropertyValue('overflow-x'),
    style.getPropertyPriority('overflow-x'),
    style.getPropertyValue('overflow-y'),
    style.getPropertyPriority('overflow-y'),
    style.cssText
  ].join('|');
})()
"#,
        )
        .expect("detached CSSStyleDeclaration property queries should use Stylo declarations");

    assert_eq!(
        result,
        "2|overflow-x,overflow-y|hidden visible|important|hidden|important|visible|important|overflow: hidden visible !important;"
    );
}
#[test]
fn detached_css_pdb_backing_preserves_supplemental_side_table_semantics() {
    let mut vm = new_storage_test_vm("https://detached-style-pdb-backing.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<html><body></body></html>', 'text/html');
  const style = doc.createElement('div').style;
  style.setProperty('padding', '1px 2px', 'important');
  style.setProperty('--token', 'value');
  style.setProperty('-webkit-text-fill-color', 'red');
  style.marginLeft = '4px';

  const names = Array.from({ length: style.length }, (_, index) => style.item(index));
  const cssText = style.cssText;
  const before = [
    style.length,
    names.slice(0, 4).join('/'),
    names.includes('--token'),
    names.includes('-webkit-text-fill-color'),
    names.at(-1),
    style.getPropertyValue('padding'),
    style.getPropertyPriority('padding'),
    style.getPropertyValue('--token'),
    style.getPropertyValue('-webkit-text-fill-color'),
    style.marginLeft,
    cssText.includes('padding: 1px 2px !important;'),
    cssText.includes('--token: value;'),
    cssText.includes('-webkit-text-fill-color: red;')
  ].join(',');

  const removed = style.removeProperty('padding');
  const afterNames = Array.from({ length: style.length }, (_, index) => style.item(index));
  const after = [
    removed,
    style.length,
    afterNames.includes('padding-left'),
    style.getPropertyValue('padding'),
    style.marginLeft,
    style.getPropertyValue('--token'),
    style.getPropertyValue('-webkit-text-fill-color')
  ].join(',');

  style.cssText = '';
  style.paddingLeft = '1px';
  style.setProperty('all', 'inherit');
  const allAfterPdbProperty = [
    style.paddingLeft,
    style.getPropertyPriority('padding-left')
  ].join('/');

  style.cssText = '';
  style.setProperty('all', 'inherit');
  style.setProperty('padding-left', '1px', 'important');
  const pdbPropertyAfterAll = [
    style.paddingLeft,
    style.getPropertyPriority('padding-left')
  ].join('/');

  return [before, after, allAfterPdbProperty, pdbPropertyAfterAll].join('|');
})()
"#,
        )
        .expect("detached PDB backing should preserve supplemental side table semantics");

    assert_eq!(
        result,
        "7,padding-top/padding-right/padding-bottom/padding-left,true,true,margin-left,1px 2px,important,value,red,4px,true,true,true|1px 2px,3,false,,4px,value,red|inherit/|1px/important"
    );
}
#[test]
fn detached_css_pdb_queries_ignore_unrelated_supplemental_entries() {
    let mut vm = new_storage_test_vm("https://detached-style-pdb-mixed-query.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<html><body></body></html>', 'text/html');
  const style = doc.createElement('div').style;
  style.setProperty('grid-column-start', '1', 'important');
  style.setProperty('grid-column-end', '3', 'important');
  style.setProperty('user-select', 'none');
  style.setProperty('--token', 'value');
    style.setProperty('-webkit-text-fill-color', 'red');

  return [
    style.getPropertyValue('grid-column'),
    style.getPropertyPriority('grid-column'),
    style.getPropertyValue('grid-column-start'),
    style.getPropertyPriority('grid-column-end'),
    style.getPropertyValue('user-select'),
    style.getPropertyValue('--token'),
    style.getPropertyValue('-webkit-text-fill-color')
  ].join('|');
})()
"#,
        )
        .expect("detached PDB queries should ignore unrelated supplemental entries");

    assert_eq!(result, "1 / 3|important|1|important|none|value|red");
}
#[test]
fn detached_css_style_exposes_common_feature_detection_properties() {
    let mut vm = new_storage_test_vm("https://detached-style-feature-detection.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<html><body></body></html>', 'text/html');
  const style = doc.createElement('div').style;
  const probes = [
    'transition' in style,
    'transform' in style,
    'animationName' in style,
    'filter' in style,
    'userSelect' in style,
    'appearance' in style,
    'colorAdjust' in style,
    'WebkitTransition' in style,
    'WebkitTransform' in style,
    'WebkitUserSelect' in style
  ].join(',');
  style.WebkitTransition = 'opacity 1s';
  style.userSelect = 'none';
  style.appearance = 'auto';
  style.colorAdjust = 'exact';
  return [
    probes,
    style.getPropertyValue('transition'),
    style.getPropertyValue('-webkit-transition'),
    style['-webkit-transition'],
    style.WebkitTransition,
    style.getPropertyValue('user-select'),
    style.getPropertyValue('appearance'),
    style.getPropertyValue('color-adjust'),
    style.getPropertyValue('print-color-adjust'),
    style.cssText
  ].join('|');
})()
"#,
        )
        .expect("detached CSSStyleDeclaration should expose feature probes");

    assert_eq!(
        result,
        "true,true,true,true,true,true,true,true,true,true|opacity 1s|opacity 1s|opacity 1s|opacity 1s|none|auto|exact|exact|transition: opacity 1s; user-select: none; appearance: auto; print-color-adjust: exact;"
    );
}
#[test]
fn detached_css_style_standard_idl_batch_uses_pdb_projection() {
    let mut vm = new_storage_test_vm("https://detached-style-standard-idl-pdb.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const failures = [];
  const eq = (label, actual, expected) => {
    if (actual !== expected) failures.push(`${label}:${actual}!=${expected}`);
  };
  const ok = (label, value) => {
    if (!value) failures.push(`${label}:${value}`);
  };
  const names = style => Array.from({ length: style.length }, (_, index) => style.item(index));
  const cases = [
    ['aspectRatio', 'aspect-ratio', '1 / 2', 'banana'],
    ['baselineShift', 'baseline-shift', 'super', 'banana'],
    ['backgroundPosition', 'background-position', 'left top', 'banana'],
    ['backgroundRepeat', 'background-repeat', 'repeat-x', 'banana'],
    ['borderBottomColor', 'border-bottom-color', 'red', 'not-a-color'],
    ['borderBottomStyle', 'border-bottom-style', 'dashed', 'banana'],
    ['borderLeftColor', 'border-left-color', 'red', 'not-a-color'],
    ['borderLeftStyle', 'border-left-style', 'dashed', 'banana'],
    ['borderRightColor', 'border-right-color', 'red', 'not-a-color'],
    ['borderRightStyle', 'border-right-style', 'dashed', 'banana'],
    ['borderTopColor', 'border-top-color', 'red', 'not-a-color'],
    ['borderTopStyle', 'border-top-style', 'dashed', 'banana'],
    ['borderBlockEndColor', 'border-block-end-color', 'red', 'not-a-color'],
    ['borderBlockStartColor', 'border-block-start-color', 'red', 'not-a-color'],
    ['borderInlineEndColor', 'border-inline-end-color', 'red', 'not-a-color'],
    ['borderInlineStartColor', 'border-inline-start-color', 'red', 'not-a-color'],
    ['direction', 'direction', 'rtl', 'sideways'],
    ['flexFlow', 'flex-flow', 'column wrap', 'banana'],
    ['gridColumnStart', 'grid-column-start', 'span 2', '1 2'],
    ['gridColumnEnd', 'grid-column-end', '3', '1 2'],
    ['justifySelf', 'justify-self', 'safe center', 'banana'],
    ['perspective', 'perspective', '12px', 'banana'],
    ['placeContent', 'place-content', 'center start', 'banana'],
    ['readingFlow', 'reading-flow', 'grid-order', 'auto'],
    ['readingOrder', 'reading-order', '-2', '1.5'],
    ['wordSpacing', 'word-spacing', '2px', 'banana'],
    ['writingMode', 'writing-mode', 'vertical-rl', 'horizontal']
  ];

  for (const [idl, property, valid, invalid] of cases) {
    const doc = new DOMParser().parseFromString('<html><body></body></html>', 'text/html');
    const detached = doc.createElement('div').style;
    const sheet = new CSSStyleSheet();
    sheet.insertRule('div {}');
    const ruleStyle = sheet.cssRules[0].style;

    ok(`${property}-detached-idl`, idl in detached);
    ok(`${property}-detached-kebab`, property in detached);
    ok(`${property}-rule-idl`, idl in ruleStyle);
    ok(`${property}-rule-kebab`, property in ruleStyle);

    detached[idl] = invalid;
    ruleStyle[idl] = invalid;
    eq(`${property}-invalid-detached-length`, detached.length, 0);
    eq(`${property}-invalid-detached-named-value`, detached[idl], '');
    eq(`${property}-invalid-detached-own-property`, Object.hasOwn(detached, idl), false);
    eq(`${property}-invalid-rule-length`, ruleStyle.length, 0);
    eq(`${property}-invalid-rule-named-value`, ruleStyle[idl], '');
    eq(`${property}-invalid-rule-own-property`, Object.hasOwn(ruleStyle, idl), false);

    detached[idl] = valid;
    ruleStyle[idl] = valid;
    const detachedValue = detached.getPropertyValue(property);
    const ruleValue = ruleStyle.getPropertyValue(property);
    ok(`${property}-detached-value`, detachedValue.length > 0);
    ok(`${property}-rule-value`, ruleValue.length > 0);
    eq(`${property}-detached-idl-get`, detached[idl], detachedValue);
    eq(`${property}-rule-idl-get`, ruleStyle[idl], ruleValue);
    ok(`${property}-detached-name`, names(detached).length > 0);
    ok(`${property}-rule-name`, names(ruleStyle).length > 0);
    ok(`${property}-detached-cssText`, detached.cssText.includes(`${property}:`));
    ok(`${property}-rule-cssText`, ruleStyle.cssText.includes(`${property}:`));
  }
  return failures.length ? failures.slice(0, 30).join('|') : 'PASS';
})()
"#,
        )
        .expect("detached standard IDL properties should use PDB projection");

    assert_eq!(result, "PASS");
}
#[test]
fn inline_cssom_defers_text_through_style_resolution_and_observation() {
    let mut vm = new_parsed_test_vm(
        "https://deferred-inline-style.test/",
        "<!doctype html><div id='box'></div>",
    );
    let handle = vm.document_runtime.get_element_by_id("box").unwrap();

    assert_eq!(
        vm.eval(
            r#"
            const box = document.getElementById('box');
            const simple = new MutationObserver(() => {});
            simple.observe(box, {attributes:true});
            box.style.width = '10px';
            box.style.height = '20px';
            JSON.stringify([
                box.hasAttribute('style'), box.matches('[style]'), box.style.width,
                getComputedStyle(box).height,
                simple.takeRecords().map(record => record.oldValue)
            ])
        "#
        )
        .unwrap(),
        r#"[true,true,"10px","20px",[null,null]]"#,
    );
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    assert!(
        !host
            .borrow()
            .element_cssom_style(handle)
            .unwrap()
            .is_serialized()
    );
    let before_update = vm.document_runtime.dom_host().dom().clone();

    assert_eq!(
        vm.eval(r#"
            box.style.width = '12px';
            const old = new MutationObserver(() => {});
            old.observe(document.body, {subtree:true, attributeOldValue:true, attributeFilter:['style']});
            box.style.width = '14px';
            box.style.height = '22px';
            JSON.stringify([
                old.takeRecords().map(record => record.oldValue),
                simple.takeRecords().length,
                box.attributes.getNamedItem('style').value, box.style.cssText
            ])
        "#).unwrap(),
        r#"[["width: 12px; height: 20px;","width: 14px; height: 20px;"],3,"width: 14px; height: 22px;","width: 14px; height: 22px;"]"#,
    );
    assert!(
        host.borrow()
            .element_cssom_style(handle)
            .unwrap()
            .is_serialized(),
        "oldValue observation must keep the declaration on the node"
    );
    assert_eq!(
        before_update.get_attribute(handle, "style").as_deref(),
        Some("width: 10px; height: 20px;"),
    );
}

#[test]
fn inline_cssom_custom_properties_use_the_node_declaration_block() {
    let mut vm = new_parsed_test_vm(
        "https://custom-inline-style.test/",
        "<!doctype html><div id='box'></div>",
    );
    let handle = vm.document_runtime.get_element_by_id("box").unwrap();
    assert_eq!(
        vm.eval(
            r#"
            const box = document.getElementById('box');
            box.style.setProperty('--Tone', 'red', 'important');
            box.style.setProperty('--alias', 'var(--Tone)');
            box.style.width = '10px';
            JSON.stringify([
                box.style.getPropertyValue('--Tone'),
                box.style.getPropertyPriority('--Tone'),
                box.style.getPropertyValue('--tone'),
                getComputedStyle(box).getPropertyValue('--alias').trim(),
            ])
        "#
        )
        .unwrap(),
        r#"["red","important","","red"]"#,
    );
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    assert!(
        host.borrow()
            .element_inline_style_declaration_state(handle)
            .unwrap()
            .block
            .property_is_declared("--Tone")
    );
    assert_eq!(
        vm.eval("box.style.removeProperty('--Tone')").unwrap(),
        "red",
    );
}

#[test]
fn inline_cssom_source_survives_document_replacement() {
    let mut vm = new_parsed_test_vm(
        "https://deferred-style-document-open.test/",
        "<!doctype html><div id='box'></div>",
    );
    assert_eq!(
        vm.eval(
            r#"
            window.oldBox = document.getElementById('box');
            window.oldStyle = oldBox.style;
            oldStyle.width = '21px';
            oldStyle.height = '11px';
            document.open();
            document.write('<!doctype html><div id="replacement"></div>');
            document.close();
            oldStyle.width = '35px';
            const imported = document.importNode(oldBox, false);
            oldBox.style.removeProperty('height');
            JSON.stringify([
                document.querySelector('#box'), oldBox.isConnected, oldStyle.cssText,
                imported.getAttributeNS(null, 'style'), imported.style.height,
                imported.matches('[style*="35px"]')
            ])
        "#
        )
        .unwrap(),
        r#"[null,false,"width: 35px;","width: 35px; height: 11px;","11px",true]"#,
    );
}

#[test]
fn inline_pending_shorthand_keeps_the_typed_block_after_unrelated_cssom_edits() {
    let mut vm = new_parsed_test_vm(
        "https://inline-pending-variables.test/",
        "<!doctype html><div id='box' style='--gap: 7px; MARGIN: var(--gap) !important'></div>",
    );
    let actual = vm
        .eval(
            r#"
            (() => {
                const target = document.getElementById('box');
                const style = target.style;
                const observer = new MutationObserver(() => {});
                observer.observe(target, {attributes: true, attributeOldValue: true});
                const original = target.getAttribute('style');
                const initial = [style.getPropertyValue('margin'), style.getPropertyValue('margin-top'),
                                 style.getPropertyPriority('margin-top'), getComputedStyle(target).marginTop];
                style.setProperty('overflow', 'overlay');
                const edited = [style.getPropertyValue('margin'), style.getPropertyPriority('margin'),
                                getComputedStyle(target).marginTop, observer.takeRecords()[0].oldValue];
                style.setProperty('margin-top', '3px', 'important');
                const overridden = [style.getPropertyValue('margin'), style.getPropertyPriority('margin'),
                                    getComputedStyle(target).marginTop, getComputedStyle(target).marginRight];
                style.removeProperty('margin-right');
                const removed = [style.getPropertyPriority('margin'), getComputedStyle(target).marginBottom];
                return JSON.stringify([original, initial, edited, overridden, removed]);
            })()
            "#,
        )
        .unwrap();
    assert_eq!(
        actual,
        r#"["--gap: 7px; MARGIN: var(--gap) !important",["var(--gap)","","important","7px"],["var(--gap)","important","7px","--gap: 7px; MARGIN: var(--gap) !important"],["","important","3px","7px"],["","7px"]]"#,
    );
}

#[test]
fn rule_declarations_preserve_pending_sources_through_cssom_edits_and_detachment() {
    let mut vm = new_parsed_test_vm(
        "https://rule-pending-variables.test/",
        "<!doctype html><div id='box'></div>",
    );
    let result = vm.eval(r#"
        (() => {
            const sheet = new CSSStyleSheet();
            sheet.replaceSync(`
                #box {
                    --gap: 7px;
                    margin: var(--gap) !important;
                    &.active { color: red; }
                    padding: var(--gap);
                }
                @keyframes motion { from { opacity: .2 !important; color: red; } }
            `);
            document.adoptedStyleSheets = [sheet];
            const box = document.getElementById('box');
            const rule = sheet.cssRules[0];
            const before = rule.cssText;
            const style = rule.style;
            if (before !== rule.cssText || style !== rule.style || style.parentRule !== rule)
                throw new Error('ordinary rule wrapper identity');
            if (!style.cssText.includes('margin: var(--gap) !important;') ||
                style.getPropertyValue('margin-top') !== '' || style.getPropertyPriority('margin-top') !== 'important' ||
                style.item(0) !== style[0]) throw new Error('raw pending margin');
            style.setProperty('overflow', 'overlay');
            if (!rule.cssText.includes('margin: var(--gap) !important;') || getComputedStyle(box).marginTop !== '7px')
                throw new Error('pending margin after unrelated edit');
            style.setProperty('margin-top', '3px', 'important');
            const nested = rule.cssRules[1];
            const nestedBefore = nested.cssText;
            const nestedStyle = nested.style;
            if (nestedBefore !== nested.cssText || nestedStyle.getPropertyValue('padding') !== 'var(--gap)')
                throw new Error('nested rule serialization');
            nestedStyle.setProperty('display', 'block');
            if (getComputedStyle(box).marginRight !== '7px' || getComputedStyle(box).paddingTop !== '7px' ||
                style.getPropertyValue('margin') !== '' || style.getPropertyPriority('margin') !== 'important')
                throw new Error('partial shorthand and cascade');
            const frame = sheet.cssRules[1].cssRules[0];
            const frameBefore = frame.cssText;
            const frameStyle = frame.style;
            if (frameBefore !== frame.cssText || frameStyle.opacity !== '') throw new Error('keyframe parse mode');
            frameStyle.setProperty('opacity', '.5', 'important');
            if (frameStyle.getPropertyPriority('opacity') !== 'important' || !frame.cssText.includes('opacity: 0.5 !important;'))
                throw new Error('keyframe mutation');
            sheet.deleteRule(0);
            if (rule.parentStyleSheet !== null || style !== rule.style || nested.style !== nestedStyle ||
                nestedStyle.getPropertyValue('padding') !== 'var(--gap)' || style.getPropertyPriority('margin-left') !== 'important')
                throw new Error('retained declaration blocks');
            style.setProperty('margin', 'var(--gap)', 'important');
            nestedStyle.setProperty('color', 'blue');
            if (style.getPropertyValue('margin') !== 'var(--gap)' || !rule.cssText.includes('color: blue;'))
                throw new Error('detached declaration mutation');
            return 'ok';
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn isolated_child_rule_edits_update_the_native_parent_and_keep_style_identity() {
    let mut vm = new_storage_test_vm("https://cssom-isolated-child-replacement.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('@media all { .first {} .old { color: red; } .last {} }');
  const media = sheet.cssRules[0];
  const children = media.cssRules;
  const original = children[1];
  const declarations = original.style;
  sheet.deleteRule(0);
  original.selectorText = '.renamed';
  declarations.color = 'blue';
  if (!media.cssText.includes('.renamed { color: blue; }')) return media.cssText;

  original.cssText = '.replacement { padding: 3px; }';
  media.insertRule('.inserted {}', 1);
  media.deleteRule(0);
  return [
    children[1] === original,
    original.parentRule === media,
    original.style === declarations,
    declarations.padding,
    media.cssText.includes('.replacement { padding: 3px; }'),
    media.cssText.includes('.renamed')
  ].join('|');
})()
"#,
        )
        .expect("isolated rule wrappers and their parent should access the same native nodes");
    assert_eq!(result, "true|true|true|3px|true|false");
}

#[test]
fn detached_rule_views_keep_their_owners_alive_until_collection() {
    let mut vm = new_storage_page_task_executor_test_vm("https://cssom-detached-rule-gc.test/");
    vm.eval(
        r#"
globalThis.detachedRuleRefs = (() => {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('@media all { .first { color: red; } } .second { color: blue; }');
  const group = sheet.cssRules[0];
  const rule = sheet.cssRules[1];
  globalThis.detachedRules = group.cssRules;
  globalThis.detachedStyle = rule.style;
  sheet.deleteRule(1);
  sheet.deleteRule(0);
  return [new WeakRef(group), new WeakRef(rule)];
})();
"#,
    )
    .unwrap();

    let collect = |vm: &mut crate::runtime::PageVmTaskExecutorTestHarness| {
        vm.renderer_document_isolate
            .clone()
            .with_entered_renderer_document_isolate(|isolate| {
                isolate.clear_kept_objects();
                isolate.low_memory_notification();
                Ok(())
            })
            .unwrap();
    };
    collect(&mut vm);
    assert_eq!(
        vm.eval(
            r#"
(() => {
  detachedRules[0].style.color = 'green';
  detachedStyle.color = 'purple';
  const [group, rule] = detachedRuleRefs.map(ref => ref.deref());
  return group === detachedRules[0].parentRule &&
    rule === detachedStyle.parentRule &&
    group.cssText.includes('.first { color: green; }') &&
    rule.cssText === '.second { color: purple; }';
})()
"#,
        )
        .unwrap(),
        "true"
    );
    vm.eval("detachedRules = null; detachedStyle = null;")
        .unwrap();
    collect(&mut vm);
    assert_eq!(
        vm.eval("detachedRuleRefs.every(ref => ref.deref() === undefined)")
            .unwrap(),
        "true"
    );
}

#[test]
fn detached_selector_update_preserves_the_pending_removal_invalidation() {
    let mut vm = new_parsed_test_vm(
        "https://cssom-isolated-removal.test/",
        "<!doctype html><style>.before { color: red; }</style><div class=before></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.querySelector('.before');
  const sheet = document.styleSheets[0];
  const rule = sheet.cssRules[0];
  const before = getComputedStyle(target).color;
  sheet.deleteRule(0);
  rule.selectorText = '.after';
  return [before, getComputedStyle(target).color, rule.selectorText].join('|');
})()
"#,
        )
        .expect("the removal must invalidate the selector captured before detachment");
    assert_eq!(result, "rgb(255, 0, 0)|rgb(0, 0, 0)|.after");
}
