use super::*;

#[test]
fn custom_function_substitutions_use_trimmed_argument_offsets() {
    let mut vm = new_parsed_test_vm(
        "https://custom-function-arguments.test/",
        r#"<!doctype html><style>
          @function --sum(--a <number>, --b <number>) returns <number> {
            result: calc(var(--a) + var(--b));
          }
          @function --three() returns <number> { result: 3; }
          #target { --n: 3; }
        </style><div id="target"></div>"#,
    );
    let actual = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const values = [' var(--n)', '\n\tvar(--missing, var(--n))', ' /*雪*/ --three()', '{ var(--n) }']
    .map(arg => {
      target.style.zIndex = 'auto';
      target.style.zIndex = '--sum(1,' + arg + ')';
      return computed.zIndex;
    });
  target.style.setProperty('--n', '7');
  values.push(computed.zIndex);
  return values.join('|');
})()
"#,
        )
        .expect("leading whitespace should not shift variable or nested function references");
    assert_eq!(actual, "4|4|4|4|8");
}

#[test]
fn typed_custom_functions_use_their_own_random_keys() {
    let mut vm = new_parsed_test_vm(
        "https://custom-function-random.test/",
        r#"<!doctype html><style>
          @property --actual { syntax: "<number>+"; inherits: false; initial-value: 0 }
          @property --expected { syntax: "<number>+"; inherits: false; initial-value: 0 }
          @function --get() returns <number> { result: random(property-index-scoped, 1, 99999, 1); }
          @function --arg(--rank <number>) { result: var(--rank); }
          @function --raw() { result: random(property-index-scoped, 1, 99999, 1); }
          @function --pair() returns <number>+ {
            result: random(element-scoped, 1, 99999, 1) random(element-scoped, 1, 99999, 1);
          }
          #target {
            --actual: --get() --arg(random(property-index-scoped, 1, 99999, 1)) --raw();
            --expected: random(ua---get-result-1, 1, 99999, 1)
                        random(ua---arg---rank-1, 1, 99999, 1)
                        random(ua---actual-1, 1, 99999, 1);
          }
        </style><div id="target"></div>"#,
    );
    let actual = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const read = name => computed.getPropertyValue(name).trim();
  const values = read('--actual');
  const results = [values.split(/\s+/).length, values === read('--expected')];
  target.style.setProperty('--actual', '--pair() --pair() --pair() --pair()');
  const pairs = read('--actual');
  const draws = pairs.split(/\s+/);
  results.push(draws.length, draws.every((draw, i) => draw === draws[i ^ 1]),
               new Set(draws).size > 1);
  target.style.color = 'red';
  results.push(pairs === read('--actual'));
  return results.join('|');
})()
"#,
        )
        .expect("typed values should share random keys within their function scope");
    assert_eq!(actual, "3|true|8|true|true|true");
}

#[test]
fn custom_function_lengths_resolve_after_the_callers_font_and_line_height() {
    let mut vm = new_parsed_test_vm(
        "https://custom-function-font.test/",
        r#"<!doctype html><style>
          @property --length { syntax: "<length>"; inherits: false; initial-value: 3px }
          @function --typed() returns <length> { result: calc(1em + 1lh); }
          @function --raw() { result: 1em; }
          @function --default(--x <length>: 2em) returns <length> { result: var(--x); }
          body { font-size: 10px; line-height: 13px; }
          #target { --length: --typed(); font-size: 20px; line-height: 32px; }
        </style><div id="target"></div>"#,
    );
    let actual = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const style = target.style;
  const computed = getComputedStyle(target);
  const length = () => computed.getPropertyValue('--length').trim();
  const values = [length()];
  style.fontSize = '25px';
  style.lineHeight = '41px';
  values.push(length());
  style.setProperty('--length', '--raw()');
  values.push(length());
  style.setProperty('--length', '--default()');
  values.push(length());
  style.fontSize = 'var(--length)';
  values.push(length());
  style.setProperty('--length', '--default(4px)');
  values.push(length(), computed.fontSize);
  return values.join('|');
})()
"#,
        )
        .expect("only used font-relative values should add dependencies to the calling property");
    assert_eq!(actual, "52px|66px|25px|50px|3px|4px|4px");
}

#[test]
fn computed_custom_function_arguments_preserve_css_tokens_and_scope() {
    let mut vm = new_parsed_test_vm(
        "https://custom-function-arguments.test/",
        r#"<!doctype html>
        <style>
          @function --f(--width <length>, --next <length>: calc(var(--width) + 1px)) {
            --width: 99px;
            result: var(--next);
          }
          @function --list(--items) { result: var(--items); }
          #target { --input: 12px; --width: 8px; }
        </style>
        <div id="target"></div>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.querySelector('#target');
  target.style.setProperty('--typed', '--f(calc(var(--input) + 1px), red)');
  target.style.setProperty('--escaped', String.raw`"--f(2px)" \2d\2d f(4px)`);
  target.style.setProperty('--list', '--list({1, 2})--list(3)');
  target.style.setProperty('--missing', '--f()');
  const style = getComputedStyle(target);
  return ['--typed', '--escaped', '--list', '--missing']
    .map(name => style.getPropertyValue(name))
    .join('|');
})()
"#,
        )
        .expect("custom function arguments should evaluate");

    assert_eq!(result, r#"14px|"--f(2px)" 5px|1, 2/**/3|"#);
}

#[test]
fn part_names_and_forwarding_changes_invalidate_elements_and_pseudos() {
    let mut vm = new_parsed_test_vm(
        "https://shadow-parts.test/",
        r#"<!doctype html><style>
          #host::part(label) { color: red; }
          #host::part(label)::before { color: blue; }
        </style><div id="host"></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
              const outer = document.getElementById('host').attachShadow({mode: 'open'});
              outer.innerHTML = '<div exportparts="private: label"></div>';
              const forwarder = outer.firstElementChild;
              const inner = forwarder.attachShadow({mode: 'open'});
              inner.innerHTML = '<style>span::before { content: "Label"; }</style>' +
                                '<span part="private">Text</span>';
              const part = inner.querySelector('span');
              const read = () => [getComputedStyle(part).color, getComputedStyle(part, '::before').color];
              const initial = read();
              part.setAttribute('part', 'other');
              const renamed = read();
              part.setAttribute('part', 'private');
              const restored = read();
              forwarder.setAttribute('exportparts', 'private: other');
              return JSON.stringify([initial, renamed, restored, read()]);
            })()"#,
        )
        .expect("shadow part style reads should succeed");
    assert_eq!(
        result,
        r#"[["rgb(255, 0, 0)","rgb(0, 0, 255)"],["rgb(0, 0, 0)","rgb(0, 0, 0)"],["rgb(255, 0, 0)","rgb(0, 0, 255)"],["rgb(0, 0, 0)","rgb(0, 0, 0)"]]"#,
    );
}

#[test]
fn sibling_count_computed_styles_stay_local_to_their_parent() {
    let mut vm = new_parsed_test_vm(
        "https://sibling-count-cache.test/",
        r#"<!doctype html>
        <style>.probe { z-index: sibling-count(); }</style>
        <section><div class="probe"></div></section>
        <section><div class="probe"></div><aside></aside></section>
        <section><div class="probe"></div><aside></aside><aside></aside></section>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    // Resolve the document together so the elements share Stylo's rule cache.
    vm.publish_layout().expect("resolve document styles");

    let result = vm
        .eval(
            r#"(() => {
              const probes = [...document.querySelectorAll('.probe')];
              const read = () => probes.map(element => getComputedStyle(element).zIndex);
              const initial = read();
              probes[0].parentNode.append(document.createElement('aside'));
              probes[2].parentNode.lastElementChild.remove();
              return JSON.stringify([initial, read()]);
            })()"#,
        )
        .expect("sibling-count computed styles should be readable");

    assert_eq!(result, r#"[["1","2","3"],["2","2","2"]]"#);
}

#[test]
fn computed_style_blockifies_legacy_webkit_box_items_until_clamped() {
    let mut vm = new_parsed_test_vm(
        "https://webkit-box-blockification.test/",
        r#"<!doctype html>
          <div id="box" style="display: -webkit-box; -webkit-box-orient: vertical">
            <span id="direct">Direct</span>
            <div style="display: contents"><span id="nested">Nested</span></div>
          </div>
          <div style="display: -webkit-inline-box">
            <span id="inline-item">Inline item</span>
            <span id="inline-table" style="display: inline-table"></span>
          </div>"#,
    );

    let displays = vm
        .eval(
            r#"
(() => {
  const box = document.getElementById('box');
  const display = id => getComputedStyle(document.getElementById(id)).display;
  const readBoxItems = () => [display('direct'), display('nested')].join(',');
  const values = [readBoxItems(), display('inline-item'), display('inline-table')];
  box.style.setProperty('-webkit-line-clamp', '2');
  values.push(readBoxItems());
  box.style.removeProperty('-webkit-line-clamp');
  values.push(readBoxItems());
  return values.join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(
        displays,
        "block,block|block|table|inline,inline|block,block"
    );
}

#[test]
fn text_size_adjust_computes_before_inheritance() {
    let mut vm = new_parsed_test_vm(
        "https://text-size-adjust-computed.test/",
        r#"<!doctype html>
        <style>#target { text-size-adjust: calc(10% * sibling-index()); }</style>
        <section><aside></aside><div id="target"><span id="child"></span></div></section>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
              const target = document.getElementById('target');
              const child = document.getElementById('child');
              const read = () => [getComputedStyle(target).textSizeAdjust, getComputedStyle(child).textSizeAdjust];
              const initial = read();
              target.before(document.createElement('aside'));
              return JSON.stringify([initial, read()]);
            })()"#,
        )
        .expect("text-size-adjust computed styles should be readable");

    assert_eq!(result, r#"[["20%","20%"],["30%","30%"]]"#);
}

#[test]
fn computed_style_serializes_text_decoration_longhands() {
    let mut vm = new_parsed_test_vm(
        "https://css-text-decoration-computed.test/",
        r#"<html><body><div id="target"></div></body></html>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const values = [];

  values.push('text-decoration-line' in computed);
  values.push('textDecorationLine' in computed);
  values.push('text-decoration-inset' in computed);
  values.push('textDecorationInset' in computed);
  values.push('text-decoration-skip-ink' in computed);
  values.push('textDecorationSkipInk' in computed);
  values.push('text-decoration-skip-spaces' in computed);
  values.push('textDecorationSkipSpaces' in computed);
  values.push('text-decoration-style' in computed);
  values.push('textDecorationStyle' in computed);
  values.push('text-decoration-thickness' in computed);
  values.push('textDecorationThickness' in computed);
  values.push('text-underline-offset' in computed);
  values.push('textUnderlineOffset' in computed);
  values.push('text-underline-position' in computed);
  values.push('textUnderlinePosition' in computed);

  target.style.color = 'blue';
  target.style.fontSize = '20px';

  target.style.textDecoration = 'underline red from-font';
  values.push(computed.getPropertyValue('text-decoration'));

  target.style.textDecoration = 'rgba(10, 20, 30, 0.4) dotted';
  values.push(computed.getPropertyValue('text-decoration'));

  target.style.textDecoration = 'currentcolor';
  values.push(computed.getPropertyValue('text-decoration'));

  target.style.textDecoration = 'from-font';
  values.push(computed.getPropertyValue('text-decoration'));

  const sheetTarget = document.createElement('div');
  sheetTarget.id = 'sheet-target';
  document.body.appendChild(sheetTarget);
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('#sheet-target { color: blue; text-decoration: underline red from-font; }');
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
  const sheetComputed = getComputedStyle(sheetTarget);
  values.push(sheetComputed.getPropertyValue('text-decoration'));
  sheet.replaceSync('#sheet-target { color: blue; text-decoration: underline currentcolor; }');
  values.push(sheetComputed.getPropertyValue('text-decoration'));

  target.style.textDecorationLine = 'overline underline';
  values.push(computed.getPropertyValue('text-decoration-line'));
  values.push(computed.textDecorationLine);

  target.style.textDecorationInset = '0.5em';
  values.push(computed.getPropertyValue('text-decoration-inset'));

  target.style.textDecorationSkipInk = 'ALL';
  values.push(computed.getPropertyValue('text-decoration-skip-ink'));
  values.push(computed.textDecorationSkipInk);

  target.style.textDecorationSkipSpaces = 'end start';
  values.push(computed.getPropertyValue('text-decoration-skip-spaces'));

  target.style.textDecorationStyle = 'WAVY';
  values.push(computed.getPropertyValue('text-decoration-style'));
  values.push(computed.textDecorationStyle);

  target.style.textDecorationThickness = '2em';
  values.push(computed.getPropertyValue('text-decoration-thickness'));

  target.style.textUnderlineOffset = '2em';
  values.push(computed.getPropertyValue('text-underline-offset'));

  target.style.textUnderlinePosition = 'right under';
  values.push(computed.getPropertyValue('text-underline-position'));
  values.push(computed.textUnderlinePosition);

  target.style.textDecorationLine = 'Spelling-Error';
  values.push(computed.getPropertyValue('text-decoration-line'));

  target.style.textDecorationLine = 'underline underline';
  target.style.textDecorationSkipInk = 'auto none';
  target.style.textDecorationStyle = 'solid wavy';
  target.style.textUnderlinePosition = 'left right';
  values.push(computed.getPropertyValue('text-decoration-line'));
  values.push(computed.getPropertyValue('text-decoration-skip-ink'));
  values.push(computed.getPropertyValue('text-decoration-style'));
  values.push(computed.getPropertyValue('text-underline-position'));

  return values.join('|');
})()
"#,
        )
        .expect("text-decoration computed longhands should evaluate");

    assert_eq!(
        result,
        "true|true|true|true|true|true|true|true|true|true|true|true|true|true|true|true|underline from-font rgb(255, 0, 0)|dotted rgba(10, 20, 30, 0.4)|none|from-font|underline from-font rgb(255, 0, 0)|underline|underline overline|underline overline|10px|all|all|start end|wavy|wavy|40px|40px|under right|under right|spelling-error|spelling-error|all|wavy|under right"
    );
}

#[test]
fn computed_decoration_paints_preserve_explicit_inheritance() {
    let mut vm = new_parsed_test_vm(
        "https://css-paint.test/",
        r#"<!doctype html><style>.override { text-decoration-fill: blue !important }</style>
        <div id="parent"><div id="child"><span></span></div></div>"#,
    );
    let result = vm
        .eval(
            r#"
        const container = document.querySelector('#parent');
        const child = container.firstElementChild;
        const leaf = child.firstElementChild;
        container.style.cssText = 'text-decoration-fill:red; text-decoration-stroke:lime';
        const read = el => {
            const s = getComputedStyle(el);
            return [s.textDecorationFill, s.textDecorationStroke].join('|');
        };
        const values = [read(child)];
        child.style.cssText = leaf.style.cssText =
            'text-decoration-fill:inherit; text-decoration-stroke:inherit';
        values.push(read(child), read(leaf));
        child.className = 'override';
        values.push(read(child), read(leaf));
        child.style.textDecorationStroke = 'unset';
        values.push(read(leaf));
        values.join(';')
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "match-text|match-text;red|lime;red|lime;rgb(0, 0, 255)|lime;rgb(0, 0, 255)|lime;rgb(0, 0, 255)|match-text"
    );
}

#[test]
fn computed_decoration_paints_respect_priority_and_substitution() {
    let mut vm = new_parsed_test_vm(
        "https://css-paint.test/",
        r#"<style>#target { text-decoration-fill: blue !important;
            text-decoration-stroke: context-fill !important }</style>
        <div id=target style="text-decoration-fill:red; text-decoration-stroke:context-stroke"></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
        const el = document.querySelector('#target');
        const s = getComputedStyle(el);
        const read = () => [s.textDecorationFill, s.textDecorationStroke].join('|');
        const before = read();
        document.querySelector('style').remove();
        const after = read();
        el.style.cssText = '--paint: red; text-decoration-stroke:var(--paint)';
        return [before, after, read()].join(';');
    })()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        "rgb(0, 0, 255)|context-fill;red|context-stroke;match-text|rgb(255, 0, 0)"
    );
}

#[test]
fn computed_style_serializes_text_decoration_paint_and_webkit_text_stroke() {
    let mut vm = new_parsed_test_vm(
        "https://css-fill-stroke-computed.test/",
        r#"<html><body><div id="target"></div></body></html>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const values = [];

  values.push('text-decoration-fill' in computed);
  values.push('textDecorationFill' in computed);
  values.push('text-decoration-stroke' in computed);
  values.push('textDecorationStroke' in computed);
  values.push('-webkit-text-stroke' in computed);
  values.push('webkitTextStroke' in computed);

  values.push(computed.getPropertyValue('text-decoration-fill'));
  values.push(computed.getPropertyValue('text-decoration-stroke'));

  target.style.textDecorationFill = 'red';
  values.push(computed.textDecorationFill);

  target.style.textDecorationFill = 'rgb(12, 34, 56)';
  target.style.textDecorationStroke = 'context-stroke';
  values.push(computed.textDecorationFill);
  values.push(computed.textDecorationStroke);

  target.style.color = 'lime';
  target.style.webkitTextStroke = 'green';
  values.push(computed.getPropertyValue('-webkit-text-stroke'));

  target.style.webkitTextStroke = '3px';
  values.push(computed.getPropertyValue('-webkit-text-stroke'));

  target.style.webkitTextStroke = '1px red';
  values.push(computed.webkitTextStroke);
  values.push(computed.getPropertyValue('-webkit-text-stroke-width'));
  values.push(computed.getPropertyValue('-webkit-text-stroke-color'));

  return values.join('|');
})()
"#,
        )
        .expect("fill/stroke computed style should evaluate");

    assert_eq!(
        result,
        "true|true|true|true|true|true|match-text|match-text|red|rgb(12, 34, 56)|context-stroke|0px rgb(0, 128, 0)|3px rgb(0, 255, 0)|1px rgb(255, 0, 0)|1px|rgb(255, 0, 0)"
    );
}

#[test]
fn computed_style_serializes_and_inherits_text_shadow() {
    let mut vm = new_parsed_test_vm(
        "https://css-text-shadow-computed.test/",
        r#"<html><body><div id="container"><div id="target"></div></div></body></html>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const container = document.getElementById('container');
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const values = [];

  values.push('text-shadow' in computed);
  values.push('textShadow' in computed);
  values.push(computed.getPropertyValue('text-shadow'));

  target.style.color = 'blue';
  target.style.fontSize = '40px';
  target.style.textShadow = '10px 20px';
  values.push(computed.getPropertyValue('text-shadow'));

  target.style.textShadow = 'red 10px 20px 30px';
  values.push(computed.textShadow);

  target.style.textShadow = 'calc(0.5em + 10px) calc(0.5em + 10px) calc(0.5em + 10px)';
  values.push(computed.getPropertyValue('text-shadow'));

  target.style.textShadow = 'calc(-0.5em + 10px) calc(-0.5em + 10px) calc(-0.5em + 10px)';
  values.push(computed.getPropertyValue('text-shadow'));

  target.style.textShadow = 'lime 10px 20px 30px, red 40px 50px';
  values.push(computed.getPropertyValue('text-shadow'));

  target.style.textShadow = '';
  container.style.color = 'rgba(2, 3, 4, 0.5)';
  container.style.textShadow = 'rgba(42, 53, 64, 0.75) 10px 20px';
  values.push(computed.getPropertyValue('text-shadow'));

  return values.join('|');
})()
"#,
        )
        .expect("text-shadow computed style should evaluate");

    assert_eq!(
        result,
        "true|true|none|rgb(0, 0, 255) 10px 20px 0px|rgb(255, 0, 0) 10px 20px 30px|rgb(0, 0, 255) 30px 30px 30px|rgb(0, 0, 255) -10px -10px 0px|rgb(0, 255, 0) 10px 20px 30px, rgb(255, 0, 0) 40px 50px 0px|rgba(42, 53, 64, 0.75) 10px 20px 0px"
    );
}

#[test]
fn computed_style_serializes_text_emphasis_properties() {
    let mut vm = new_parsed_test_vm(
        "https://css-text-emphasis-computed.test/",
        r#"<html><body><div id="target" style="color: blue"></div></body></html>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const values = [];

  values.push('text-emphasis' in computed);
  values.push('textEmphasis' in computed);
  values.push('text-emphasis-color' in computed);
  values.push('textEmphasisColor' in computed);
  values.push('text-emphasis-position' in computed);
  values.push('textEmphasisPosition' in computed);
  values.push('text-emphasis-style' in computed);
  values.push('textEmphasisStyle' in computed);

  target.style.textEmphasis = 'dot';
  values.push(computed.getPropertyValue('text-emphasis'));
  values.push(computed.textEmphasis);

  target.style.textEmphasis = 'currentColor';
  values.push(computed.getPropertyValue('text-emphasis'));

  target.style.textEmphasis = 'black';
  values.push(computed.getPropertyValue('text-emphasis'));

  target.style.textEmphasis = 'dot red';
  values.push(computed.getPropertyValue('text-emphasis'));
  values.push(computed.getPropertyValue('text-emphasis-style'));
  values.push(computed.getPropertyValue('text-emphasis-color'));

  target.style.textEmphasisPosition = 'right under';
  values.push(computed.getPropertyValue('text-emphasis-position'));

  target.style.textEmphasisStyle = 'filled';
  values.push(computed.getPropertyValue('text-emphasis-style'));

  target.style.writingMode = 'vertical-lr';
  target.style.textEmphasisStyle = 'filled';
  values.push(computed.getPropertyValue('text-emphasis-style'));

  return values.join('|');
})()
"#,
        )
        .expect("text-emphasis computed properties should evaluate");

    assert_eq!(
        result,
        "true|true|true|true|true|true|true|true|dot rgb(0, 0, 255)|dot rgb(0, 0, 255)|none rgb(0, 0, 255)|none rgb(0, 0, 0)|dot rgb(255, 0, 0)|dot|rgb(255, 0, 0)|under|circle|sesame"
    );
}

#[test]
fn computed_style_uses_stylo_owned_extended_longhands() {
    let mut vm = new_parsed_test_vm(
        "https://css-stylo-owned-extended-longhands.test/",
        r#"<html><head><style>
          #parent {
            font-variant-alternates: historical-forms;
            font-variant-emoji: emoji;
            font-variant-position: super;
          }
          #target {
            animation-timeline: auto;
            animation-range-start: entry 10%;
            animation-range-end: exit 20%;
            column-span: all;
            column-width: 12px;
            font-variant-alternates: inherit;
            font-variant-emoji: inherit;
            font-variant-position: inherit;
            zoom: 125%;
          }
        </style></head><body><div id="parent"><div id="target"></div></div></body></html>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const style = getComputedStyle(document.getElementById('target'));
  const names = Array.from(style);
  return JSON.stringify({
    values: Object.fromEntries([
      'animation-timeline',
      'animation-range-start',
      'animation-range-end',
      'column-span',
      'column-width',
      'font-variant-alternates',
      'font-variant-emoji',
      'font-variant-position',
      'zoom',
    ].map(name => [name, style.getPropertyValue(name)])),
    enumerated: [
      'animation-timeline',
      'animation-range-start',
      'animation-range-end',
      'column-span',
      'column-width',
      'font-variant-alternates',
      'font-variant-emoji',
      'font-variant-position',
      'zoom',
    ].every(name => names.includes(name)),
  });
})()
"#,
        )
        .expect("Stylo-owned extended longhands should compute");

    let result: serde_json::Value = serde_json::from_str(&result).expect("valid JSON summary");
    assert_eq!(result["enumerated"], serde_json::json!(true));
    for (name, expected) in [
        ("animation-timeline", "auto"),
        ("animation-range-start", "entry 10%"),
        ("animation-range-end", "exit 20%"),
        ("column-span", "all"),
        ("column-width", "12px"),
        ("font-variant-alternates", "historical-forms"),
        ("font-variant-emoji", "emoji"),
        ("font-variant-position", "super"),
        ("zoom", "1.25"),
    ] {
        assert_eq!(result["values"][name], expected, "computed {name}");
    }
}

#[test]
fn computed_font_variant_serializes_from_computed_longhands() {
    let mut vm = new_parsed_test_vm(
        "https://font-variant-computed-shorthand.test/",
        r#"<html><head><style>
          #target { font-variant: small-caps; }
        </style></head><body>
          <div id="target"></div>
          <svg><text id="svg-target" font-variant="small-caps"></text></svg>
        </body></html>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const values = [computed.fontVariant];

  target.style.fontVariant = 'common-ligatures small-caps oldstyle-nums';
  values.push(computed.fontVariant);
  target.style.fontVariant = 'none';
  values.push(computed.fontVariant);
  target.style.fontVariant = 'normal';
  target.style.fontVariantNumeric = 'tabular-nums diagonal-fractions';
  values.push(computed.fontVariant);
  target.style.fontVariantNumeric = 'normal';
  values.push(computed.fontVariant);
  values.push(getComputedStyle(document.getElementById('svg-target')).fontVariant);
  return values.join('|');
})()
"#,
        )
        .expect("computed font-variant shorthand should evaluate");

    assert_eq!(
        result,
        "small-caps|common-ligatures small-caps oldstyle-nums|none|tabular-nums diagonal-fractions|normal|small-caps"
    );
}

#[test]
fn computed_custom_functions_validate_required_arguments_and_result_types() {
    let mut vm = new_parsed_test_vm(
        "https://custom-function-signature.test/",
        r#"<!doctype html>
        <style>
          @function --constant(--required, --optional: 12px) { result: var(--optional); }
          @function --typed-keyword() returns <length> { result: revert-layer; }
          @function --untyped-keyword() { result: revert-layer; }
          @layer lower {
            #target { --typed: earlier; --untyped: earlier; }
          }
          @layer higher {
            #target {
              --missing: --constant();
              --provided: --constant(1px);
              --empty-slot: --constant(, 12px);
              --typed: --typed-keyword();
              --untyped: --untyped-keyword();
            }
          }
        </style>
        <div id="target"></div>"#,
    );

    let result = vm
        .eval(
            r#"(() => {
  const style = getComputedStyle(document.getElementById('target'));
  return ['--missing', '--provided', '--empty-slot', '--typed', '--untyped']
    .map(name => style.getPropertyValue(name).trim()).join('|');
})()"#,
        )
        .expect("custom function arguments and result types should be validated");
    assert_eq!(result, "|12px|12px||earlier");
}

#[test]
fn computed_custom_functions_resolve_dependencies_in_the_callers_scope() {
    let mut vm = new_parsed_test_vm(
        "https://custom-function-arguments.test/",
        r#"<!doctype html>
        <style>
          @function --read-alias() {
            --caller-0-a: 0.8;
            result: var(--caller-0-b);
          }
          @function --read-cycle() {
            --caller-0-a: var(--caller-0-b, 0.6);
            result: var(--caller-0-a);
          }
          @function --read-argument(--amount <number>: 0.7) {
            result: var(--amount);
          }
          #alias {
            --caller-0-a: 0.4;
            --caller-0-b: var(--caller-0-a);
            --value: --read-alias();
          }
          #cycle {
            --caller-0-a: var(--caller-0-b);
            --caller-0-b: var(--caller-0-a);
            --value: --read-cycle();
          }
          #missing {
            --value: --read-argument(var(--undefined));
          }
          div { opacity: var(--value); }
        </style>
        <div id="alias"></div>
        <div id="cycle"></div>
        <div id="missing"></div>"#,
    );

    let result = vm
        .eval(
            r#"
['alias', 'cycle', 'missing'].map(id => {
  const style = getComputedStyle(document.getElementById(id));
  return style.getPropertyValue('--value') + ' ' + style.opacity;
}).join('|')
"#,
        )
        .expect("custom function arguments and caller bindings should compute");

    assert_eq!(result, "0.4 0.4|0.6 0.6|0.7 0.7");
}

#[test]
fn computed_ranges_zoom_and_decoration_follow_the_same_live_cascade() {
    let mut vm = new_parsed_test_vm(
        "https://css-cascade.test/",
        r#"<style>#target { animation-range-start: entry 25% !important;
            animation-range-end: exit 75% !important; zoom: 2 !important;
            text-decoration-line: overline !important; }</style>
        <div id=target style="animation-range: cover 10% contain 80%; zoom: 1.5;
            text-decoration-line: underline"></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
        const target = document.querySelector('#target');
        const s = getComputedStyle(target);
        const read = () => [s.animationRangeStart, s.animationRangeEnd, s.animationRange,
                            s.zoom, s.textDecorationLine].join('|');
        const before = read();
        document.querySelector('style').remove();
        return before + ';' + read();
    })()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        "entry 25%|exit 75%|entry 25% exit 75%|2|overline;cover 10%|contain 80%|cover 10% contain 80%|1.5|underline"
    );
}

#[test]
fn computed_positions_keep_layers_and_resolve_zoom_once() {
    let mut vm = new_parsed_test_vm(
        "https://css-position.test/",
        r#"<div id=target style="zoom: 2; font-size: 10px;
            background-image: none, none; mask-image: none, none;
            background-position: 1em 25%, 35% 5px; mask-position: 2em 10%, 70% 4px;
            animation-range: entry 2em exit 3em"></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
        const el = document.querySelector('#target');
        const s = getComputedStyle(el);
        const read = () => [s.backgroundPosition, s.maskPosition, s.animationRange].join('|');
        const before = read();
        el.style.fontSize = '15px';
        return before + ';' + read();
    })()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        "10px 25%, 35% 5px|20px 10%, 70% 4px|entry 20px exit 30px;15px 25%, 35% 5px|30px 10%, 70% 4px|entry 30px exit 45px"
    );
}

#[test]
fn computed_shorthands_coordinate_lists_without_changing_longhands() {
    let mut vm = new_parsed_test_vm(
        "https://css-lists.test/",
        r#"<div id=target style="animation-name: a, b, c; animation-duration: 1s, 2s;
           transition-property: opacity, width, height; transition-duration: 1s, 2s;
           background-position-x: 5%, 10%; mask-position: 5px 6px; mask-size: cover"></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
        const el = document.querySelector('#target');
        const s = getComputedStyle(el);
        const values = [s.animation, s.animationDuration, s.transition, s.transitionDuration,
            s.backgroundPosition, s.backgroundPositionX];
        el.style.animationName = 'a';
        el.style.maskImage = 'none, none';
        el.style.backgroundImage = 'linear-gradient(white, red), none';
        values.push(s.animation, s.maskPosition, s.mask, s.backgroundPosition, s.background);
        el.style.animationTimeline = 'scroll()';
        values.push(s.animation);
        return values.join('|');
    })()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        concat!(
            "1s a, 2s b, 1s c|1s, 2s|opacity 1s, width 2s, height 1s|1s, 2s|",
            "5% 0%|5%, 10%|1s a|5px 6px, 5px 6px|5px 6px / cover, 5px 6px / cover|5% 0%, 10% 0%|",
            "linear-gradient(rgb(255, 255, 255), rgb(255, 0, 0)) repeat scroll 5% 0% / auto padding-box border-box, ",
            "rgba(0, 0, 0, 0) none repeat scroll 10% 0% / auto padding-box border-box|"
        )
    );
}

#[test]
fn computed_style_resolves_zoom() {
    let mut vm = new_parsed_test_vm(
        "https://css-zoom-computed.test/",
        r#"<html><head><style>#container { container-type: inline-size; width: 100px; }</style></head><body><div id="container"><div id="target" style="zoom: inherit"></div></div></body></html>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const container = document.getElementById('container');
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const values = [];

  values.push('zoom' in computed);
  values.push(computed.getPropertyValue('zoom'));

  container.style.zoom = '150%';
  values.push(getComputedStyle(container).zoom);
  values.push(computed.zoom);

  target.style.zoom = 'normal';
  values.push(computed.zoom);

  target.style.zoom = '100%';
  values.push(computed.zoom);

  target.style.zoom = '0';
  values.push(computed.zoom);

  target.style.zoom = 'calc(1 - 0.5)';
  values.push(computed.zoom);

  target.style.zoom = 'calc(1 + (sign(30deg - 40deg) * 0.5))';
  values.push(computed.zoom);

  target.style.zoom = 'calc(100% + (sign(2cqw - 10px) * 50%))';
  values.push(computed.zoom);

  return values.join('|');
})()
"#,
        )
        .expect("zoom computed longhand should evaluate");

    assert_eq!(result, "true|1|1.5|1.5|1|1|1|0.5|0.5|0.5");
}

#[test]
fn computed_animation_and_transition_lists_follow_the_cascade_and_timeline() {
    let mut vm = new_parsed_test_vm(
        "https://css-animation-lists.test/",
        r#"<style>
           #t {
              animation-duration: auto, 3s !important;
              animation-delay: -2s !important;
              animation-iteration-count: 7, infinite !important;
              transition-duration: 400ms !important;
              transition-delay: -250ms !important;
              animation-timeline: --t !important;
           }
        </style>
        <div id=t style="animation-duration: 1s; animation-delay: 2s; animation-iteration-count: 3;
                         transition-duration: 1s; transition-delay: 2s; animation-timeline: auto"></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
                const cs = getComputedStyle(document.getElementById("t"));
                const read = () => [cs.animationDuration, cs.animationDelay, cs.animationIterationCount,
                    cs.transitionDuration, cs.transitionDelay].join("|");
                const first = read();
                document.querySelector("style").remove();
                return first + ";" + read();
            })()"#,
        )
        .unwrap();
    assert_eq!(result, "auto, 3s|-2s|7, infinite|0.4s|-0.25s;1s|2s|3|1s|2s");
}

#[test]
fn computed_css_math_preserves_special_values_before_and_after_substitution() {
    let mut vm = new_parsed_test_vm(
        "https://css-math-special.test/",
        r#"<!doctype html><div id="target" style="font-size: 16px"></div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  function scale(expression) {
    target.style.scale = 'none';
    target.style.scale = 'calc(' + expression + ')';
    if (target.style.scale === 'none') throw new Error(expression);
    return computed.scale;
  }
  const positive = scale('infinity');
  const negative = scale('-infinity');
  for (const one of ['1', 'sign(1em - 1px)', 'sibling-index()']) {
    for (const [expression, expected] of [
      ['log(5, ONE)', '0'], ['4 + log(2, ONE - 1)', '0'],
      ['1 / log(ONE, 0.5)', positive], ['log(2 * ONE, 0.5)', '-1'],
      ['pow(ONE, infinity)', '0'], ['pow(NaN, ONE - 1)', '0'],
      ['round(infinity * ONE, NaN)', '0'], ['round(up, NaN, infinity * ONE)', '0'],
      ['1 / round(-2 * ONE, infinity)', negative],
      ['round(up, 2 * ONE, infinity)', positive], ['round(5 * ONE, -2)', '6']
    ]) {
      const input = expression.replace('ONE', one);
      const actual = scale(input);
      if (actual !== expected) return input + ' returned ' + actual;
    }
  }
  return 'ok';
})()
"#,
        )
        .expect("CSS math should handle non-finite arguments in computed styles");
    assert_eq!(result, "ok");
}

#[test]
fn computed_hypot_preserves_subtraction_and_extreme_scale_ratios() {
    let mut vm = new_parsed_test_vm(
        "https://css-hypot.test/",
        r#"<!doctype html><div id="target" style="font-size: 16px"></div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  target.style.left = 'calc(100px - hypot(-30px, -40px))';
  if (computed.left !== '50px') return computed.left;
  for (const one of ['1', 'sign(1em - 1px)', 'sibling-index()']) {
    for (const [expression, expected] of [
      ['10 - hypot(10 - hypot(3 * ONE, 4), 12)', -3],
      ['hypot(3e24 * ONE, 4e24) / 1e24', 5],
      ['hypot(3e-24 * ONE, 4e-24) / 1e-24', 5],
      ['hypot(3e38 * ONE, 3e38) / 3e38', Math.SQRT2],
      ['hypot(3 * ONE * pow(10, 200), 4 * pow(10, 200)) / pow(10, 200)', 5],
      ['hypot(3 * ONE * pow(10, -200), 4 * pow(10, -200)) / pow(10, -200)', 5],
      ['4 + hypot(NaN, infinity * ONE)', 0],
    ]) {
      const input = expression.replace('ONE', one);
      target.style.scale = 'none';
      target.style.scale = 'calc(' + input + ')';
      const actual = computed.scale;
      if (!(Math.abs(Number(actual) - expected) < 0.00001)) {
        return input + ' returned ' + actual;
      }
    }
  }
  return 'ok';
})()
"#,
        )
        .expect("CSS hypot() should preserve the sign and range of the result");
    assert_eq!(result, "ok");
}

#[test]
fn computed_sign_resolves_relative_lengths_before_folding() {
    let mut vm = new_parsed_test_vm(
        "https://css-relative-sign.test/",
        r#"<!doctype html>
           <div id="container" style="container-type: inline-size; width: 100px">
             <div id="target" style="font-size: 16px"></div>
           </div>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const container = document.getElementById('container');
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const values = [];
  function read(length) {
    target.style.zIndex = `sign(${length})`;
    values.push(computed.zIndex);
  }
  for (const length of ['1em', '-1em', '1cqw', '-1cqw']) read(length);
  target.style.fontSize = '0px';
  container.style.width = '0px';
  for (const length of ['1em', '-1em', '1cqw', '-1cqw']) read(length);
  target.style.fontSize = '12px';
  container.style.width = '50px';
  for (const length of ['1em', '-1em', '1cqw', '-1cqw']) read(length);
  return values.join('|');
})()
"#,
        )
        .expect("computed sign values should evaluate");

    assert_eq!(result, "1|-1|1|-1|0|0|0|0|1|-1|1|-1");
}

#[test]
fn computed_style_resolves_animation_duration_auto_against_timeline() {
    let mut vm = new_parsed_test_vm(
        "https://css-animation-duration-auto.test/",
        r#"<html><head></head><body><div id="target"></div></body></html>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const values = [];

  target.style.animationDuration = 'auto';
  values.push(getComputedStyle(target).animationDuration);

  target.style.animationDuration = 'auto, auto';
  values.push(getComputedStyle(target).animationDuration);

  target.style.animationTimeline = 'auto, auto';
  values.push(getComputedStyle(target).animationDuration);

  target.style.animationTimeline = '--t';
  values.push(getComputedStyle(target).animationDuration);

  target.style.animationDuration = '0s';
  target.style.animationTimeline = 'auto, auto';
  values.push(getComputedStyle(target).animationDuration);

  return values.join('|');
})()
"#,
        )
        .expect("animation-duration auto computed style should evaluate");

    assert_eq!(result, "0s|0s, 0s|auto, auto|auto, auto|0s");
}

#[test]
fn computed_style_resolves_progress_after_relative_units_change() {
    let mut vm = new_parsed_test_vm(
        "https://css-progress.test/",
        r#"<!doctype html><style>
            :root { font-size: 16px }
            #target { font-size: 8px; opacity: progress(4em, 0px, 4rem) }
        </style><div id="target"></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const values = [
    CSS.supports('opacity', 'progress(4em, 0px, 4rem)'),
    CSS.supports('opacity', 'progress(1px, 0s, 2px)'),
    computed.opacity,
  ];
  document.documentElement.style.fontSize = '32px';
  values.push(computed.opacity);
  target.style.opacity = 'calc(0.5 * progress(30px, 0px, 10px))';
  values.push(computed.opacity);
  target.style.opacity = 'progress(30px, 10px, 10px)';
  values.push(computed.opacity);
  target.style.scale = 'progress(no-clamp 30px, 0px, 10px)';
  values.push(computed.scale);
  return values.join('|');
})()"#,
        )
        .expect("CSS progress() should evaluate");

    assert_eq!(result, "true|false|0.5|0.25|0.5|0|3");
}

#[test]
fn computed_style_resolves_animation_math_against_query_container_width() {
    let mut vm = new_parsed_test_vm(
        "https://css-animation-container-math.test/",
        r#"<html><head></head><body><div id="container" style="container-type:inline-size; width:100px"><div id="target"></div></div></body></html>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  target.style.animationDelay = 'calc(10s + (sign(2cqw - 10px) * 5s))';
  target.style.animationDuration = 'calc(10s + (sign(2cqw - 10px) * 5s))';
  target.style.animationIterationCount = 'calc(10 + (sign(2cqw - 10px) * 5))';
  const computed = getComputedStyle(target);
  return [
    CSS.supports('animation-delay', 'calc(10s + (sign(2cqw - 10px) * 5s))'),
    CSS.supports('animation-duration', 'calc(10s + (sign(2cqw - 10px) * 5s))'),
    CSS.supports('animation-iteration-count', 'calc(10 + (sign(2cqw - 10px) * 5))'),
    target.style.animationDelay,
    target.style.animationDuration,
    target.style.animationIterationCount,
    computed.animationDelay,
    computed.animationDuration,
    computed.animationIterationCount
  ].join('|');
})()
"#,
        )
        .expect("animation math computed style should evaluate");

    assert_eq!(
        result,
        "true|true|true|calc(10s + (5s * sign(2cqw - 10px)))|calc(10s + (5s * sign(2cqw - 10px)))|calc(10 + (5 * sign(2cqw - 10px)))|5s|5s|5"
    );
}

#[test]
fn computed_timing_functions_follow_the_cascade_for_longhands_and_shorthands() {
    let mut vm = new_parsed_test_vm(
        "https://css-easing-cascade.test/",
        r#"<style>
            #target {animation-timing-function: step-start !important;
                     transition-timing-function: steps(3, jump-both) !important}
        </style><div id="target" style="animation: spin 1s ease-in; transition: width 2s ease-out"></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
        const el=document.getElementById('target');
        const style=getComputedStyle(el);
        return [style.animationTimingFunction,style.transitionTimingFunction,
                style.animation.includes('steps(1, start)'),
                style.transition.includes('steps(3, jump-both)'),
                el.style.animationTimingFunction,el.style.transitionTimingFunction].join('|');
    })()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        "steps(1, start)|steps(3, jump-both)|true|true|ease-in|ease-out"
    );
}

#[test]
fn computed_style_serializes_animation_timing_function_css_easing_math() {
    let mut vm = new_parsed_test_vm(
        "https://css-easing-computed.test/",
        r#"<html><body><div id="target"></div></body></html>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const values = [];

  target.style.animationTimingFunction = 'cubic-bezier(calc(-2), calc(0.7 / 2), calc(1.5), calc(0))';
  values.push(computed.animationTimingFunction);

  target.style.animationTimingFunction = 'steps(calc(-10), start)';
  values.push(computed.animationTimingFunction);

  target.style.animationTimingFunction = 'steps(calc(1), jump-none)';
  values.push(computed.animationTimingFunction);

  target.style.animationTimingFunction = 'linear(0, 1.3, 1, 0.92, 1, 0.99, 1, 1.004, 0.998, 1 100% 100%)';
  const linearComputed = computed.animationTimingFunction;
  values.push(linearComputed);

  target.style['animation-timing-function'] = linearComputed;
  values.push(computed.animationTimingFunction);

  return values.join('|');
})()
"#,
        )
        .expect("animation timing computed CSS easing math should evaluate");

    let linear = "linear(0 0%, 1.3 11.1111%, 1 22.2222%, 0.92 33.3333%, 1 44.4444%, 0.99 55.5556%, 1 66.6667%, 1.004 77.7778%, 0.998 88.8889%, 1 100%, 1 100%)";
    assert_eq!(
        result,
        format!(
            "cubic-bezier(0, 0.35, 1, 0)|steps(1, start)|steps(2, jump-none)|{linear}|{linear}"
        )
    );
}

#[test]
fn random_item_resolves_only_the_selected_option_and_tracks_its_key() {
    let mut vm = new_parsed_test_vm(
        "https://random-item.test/",
        r#"<!doctype html><div id="probe"></div>"#,
    );
    let actual = vm
        .eval(
            r#"
(() => {
  const probe = document.getElementById('probe');
  probe.style.cssText = `
    --key: fixed 0;
    --selected: random-item(var(--key), red, var(--other));
    --other: var(--selected);
    color: var(--selected, blue);
    --a: random-item(--shared, a, b, c);
    --b: random-item(--shared, a, b, c);
  `;
  const computed = getComputedStyle(probe);
  const read = name => computed.getPropertyValue(name).trim();
  const first = read('--a');
  const results = [computed.color, read('--other'), ['a', 'b', 'c'].includes(first),
                   first === read('--b')];
  probe.style.setProperty('--key', 'fixed 1');
  results.push(computed.color);
  probe.style.setProperty('--other', 'lime');
  results.push(computed.color, first === read('--a'));
  probe.style.color = 'random-item(fixed 0, blue, var(--missing))';
  results.push(probe.style.color, computed.color, CSS.supports('color', 'random-item(, red)'));
  return results.join('|');
})()
"#,
        )
        .expect("random-item() should only follow dependencies of its selected item");
    assert_eq!(
        actual,
        "rgb(255, 0, 0)|red|true|true|rgb(0, 0, 255)|rgb(0, 255, 0)|true|random-item(fixed 0, blue, var(--missing))|rgb(0, 0, 255)|false"
    );
}

#[test]
fn random_ranges_share_keys_with_items_and_apply_typed_steps() {
    let mut vm = new_parsed_test_vm(
        "https://random-keys.test/",
        r#"<!doctype html><style>
          @property --length { syntax: "<number> | <length>"; inherits: false; initial-value: 0px }
          @property --copy { syntax: "<length>"; inherits: false; initial-value: 0px }
        </style><div id="probe"></div>"#,
    );
    let actual = vm
        .eval(
            r#"
(() => {
  const probe = document.getElementById('probe');
  const style = probe.style;
  const computed = getComputedStyle(probe);
  const read = name => computed.getPropertyValue(name).trim();
  style.cssText = `
    --choice: random-item(--draw, 1, 2, 3, 4, 5);
    --length: random(property-index-scoped, 1px, 10000px, 1px);
    --copy: random(ua---length-1, 1px, 10000px, 1px);
    z-index: random(--draw, 1, 5, 1);
    opacity: random(fixed 0.5, 0, 1, 0.3);
  `;
  const draw = computed.zIndex;
  const results = [/^[1-5]$/.test(draw), draw === read('--choice'), computed.opacity,
                   parseFloat(read('--length')) >= 1, read('--length') === read('--copy')];
  style.color = 'blue';
  results.push(draw === computed.zIndex);
  style.zIndex = 'random(fixed 0.5, 0, 100, 3)';
  results.push(computed.zIndex);
  style.zIndex = 'random(fixed 1, 10, 20, 3)';
  results.push(computed.zIndex, CSS.supports('opacity', 'random(0, 1, 1px)'));
  style.zIndex = 'random(element-scoped --x property-index-scoped, 1, 8, 1)';
  results.push(style.zIndex);
  return results.join('|');
})()
"#,
        )
        .expect("random() should share named samples and keep the index of the accepted syntax");
    assert_eq!(
        actual,
        "true|true|0.6|true|true|true|51|19|false|random(--x element-scoped ua-z-index-1, 1, 8, 1)"
    );
}

#[test]
fn typed_attributes_keep_an_independent_random_index() {
    let mut vm = new_parsed_test_vm(
        "https://typed-random.test/",
        r#"<!doctype html><style>
          @property --draw { syntax: "<number> | <length>"; inherits: false; initial-value: 0px }
          @property --copy { syntax: "<length>"; inherits: false; initial-value: 0px }
        </style><div id="probe"></div>"#,
    );
    let actual = vm
        .eval(
            r#"
(() => {
  const probe = document.getElementById('probe');
  const computed = getComputedStyle(probe);
  const read = name => computed.getPropertyValue(name).trim();
  probe.setAttribute('data-leaf', 'random(property-index-scoped, 1px, 10000px, 1px)');
  probe.setAttribute('data-outer', 'attr(data-leaf type(<length>))');
  probe.style.cssText = `
    --draw: attr(data-outer type(<number> | <length>));
    --copy: random(ua-early---draw-1, 1px, 10000px, 1px);
  `;
  const results = [parseFloat(read('--draw')) >= 1, read('--draw') === read('--copy')];
  probe.style.setProperty('--draw',
      'calc(attr(data-leaf type(<length>)) + attr(data-outer type(<length>)))');
  probe.style.setProperty('--copy',
      'calc(random(ua-early---draw-1, 1px, 10000px, 1px) + random(ua-early---draw-2, 1px, 10000px, 1px))');
  results.push(parseFloat(read('--draw')) >= 2, read('--draw') === read('--copy'));
  return results.join('|');
})()
"#,
        )
        .expect("typed attr() should use the property that consumes the attribute");
    assert_eq!(actual, "true|true|true|true");
}

#[test]
fn inline_conditions_share_the_early_random_sequence() {
    let mut vm = new_parsed_test_vm(
        "https://condition-random.test/",
        r#"<!doctype html><div id="probe"></div>"#,
    );
    let actual = vm
        .eval(
            r#"
(() => {
  const probe = document.getElementById('probe');
  const computed = getComputedStyle(probe);
  probe.style.setProperty('--test',
    'if(style(random(property-index-scoped, 1, 10000, 1) = random(ua-early---test-1, 1, 10000, 1)): first; else: wrong;) ' +
    'if(style(random(property-index-scoped, 1, 10000, 1) = random(ua-early---test-3, 1, 10000, 1)): third; else: wrong;)');
  probe.style.setProperty('--same',
    'if(style(random(property-scoped, 0, 1) = random(property-scoped, 0, 1)): same; else: wrong;)');
  return ['--test', '--same'].map(name => computed.getPropertyValue(name).trim()).join('|');
})()
"#,
        )
        .expect("the two conditions should consume successive random indices");
    assert_eq!(actual, "first third|same");
}

#[test]
fn random_percentage_bounds_are_resolved_against_the_current_container() {
    let mut vm = new_parsed_test_vm(
        "https://random-percentage.test/",
        r#"<!doctype html><div id="host"><div id="probe"></div></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    let actual = vm
        .eval(
            r#"(() => {
                const host = document.getElementById('host');
                const probe = document.getElementById('probe');
                probe.style.width = 'random(fixed .5, 50%, 75px)';
                probe.style.opacity = 'random(fixed .25, 20%, 100%)';
                const widths = ['200px', '100px', '200px'].map(width => {
                    host.style.width = width;
                    return probe.getBoundingClientRect().width;
                });
                return JSON.stringify([probe.style.width, widths, getComputedStyle(probe).opacity,
                    CSS.supports('width', 'random(fixed .5, 1s, 100%)')]);
            })()"#,
        )
        .unwrap();
    // The lower bound exceeds 75px only in the wider container.
    assert_eq!(
        actual,
        r#"["random(fixed 0.5, 50%, 75px)",[100,62.5,100],"0.4",false]"#
    );
}

#[test]
fn computed_style_resolves_shared_css_numeric_math_for_style_properties() {
    let mut vm = new_parsed_test_vm(
        "https://css-shared-numeric-math.test/",
        r#"<html style="font-size:30px"><head></head><body><div id="container" style="container-type:inline-size; width:100px"><div id="target" style="font-size:10px"></div></div></body></html>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  target.style.transitionDelay = '-500ms, calc(2 * 3s)';
  target.style.transitionDuration = 'calc(10s + (sign(2cqw - 10px) * 5s))';
  target.style.animationRangeStart = 'exit calc(1em + 10px), cover calc(41% + 1%)';
  target.style.animationRangeEnd = 'normal, contain 100%';
  target.style.transitionTimingFunction = 'steps(calc(2 * sibling-index()), jump-none)';
  const computed = getComputedStyle(target);
  return [
    CSS.supports('transition-delay', '-500ms, calc(2 * 3s)'),
    CSS.supports('transition-duration', 'calc(10s + (sign(2cqw - 10px) * 5s))'),
    CSS.supports('transition', 'allow-discrete display 3s ease-in-out 1s'),
    target.style.transitionDelay,
    target.style.transitionDuration,
    target.style.transitionTimingFunction,
    computed.transitionDelay,
    computed.transitionDuration,
    computed.transitionTimingFunction,
    computed.animationRangeStart,
    computed.animationRangeEnd,
    computed.animationRange
  ].join('|');
})()
"#,
        )
        .expect("shared CSS numeric math computed style should evaluate");

    assert_eq!(
        result,
        "true|true|true|-500ms, calc(6s)|calc(10s + (5s * sign(2cqw - 10px)))|steps(calc(2 * sibling-index()), jump-none)|-0.5s, 6s|5s|steps(2, jump-none)|exit 20px, cover 42%|normal, contain|exit 20px normal, cover 42% contain"
    );
}

#[test]
fn computed_style_resolves_valid_typed_css_math_and_rejects_invalid_unit_algebra() {
    let mut vm = new_parsed_test_vm(
        "https://css-typed-product-math.test/",
        r#"<!doctype html><html style="font-size:30px"><head></head><body style="font-size:16px; line-height:1.25; width:520px; margin:20px"><div id="target"></div><div id="letter" style="font-size:20px"></div></body></html>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const letter = document.getElementById('letter');
  const validWidthValues = [
    'calc(5px * 10)',
    'calc(20% * 0.5)',
    'calc(4px * 4)',
    'calc(400px / 4)',
    'calc((20% + 1em) * 0.5)',
    'calc(100px / 1 / 1)',
    'calc(5px * 10lh / 1px)',
    'calc(20% * 0.5em / 1px)',
    'calc(400px / 4lh * 1px)',
    'calc(20% / 0.5em * 1px)',
    'calc(52px * 1px / 10%)',
    'calc(100px * 1px / 1px / 1)'
  ];
  const values = validWidthValues.map((value) => {
    target.style.width = 'initial';
    target.style.width = value;
    return getComputedStyle(target).width;
  });

  letter.style.letterSpacing = 'calc(1em / 4)';
  values.push(getComputedStyle(letter).letterSpacing);
  letter.style.letterSpacing = 'calc(2 * 1em)';
  values.push(getComputedStyle(letter).letterSpacing);
  letter.style.letterSpacing = 'calc(1em / 1rem * 3px)';
  values.push(getComputedStyle(letter).letterSpacing);

  const invalidWidthValues = [
    'calc(5px / 1px)',
    'calc(5px * 1px / 1s)',
    'calc(1px + 1s)'
  ];
  const invalidValues = invalidWidthValues.map((value) => {
    target.style.width = '13px';
    target.style.width = value;
    return target.style.width;
  });

  return values.join('|') + '::' + invalidValues.join('|');
})()
"#,
        )
        .expect("typed CSS math products should compute");

    assert_eq!(
        result,
        "50px|52px|16px|100px|60px|100px|1000px|832px|5px|13px|1px|100px|5px|40px|2px::13px|13px|13px"
    );
}

#[test]
fn object_dimension_attributes_participate_in_the_css_cascade() {
    let mut vm = new_parsed_test_vm(
        "https://object-dimension-presentation-hints.test/",
        r#"<!doctype html>
        <style>#author-rule { width: 70px; height: 80px; }</style>
        <object id="target" width="100" height="50"></object>
        <object id="author-rule" width="200" height="210"></object>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const authorRule = document.getElementById('author-rule');
  const size = element => {
    const computed = getComputedStyle(element);
    return [computed.width, computed.height];
  };
  const values = [...size(target)];

  target.setAttribute('width', '12.5px');
  target.setAttribute('height', '25.%ignored');
  values.push(...size(target));

  target.style.width = '9px';
  target.removeAttribute('width');
  values.push(...size(target));
  target.style.removeProperty('width');
  target.removeAttribute('height');
  values.push(...size(target));
  values.push(...size(authorRule));
  return JSON.stringify(values);
})()
"#,
        )
        .expect("object dimension presentation hints should evaluate");

    assert_eq!(
        result,
        r#"["100px","50px","12.5px","25%","9px","25%","auto","auto","70px","80px"]"#
    );
}

#[test]
fn iframe_dimension_attributes_follow_the_cascade_and_update_layout() {
    let mut vm = new_parsed_test_vm(
        "https://iframe-dimensions.test/",
        r#"<!doctype html>
        <iframe id="frame" width="360" height="454" style="border: 0"></iframe>
        <iframe id="overridden" height="500" style="height: 80px; border: 0"></iframe>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);

    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.getElementById('frame');
  const size = element => [element.offsetWidth, element.offsetHeight];
  const values = [size(frame), document.getElementById('overridden').offsetHeight];
  frame.setAttribute('height', '260');
  values.push(size(frame));
  frame.removeAttribute('height');
  values.push(size(frame));
  frame.style.width = 'auto';
  values.push(size(frame));
  frame.style.removeProperty('width');
  frame.setAttribute('width', '20*');
  values.push(size(frame));
  return JSON.stringify(values);
})()
"#,
        )
        .expect("iframe dimension hints should update layout");

    assert_eq!(
        result,
        "[[360,454],80,[360,260],[360,150],[300,150],[300,150]]"
    );
}

#[test]
fn html_replaced_dimensions_distinguish_css_hints_from_canvas_bitmap_size() {
    let mut vm = new_parsed_test_vm(
        "https://replaced-dimensions.test/",
        r#"<!doctype html>
        <canvas id="canvas" width="36.5"></canvas>
        <embed id="embed" type="application/x-no-plugin" width="45px" height="15">
        <video id="video" width="45px" height="15"></video>
        <input id="button" type="image" width="45px" height="15">"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    let result = vm
        .eval(
            r#"(() => {
                const canvas = document.getElementById('canvas');
                const button = document.getElementById('button');
                const size = (id) => {
                    const element = document.getElementById(id);
                    return [element.offsetWidth, element.offsetHeight, getComputedStyle(element).aspectRatio];
                };
                const sizes = ['canvas', 'embed', 'video', 'button'].map(size);
                button.type = 'text';
                return JSON.stringify([sizes, [canvas.width, canvas.height], getComputedStyle(button).aspectRatio]);
            })()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"[[[36,150,"auto"],[45,15,"auto"],[45,15,"auto 45 / 15"],[45,15,"auto 45 / 15"]],[36,150],"auto"]"#
    );
}

#[test]
fn html_background_attribute_resolves_one_image_in_the_owner_document() {
    let mut vm = new_parsed_test_vm(
        "https://background.test/path/page.html",
        r#"<!doctype html><base href="/assets/"><style>.override { background-image: none }</style>
           <body><table><thead><tr><th></th></tr></thead><tbody><tr><td></td></tr></tbody>
           <tfoot><tr><td></td></tr></tfoot></table><div></div>"#,
    );
    vm.document_runtime
        .set_document_character_set("windows-1252");
    let result = vm.eval(r#"
        (() => {
          for (const tag of ['body', 'table', 'thead', 'tbody', 'tfoot', 'tr', 'td', 'th', 'div']) {
            const element = document.querySelector(tag);
            const read = () => getComputedStyle(element).backgroundImage;
            const check = expected => {
              if (read() !== expected) throw Error(tag + ': expected ' + expected + ', got ' + read());
            };
            element.setAttributeNS('urn:foreign', 'background', 'ignored.png');
            check('none');
            element.setAttributeNS(null, 'background', 'ÿ.png?q=ÿ#ÿ');
            check(tag === 'div' ? 'none' : 'url("https://background.test/assets/%C3%BF.png?q=%FF#%C3%BF")');
            element.className = 'override';
            check('none');
            element.setAttributeNS(null, 'background', 'two.png');
            check('none');
            element.className = '';
            check(tag === 'div' ? 'none' : 'url("https://background.test/assets/two.png")');
            for (const invalid of ['', '  ', 'http://[']) {
              element.setAttributeNS(null, 'background', invalid);
              check('none');
            }
            element.setAttributeNS(null, 'background', 'one.png');
            element.removeAttributeNS(null, 'background');
            check('none');
          }
          document.body.setAttributeNS(null, 'background', 'literal"), url("abc.png');
          if (document.body.style.backgroundImage) throw Error('changed inline style');
          return getComputedStyle(document.body).backgroundImage;
        })()
    "#).expect("background hints participate in the cascade without changing inline style");
    assert_eq!(
        result,
        r#"url("https://background.test/assets/literal%22),%20url(%22abc.png")"#
    );
}

#[test]
fn html_presentational_hints_read_only_null_namespace_attributes() {
    let mut vm = new_parsed_test_vm(
        "https://namespaced-presentation.test/",
        r#"<!doctype html><table id="table"><tr><td id="cell">Cell</td></tr></table>
           <div id="target">Visible</div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const namespace = 'urn:example';
  const table = document.getElementById('table');
  const cell = document.getElementById('cell');
  const target = document.getElementById('target');
  const read = () => [getComputedStyle(cell).paddingTop, getComputedStyle(target).display];

  table.setAttributeNS(namespace, 'cellpadding', '12');
  target.setAttributeNS(namespace, 'hidden', '');
  const values = [read()];
  table.setAttributeNS(null, 'cellpadding', '6');
  target.setAttributeNS(null, 'hidden', '');
  values.push(read());
  table.removeAttributeNS(null, 'cellpadding');
  target.removeAttributeNS(null, 'hidden');
  values.push(read());
  return JSON.stringify(values);
})()
"#,
        )
        .expect("HTML presentation hints should follow the DOM attribute namespace");

    assert_eq!(
        result,
        r#"[["1px","block"],["6px","none"],["1px","block"]]"#
    );
}

#[test]
fn legacy_font_face_inherits_and_updates_through_the_cascade() {
    let mut vm = new_parsed_test_vm(
        "https://font-face-presentation.test/",
        r#"<!doctype html><style>font.override { font-family: Arial, serif }</style>
           <div style="font-family: serif"><font face="monospace"><span>Text</span></font></div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const font = document.querySelector("font");
  const style = getComputedStyle(font.firstElementChild);
  const families = [style.fontFamily];
  font.setAttribute("face", "sans-serif");
  families.push(style.fontFamily);
  font.className = "override";
  families.push(style.fontFamily);
  font.setAttribute("face", "cursive");
  families.push(style.fontFamily);
  font.className = "";
  families.push(style.fontFamily);
  font.setAttribute("face", "42px");
  families.push(style.fontFamily);
  font.setAttribute("face", "monospace");
  font.removeAttribute("face");
  families.push(style.fontFamily);
  return families.join("|");
})()
"#,
        )
        .expect("font face should update inherited font families when changed");

    assert_eq!(
        result,
        "monospace|sans-serif|Arial, serif|Arial, serif|cursive|serif|serif"
    );
}

#[test]
fn legacy_font_color_hints_inherit_and_invalidate_on_attribute_changes() {
    let mut vm = new_parsed_test_vm(
        "https://font-color-presentation.test/",
        r#"<!doctype html><style>font.override { color: blue }</style>
           <div style="color: black"><font color="red"><span>Text</span></font></div>"#,
    );
    let result = vm
        .eval(
            r##"
(() => {
  const font = document.querySelector("font");
  const style = getComputedStyle(font.firstElementChild);
  const colors = [style.color];
  font.setAttribute("color", "#0f0");
  colors.push(style.color);
  font.className = "override";
  colors.push(style.color);
  font.className = "";
  font.setAttribute("color", "chucknorris");
  colors.push(style.color);
  font.setAttribute("color", "transparent");
  colors.push(style.color);
  font.setAttribute("color", "red");
  font.removeAttribute("color");
  font.setAttributeNS("urn:other", "color", "red");
  colors.push(style.color);
  return colors.join("|");
})()
"##,
        )
        .expect("font color should update inherited styles when changed");
    assert_eq!(
        result,
        "rgb(255, 0, 0)|rgb(0, 255, 0)|rgb(0, 0, 255)|rgb(192, 0, 0)|rgb(0, 0, 0)|rgb(0, 0, 0)"
    );
}

#[test]
fn legacy_font_size_hints_inherit_and_invalidate_on_attribute_changes() {
    let mut vm = new_parsed_test_vm(
        "https://font-size-presentation.test/",
        r#"<!doctype html><style>font.override { font-size: 22px }</style>
           <div style="font-size: 20px"><font size=" +1tail"><span>Text</span></font></div>
           <span id="reference"></span>"#,
    );
    let result = vm
        .eval(
            r##"
(() => {
  const font = document.querySelector("font");
  const style = getComputedStyle(font.firstElementChild);
  const reference = document.querySelector("#reference");
  const size = keyword => {
    reference.style.fontSize = keyword;
    return getComputedStyle(reference).fontSize;
  };
  const absolute = style.fontSize === size("large");
  font.size = "-1";
  const relative = style.fontSize === size("small");
  font.size = "999999999999999999999999999999";
  const clamped = style.fontSize === size("xxx-large");
  font.className = "override";
  const cascade = style.fontSize === "22px";
  font.className = "";
  font.size = "+ 1";
  const invalid = style.fontSize === "20px";
  font.size = "5";
  font.removeAttribute("size");
  font.setAttributeNS("urn:other", "size", "5");
  const removed = style.fontSize === "20px";
  return [absolute, relative, clamped, cascade, invalid, removed].join("|");
})()
"##,
        )
        .expect("font size should update inherited styles when changed");
    assert_eq!(result, "true|true|true|true|true|true");
}

#[test]
fn content_language_persists_after_removal_and_updates_existing_styles_on_reinsertion() {
    let mut vm = new_parsed_test_vm(
        "https://language-style.test/",
        r#"<!doctype html><meta http-equiv="Content-Language" content="de">
           <style>span:lang(de) { color: blue } span:lang(fr) { color: red }</style>
           <body><span>Text</span>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const meta = document.querySelector('meta');
  const span = document.querySelector('span');
  const read = () => [span.matches(':lang(de)'), getComputedStyle(span).color];
  const values = [read()];
  meta.remove();
  meta.content = 'fr';
  values.push(read());
  document.head.append(meta);
  values.push(read());
  meta.remove();
  values.push(read());
  return JSON.stringify(values);
})()
"#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"[[true,"rgb(0, 0, 255)"],[true,"rgb(0, 0, 255)"],[false,"rgb(255, 0, 0)"],[false,"rgb(255, 0, 0)"]]"#
    );
}

#[test]
fn content_language_updates_when_scripts_populate_a_connected_meta() {
    let mut vm = new_parsed_test_vm(
        "https://language-style.test/",
        r#"<!doctype html><style>span:lang(fr) { color: red }</style><body><span>Text</span>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
(() => {
  const span = document.querySelector('span');
  const meta = document.head.appendChild(document.createElement('meta'));
  const read = () => span.matches(':lang(fr)') && getComputedStyle(span).color === 'rgb(255, 0, 0)';
  const values = [read()];
  meta.content = 'fr';
  values.push(read());
  meta.httpEquiv = 'content-language';
  values.push(read());
  meta.content = 'de';
  values.push(span.matches(':lang(de)') && getComputedStyle(span).color === 'rgb(0, 0, 0)');
  meta.content = 'fr';
  meta.removeAttribute('content');
  values.push(read());
  return values.join();
})()
"#
        )
        .unwrap(),
        "false,false,true,true,true"
    );
}

#[test]
fn language_mutations_use_only_xml_and_supported_null_namespaces() {
    let mut vm = new_parsed_test_vm(
        "https://language-style-mutation.test/",
        r#"<!doctype html><style>span:lang(fr) { color: red }</style>
           <body lang="en"><div id="parent"><span id="child">Text</span></div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const xml = 'http://www.w3.org/XML/1998/namespace';
  const parent = document.getElementById('parent');
  const child = document.getElementById('child');
  const read = () => getComputedStyle(child).color;
  const colors = [read()];
  parent.setAttributeNS('urn:other', 'lang', 'fr');
  colors.push(read());
  parent.setAttributeNS(xml, 'xml:lang', 'fr-CA');
  colors.push(read());
  parent.removeAttributeNS(xml, 'lang');
  colors.push(read());
  parent.setAttributeNS(null, 'lang', 'fr');
  colors.push(read());
  parent.removeAttributeNS(null, 'lang');
  colors.push(read());

  const foreign = document.createElementNS('urn:foreign', 'item');
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  parent.append(foreign, svg);
  foreign.setAttribute('lang', 'fr');
  svg.setAttribute('lang', 'fr');
  const foreignMatches = foreign.matches(':lang(fr)');
  foreign.setAttributeNS(xml, 'xml:lang', 'fr');
  return JSON.stringify([colors, foreignMatches, foreign.matches(':lang(fr)'), svg.matches(':lang(fr)')]);
})()
"#,
        )
        .expect("language selectors should track an inherited xml:lang change");

    assert_eq!(
        result,
        r#"[["rgb(0, 0, 0)","rgb(0, 0, 0)","rgb(255, 0, 0)","rgb(0, 0, 0)","rgb(255, 0, 0)","rgb(0, 0, 0)"],false,true,true]"#
    );
}

#[test]
fn filter_urls_round_trip_through_cssom_and_typed_om() {
    let mut vm = new_parsed_test_vm("https://filter.test/css/page.html", "<!doctype html><body>");
    let result = vm
        .eval(
            r##"
(() => {
  const source = document.createElement('div');
  const target = document.body.appendChild(document.createElement('div'));
  for (const prop of ['filter', 'backdrop-filter']) {
    const input = 'url(filters.svg#mask) blur(4px) url(#local)';
    const specified = 'url("filters.svg#mask") blur(4px) url("#local")';
    const computed = 'url("https://filter.test/css/filters.svg#mask") blur(4px) url("#local")';
    if (!CSS.supports(prop, input)) return prop + ' unsupported';
    source.style.setProperty(prop, input);
    const value = source.attributeStyleMap.get(prop);
    if (value?.constructor !== CSSStyleValue || String(value) !== specified)
      return prop + ' specified: ' + value;

    target.attributeStyleMap.set(prop, value);
    const copy = target.attributeStyleMap.getAll(prop);
    if (copy.length !== 1 || String(copy[0]) !== specified)
      return prop + ' copied: ' + copy;
    const resolved = getComputedStyle(target).getPropertyValue(prop);
    const typed = target.computedStyleMap().get(prop);
    if (resolved !== computed || String(typed) !== computed)
      return prop + ' computed: ' + resolved + ' / ' + typed;

    target.attributeStyleMap.set(prop, CSSStyleValue.parse(prop, 'url(#only)'));
    for (const invalid of ['url(bad url)', 'url(#only) none', 'url(#only) unknown()']) {
      target.style.setProperty(prop, invalid);
      if (CSS.supports(prop, invalid) || target.style.getPropertyValue(prop) !== 'url("#only")')
        return prop + ' accepted ' + invalid;
    }
  }
  return 'ok';
})()
"##,
        )
        .expect("evaluate filter URL lists");
    assert_eq!(result, "ok");
}

#[test]
fn svg_generic_presentation_attributes_apply_to_every_svg_element() {
    let mut vm = new_parsed_test_vm(
        "https://svg-generic-presentation-attributes.test/",
        r#"<!doctype html><svg id="svg"></svg>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const namespace = 'http://www.w3.org/2000/svg';
  const svg = document.getElementById('svg');
  const attributes = [
    ['font-size-adjust', '0.5'],
    ['text-overflow', 'ellipsis'],
    ['white-space', 'pre'],
    ['filter', 'url(#effect)'],
  ];
  const values = [];

  for (const localName of ['text', 'rect', 'unknown']) {
    const element = document.createElementNS(namespace, localName);
    svg.append(element);
    const before = getComputedStyle(element);
    values.push(...attributes.map(([property]) => before.getPropertyValue(property)));
    for (const [attribute, value] of attributes)
      element.setAttribute(attribute, value);
    const after = getComputedStyle(element);
    values.push(...attributes.map(([property]) => after.getPropertyValue(property)));
    for (const [attribute] of attributes)
      element.removeAttribute(attribute);
    const removed = getComputedStyle(element);
    values.push(...attributes.map(([property]) => removed.getPropertyValue(property)));
  }

  return values.join('|');
})()
"#,
        )
        .expect("generic SVG presentation attributes should evaluate");

    let expected =
        r##"none|clip|normal|none|0.5|ellipsis|pre|url("#effect")|none|clip|normal|none"##;
    assert_eq!(result, [expected; 3].join("|"));
}

#[test]
fn computed_mask_serializes_from_computed_longhands() {
    let mut vm = new_parsed_test_vm(
        "https://svg-mask-computed-shorthand.test/path/page.html",
        r#"<!doctype html>
        <style>
          #stylesheet { mask: url(#stylesheet-mask); }
          #layered {
            mask: url(#layered-mask) center / contain no-repeat content-box exclude luminance;
          }
          #cascade { mask: url(#rule-mask); }
        </style>
        <svg id="svg">
          <g id="stylesheet"></g>
          <g id="attribute" mask="url(#attribute-mask)"></g>
          <g id="layered"></g>
          <g id="cascade" mask="url(#attribute-loses)"></g>
        </svg>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const namespace = 'http://www.w3.org/2000/svg';
  const svg = document.getElementById('svg');
  const value = element => getComputedStyle(element).getPropertyValue('mask');
  const dynamic = document.createElementNS(namespace, 'unknown');
  svg.append(dynamic);
  const values = [
    CSS.supports('mask', 'url(#supported)'),
    value(dynamic),
    value(document.getElementById('stylesheet')),
    value(document.getElementById('attribute')),
    value(document.getElementById('layered')),
    value(document.getElementById('cascade')),
  ];

  dynamic.setAttribute('mask', 'url(#dynamic-mask)');
  values.push(value(dynamic));
  dynamic.removeAttribute('mask');
  values.push(value(dynamic));

  dynamic.style.mask =
    'url(#inline-mask) center / contain no-repeat content-box exclude luminance';
  values.push(value(dynamic));
  dynamic.style.mask = 'none';
  dynamic.style.maskImage = 'url(#longhand-mask)';
  dynamic.style.maskMode = 'luminance';
  values.push(value(dynamic));

  return values.join('|');
})()
"#,
        )
        .expect("computed mask shorthand should evaluate");

    assert_eq!(
        result,
        concat!(
            "true|none|",
            "url(\"#stylesheet-mask\")|",
            "url(\"#attribute-mask\")|",
            "url(\"#layered-mask\") ",
            "50% 50% / contain no-repeat content-box exclude luminance|",
            "url(\"#rule-mask\")|",
            "url(\"#dynamic-mask\")|none|",
            "url(\"#inline-mask\") ",
            "50% 50% / contain no-repeat content-box exclude luminance|",
            "url(\"#longhand-mask\") luminance",
        )
    );
}

#[test]
fn svg_special_presentation_attributes_follow_element_scopes_and_cascade() {
    let mut vm = new_parsed_test_vm(
        "https://svg-special-presentation-attributes.test/",
        r#"<!doctype html>
        <style>#cascade { transform: scale(3); }</style>
        <svg id="root" width="40" height="20">
          <use id="positioned" x="1" y="2" width="3" height="4"></use>
          <g id="group" transform="translate(200, 0)"></g>
          <symbol id="symbol" transform="translate(100, 0)"></symbol>
          <g id="group-alias" transform="scale(2)" patternTransform="scale(9)"></g>
          <pattern id="pattern" patternTransform="scale(2)" transform="scale(9)"></pattern>
          <linearGradient id="linear" gradientTransform="scale(4)" transform="scale(9)"></linearGradient>
          <radialGradient id="radial" gradientTransform="scale(5)" transform="scale(9)"></radialGradient>
          <g id="irrelevant" x="9" y="10" width="11" height="12"></g>
          <g id="irrelevant-control"></g>
          <path id="path" d="M0,0 L1,1"></path>
          <path id="path-control"></path>
          <animate id="animation" fill="blue"></animate>
          <animate id="animation-control"></animate>
          <svg id="nested" width="1" height="2"></svg>
          <svg id="nested-control"></svg>
          <g id="cascade" transform="scale(2)"></g>
        </svg>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const get = id => document.getElementById(id);
  const value = (id, property) =>
    getComputedStyle(get(id)).getPropertyValue(property);
  const sameProperties = (left, right, properties) =>
    properties.every(property => value(left, property) === value(right, property));

  const values = [
    value('positioned', 'x'),
    value('positioned', 'y'),
    value('positioned', 'width'),
    value('positioned', 'height'),
    value('group', 'transform'),
    value('symbol', 'transform'),
    value('group-alias', 'transform'),
    value('pattern', 'transform'),
    value('linear', 'transform'),
    value('radial', 'transform'),
    sameProperties('irrelevant', 'irrelevant-control', ['x', 'y', 'width', 'height']),
    value('path', 'd') !== value('path-control', 'd'),
    value('animation', 'fill') === value('animation-control', 'fill'),
    sameProperties('nested', 'nested-control', ['width', 'height']),
    value('cascade', 'transform')
  ];

  get('group').setAttribute('transform', 'translate(12, 3)');
  values.push(value('group', 'transform'));
  for (const [id, attribute] of [['pattern', 'patternTransform'], ['linear', 'gradientTransform']]) {
    const element = get(id);
    element.setAttribute(attribute, 'scale(6)');
    values.push(value(id, 'transform') === 'matrix(6, 0, 0, 6, 0, 0)');
    element.removeAttribute(attribute);
    values.push(value(id, 'transform') === 'none');
  }
  get('root').setAttribute('width', '80');
  values.push(value('root', 'width') === '80px');
  return JSON.stringify(values);
})()
"#,
        )
        .expect("SVG presentation attributes should evaluate");

    assert_eq!(
        result,
        r#"["1px","2px","3px","4px","matrix(1, 0, 0, 1, 200, 0)","matrix(1, 0, 0, 1, 100, 0)","matrix(2, 0, 0, 2, 0, 0)","matrix(2, 0, 0, 2, 0, 0)","matrix(4, 0, 0, 4, 0, 0)","matrix(5, 0, 0, 5, 0, 0)",true,true,true,true,"matrix(3, 0, 0, 3, 0, 0)","matrix(1, 0, 0, 1, 12, 3)",true,true,true,true,true]"#
    );
}

#[test]
fn computed_transform_uses_the_current_reference_box_and_css_pixels() {
    let mut vm = new_parsed_test_vm(
        "https://computed-transform-box.test/",
        r#"<div id=target style="width:100px;height:60px;zoom:2;transform:translate(calc(50% - 2px), 25%)"></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    let result = vm
        .eval(
            r#"(() => {
        const target = document.querySelector('#target');
        const style = getComputedStyle(target);
        const values = [style.transform];
        target.style.width = '160px';
        values.push(style.transform);
        target.style.transform = 'translate3d(5px, 10px, 8px)';
        values.push(style.transform);
        target.style.transform = 'perspective(100px)';
        values.push(style.transform);
        target.style.transform = 'none';
        values.push(style.transform);
        return values.join('|');
    })()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        concat!(
            "matrix(1, 0, 0, 1, 48, 15)|matrix(1, 0, 0, 1, 78, 15)|",
            "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 5, 10, 8, 1)|",
            "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, -0.01, 0, 0, 0, 1)|none"
        )
    );
}

#[test]
fn computed_transform_scale_serializes_as_matrix() {
    let mut vm = new_parsed_test_vm(
        "https://computed-transform-scale.test/",
        r#"<html><body></body></html>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.createElement('div');
  document.body.appendChild(target);
  const values = [];

  target.style.transform = 'scale(min(.1))';
  values.push(target.style.transform);
  values.push(getComputedStyle(target).transform);

  target.style.transform = 'scale(calc(max(.1) + .1))';
  values.push(getComputedStyle(target).transform);

  target.style.transform = 'scale(.25, .5)';
  values.push(getComputedStyle(target).transform);

  return values.join('|');
})()
"#,
        )
        .expect("computed transform scale matrix serialization should evaluate");

    assert_eq!(
        result,
        "scale(calc(0.1))|matrix(0.1, 0, 0, 0.1, 0, 0)|matrix(0.2, 0, 0, 0.2, 0, 0)|matrix(0.25, 0, 0, 0.5, 0, 0)"
    );
}

#[test]
fn computed_transform_rotate_calc_serializes_as_matrix() {
    let mut vm = new_parsed_test_vm(
        "https://computed-transform-rotate-calc.test/",
        r#"<html><body><div id="target"></div></body></html>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');

  function matrixValues(text) {
    if (!text.startsWith('matrix(')) {
      return null;
    }
    return text.slice('matrix('.length, -1).split(',').map((part) => Number(part.trim()));
  }

  function closeToSpecified(specified, expected) {
    target.style.transform = 'initial';
    target.style.transform = specified;
    const actualText = getComputedStyle(target).transform;
    const actual = matrixValues(actualText);

    target.style.transform = 'initial';
    target.style.transform = expected;
    const referenceText = getComputedStyle(target).transform;
    const reference = matrixValues(referenceText);

    const ok = actual !== null &&
      reference !== null &&
      actual.length === reference.length &&
      actual.every((value, index) => Math.abs(value - reference[index]) < 0.0001);
    return ok ? 'ok' : `${specified}=>${actualText} / ${expected}=>${referenceText}`;
  }

  return [
    closeToSpecified('rotate(calc(45deg + 45deg))', 'rotate(90deg)'),
    closeToSpecified('rotate(calc(90deg - 1rad))', 'rotate(32.70422deg)'),
    closeToSpecified('rotate(calc(45rad + 45rad))', 'rotate(90rad)'),
    closeToSpecified('rotate(calc(30rad - 10grad))', 'rotate(1709.87339deg)'),
    closeToSpecified('rotate(calc(2 * 45rad))', 'rotate(90rad)'),
    closeToSpecified('rotate(calc(45grad * 2))', 'rotate(90grad)'),
    closeToSpecified('rotate(calc(90turn / 2))', 'rotate(45turn)')
  ].join('|');
})()
"#,
        )
        .expect("computed transform rotate calc matrix serialization should evaluate");

    assert_eq!(result, "ok|ok|ok|ok|ok|ok|ok");
}

#[test]
fn computed_style_serializes_animation_range_shorthand() {
    let mut vm = new_parsed_test_vm(
        "https://css-animation-range-computed-shorthand.test/",
        r#"<html><head></head><body><div id="target" style="font-size:10px"></div></body></html>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const values = [];

  values.push(getComputedStyle(target).animationRange);

  target.style.animationRange = 'entry 10% exit 20%';
  values.push(getComputedStyle(target).animationRange);

  target.style.animationRange = 'normal normal';
  values.push(getComputedStyle(target).animationRange);

  target.style.animationRange = '100px normal';
  values.push(getComputedStyle(target).animationRange);

  target.style.animationRangeStart = 'cover 100%';
  target.style.animationRangeEnd = 'cover 0%';
  values.push(`${getComputedStyle(target).animationRangeStart}/${getComputedStyle(target).animationRangeEnd}`);

  target.style.animationRange = 'entry calc(10% - 10%) entry calc(50% + 50%)';
  values.push(getComputedStyle(target).animationRange);

  target.style.animationRange = '10% calc(70% + 10% * sign(100em - 1px))';
  values.push(getComputedStyle(target).animationRange);

  target.style.animationRangeStart = 'cover 120%';
  target.style.animationRangeEnd = '120%';
  values.push(`${getComputedStyle(target).animationRangeStart}/${getComputedStyle(target).animationRangeEnd}`);

  return values.join('|');
})()
"#,
        )
        .expect("computed animation-range shorthand should evaluate");

    assert_eq!(
        result,
        "normal|entry 10% exit 20%|normal|100px|cover 100%/cover 0%|entry|10% 80%|cover 120%/120%"
    );
}

#[test]
fn mouse_event_offsets_follow_retargeted_shadow_targets() {
    let mut vm = new_rendered_test_vm(
        "https://shadow-mouse-offset.test/",
        r#"<html><head></head><body></body></html>"#,
    );

    let result = eval_with_layout_publications(&mut vm,
            r#"
(function* () {
  const pageStyle = document.createElement('style');
  pageStyle.textContent =
    'html, body { padding: 0; margin: 0; } ' +
    'my-host { display: block; width: 180px; height: 80px; margin: 10px 20px; padding: 10px; }';
  document.documentElement.firstChild.appendChild(pageStyle);
  // Keep the span non-atomic while fixing the shared line-box top used by
  // MouseEvent offsets. The span's own fragment top still depends on font
  // metrics, so compare it only across equivalent light/shadow trees below.
  const shadowStyle =
    '#container { width: 160px; height: 60px; padding: 10px; } ' +
    '#target { line-height: 20px; vertical-align: top; margin-left: 5px; }';

  function makeHost(id) {
    for (const host of document.querySelectorAll('my-host')) {
      host.remove();
    }
    const host = document.createElement('my-host');
    host.id = id;
    document.body.appendChild(host);
    return host;
  }

  function attachLoggers(targets, eventType) {
    const logs = [];
    for (const target of targets) {
      target.addEventListener(eventType, function (event) {
        logs.push([
          this.localName || '#shadow-root',
          event.target.localName,
          event.offsetX,
          event.offsetY
        ].join(':'));
      });
    }
    return logs;
  }

  const light = makeHost('light');
  light.innerHTML =
    '<style>' + shadowStyle + '</style><div id="container"><span id="target">Click</span></div>';
  const lightTarget = light.querySelector('#target');
yield; // Publish this scene before reading its geometry.
  const lightTargetOffsetTop = lightTarget.offsetTop;
  const lightContainer = light.querySelector('#container');
  const lightLogs = attachLoggers([lightTarget, lightContainer, light, document.body], 'light-down');
  const lightEvent = new MouseEvent('light-down', {
    clientX: 51.4,
    clientY: 37.4,
    composed: true,
    bubbles: true
  });
  lightTarget.dispatchEvent(lightEvent);
  const offsetDescriptor =
    Object.getOwnPropertyDescriptor(MouseEvent.prototype, 'offsetX');
  let incompatibleReceiver;
  try {
    offsetDescriptor.get.call({});
    incompatibleReceiver = 'accepted';
  } catch (error) {
    incompatibleReceiver = error.name;
  }
  const lightResult = [
    light.offsetLeft,
    light.offsetTop,
    lightTarget.offsetLeft,
    Object.hasOwn(lightEvent, 'offsetX'),
    Object.hasOwn(lightEvent, 'offsetY'),
    Object.hasOwn(MouseEvent.prototype, 'offsetX'),
    Object.hasOwn(MouseEvent.prototype, 'offsetY'),
    offsetDescriptor.get.name,
    offsetDescriptor.get.length,
    offsetDescriptor.enumerable,
    offsetDescriptor.configurable,
    offsetDescriptor.get.call(lightEvent) === lightEvent.offsetX,
    incompatibleReceiver,
    lightLogs.join(',')
  ].join('|');

  const closed = makeHost('closed');
  const root = closed.attachShadow({ mode: 'closed' });
  root.innerHTML =
    '<style>' + shadowStyle + '</style><div id="container"><span id="target">Click</span></div>';
  const closedTarget = root.querySelector('#target');
  const closedContainer = root.querySelector('#container');
yield; // Publish this scene before reading its geometry.
  const closedLogs = attachLoggers([closedTarget, closedContainer, root, closed, document.body], 'closed-down');
  closedTarget.dispatchEvent(new MouseEvent('closed-down', {
    clientX: 51.4,
    clientY: 37.4,
    composed: true,
    bubbles: true
  }));
  const closedResult = [
    closedTarget.offsetLeft,
    closedTarget.offsetTop === lightTargetOffsetTop,
    closedLogs.join(',')
  ].join('|');

  const slotted = makeHost('slotted');
  const slottedRoot = slotted.attachShadow({ mode: 'open' });
  slottedRoot.innerHTML =
    '<style>' + shadowStyle + '</style><div id="container"><slot></slot></div>';
  slotted.innerHTML =
    '<style>' + shadowStyle + '</style><div id="target">Click</div>';
  const slottedTarget = slotted.querySelector('#target');
  const slottedContainer = slottedRoot.querySelector('#container');
  yield; // Publish the slotted scene before dispatching geometry-dependent events.
  const slottedLogs = attachLoggers([
    slottedTarget,
    slottedContainer,
    slottedRoot,
    slotted,
    document.body
  ], 'slotted-down');
  slottedTarget.dispatchEvent(new MouseEvent('slotted-down', {
    clientX: 51.4,
    clientY: 37.4,
    composed: true,
    bubbles: true
  }));
  const slottedResult = [
    slottedTarget.offsetLeft,
    slottedTarget.offsetTop,
    slottedLogs.join(',')
  ].join('|');

  return [lightResult, closedResult, slottedResult].join('|');
})()
"#,
        )
        .expect("MouseEvent offsetX/Y should evaluate across shadow boundaries");

    assert_eq!(
        result,
        concat!(
            "20|10|45|false|false|true|true|get offsetX|0|true|true|true|TypeError|",
            "span:span:21:17,div:span:21:17,my-host:span:21:17,body:span:21:17|",
            "45|true|",
            "span:span:21:17,div:span:21:17,#shadow-root:span:21:17,",
            "my-host:my-host:31:27,body:my-host:31:27|",
            "45|30|",
            "div:div:6:7,div:div:6:7,#shadow-root:div:6:7,",
            "my-host:div:6:7,body:div:6:7"
        )
    );
}

#[test]
fn computed_custom_functions_resolve_shadow_scoped_container_queries() {
    let mut vm = new_parsed_test_vm(
        "https://shadow-custom-function-container.test/",
        r#"<html><head></head><body></body></html>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const partHost = document.createElement('x-part-host');
  document.body.appendChild(partHost);
  const partOuter = partHost.attachShadow({ mode: 'open' });
  partOuter.innerHTML = `
    <style>
      @function --b() {
        @container --cont (width = 5px) { result: 5px; }
        @container --cont (width = 10px) { result: 10px; }
      }
      ::part(target) {
        --actual: --b();
        --expected: 5px;
      }
      section > .container[data-kind="outer"] {
        container: --cont / size;
        width: 10px;
        height: 10px;
      }
    </style>
    <section><div class="container" data-kind="outer"></div></section>`;
  const partInnerHost = partOuter.querySelector('.container');
  const partInner = partInnerHost.attachShadow({ mode: 'open' });
  partInner.innerHTML = `
    <style>
      @function --b() { result: FAIL; }
      section > .container[data-kind="inner"] {
        container: --cont / size;
        width: 5px;
        height: 5px;
      }
    </style>
    <section><div class="container" data-kind="inner"><div id="target" part="target"></div></div></section>`;
  const partStyle = getComputedStyle(partInner.querySelector('#target'));
  const partContainerStyle = getComputedStyle(partInner.querySelector('.container'));

  const slotHost = document.createElement('x-slot-host');
  document.body.appendChild(slotHost);
  const slotOuter = slotHost.attachShadow({ mode: 'open' });
  slotOuter.innerHTML = `
    <style>
      @function --b() {
        @container --cont (width = 5px) { result: 5px; }
        @container --cont (width = 10px) { result: 10px; }
      }
      section > .container[data-kind="outer"] {
        container: --cont / size;
        width: 10px;
        height: 10px;
      }
    </style>
    <section><div class="container" data-kind="outer"><div id="target"></div></div></section>`;
  const slotInnerHost = slotOuter.querySelector('.container');
  const slotInner = slotInnerHost.attachShadow({ mode: 'open' });
  slotInner.innerHTML = `
    <style>
      @function --c() {
        @container --cont (width = 5px) { result: 5px; }
        @container --cont (width = 10px) { result: 10px; }
      }
      section > .container[data-kind="inner"] {
        container: --cont / size;
        width: 5px;
        height: 5px;
      }
      ::slotted(#target) {
        --actual: --b() --c();
        --expected: 5px 5px;
      }
    </style>
    <section><div class="container" data-kind="inner"><slot></slot></div></section>`;
  const slotStyle = getComputedStyle(slotOuter.querySelector('#target'));
  const slotContainerStyle = getComputedStyle(slotInner.querySelector('.container'));

  return [
    partStyle.getPropertyValue('--actual'),
    partStyle.getPropertyValue('--expected'),
    slotStyle.getPropertyValue('--actual'),
    slotStyle.getPropertyValue('--expected'),
    partContainerStyle.containerName,
    partContainerStyle.containerType,
    slotContainerStyle.containerName,
    slotContainerStyle.containerType
  ].join('|');
})()
"#,
        )
        .expect("shadow-scoped custom functions should evaluate");

    assert_eq!(result, "5px|5px|5px 5px|5px 5px|--cont|size|--cont|size");
}

#[test]
fn unmeasured_container_changes_refresh_functions_rules_and_units() {
    let mut vm = new_parsed_test_vm(
        "https://custom-function-unmeasured-container.test/",
        r#"<!doctype html><style>
        #container { container-type: size; width: 50px; height: 20px; }
        @function --answer() {
            result: fallback;
            @container (width = 100px) { result: equal; }
            @container (110px <= width <= 140px) { result: range; }
            @container (height > 20px) { result: high; }
        }
        #target { --actual: --answer(); --query: small; margin-left: 5cqw; }
        @container (width >= 100px) { #target { --query: large; } }
        </style><div id=container><section><div id=target></div></section></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
    let result = vm.eval(r#"(() => {
        const style = getComputedStyle(target);
        const read = () => [style.getPropertyValue('--actual'), style.getPropertyValue('--query'), style.marginLeft].join('/');
        const readings = [read()];
        for (const width of [100, 120, 150]) {
            container.style.width = width + 'px';
            readings.push(read());
        }
        container.style.height = '40px';
        readings.push(read());
        return readings.join('|');
    })()"#).unwrap();
    assert_eq!(
        result,
        "fallback/small/2.5px|equal/large/5px|range/large/6px|fallback/large/7.5px|high/large/7.5px"
    );
}

#[test]
fn computed_custom_functions_match_native_container_ranges_and_cascade_changes() {
    let mut vm = new_parsed_test_vm(
        "https://custom-function-container.test/",
        r#"<!doctype html><style>
        @function --answer() {
            result: fallback;
            @container (width: 60px) { result: equal; }
            @container card (40px < width < 70px) and (height >= 20px) { result: range; }
            @container card (width > 70px) { result: large; }
        }
        #parent { container: card / size; width: 60px !important; height: 25px; }
        #target { --v: --answer(); }
        </style><div id="parent" style="width: 99px"><div id="target"></div></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    assert_eq!(vm.eval(r#"(() => {
        const p = document.getElementById('parent');
        const read = () => getComputedStyle(document.getElementById('target')).getPropertyValue('--v');
        const results = [read()];
        p.style.height = '10px';
        results.push(read());
        p.style.setProperty('width', '80px', 'important');
        results.push(read());
        p.style.containerName = 'other';
        results.push(read());
        return results.join('|');
    })()"#).unwrap(), "range|equal|large|fallback");
}

#[test]
fn custom_functions_use_cascade_scope_for_identical_tokens_and_inheritance() {
    let mut vm = new_parsed_test_vm(
        "https://function-scope.test/",
        r#"
        <!doctype html><style>
            @function --answer() { result: outer; }
            #host { --x: --answer(); }
        </style><div id="host"></div>
    "#,
    );
    let result = vm.eval(r##"
        (() => {
          const host = document.querySelector("#host");
          const root = host.attachShadow({mode: "open"});
          root.innerHTML = '<style>@function --answer() { result: inner; } :host { --x: --answer(); } :host(.override) { --x: --answer() !important; }</style><span></span>';
          const child = root.querySelector("span");
          const read = el => [getComputedStyle(el).getPropertyValue("--x"), String(el.computedStyleMap().get("--x"))];
          const results = [...read(host), ...read(child)];
          host.className = "override";
          results.push(...read(host), ...read(child));
          host.className = "";
          child.style.setProperty("--x", "--answer()");
          results.push(...read(child));
          return results.join("|");
        })()
    "##).unwrap();
    assert_eq!(
        result,
        "outer|outer|outer|outer|inner|inner|inner|inner|inner|inner"
    );
}

#[test]
fn computed_custom_function_style_query_uses_the_pseudo_origin() {
    let mut vm = new_parsed_test_vm(
        "https://custom-function-style-query.test/",
        r#"<!doctype html>
        <style>
          @function --match-container() {
            result: unmatched;
            @container style(--scope: parent) { result: parent; }
            @container style(--scope: origin) { result: origin; }
            @container style(--scope: updated) { result: updated; }
            @container style(--scope: pseudo) { result: pseudo; }
          }
          #parent { --scope: parent; }
          #target {
            --scope: origin;
            --value: --match-container();
          }
          #target::before {
            content: "x";
            --scope: pseudo;
            --value: --match-container();
          }
        </style>
        <div id="parent"><div id="target"></div></div>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const read = () => [
    getComputedStyle(target).getPropertyValue('--value'),
    getComputedStyle(target, '::before').getPropertyValue('--value')
  ].join(' ');
  const before = read();
  target.style.setProperty('--scope', 'updated');
  return before + '|' + read();
})()
"#,
        )
        .expect("custom function style queries should follow their caller's context");

    assert_eq!(result, "parent origin|parent updated");
}

#[test]
fn computed_custom_functions_resolve_typed_attributes_in_each_scope() {
    let mut vm = new_parsed_test_vm(
        "https://custom-function-attributes.test/",
        r#"<!doctype html>
        <style>
          @function --read(--size) returns <length> {
            result: attr(data-size type(<length>), 13px);
          }
          @function --local() returns <length> {
            --size: calc(3px + 4px);
            result: attr(data-size type(*), 13px);
          }
          @function --echo(--length <length>) { result: var(--length); }
          #target {
            --size: 4px;
            --argument: --echo(attr(data-size type(<length>), 13px));
            --local: --local();
            outline-offset: --read(9px);
          }
        </style>
        <div id="target" data-size="var(--size)"></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
  const target = document.getElementById('target');
  const read = () => {
    const style = getComputedStyle(target);
    return [style.getPropertyValue('--argument'), style.getPropertyValue('--local'),
            style.outlineOffset].join(' ');
  };
  const initial = read();
  target.setAttribute('data-size', '15px');
  const changed = read();
  target.removeAttribute('data-size');
  return [initial, changed, read()].join('|');
})()"#,
        )
        .expect("typed attributes should resolve with caller, local and parameter bindings");
    assert_eq!(result, "4px 7px 9px|15px 15px 15px|13px 13px 13px");
}

#[test]
fn computed_custom_functions_detect_calls_inside_typed_attributes() {
    let mut vm = new_parsed_test_vm(
        "https://custom-function-attribute-cycles.test/",
        r#"<!doctype html>
        <style>
          @function --read() { result: attr(data-call type(*)); }
          @function --outer() { --inner: --read(); result: var(--inner); }
          @function --value() { result: resolved; }
          #target { --call: --outer(); --result: var(--call, fallback); }
        </style>
        <div id="target" data-call="--outer()"></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
  const target = document.getElementById('target');
  const read = () => getComputedStyle(target).getPropertyValue('--result');
  const cyclic = read();
  target.setAttribute('data-call', '--value()');
  return [cyclic, read()].join('|');
})()"#,
        )
        .expect(
            "custom function references in typed attributes should participate in cycle detection",
        );
    assert_eq!(result, "fallback|resolved");
}

#[test]
fn custom_function_definitions_follow_layer_order_across_stylesheets_and_cssom_edits() {
    let mut vm = new_parsed_test_vm(
        "https://custom-function-layers.test/",
        r#"<!doctype html>
        <style>
          @layer theme, base;
          @layer theme { @function --answer() { result: red; } }
          #target { --answer-color: --answer(); }
        </style>
        <style id="definitions">
          @layer base {
            @supports (display: grid) {
              @function --answer() { result: green; }
            }
          }
          @layer theme { @function --answer() { result: blue; } }
        </style>
        <div id="target"></div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const read = () => getComputedStyle(target).getPropertyValue('--answer-color');
  const sheet = document.getElementById('definitions').sheet;
  const original = read();
  const base = sheet.cssRules[0];
  base.cssRules[0].cssRules[0].cssRules[0].style.result = 'purple';
  const updated = read();
  sheet.insertRule('@function --answer() { result: orange; }', 0);
  const unlayered = read();
  sheet.deleteRule(0);
  sheet.deleteRule(0);
  return [original, updated, unlayered, read()].join('|');
})()
"#,
        )
        .expect("custom function definitions should follow the live cascade");
    assert_eq!(result, "green|purple|orange|blue");
}

#[test]
fn function_style_queries_follow_parameter_and_property_types_across_calls() {
    let mut vm = new_parsed_test_vm(
        "https://function-registration.test/",
        r#"<!doctype html>
        <style>
          @property --count { syntax: "<integer>"; inherits: true; initial-value: 0; }
          @property --ink { syntax: "<color>"; inherits: false; initial-value: black; }
          @function --check-count() { result: if(style(--count: 7): yes; else: no); }
          @function --check-ink() { result: if(style(--ink: #f00): red; else: other); }
          @function --check() {
            result: if(style(--c: red): red; style(--c: blue): blue; else: other);
          }
          @function --relay() { result: --check(); }
          @function --outer(--c <color>) { result: --relay(); }
          @function --override(--c <color>) { --c: #00f; result: --check(); }
          @function --untyped() { --ink: red; result: --check-ink(); }
          @function --local() { --c: #f00; result: --check(); }
          @function --shadow(--c <color>) { result: --local(); }
          @function --pass(--c) { result: var(--c); }
          @function --argument(--c <color>) {
            result: --pass(if(style(--c: red): yes; else: no));
          }
          #target {
            --count: 7;
            --ink: red;
            --inherited: --check-count();
            --own: --check-ink();
            --nested: --outer(#f00);
            --overridden: --override(#000);
            --local-ink: --untyped();
            --local-c: --shadow(blue);
            --argument-value: --argument(#f00);
          }
        </style>
        <div id="target"></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
  const style = getComputedStyle(document.getElementById("target"));
  return ["--inherited", "--own", "--nested", "--overridden", "--local-ink",
          "--local-c", "--argument-value"]
    .map(name => style.getPropertyValue(name).trim()).join("|");
})()"#,
        )
        .expect("style queries should use the closest binding's type");
    assert_eq!(result, "yes|red|red|blue|other|other|yes");
}

#[test]
fn custom_function_locals_shadow_registrations_and_resolve_cycles() {
    let mut vm = new_parsed_test_vm(
        "https://custom-function-locals.test/",
        r#"<!doctype html>
        <style>
          @property --choice { syntax: '<length>'; inherits: false; initial-value: 1px; }
          @function --scoped() {
            --choice: before;
            result: var(--choice) var(--inherited) var(--unaffected);
            @supports (display: grid) {
              --choice: after;
              --inherited: var(--missing, inherit);
            }
          }
          @function --cyclic() {
            --choice: var(--other);
            --other: var(--choice);
            result: var(--choice, cycle);
          }
          @function --invalid-result() {
            result: earlier;
            @supports (display: grid) { result: var(--missing); }
          }
          #target {
            --choice: 20px;
            --inherited: base;
            --unaffected: caller;
            --scoped-value: --scoped();
            --cycle-value: --cyclic();
            --invalid-value: --invalid-result();
          }
        </style>
        <div id="target"></div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const style = getComputedStyle(document.getElementById('target'));
  return ['--scoped-value', '--cycle-value', '--invalid-value', '--choice']
    .map(name => style.getPropertyValue(name)).join('|');
})()
"#,
        )
        .expect("custom function locals should use a separate cascade");
    assert_eq!(result, "after base caller|cycle||20px");
}

#[test]
fn custom_function_provenance_probe_preserves_the_retained_style_world() {
    let mut vm = new_parsed_test_vm(
        "https://custom-function-retained-world.test/",
        r#"<!doctype html><style>
          @function --answer() { result: 42px; }
          #target { color: rgb(1, 2, 3); --resolved: --answer(); }
        </style><div id=target></div>"#,
    );
    assert_eq!(
        vm.eval("getComputedStyle(document.getElementById('target')).color")
            .expect("ordinary style should establish the retained world"),
        "rgb(1, 2, 3)"
    );
    let document = vm.document_handle_for_test();
    let stylist_identity = vm.retained_stylist_identity_for_document_for_test(document);
    let rebuilds = vm.retained_style_system_rebuild_count_for_document_for_test(document);
    let updates = vm.retained_style_system_update_count_for_document_for_test(document);

    assert_eq!(
        vm.eval(
            "getComputedStyle(document.getElementById('target')).getPropertyValue('--resolved')",
        )
        .expect("custom function should resolve from the sampled rule tree"),
        "42px"
    );
    assert_eq!(
        vm.retained_stylist_identity_for_document_for_test(document),
        stylist_identity,
        "scope lookup must not replace the Document Stylist"
    );
    assert_eq!(
        vm.retained_style_system_rebuild_count_for_document_for_test(document),
        rebuilds,
        "scope lookup must not rebuild the retained style world"
    );
    assert_eq!(
        vm.retained_style_system_update_count_for_document_for_test(document),
        updates,
        "scope lookup must not flush the retained style world"
    );
    assert_eq!(
        vm.eval("getComputedStyle(document.getElementById('target')).color")
            .expect("the retained world should remain readable after the lookup"),
        "rgb(1, 2, 3)"
    );
}

#[test]
fn computed_custom_function_respects_owner_media_changes() {
    let mut vm = new_parsed_test_vm(
        "https://custom-function-owner-media.test/",
        r#"<!doctype html>
        <style>#target { --actual: --print-only(); }</style>
        <style media="print">
          @function --print-only() { result: 42px; }
        </style>
        <div id="target"></div>"#,
    );

    assert_eq!(
        vm.eval(
            "getComputedStyle(document.getElementById('target')).getPropertyValue('--actual')",
        )
        .expect("screen custom property should evaluate"),
        "",
        "a function in a print-only source must not resolve in screen media",
    );

    vm.set_emulated_media(&crate::protocol_types::EmulatedMediaOverrides {
        media: Some("print".to_owned()),
        ..Default::default()
    });
    assert_eq!(
        vm.eval(
            "getComputedStyle(document.getElementById('target')).getPropertyValue('--actual')",
        )
        .expect("print custom property should evaluate"),
        "42px",
        "the function must become visible when its owner media becomes effective",
    );

    vm.set_emulated_media(&crate::protocol_types::EmulatedMediaOverrides::default());
    assert_eq!(
        vm.eval(
            "getComputedStyle(document.getElementById('target')).getPropertyValue('--actual')",
        )
        .expect("restored screen custom property should evaluate"),
        "",
        "leaving print must hide the custom function again",
    );
}

#[test]
fn computed_shadow_custom_function_respects_owner_media_changes() {
    let mut vm = new_parsed_test_vm(
        "https://shadow-custom-function-owner-media.test/",
        "<!doctype html><body></body>",
    );
    vm.eval(
        r#"(() => {
          const host = document.createElement('section');
          document.body.append(host);
          const shadow = host.attachShadow({ mode: 'open' });
          shadow.innerHTML = `
            <style>#target { --actual: --shadow-print-only(); }</style>
            <style media="print">
              @function --shadow-print-only() { result: 23px; }
            </style>
            <span id="target"></span>`;
          globalThis.__shadowFunctionTarget = shadow.getElementById('target');
        })()"#,
    )
    .expect("shadow custom function fixture should initialize");
    let probe = "getComputedStyle(__shadowFunctionTarget).getPropertyValue('--actual')";

    assert_eq!(vm.eval(probe).expect("screen shadow function state"), "");
    vm.set_emulated_media(&crate::protocol_types::EmulatedMediaOverrides {
        media: Some("print".to_owned()),
        ..Default::default()
    });
    assert_eq!(
        vm.eval(probe).expect("print shadow function state"),
        "23px",
        "a shadow-scoped function must become visible only in its effective owner media",
    );
    vm.set_emulated_media(&crate::protocol_types::EmulatedMediaOverrides::default());
    assert_eq!(vm.eval(probe).expect("restored shadow function state"), "");
}

#[test]
fn inherited_oblique_angles_recompute_without_rewriting_the_rule() {
    let mut vm = new_storage_html_test_vm("https://font-style-angle-recalc.test/");
    let result = vm.eval(r##"
        (() => {
            const sheet = document.head.appendChild(document.createElement('style'));
            sheet.textContent = '.parent { font-style: normal; }';
            const rule = sheet.sheet.cssRules[0].style;
            const parent = document.body.appendChild(document.createElement('div'));
            parent.className = 'parent';
            const child = parent.appendChild(document.createElement('span'));
            const inherited = getComputedStyle(child);
            for (const [input, specified, computed] of [
                ['oblique 0.25turn', 'oblique 0.25turn', 'oblique 90deg'],
                ['oblique calc(10deg + 2deg)', 'oblique calc(12deg)', 'oblique 12deg'],
                ['italic', 'italic', 'italic'],
                ['oblique -25deg', 'oblique -25deg', 'oblique -25deg'],
            ]) {
                rule.setProperty('font-style', input);
                if (rule.getPropertyValue('font-style') !== specified) return 'specified ' + input;
                if (inherited.fontStyle !== computed) return input + ' computed ' + inherited.fontStyle;
                rule.setProperty('font-style', 'oblique 91deg');
                if (rule.fontStyle !== specified || inherited.fontStyle !== computed) return 'invalid ' + input;
            }
            rule.removeProperty('font-style');
            return inherited.fontStyle === 'normal' ? 'ok' : 'inheritance after removal';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn relative_colors_preserve_none_when_origin_and_inheritance_change() {
    let mut vm = new_storage_html_test_vm("https://relative-color-missing-channels.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const style = document.head.appendChild(document.createElement('style'));
            style.textContent = '.sample { color: rgb(from var(--base) none g b / 50%) }';
            const parent = document.body.appendChild(document.createElement('div'));
            const sample = parent.appendChild(document.createElement('span'));
            sample.className = 'sample';
            const rule = style.sheet.cssRules[0].style;
            const live = getComputedStyle(sample);
            const expected = 'rgb(from var(--base) none g b / 50%)';
            parent.style.setProperty('--base','lime');
            if (live.color !== 'color(srgb none 1 0 / 0.5)') return 'green ' + live.color;
            parent.style.setProperty('--base','blue');
            if (live.color !== 'color(srgb none 0 1 / 0.5)') return 'blue ' + live.color;
            if (rule.color !== expected) return 'specified ' + rule.color;
            rule.color = 'rgb(from currentcolor 0 g b / 50%)';
            parent.style.color = 'aqua';
            if (live.color !== 'color(srgb 0 1 1 / 0.5)') return 'zero ' + live.color;
            rule.color = 'rgb(from currentcolor b g r / 50%)';
            parent.style.color = 'red';
            if (live.color !== 'color(srgb 0 0 1 / 0.5)') return 'inherited ' + live.color;
            return 'ok';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn nested_custom_functions_use_the_defining_tree_and_the_elements_variables() {
    let mut vm = new_parsed_test_vm(
        "https://function-trees.test/",
        r#"<!doctype html><div id=host></div>"#,
    );
    let result = vm.eval(r#"
        (() => {
          const outer = host.attachShadow({mode: 'open'});
          outer.innerHTML = `<style>
            @function --a() { result: 24px; }
            @function --b() { result: --a(); }
            @function --c() { result: var(--local); }
          </style><section></section>`;
          const inner = outer.querySelector('section').attachShadow({mode:'open'});
          inner.innerHTML = `<style>
            @function --a() { result: --b(); }
            @function --d() { result: inner; }
            div { --sample: --b() --a() --c(); --local: --d(); width: --b(); }
          </style><div></div>`;
          const target = inner.querySelector("div");
          const computed = getComputedStyle(target);
          return [computed.getPropertyValue('--sample'), String(target.computedStyleMap().get('--sample')), computed.width].join('|');
        })()
    "#).unwrap();
    assert_eq!(result, "24px 24px inner|24px 24px inner|24px");
}

#[test]
fn custom_function_rules_follow_native_cascade_and_live_cssom_changes() {
    let mut vm = new_parsed_test_vm(
        "https://function-rules.test/",
        r#"<!doctype html><style id=owner>
          @layer base, override;
          @layer override { @function --answer() { result: override; } }
          @layer base { @function --answer() { result: base; } }
          @media print { @function --answer() { result: print; } }
          @function --loop() { result: --loop(); }
          @function --missing() {}
          #target {
            --value: var(--fallback, --answer());
            --recursive: --loop();
            --empty: --missing();
            --valid: var(--recursive, safe) var(--empty, fallback);
          }
        </style><div id=target></div>"#,
    );
    let result = vm.eval(r#"
        (() => {
          const sheet = owner.sheet;
          const style = getComputedStyle(target);
          const map = target.computedStyleMap();
          const read = () => [style.getPropertyValue('--value'), String(map.get('--value'))].join('/');
          const values = [read(), style.getPropertyValue('--valid')];
          const index = sheet.insertRule('@function --answer() { result: new; }', sheet.cssRules.length);
          values.push(sheet.cssRules[index].cssText, read());
          sheet.deleteRule(index);
          values.push(read());
          return values.join('|');
        })()
    "#).unwrap();
    assert_eq!(
        result,
        "override/override|safe fallback|@function --answer() { result: new; }|new/new|override/override"
    );
}

#[test]
fn computed_decoration_paints_preserve_named_colors_through_explicit_inheritance() {
    let mut vm = new_parsed_test_vm(
        "https://css-paint.test/",
        r#"<style>.override { text-decoration-fill: blue !important }</style>
        <div id=source style="text-decoration-fill:red; text-decoration-stroke:green">
          <div style="text-decoration-fill:inherit; text-decoration-stroke:inherit">
            <span id=target></span>
          </div>
        </div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
                const el = document.getElementById('target');
                const style = getComputedStyle(el);
                const read = () => [style.textDecorationFill, style.textDecorationStroke].join('|');
                const initial = read();
                el.style.cssText = 'text-decoration-fill:inherit; text-decoration-stroke:inherit';
                const inherited = read();
                document.getElementById('source').className = 'override';
                return [initial, inherited, read()].join(';');
            })()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        "match-text|match-text;red|green;rgb(0, 0, 255)|green"
    );
}

#[test]
fn computed_math_tracks_font_size_and_sibling_insertions() {
    let mut vm = new_parsed_test_vm(
        "https://css-math-serialization.test/",
        r#"<!doctype html>
           <style>#target { orphans: pow(2, sign(1em - 18px)); }</style>
           <div id="target" style="font-size: 20px"></div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const rule = document.styleSheets[0].cssRules[0];
  const values = [getComputedStyle(target).orphans];
  target.style.fontSize = '18px';
  values.push(getComputedStyle(target).orphans);
  target.style.widows = 'calc(pow(2, sibling-index()))';
  values.push(getComputedStyle(target).widows);
  target.before(document.createElement('b'));
  values.push(getComputedStyle(target).widows);
  return values.join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "2|1|2|4");
}

#[test]
fn cssom_preserves_unresolved_math_while_recomputing_its_operands() {
    let mut vm = new_parsed_test_vm(
        "https://css-math-serialization.test/",
        r#"<!doctype html>
           <style>#target { orphans: pow(2, sign(1em - 18px)); }</style>
           <div id="target" style="font-size: 20px"></div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const rule = document.styleSheets[0].cssRules[0];
  const values = [rule.cssText, getComputedStyle(target).orphans];
  target.style.fontSize = '18px';
  values.push(rule.style.orphans, getComputedStyle(target).orphans);
  target.style.widows = 'calc(pow(2, sibling-index()))';
  values.push(target.style.widows, getComputedStyle(target).widows);
  target.before(document.createElement('b'));
  values.push(target.style.widows, getComputedStyle(target).widows);
  target.style.opacity = 'min(1, pow(2, sibling-index()))';
  target.style.rotate = 'atan2(1em, 2px)';
  values.push(target.style.opacity, target.style.rotate);
  return values.join('|');
})()
"#,
        )
        .expect("CSSOM should serialize the specified expression independently of its result");
    assert_eq!(
        result,
        concat!(
            "#target { orphans: calc(pow(2, sign(1em - 18px))); }|2|",
            "calc(pow(2, sign(1em - 18px)))|1|",
            "calc(pow(2, sibling-index()))|2|calc(pow(2, sibling-index()))|4|",
            "min(1, pow(2, sibling-index()))|calc(atan2(1em, 2px))"
        )
    );
}
