use super::*;

#[test]
fn named_supports_condition_rule_is_a_live_grouping_rule() {
    let mut vm = new_storage_html_test_vm("https://supports-condition-rule.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(`
    @supports-condition invalid-name {}
    @supports-condition --Bad extra {}
    @supports-condition --Feature { color: red; & { width: 10px } display: block }
    @supports (display: block) {}
  `);
  const [rule, conditional] = sheet.cssRules;
  const proto = CSSSupportsConditionRule.prototype;
  const name = Object.getOwnPropertyDescriptor(proto, "name");
  const check = (condition, label) => { if (!condition) throw new Error(label); };
  check(CSS.supports("at-rule(@supports-condition)"), "at-rule support");
  check(sheet.cssRules.length === 2, "invalid preludes");
  check(rule.constructor === CSSSupportsConditionRule && Object.getPrototypeOf(rule) === proto,
        "native rule");
  check(rule instanceof CSSGroupingRule && !(rule instanceof CSSConditionRule), "inheritance");
  check(rule.name === "--Feature" && rule.type === 0 && !name.set, "name and type");
  check(rule.cssText.startsWith("@supports-condition --Feature {"), rule.cssText);
  try { name.get.call(conditional); return "accepted CSSSupportsRule"; }
  catch (error) { check(error instanceof TypeError, "name receiver"); }
  try { new CSSSupportsConditionRule(); return "constructible"; }
  catch (error) { check(error instanceof TypeError, "constructor"); }
  const children = rule.cssRules;
  check(children === rule.cssRules && children.length === 3, "ordered declarations");
  const nested = children[1];
  check(nested instanceof CSSStyleRule && nested.parentRule === rule, "parentRule");
  check(nested.parentStyleSheet === sheet && nested.style.width === "10px", "nested style");
  check(rule.insertRule("height: 5px;", 1) === 1, "declaration insertion");
  check(children[2] === nested && children[1].style.height === "5px", "live children");
  rule.deleteRule(1);
  check(children[1] === nested && !rule.cssText.includes("height"), "delete");
  sheet.deleteRule(0);
  check(rule.parentStyleSheet === null && rule.name === "--Feature", "detached name");
  rule.insertRule("& .item { color: green }", 0);
  check(children[0].parentRule === rule && nested.parentRule === rule, "detached insert");
  return "ok";
})()
"#,
        )
        .expect("named supports CSSOM access and edits");
    assert_eq!(result, "ok");
}

#[test]
fn registered_named_supports_rules_use_their_owning_stylesheet() {
    let mut vm = new_storage_html_test_vm("https://named-supports.test/");
    vm.eval(
        r#"
        const style = document.head.appendChild(document.createElement('style'));
        style.textContent = '@supports-condition --feature { color: red } @supports (--feature) {}';
        const [definition, query] = style.sheet.cssRules;
        globalThis.wrappedDefinition = new Proxy(definition, {});
        globalThis.wrappedQuery = new Proxy(query, {});
    "#,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["wrappedDefinition", "wrappedQuery"]);
    assert_eq!(
        vm.eval("[wrappedDefinition.name, wrappedQuery.matches].join()")
            .unwrap(),
        "--feature,true"
    );
    assert_eq!(
        vm.eval("style.sheet.deleteRule(0); wrappedQuery.matches")
            .unwrap(),
        "false"
    );
}

#[test]
fn named_supports_rule_mutations_stay_local_to_the_owning_tree() {
    let mut vm = new_storage_html_test_vm("https://named-supports-shadow.test/");
    let result = vm
        .eval(
            r#"
        const outer = document.head.appendChild(document.createElement("style"));
        outer.textContent = "@supports-condition --feature { color: red }";
        const host = document.body.appendChild(document.createElement("div"));
        const root = host.attachShadow({mode: "open"});
        const style = root.appendChild(document.createElement("style"));
        const target = root.appendChild(document.createElement("span"));
        style.textContent = "@supports (--feature) { span { --hit: yes } }";
        const sheet = style.sheet;
        const query = sheet.cssRules[0];
        const read = () => [
            CSS.supports("(--feature)"), query.matches,
            getComputedStyle(target).getPropertyValue("--hit")
        ].join();
        const before = read();
        sheet.insertRule("@supports-condition --feature { display: block }", 0);
        const definition = sheet.cssRules[0];
        if (!(definition instanceof CSSSupportsConditionRule) || sheet.cssRules[1] !== query)
            throw new Error("inserting a definition replaced the query");
        const inserted = read();
        sheet.deleteRule(0);
        if (definition.parentStyleSheet !== null || definition.name !== "--feature" ||
            sheet.cssRules[0] !== query)
            throw new Error("deleting a definition lost rule identity");
        [before, inserted, read()].join("|")
    "#,
        )
        .unwrap();
    assert_eq!(result, "true,false,|true,true,yes|true,false,");
}

#[test]
fn named_supports_uses_the_last_effective_definition_after_the_query() {
    let mut vm = new_storage_html_test_vm("https://named-supports-order.test/");
    let result = vm
        .eval(
            r#"
        const style = document.head.appendChild(document.createElement("style"));
        const good = "@supports-condition --feature { color: red }";
        const bad = "@supports-condition --feature { unknown-property: invalid }";
        style.textContent = good + "@supports (--feature) { body { --hit: yes } }";
        const sheet = style.sheet;
        const query = sheet.cssRules[1];
        const read = () => [
            CSS.supports("(--feature)"), query.matches,
            getComputedStyle(document.body).getPropertyValue("--hit")
        ].join();
        const initial = read();
        sheet.insertRule(bad, 2);
        const override = sheet.cssRules[2];
        const invalid = read();
        sheet.deleteRule(2);
        if (override.parentStyleSheet !== null || query !== sheet.cssRules[1])
            throw new Error("replacing the winner lost rule identity");
        const restored = read();
        const later = document.head.appendChild(document.createElement("style"));
        later.textContent = bad + "@media not all { " + good + " }";
        const otherSheet = read();
        later.textContent = bad + good;
        [initial, invalid, restored, otherSheet, read()].join("|")
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "true,true,yes|false,false,|true,true,yes|false,false,|true,true,yes"
    );
}

#[test]
fn nested_named_supports_definitions_follow_the_winning_parent_condition() {
    let mut vm = new_storage_html_test_vm("https://named-supports-parent.test/");
    let result = vm
        .eval(
            r#"
        const style = document.head.appendChild(document.createElement("style"));
        const good = "@supports-condition --outer { color: red }";
        const bad = "@supports-condition --outer { unknown-property: invalid }";
        const nested = "@supports (--outer) { @supports-condition --inner { display: block } }";
        const read = (first, last) => {
            style.textContent = first + nested + last + "@supports (--inner) { body { --hit: yes } }";
            return [
                CSS.supports("(--inner)"), style.sheet.cssRules[3].matches,
                getComputedStyle(document.body).getPropertyValue("--hit")
            ].join();
        };
        [read(good, bad), read(bad, good)].join("|")
    "#,
        )
        .unwrap();
    assert_eq!(result, "false,false,|true,true,yes");
}

#[test]
fn named_supports_conditions_gate_styles_without_applying_their_contents() {
    let mut vm = new_storage_html_test_vm("https://named-supports.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const style = document.head.appendChild(document.createElement("style"));
  style.textContent = `
    @supports-condition --feature {
      color: red;
      #probe { --leaked: yes }
    }
    @supports-condition --broken { color: red; not-a-property: invalid }
    @supports-condition --same { display: unknown-value }
    @supports-condition --same { & {} }
  `;
  const target = document.body.appendChild(document.createElement("div"));
  target.id = "probe";
  const queries = document.head.appendChild(document.createElement("style"));
  queries.textContent = `
    @supports (--feature) and (display: block) { #probe { --good: yes } }
    @supports (--Feature) or (--missing) { #probe { --case: no } }
    @supports (--broken) { #probe { --invalid: no } }
    @supports not (--broken) { #probe { --negative: yes } }
    @supports (--same) { #probe { --latest: yes } }
  `;
  const computed = getComputedStyle(target);
  const read = () => ["good", "case", "invalid", "negative", "latest", "leaked"]
    .map(name => computed.getPropertyValue("--" + name).trim()).join(",");
  const checkMatches = (feature, latest) => {
    const [good, wrongCase, invalid, negative, same] = queries.sheet.cssRules;
    if (CSS.supports("(--feature) and (display: block)") !== feature ||
        CSS.supports("(--same)") !== latest || CSS.supports("(--broken)") ||
        good.matches !== feature || wrongCase.matches || invalid.matches ||
        !negative.matches || same.matches !== latest) throw new Error("named condition matches");
  };
  checkMatches(true, true);
  const initial = read();
  style.sheet.deleteRule(3);
  checkMatches(true, false);
  const changed = read();
  style.remove();
  checkMatches(false, false);
  return [initial, changed, read()].join("|");
})()
"#,
        )
        .expect("named support queries");
    assert_eq!(result, "yes,,,yes,yes,|yes,,,yes,,|,,,yes,,");
}

#[test]
fn css_container_rule_getters_require_native_receivers_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://css-container-rule-receivers.test/");
    let result = vm.eval(r#"
(() => {
  document.body.innerHTML = '<iframe></iframe>';
  const other = document.querySelector('iframe').contentWindow;
  const sheets = [new CSSStyleSheet(), new other.CSSStyleSheet()];
  const rules = [];
  const media = [];
  const supports = [];
  for (const sheet of sheets) {
    sheet.replaceSync(`
      @container cont (min-width: 100px) { @container (min-width: 200px) {} }
      @container sidebar {}
      @media all {}
      @supports (display: grid) {}
    `);
    rules.push(sheet.cssRules[0], sheet.cssRules[0].cssRules[0], sheet.cssRules[1]);
    media.push(sheet.cssRules[2]);
    supports.push(sheet.cssRules[3]);
  }
  const expected = [
    {containerName: 'cont', containerQuery: '(min-width: 100px)'},
    {containerName: '', containerQuery: '(min-width: 200px)'},
    {containerName: 'sidebar', containerQuery: ''}
  ];
  let checks = 0;
  let traps = 0;
  const failures = [];
  const equal = (actual, expectedValue, label) => {
    checks++;
    if (actual !== expectedValue) failures.push({label, actual, expected: expectedValue});
  };
  const realms = [['main', window], ['child', other]];
  const getters = realms.map(([label, realm]) => Object.keys(expected[0]).map(name =>
    [label, realm, name, Object.getOwnPropertyDescriptor(realm.CSSContainerRule.prototype, name).get]));
  const read = (phase) => {
    for (const [label, , name, getter] of getters.flat()) {
      for (let i = 0; i < rules.length; i++) {
        let actual;
        try { actual = Reflect.apply(getter, rules[i], []); }
        catch (error) { actual = {error: String(error)}; }
        equal(actual, expected[i % expected.length][name], phase + ':' + label + ':' + name + ':' + i);
      }
    }
  };
  read('live');
  const handler = new Proxy({}, {get() { traps++; throw new Error('unexpected receiver trap'); }});
  for (const [index, [label, realm]] of realms.entries()) {
    const revoked = Proxy.revocable(rules[0], {}); revoked.revoke();
    const forged = {get cssText() { traps++; throw new Error('unexpected rule lookup'); }};
    const invalid = [
      null, undefined, {}, [], realm.CSSContainerRule.prototype,
      realm.CSSConditionRule.prototype, realm.CSSRule.prototype,
      Object.create(rules[0]), Object.create(realm.CSSContainerRule.prototype),
      ...media, ...supports, new Proxy(rules[0], handler), revoked.proxy, forged
    ];
    for (const [, , name, getter] of getters[index]) {
      for (let i = 0; i < invalid.length; i++) {
        let error;
        try { Reflect.apply(getter, invalid[i], []); } catch (caught) { error = caught; }
        equal(!!error && Object.getPrototypeOf(error) === realm.TypeError.prototype, true,
          label + ':' + name + ':invalid-' + i);
      }
    }
  }
  while (sheets[0].cssRules.length) sheets[0].deleteRule(0);
  sheets[1].replaceSync('');
  read('detached');
  for (const rule of rules) Object.setPrototypeOf(rule, null);
  read('reprototyped');
  equal(traps, 0, 'native receiver validation does not invoke author traps');
  return JSON.stringify({checks, failures});
})()
"#).expect("CSSContainerRule receiver probe should evaluate");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["checks"], 137, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}

#[test]
fn css_starting_style_rules_share_native_grouping_lifecycle_and_realms() {
    let mut vm = new_parsed_test_vm(
        "https://css-starting-style.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_starting_style.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_grouping_rule_native_receivers_share_child_lists() {
    let mut vm = new_parsed_test_vm(
        "https://css-grouping-receivers.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_grouping_receivers.js")).unwrap(),
        "true"
    );
}

#[test]
fn nested_style_and_media_rule_lists_stay_live_and_independent() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        const sheet = new CSSStyleSheet();
        sheet.replaceSync('.parent {} @media all {}');
        const style = sheet.cssRules[0], media = sheet.cssRules[1];
        const a = style.cssRules, b = media.cssRules;
        if (a === b || a.length || b.length) return 'initial';
        style.insertRule('& .child { color: red }', 0);
        media.insertRule('.other { color: blue }', 0);
        if (a !== style.cssRules || b !== media.cssRules) return 'list changed';
        if (a[0].parentRule !== style || b[0].parentRule !== media) return 'owner';
        style.deleteRule(0);
        if (a.length || b.length !== 1) return 'shared';
        media.deleteRule(0);
        return !b.length && media.cssRules === b && style.cssRules === a ? 'ok' : 'delete';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn css_grouping_rule_insert_delete_materializes_stylo_mutation_children() {
    let mut vm = new_storage_test_vm("https://css-grouping-rule-mutation-tree.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('@media screen { .one { color: red; } }');
  const media = sheet.cssRules[0];
  const existing = media.cssRules[0];
  const index = media.insertRule('@supports (display: grid) { .two { display: grid; } }', 1);
  const supports = media.cssRules[1];
  media.deleteRule(0);
  return [
    index,
    media.cssRules.length,
    media.cssRules[0] === supports,
    existing.parentRule === null,
    supports instanceof CSSSupportsRule,
    supports.cssRules[0].cssText,
    media.cssText,
  ].join('|');
})()
"#,
        )
        .expect("CSSGroupingRule Stylo mutation view should evaluate");

    assert_eq!(
        result,
        "1|1|true|true|true|.two { display: grid; }|@media screen {\n  @supports (display: grid) {\n  .two { display: grid; }\n}\n}"
    );
}
#[test]
fn css_grouping_rule_css_text_reset_refreshes_existing_child_rule_list_from_stylo() {
    let mut vm = new_storage_test_vm("https://css-grouping-rule-css-text-reset.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('@media screen { .old { color: red; } }');
  const media = sheet.cssRules[0];
  const rules = media.cssRules;
  const old = rules[0];
  media.cssText = '@media screen { .new { color: blue; } @supports (display: grid) { .grid { display: grid; } } }';
  return [
    media.cssRules === rules,
    rules.length,
    old.parentRule === null,
    rules[0].selectorText,
    rules[0].cssText,
    rules[1] instanceof CSSSupportsRule,
    rules[1].cssRules[0].cssText,
    Array.from(rules).map(rule => rule.parentRule === media).join(','),
  ].join('|');
})()
"#,
        )
        .expect("CSSGroupingRule cssText reset should refresh existing child cssRules");

    assert_eq!(
        result,
        "true|2|true|.new|.new { color: blue; }|true|.grid { display: grid; }|true,true"
    );
}
#[test]
fn css_grouping_rule_css_text_reset_uses_native_rule_serialization() {
    let mut vm = new_storage_test_vm("https://css-grouping-rule-css-text-serialization.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('@media screen { .old { color: red; } }');
  const media = sheet.cssRules[0];
  media.cssText = '@media screen { .new { margin: 0; } }';
  return [
    media.cssText,
    media.cssRules[0].cssText,
    sheet.cssRules[0].cssText,
  ].join('|');
})()
"#,
        )
        .expect("CSSGroupingRule cssText reset should use Stylo serialization");

    assert_eq!(
        result,
        "@media screen {\n  .new { margin: 0px; }\n}|.new { margin: 0px; }|@media screen {\n  .new { margin: 0px; }\n}"
    );
}
#[test]
fn registered_scope_and_layer_preludes_come_from_the_correct_rule() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        const sheet = new CSSStyleSheet();
        sheet.replaceSync("@layer base, theme; @layer theme {} @scope (.host) to (.end) {}");
        const [names, block, scopeRule] = sheet.cssRules;
        globalThis.statementView = new Proxy(names, {});
        globalThis.layerView = new Proxy(block, {});
        globalThis.scopeView = new Proxy(scopeRule, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["statementView", "layerView", "scopeView"]);
    let result = vm.eval(r###"(() => {
        if (statementView.nameList.join() !== 'base,theme' || layerView.name !== 'theme')
            return 'layers';
        if (!scopeView.start || !scopeView.end ||
            scopeView.start !== scopeRule.start || scopeView.end !== scopeRule.end) return 'scope';
        try {
            Object.getOwnPropertyDescriptor(CSSLayerBlockRule.prototype, 'name').get.call(statementView);
            return 'incompatible receiver';
        } catch (error) {
            if (!(error instanceof TypeError)) throw error;
        }
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn css_grouping_insert_rule_materializes_supported_at_rules_from_native_seeds() {
    let mut vm = new_storage_test_vm("https://css-grouping-insert-supported-at-rules.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('@media screen {}');
  const media = sheet.cssRules[0];
  const supportsIndex = media.insertRule('@supports (display: grid) { .s { display: grid; } }', 0);
  const containerIndex = media.insertRule('@container card (min-width: 10px) { .c { margin: 0; } }', 1);
  const layerIndex = media.insertRule('@layer inner { .l { padding: 1px; } }', 2);
  const scopeIndex = media.insertRule('@scope (.host) { .sc { opacity: 1; } }', 3);
  const [supports, container, layer, scope] = Array.from(media.cssRules);

  return [
    supportsIndex,
    containerIndex,
    layerIndex,
    scopeIndex,
    supports.constructor === CSSSupportsRule,
    supports.cssRules[0].cssText,
    container.constructor === CSSContainerRule,
    container.containerName,
    container.cssRules[0].cssText,
    layer.constructor === CSSLayerBlockRule,
    layer.name,
    layer.cssRules[0].cssText,
    scope.constructor === CSSScopeRule,
    scope.start,
    scope.cssRules[0].cssText,
    sheet.cssRules[0].cssText === media.cssText
  ].join('|');
})()
"#,
        )
        .expect("CSSGroupingRule.insertRule should materialize supported at-rules from native seeds");

    assert_eq!(
        result,
        "0|1|2|3|true|.s { display: grid; }|true|card|.c { margin: 0px; }|true|inner|.l { padding: 1px; }|true|.host|.sc { opacity: 1; }|true"
    );
}
#[test]
fn css_grouping_child_css_text_reset_syncs_parent_rule_from_stylo() {
    let mut vm = new_storage_test_vm("https://css-grouping-child-css-text-parent-sync.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('@media screen { @supports (display: grid) { .old { color: red; } } }');
  const media = sheet.cssRules[0];
  const supports = media.cssRules[0];
  supports.cssText = '@supports (display: flex) { .new { margin: 0; } }';
  return [
    supports.cssText,
    supports.cssRules[0].cssText,
    media.cssText,
    sheet.cssRules[0].cssText,
  ].join('|');
})()
"#,
        )
        .expect("nested CSSGroupingRule cssText reset should sync parent rule");

    assert_eq!(
        result,
        "@supports (display: flex) {\n  .new { margin: 0px; }\n}|.new { margin: 0px; }|@media screen {\n  @supports (display: flex) {\n  .new { margin: 0px; }\n}\n}|@media screen {\n  @supports (display: flex) {\n  .new { margin: 0px; }\n}\n}"
    );
}
#[test]
fn media_list_methods_and_accessors_use_one_registered_target() {
    let mut vm = new_storage_page_task_executor_test_vm("https://lists.test/");
    vm.eval(
        r#"
        const sheet = new CSSStyleSheet({media: 'print'});
        globalThis.media = sheet.media;
    "#,
    )
    .unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "media");
        let target =
            v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        let handler = crate::util::new_null_prototype_object(scope);
        let proxy = v8::Proxy::new(scope, target, handler).unwrap();
        moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
        assert_eq!(
            global.create_data_property(scope, key.into(), proxy.into()),
            Some(true)
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
        if (media.mediaText !== 'print' || String(media) !== 'print') return 'string';
        media.appendMedium('screen');
        if (sheet.media.length !== 2 || media.item(1) !== 'screen') return 'append';
        media.deleteMedium('print');
        if (media.length !== 1 || sheet.media.mediaText !== 'screen') return 'delete';
        media.mediaText = 'print';
        if (sheet.media.item(0) !== 'print') return 'set';
        let reads = 0;
        try {
            MediaList.prototype.appendMedium.call({}, {toString() { ++reads; return 'speech'; }});
            return 'accepted';
        } catch (e) {
            if (!(e instanceof TypeError) || reads) return 'order';
        }
        return 'ok';
    })()"#
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn css_media_rule_exposes_mutable_media_list() {
    let mut vm = new_storage_test_vm("https://css-media-list.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const sheet = new CSSStyleSheet();
  sheet.insertRule('@media screen and (min-width: 480px), print, projection { body { color: red; } }');
  const rule = sheet.cssRules[0];
  const media = rule.media;
  const before = [
    media.length,
    media.mediaText,
    media.toString(),
    media[0],
    media[1],
    media[2],
    media[3] === undefined,
    media.item(0),
    media.item(3) === null
  ].join('|');
  media.deleteMedium('print');
  const afterDelete = [media.length, media.mediaText, media[1], media[2] === undefined, media.item(2) === null].join('|');
  media.appendMedium('speech');
  const afterAppend = [media.length, media.mediaText, media[2], media[3] === undefined, media.item(3) === null].join('|');
  media.mediaText = null;
  const afterNull = [media.length, media.mediaText, media.toString()].join('|');
  rule.media = 'speech';
  const afterRuleSetter = [rule.media === media, rule.media.mediaText, rule.conditionText].join('|');
  return [before, afterDelete, afterAppend, afterNull, afterRuleSetter].join('||');
})()
"#,
        )
        .expect("CSSMediaRule MediaList surface should evaluate");

    assert_eq!(
        result,
        "3|screen and (min-width: 480px), print, projection|screen and (min-width: 480px), print, projection|screen and (min-width: 480px)|print|projection|true|screen and (min-width: 480px)|true||2|screen and (min-width: 480px), projection|projection|true|true||3|screen and (min-width: 480px), projection, speech|speech|true|true||0||||true|speech|speech"
    );
}
#[test]
fn registered_condition_rules_share_media_lists_and_condition_sources() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(r###"
        const sheet = new CSSStyleSheet();
        sheet.replaceSync("@media screen {} @supports (display: block) {} @container article (width > 1px) {}");
        const [media, supports, container] = sheet.cssRules;
        globalThis.wrappedMedia = new Proxy(media, {});
        globalThis.wrappedSupports = new Proxy(supports, {});
        globalThis.wrappedContainer = new Proxy(container, {});
    "###).unwrap();
    register_test_web_api_proxies(
        &mut vm,
        &["wrappedMedia", "wrappedSupports", "wrappedContainer"],
    );
    let result = vm.eval(r###"(() => {
        const list = media.media;
        if (wrappedMedia.media !== list || wrappedMedia.conditionText !== media.conditionText)
            return 'media';
        wrappedMedia.media = 'print';
        if (list.mediaText !== 'print' || wrappedMedia.matches !== media.matches) return 'mutation';
        if (!wrappedSupports.matches || wrappedSupports.conditionText !== supports.conditionText)
            return 'supports';
        if (wrappedContainer.containerName !== 'article' ||
            wrappedContainer.containerQuery !== container.containerQuery ||
            wrappedContainer.conditions.length !== container.conditions.length) return 'container';
        try {
            Object.getOwnPropertyDescriptor(CSSMediaRule.prototype, 'media').get.call(wrappedContainer);
            return 'incompatible receiver';
        } catch (error) {
            if (!(error instanceof TypeError)) throw error;
        }
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn css_conditional_rule_idl_surface_matches_wpt_shape() {
    let mut vm = new_storage_test_vm("https://css-conditional-idl.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      return String(callback());
    } catch (error) {
      return error && error.name;
    }
  };
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(`
    @media screen { }
    @media print { }
    @supports (display: block) { }
    @supports (does-not-exist: nope) { }
    @supports (color : red) or ( color:blue ) { }
  `);
  const screen = sheet.cssRules[0];
  const print = sheet.cssRules[1];
  const supported = sheet.cssRules[2];
  const unsupported = sheet.cssRules[3];
  const spaced = sheet.cssRules[4];
  return [
    CSS.supports.length,
    screen.matches,
    print.matches,
    supported.matches,
    unsupported.matches,
    spaced.conditionText,
    probe(() => CSSConditionRule.prototype.conditionText),
    probe(() => CSSMediaRule.prototype.media),
    probe(() => CSSMediaRule.prototype.matches),
    probe(() => CSSSupportsRule.prototype.matches),
    typeof Object.getOwnPropertyDescriptor(CSSMediaRule.prototype, 'matches').get,
    typeof Object.getOwnPropertyDescriptor(CSSSupportsRule.prototype, 'matches').get
  ].join('|');
})()
"#,
        )
        .expect("CSS conditional rule IDL surface should evaluate");

    assert_eq!(
        result,
        "1|true|false|true|false|(color : red) or ( color:blue )|TypeError|TypeError|TypeError|TypeError|function|function"
    );
}
#[test]
fn css_media_rule_serializes_normalized_query_and_block() {
    let mut vm = new_storage_test_vm("https://css-media-rule-serialization.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const sheet = new CSSStyleSheet();
  sheet.insertRule('@media {}', 0);
  const emptyList = sheet.cssRules[0].cssText;
  sheet.insertRule('@media spEech {}', 0);
  const empty = sheet.cssRules[0].cssText;
  sheet.insertRule('@media all and (WiDtH) {}', 0);
  const feature = sheet.cssRules[0].cssText;
  sheet.cssRules[0].insertRule('#foo { z-index: 23; float: left; }', 0);
  const nested = sheet.cssRules[0].cssText;
  sheet.insertRule('@media all and (not-a-real-feature) {}', 0);
  const unknownFeature = sheet.cssRules[0].cssText;
  return [emptyList, empty, feature, nested, unknownFeature].join('||');
})()
"#,
        )
        .expect("CSSMediaRule serialization should evaluate");

    assert_eq!(
        result,
        "@media  {\n}||@media speech {\n}||@media (width) {\n}||@media (width) {\n  #foo { z-index: 23; float: left; }\n}||@media (not-a-real-feature) {\n}"
    );
}
#[test]
fn css_media_rule_media_mutation_uses_native_rule_serialization() {
    let mut vm = new_storage_test_vm("https://css-media-rule-media-mutation-stylo.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('@supports (display: grid) { @media screen { .new { margin: 0; } } }');
  const supports = sheet.cssRules[0];
  const media = supports.cssRules[0];
  media.media.mediaText = 'all and (WiDtH)';
  return [
    media.media.mediaText,
    media.cssText,
    supports.cssText,
    sheet.cssRules[0].cssText,
  ].join('|');
})()
"#,
        )
        .expect("CSSMediaRule media mutation should use Stylo rule serialization");

    assert_eq!(
        result,
        "(width)|@media (width) {\n  .new { margin: 0px; }\n}|@supports (display: grid) {\n  @media (width) {\n  .new { margin: 0px; }\n}\n}|@supports (display: grid) {\n  @media (width) {\n  .new { margin: 0px; }\n}\n}"
    );
}
#[test]
fn css_container_rule_exposes_condition_surface() {
    let mut vm = new_storage_test_vm("https://css-container-rule.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const head = document.head || root.appendChild(document.createElement('head'));
  const style = document.createElement('style');
  head.append(style);
  const sheet = style.sheet;
  sheet.insertRule('@container name (min-width: 100px) {}', 0);
  sheet.insertRule('@container (min-width: 100px) {}', 1);
  const named = sheet.cssRules[0];
  const anonymous = sheet.cssRules[1];
  return [
    named instanceof CSSContainerRule,
    named instanceof CSSConditionRule,
    named.containerName,
    named.containerQuery,
    named.conditionText,
    anonymous.containerName,
    anonymous.containerQuery,
    anonymous.conditionText,
    CSSRule.CONTAINER_RULE
  ].join('|');
})()
"#,
        )
        .expect("CSSContainerRule surface should evaluate");

    assert_eq!(
        result,
        "true|true|name|(min-width: 100px)|name (min-width: 100px)||(min-width: 100px)|(min-width: 100px)|17"
    );
}
#[test]
fn css_named_container_rule_without_query_exposes_empty_query_string() {
    let mut vm = new_storage_test_vm("https://css-container-name-only.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('@container sidebar {}');
  const rule = sheet.cssRules[0];
  return [
    rule instanceof CSSContainerRule,
    rule.containerName,
    rule.containerQuery,
    typeof rule.containerQuery,
    rule.conditionText
  ].join('|');
})()
"#,
        )
        .expect("name-only CSSContainerRule getters should evaluate");

    assert_eq!(result, "true|sidebar||string|sidebar");
}
#[test]
fn css_grouping_rule_insert_rule_rejects_invalid_or_disallowed_rules() {
    let mut vm = new_storage_test_vm("https://css-grouping-insert-rule.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      callback();
      return 'ok';
    } catch (error) {
      return error && error.name;
    }
  };
  const sheet = new CSSStyleSheet();
  sheet.insertRule('@media all { * { color: red; } }', 0);
  const grouping = sheet.cssRules[0];
  const first = grouping.cssRules[0].cssText;
  const syntax = probe(() => grouping.insertRule('???', 0));
  const importResult = probe(() => grouping.insertRule('@import url("foo.css");', 0));
  const namespaceResult = probe(() => grouping.insertRule('@namespace url("http://www.w3.org/1999/xhtml");', 0));
  const inserted = grouping.insertRule('.foo {}');

  return [
    syntax,
    importResult,
    namespaceResult,
    inserted,
    grouping.cssRules.length,
    grouping.cssRules[1].cssText === first
  ].join('|');
})()
"#,
        )
        .expect("CSSGroupingRule insertRule validation should evaluate");

    assert_eq!(
        result,
        "SyntaxError|HierarchyRequestError|HierarchyRequestError|0|2|true"
    );
}

#[test]
fn supports_matches_keeps_the_stylesheet_namespace_after_detachment() {
    let mut vm = new_storage_html_test_vm("https://supports-namespace.test/");
    let result = vm
        .eval(
            r#"
        const style = document.createElement('style');
        style.textContent = `
            @namespace svg url(http://www.w3.org/2000/svg);
            @supports selector(svg|a) { body { --hit: yes; } }
        `;
        document.head.append(style);
        const sheet = style.sheet;
        const rule = sheet.cssRules[1];
        const hit = () => getComputedStyle(document.body).getPropertyValue('--hit');
        const reads = [CSS.supports(rule.conditionText), rule.matches, hit()];
        sheet.deleteRule(1);
        reads.push(rule.parentStyleSheet === null, rule.matches, hit());
        reads.join()
    "#,
        )
        .unwrap();
    assert_eq!(result, "false,true,yes,true,true,");
}

#[test]
fn named_supports_matches_use_the_stylesheet_tree_scope() {
    let mut vm = new_storage_html_test_vm("https://supports-shadow.test/");
    let result = vm
        .eval(
            r#"
        const outer = document.head.appendChild(document.createElement("style"));
        const host = document.body.appendChild(document.createElement("div"));
        const root = host.attachShadow({mode: "open"});
        const inner = root.appendChild(document.createElement("style"));
        const target = root.appendChild(document.createElement("span"));
        const def = "@supports-condition --feature { color: red }";
        const query = "@supports (--feature) { span { --hit: yes } }";
        const read = rule => [
            CSS.supports("(--feature)"), rule.matches,
            getComputedStyle(target).getPropertyValue("--hit")
        ].join();
        inner.textContent = def + query;
        const local = read(inner.sheet.cssRules[1]);
        inner.textContent = query;
        outer.textContent = def;
        const isolated = read(inner.sheet.cssRules[0]);
        [local, isolated].join("|")
    "#,
        )
        .unwrap();
    assert_eq!(result, "false,true,yes|true,false,");
}

#[test]
fn named_supports_matches_follow_a_constructed_sheet_between_trees() {
    let mut vm = new_storage_html_test_vm("https://supports-adoption.test/");
    let result = vm
        .eval(
            r#"
        const host = document.body.appendChild(document.createElement("div"));
        const root = host.attachShadow({mode: "open"});
        const style = root.appendChild(document.createElement("style"));
        style.textContent = "@supports-condition --feature { color: red }";
        const target = root.appendChild(document.createElement("span"));
        const sheet = new CSSStyleSheet();
        sheet.replaceSync("@supports (--feature) { span { --hit: yes } }");
        const rule = sheet.cssRules[0];
        const read = () => [rule.matches, getComputedStyle(target).getPropertyValue("--hit")].join();
        const before = read();
        root.adoptedStyleSheets = [sheet];
        const adopted = read();
        root.adoptedStyleSheets = [];
        document.adoptedStyleSheets = [sheet];
        [before, adopted, read()].join("|")
    "#,
        )
        .unwrap();
    assert_eq!(result, "false,|true,yes|false,");
}

#[test]
fn supports_at_rule_queries_agree_with_the_rule_and_its_cascade() {
    let mut vm = new_storage_html_test_vm("https://supports-at-rule.test/");
    let result = vm
        .eval(
            r#"
        const names = ['layer', 'swash', 'scope', 'unknown'];
        const style = document.createElement('style');
        style.textContent = names.map(name =>
            `@supports at-rule(@${name}) { body { --${name}: yes; } }`
        ).join('');
        document.head.append(style);
        const computed = getComputedStyle(document.body);
        names.map((name, index) => [
            CSS.supports(`at-rule(@${name})`),
            style.sheet.cssRules[index].matches,
            computed.getPropertyValue('--' + name) === 'yes',
        ].join()).join('|')
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "true,true,true|true,true,true|true,true,true|false,false,false"
    );
}

#[test]
fn media_query_matches_use_native_values_after_mutation_and_detachment() {
    let mut vm = new_storage_html_test_vm("https://media-native-values.test/");
    let result = vm
        .eval(
            r#"
        const sheet = new CSSStyleSheet();
        sheet.replaceSync('@media screen and (width > 0px) { div {} }');
        const rule = sheet.cssRules[0], query = matchMedia(rule.conditionText);
        const media = query.media;
        Object.defineProperty(query, 'media', {get() { throw new Error('author getter'); }});
        const reads = [query.matches, rule.matches];
        rule.media.mediaText = 'print';
        reads.push(rule.matches, query.matches);
        sheet.deleteRule(0);
        rule.media.mediaText = media;
        reads.push(rule.matches, query.matches, rule.conditionText === media);
        reads.join()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true,true,false,true,true,true,true");
}

#[test]
fn media_list_indexes_read_the_current_native_list_and_do_not_accept_overrides() {
    let mut vm = new_storage_html_test_vm("https://media-list-native.test/");
    let result = vm
        .eval(
            r#"
        const sheet = new CSSStyleSheet({media: 'screen, print, screen'});
        const list = sheet.media;
        const descriptor = Object.getOwnPropertyDescriptor(list, '0');
        const keys = Object.keys(list).join();
        Reflect.set(list, 0, 'speech');
        Reflect.deleteProperty(list, 1);
        const copy = new CSSStyleSheet({media: list});
        list.deleteMedium('screen');
        list.appendMedium('speech');
        sheet.replaceSync('@media print {}');
        const rule = sheet.cssRules[0], linked = rule.media;
        linked.appendMedium('screen');
        sheet.deleteRule(0);
        linked.deleteMedium('print');
        [descriptor.value, descriptor.writable, descriptor.enumerable, keys,
         copy.media.mediaText, list.mediaText, list.item(1), list[2] === undefined,
         rule.conditionText, Array.from(linked).join(), rule.media === linked].join('|')
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "screen|false|true|0,1,2|screen, print, screen|print, speech|speech|true|screen|screen|true"
    );
}

#[test]
fn media_list_serialized_outputs_follow_mutations_and_owner_changes() {
    let mut vm = new_storage_html_test_vm("https://live-media-list.test/");
    let result = vm
        .eval(
            r#"
        const style = document.createElement('style');
        style.media = 'print';
        style.textContent = '@media screen, print { div {} }';
        document.head.append(style);
        const sheet = style.sheet, rule = sheet.cssRules[0];
        const outer = sheet.media, inner = rule.media;
        const sample = list => [list.mediaText, list.item(0), list[1]].join('/');
        const log = [sample(outer), sample(inner)];
        style.media = 'screen';
        log.push(sample(outer));
        inner.deleteMedium('screen');
        log.push(sample(inner), inner.item(1) === null, inner[1] === undefined);
        rule.cssText = '@media screen, speech { div {} }';
        log.push(sample(inner));
        sheet.deleteRule(0);
        inner.mediaText = 'speech, screen';
        log.push(sample(inner));
        log.join('|')
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        concat!(
            "print/print/|screen, print/screen/print|screen/screen/|print/print/|true|true|",
            "screen, speech/screen/speech|speech, screen/speech/screen"
        )
    );
}
