(() => {
  'use strict';
  function equal(value, expected, label) {
    if (!Object.is(value, expected)) {
      throw new Error(`${label}: ${value} !== ${expected}`);
    }
  }
  function check(rule, type, parent) {
    equal(Object.getPrototypeOf(rule), type.prototype, type.name);
    equal(rule.parentRule, parent, 'parent rule');
    equal(rule.parentStyleSheet, sheet, 'parent sheet');
    equal(rule.type, 0, 'legacy type');
  }
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(`
    @mixin --bad(--x, --x) {}
    @mixin --badge(--tone type(<color>): red, --label) {
      color: var(--tone);
      @layer ignored { color: blue; }
      @media screen { @contents { display: block; } }
      & > span { @apply --text; }
      padding: 1px;
    }
    .card { @apply --badge({red, blue}, var(--title, one)) { color: green; } }
  `);
  equal(sheet.cssRules.length, 2, 'invalid definition dropped');
  const definition = sheet.cssRules[0];
  check(definition, CSSMixinRule, null);
  equal(definition instanceof CSSGroupingRule, true, 'definition grouping');
  equal(definition.name, '--badge', 'name');
  const parameters = definition.getParameters();
  equal(parameters.length, 2, 'arity');
  equal(parameters[0].name, '--tone', 'first parameter');
  equal(parameters[0].type, '<color>', 'parameter syntax');
  equal(parameters[0].defaultValue, 'red', 'default');
  equal(parameters[1].type, '*', 'untyped parameter');
  parameters[0].name = '--changed';
  equal(definition.getParameters()[0].name, '--tone', 'fresh dictionaries');
  equal(definition.contents, true, 'nested placeholder');
  const body = definition.cssRules;
  equal(body.length, 4, 'nested rules and declaration runs');
  check(body[0], CSSNestedDeclarations, definition);
  check(body[3], CSSNestedDeclarations, definition);
  check(body[1].cssRules[0], CSSContentsBlockRule, body[1]);
  equal(body[1].cssRules[0].cssRules[0].style.display, 'block', 'fallback');
  const statement = body[2].cssRules[0];
  check(statement, CSSApplyStatementRule, body[2]);
  equal(statement.name, '--text', 'statement name');
  equal(statement.getArguments().length, 0, 'bare statement');
  equal('cssRules' in statement, false, 'no block');
  const block = sheet.cssRules[1].cssRules[0];
  check(block, CSSApplyBlockRule, sheet.cssRules[1]);
  equal(block.name, '--badge', 'block name');
  equal(block.getArguments().join('|'), 'red, blue|var(--title, one)', 'grouping');
  equal(block.cssRules[0].style.color, 'green', 'supplied block');
  equal(block.cssText, '@apply --badge({ red, blue }, var(--title, one)) { color: green; }', 'serialized block');

  const other = document.getElementById('child').contentWindow;
  equal(other.CSSMixinRule.prototype.getParameters.call(definition)[1].name, '--label', 'cross-realm mixin');
  let error;
  try { CSSApplyStatementRule.prototype.getArguments.call(block); } catch (e) { error = e; }
  equal(error instanceof TypeError, true, 'different application receivers');

  definition.deleteRule(1);
  equal(definition.contents, false, 'placeholder removed');
  definition.insertRule('@contents;', 1);
  check(body[1], CSSContentsStatementRule, definition);
  equal(definition.contents, true, 'placeholder restored');
  equal(body[1].cssText, '@contents;', 'statement serialization');
  sheet.deleteRule(0);
  equal(definition.parentStyleSheet, null, 'detached definition');
  equal(definition.name, '--badge', 'retained name');
  equal(definition.cssRules[1].parentRule, definition, 'detached child');
  definition.insertRule('> em { @apply --text; }', 0);
  equal(definition.cssRules[0].cssRules[0].name, '--text', 'detached insertion');
  return true;
})()
