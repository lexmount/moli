use super::*;

#[test]
fn named_style_accessors_keep_their_spelling_and_follow_live_aliases() {
    let mut vm = new_parsed_test_vm(
        "https://cssom-accessor.test/",
        "<!doctype html><style>div { margin-left: 7px }</style><body><div></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const el = document.querySelector('div');
  const rule = document.styleSheets[0].cssRules[0].style;
  const live = getComputedStyle(el);
  const {get, set} = Object.getOwnPropertyDescriptor(CSSStyleProperties.prototype, 'marginLeft');
  const values = [get.name, set.name, get.call(rule), get.call(live)];
  set.call(rule, '12px');
  values.push(live['margin-left']);
  set.call(el.style, '15px');
  values.push(get.call(live), live.getPropertyValue('MARGIN-LEFT'));
  el.style.webkitUserSelect = 'none';
  values.push(live.userSelect, live.getPropertyValue('-webkit-user-select'));
  el.remove();
  values.push(get.call(live));
  document.body.appendChild(el);
  values.push(get.call(live));
  return values.join('|');
})()
"#,
        )
        .expect("named CSS accessors should retain the live declaration");
    assert_eq!(
        result,
        "get marginLeft|set marginLeft|7px|7px|12px|15px|15px|none|none||15px"
    );
}

#[test]
fn unsupported_css_properties_are_not_exposed_as_declarations() {
    let mut vm = new_parsed_test_vm(
        "https://unsupported-css-properties.test/",
        "<!doctype html><body></body>",
    );
    assert_eq!(
        vm.eval(include_str!("unsupported_style_properties.js"))
            .unwrap(),
        "true"
    );
}

#[test]
fn font_width_accessors_and_property_methods_share_the_stretch_declaration() {
    let mut vm = new_parsed_test_vm(
        "https://cssom-font-width-alias.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const element = document.body.appendChild(document.createElement('p'));
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('p {}');
  for (const style of [element.style, sheet.cssRules[0].style]) {
    style.setProperty('FONT-WIDTH', 'condensed', 'important');
    if (style.fontWidth !== 'condensed' || style.fontStretch !== style.fontWidth ||
        style['font-width'] !== style.fontWidth) return 'read ' + style.cssText;
    if (style.getPropertyPriority('font-stretch') !== 'important' ||
        style.getPropertyPriority('font-width') !== 'important') return 'priority';
    style.fontWidth = '90%';
    style.fontStretch = '-1%';
    if (style.length !== 1 || style.getPropertyValue('font-width') !== '90%') return 'write';
    if (style.removeProperty('font-width') !== '90%' || style.length) return 'remove';
    style.fontStretch = 'expanded';
    if (style.fontWidth !== 'expanded') return 'reverse';
  }
  const computed = getComputedStyle(element);
  return [computed.fontWidth, computed.fontStretch, computed.getPropertyValue('font-width')].join('|');
})()
"#,
        )
        .expect("share font width and stretch across CSSOM property accessors");
    assert_eq!(result, "125%|125%|125%");
}

#[test]
fn authored_declarations_share_the_public_property_name_boundary() {
    let mut vm = new_storage_test_vm("https://cssom-public-property-names.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const element = document.createElement('div');
  const sheet = new CSSStyleSheet();
  const source = 'box-sizing: content-box; -moz-box-sizing: border-box !important;';
  element.setAttribute('style', source);
  sheet.replaceSync('.probe { ' + source + ' }');
  for (const style of [element.style, sheet.cssRules[0].style]) {
    if (style.cssText !== 'box-sizing: content-box;') return style.cssText;
    style.setProperty('-MoZ-Box-Sizing', 'border-box', 'important');
    if (style.getPropertyValue('-moz-box-sizing') !== '' ||
        style.getPropertyPriority('-moz-box-sizing') !== '' ||
        style.removeProperty('-moz-box-sizing') !== '' ||
        style.cssText !== 'box-sizing: content-box;') return JSON.stringify([style.cssText]);

    style.setProperty('-webkit-box-sizing', 'border-box');
    if (style.cssText !== 'box-sizing: border-box;') return style.cssText;
    style.cssText = source;
    if (style.cssText !== 'box-sizing: content-box;') return style.cssText;
  }
  return CSS.supports('-moz-box-sizing', 'border-box') === false &&
    CSS.supports('-webkit-box-sizing', 'border-box') === true;
})()
"#,
        )
        .expect("inline and rule declarations should share the public property namespace");
    assert_eq!(result, "true");
}

#[test]
fn user_select_aliases_replace_one_prioritized_declaration() {
    let mut vm = new_parsed_test_vm(
        "https://user-select-aliases-replace-one.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const style = document.createElement('div').style;
  for (const [first, last] of [['-webkit-user-select', 'user-select'],
                               ['user-select', '-webkit-user-select']]) {
    style.cssText = first + ': text !important; ' + last + ': none';
    if (style.length !== 1 || style.getPropertyValue(last) !== 'text' ||
        style.getPropertyPriority(last) !== 'important') return 'parse ' + first;
    if (style.removeProperty(last) !== 'text' || style.getPropertyValue(first) ||
        style.getPropertyPriority(first) || style.length !== 0) return 'remove ' + first;
  }
  return 'ok';
})()
"#,
        )
        .expect("share priority and removal between user-select aliases");
    assert_eq!(result, "ok");
}

#[test]
fn font_stretch_and_font_width_share_one_declaration() {
    let mut vm = new_parsed_test_vm(
        "https://font-width-alias.test/",
        "<!doctype html><body></body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const element = document.body.appendChild(document.createElement('p'));
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('p { font-stretch: condensed; }');
  element.setAttribute('style', 'font-width: condensed');
  for (const style of [element.style, sheet.cssRules[0].style]) {
    if (style.fontWidth !== 'condensed' || style.fontStretch !== 'condensed')
      return 'parsed ' + style.cssText;
    style.setProperty('FONT-STRETCH', 'var(--w)', 'important');
    if (style.length !== 1 || style.item(0) !== 'font-width' ||
        style.getPropertyValue('font-width') !== 'var(--w)' ||
        style.getPropertyPriority('font-width') !== 'important' ||
        style.cssText !== 'font-width: var(--w) !important;')
      return 'alias ' + style.cssText;
    style.fontWidth = '90%';
    style.fontStretch = '-1%';
    if (style.removeProperty('font-stretch') !== '90%' || style.length)
      return 'remove ' + style.cssText;
    style.fontStretch = 'expanded';
    if (style.fontWidth !== 'expanded') return 'write ' + style.cssText;
  }
  const computed = getComputedStyle(element);
  if (computed.fontWidth !== '125%' || computed.fontStretch !== computed.fontWidth)
    return 'computed ' + computed.fontWidth + ' ' + computed.fontStretch;
  for (const name of ['font-width', 'font-stretch']) {
    if (!CSS.supports(name, '90%') || !CSS.supports('(' + name + ': 90%)') ||
        CSS.supports(name, '-1%')) return 'support ' + name;
    if (String(element.attributeStyleMap.get(name)) !== 'expanded' ||
        String(element.computedStyleMap().get(name)) !== 'expanded') return 'map ' + name;
  }
  return 'ok';
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn css_style_declaration_exposes_compat_webkit_aliases() {
    let mut vm = new_storage_test_vm("https://css-style-webkit-aliases.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const aliases = [
    'webkitAlignContent',
    'webkitAlignItems',
    'webkitAlignSelf',
    'webkitAnimation',
    'webkitAnimationDelay',
    'webkitAnimationDirection',
    'webkitAnimationDuration',
    'webkitAnimationFillMode',
    'webkitAnimationIterationCount',
    'webkitAnimationName',
    'webkitAnimationPlayState',
    'webkitAnimationTimingFunction',
    'webkitBackfaceVisibility',
    'WebKitBackgroundClip',
    'webkitBackgroundOrigin',
    'webkitBackgroundSize',
    'webkitBorderBottomLeftRadius',
    'webkitBorderBottomRightRadius',
    'webkitBorderRadius',
    'webkitBorderTopLeftRadius',
    'webkitBorderTopRightRadius',
    'webkitBoxShadow',
    'webkitBoxSizing',
    'webkitFilter',
    'webkitFlex',
    'webkitFlexBasis',
    'webkitFlexDirection',
    'webkitFlexFlow',
    'webkitFlexGrow',
    'webkitFlexShrink',
    'webkitFlexWrap',
    'webkitJustifyContent',
    'webkitMask',
    'webkitMaskBoxImage',
    'webkitMaskBoxImageOutset',
    'webkitMaskBoxImageRepeat',
    'webkitMaskBoxImageSlice',
    'webkitMaskBoxImageSource',
    'webkitMaskBoxImageWidth',
    'webkitMaskClip',
    'webkitMaskComposite',
    'webkitMaskImage',
    'webkitMaskOrigin',
    'webkitMaskPosition',
    'webkitMaskRepeat',
    'webkitMaskSize',
    'webkitOrder',
    'webkitPerspective',
    'webkitPerspectiveOrigin',
    'webkitTransform',
    'webkitTransformOrigin',
    'webkitTransformStyle',
    'webkitTransition',
    'webkitTransitionDelay',
    'webkitTransitionDuration',
    'webkitTransitionProperty',
    'webkitTransitionTimingFunction'
  ];
  const live = document.createElement('div').style;
  const detached = new CSSStyleSheet();
  detached.insertRule('div {}');
  const ruleStyle = detached.cssRules[0].style;
  const missing = aliases.filter(name => !(name in live) || !(name in ruleStyle));
  live.webkitTransition = 'opacity 1s';
  ruleStyle.webkitFilter = 'blur(2px)';
  live.setProperty('-webkit-transform', 'rotate(45deg)');
  ruleStyle.webkitTransform = 'scale(2)';
  live.webkitBorderRadius = '5px';
  ruleStyle.setProperty('-webkit-border-radius', '6px 7px');
  live.webkitPerspective = '12px';
  ruleStyle.setProperty('-webkit-perspective', '13px');
  live.webkitPerspectiveOrigin = '20px 30px';
  ruleStyle.setProperty('-webkit-perspective-origin', 'left top');
  return [
    missing.join(','),
    live.getPropertyValue('transition'),
    live.getPropertyValue('-webkit-transition'),
    live.webkitTransition,
    ruleStyle.getPropertyValue('filter'),
    ruleStyle.webkitFilter,
    live.getPropertyValue('transform'),
    live.getPropertyValue('-webkit-transform'),
    live.webkitTransform,
    live.cssText,
    ruleStyle.getPropertyValue('transform'),
    ruleStyle.getPropertyValue('-webkit-transform'),
    ruleStyle.getPropertyValue('border-radius'),
    ruleStyle.getPropertyValue('-webkit-border-radius'),
    ruleStyle.webkitBorderRadius,
    live.getPropertyValue('perspective'),
    live.getPropertyValue('-webkit-perspective'),
    live.webkitPerspective,
    ruleStyle.getPropertyValue('perspective'),
    ruleStyle.getPropertyValue('-webkit-perspective'),
    ruleStyle.webkitPerspective,
    live.getPropertyValue('perspective-origin'),
    live.getPropertyValue('-webkit-perspective-origin'),
    live.webkitPerspectiveOrigin,
    ruleStyle.getPropertyValue('perspective-origin'),
    ruleStyle.getPropertyValue('-webkit-perspective-origin'),
    ruleStyle.webkitPerspectiveOrigin,
    ruleStyle.cssText
  ].join('|');
})()
"#,
        )
        .expect("CSSStyleDeclaration webkit aliases should evaluate");

    assert_eq!(
        result,
        "|opacity 1s|opacity 1s|opacity 1s|blur(2px)|blur(2px)|rotate(45deg)|rotate(45deg)|rotate(45deg)|transition: opacity 1s; transform: rotate(45deg); border-radius: 5px; perspective: 12px; perspective-origin: 20px 30px;|scale(2)|scale(2)|6px 7px|6px 7px|6px 7px|12px|12px|12px|13px|13px|13px|20px 30px|20px 30px|20px 30px|left top|left top|left top|filter: blur(2px); transform: scale(2); border-radius: 6px 7px; perspective: 13px; perspective-origin: left top;"
    );
}
#[test]
fn css_style_declaration_webkit_transform_origin_uses_canonical_name() {
    let mut vm = new_storage_test_vm("https://css-style-webkit-transform-origin.test/");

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
  const surfaces = () => {
    const doc = new DOMParser().parseFromString('<html><body></body></html>', 'text/html');
    const sheet = new CSSStyleSheet();
    sheet.insertRule('div {}');
    return [
      ['live', document.createElement('div').style],
      ['detached', doc.createElement('div').style],
      ['rule', sheet.cssRules[0].style]
    ];
  };

  eq('supports-valid', CSS.supports('-webkit-transform-origin', '20px 30px'), true);
  eq('supports-css-wide', CSS.supports('-webkit-transform-origin', 'inherit'), true);
  eq('supports-invalid', CSS.supports('-webkit-transform-origin', 'banana'), false);

  for (const [label, style] of surfaces()) {
    ok(`${label}-idl`, 'webkitTransformOrigin' in style);
    ok(`${label}-kebab`, '-webkit-transform-origin' in style);

    style.webkitTransformOrigin = 'banana';
    eq(`${label}-invalid-empty`, style.getPropertyValue('-webkit-transform-origin'), '');
    eq(`${label}-invalid-length`, style.length, 0);
    eq(`${label}-invalid-named-value`, style.webkitTransformOrigin, '');
    eq(`${label}-invalid-own-property`, Object.hasOwn(style, 'webkitTransformOrigin'), false);

    style.webkitTransformOrigin = '20px 30px';
    eq(`${label}-value`, style.getPropertyValue('-webkit-transform-origin'), '20px 30px');
    eq(`${label}-idl-get`, style.webkitTransformOrigin, '20px 30px');
    ok(`${label}-name`, names(style).includes('transform-origin'));
    ok(`${label}-cssText`, style.cssText.includes('transform-origin: 20px 30px;'));

    style.setProperty('-webkit-transform-origin', 'banana', 'important');
    eq(`${label}-invalid-preserves-value`, style.getPropertyValue('-webkit-transform-origin'), '20px 30px');
    eq(`${label}-invalid-preserves-priority`, style.getPropertyPriority('-webkit-transform-origin'), '');

    style.setProperty('-webkit-transform-origin', 'inherit', 'important');
    eq(`${label}-css-wide-value`, style.getPropertyValue('-webkit-transform-origin'), 'inherit');
    eq(`${label}-css-wide-priority`, style.getPropertyPriority('-webkit-transform-origin'), 'important');
    style.removeProperty('-webkit-transform-origin');
    eq(`${label}-removed`, style.getPropertyValue('-webkit-transform-origin'), '');
  }
  return failures.length ? failures.slice(0, 30).join('|') : 'PASS';
})()
"#,
        )
        .expect("-webkit-transform-origin compat CSSOM writes should evaluate");

    assert_eq!(result, "PASS");
}
#[test]
fn css_style_declaration_webkit_text_fill_color_writes_use_stylo_pdb() {
    let mut vm = new_storage_test_vm("https://css-style-webkit-text-fill-color-stylo.test/");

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
  const property = '-webkit-text-fill-color';
  const surfaces = () => {
    const doc = new DOMParser().parseFromString('<html><body></body></html>', 'text/html');
    const sheet = new CSSStyleSheet();
    sheet.insertRule('div {}');
    return [
      ['live', document.createElement('div').style],
      ['detached', doc.createElement('div').style],
      ['rule', sheet.cssRules[0].style]
    ];
  };

  eq('supports-valid', CSS.supports(property, 'red'), true);
  eq('supports-css-wide', CSS.supports(property, 'inherit'), true);
  eq('supports-invalid', CSS.supports(property, 'not-a-color'), false);

  for (const [label, style] of surfaces()) {
    ok(`${label}-kebab`, property in style);

    style[property] = 'not-a-color';
    eq(`${label}-invalid-empty`, style.getPropertyValue(property), '');
    eq(`${label}-invalid-length`, style.length, 0);
    eq(`${label}-invalid-named-value`, style[property], '');
    eq(`${label}-invalid-own-property`, Object.hasOwn(style, property), false);

    style.setProperty(property, 'red');
    eq(`${label}-value`, style.getPropertyValue(property), 'red');
    eq(`${label}-property-get`, style[property], 'red');
    ok(`${label}-name`, names(style).includes(property));
    ok(`${label}-cssText`, style.cssText.includes(`${property}: red;`));

    style.setProperty(property, 'not-a-color', 'important');
    eq(`${label}-invalid-preserves-value`, style.getPropertyValue(property), 'red');
    eq(`${label}-invalid-preserves-priority`, style.getPropertyPriority(property), '');

    style.setProperty(property, 'inherit', 'important');
    eq(`${label}-css-wide-value`, style.getPropertyValue(property), 'inherit');
    eq(`${label}-css-wide-priority`, style.getPropertyPriority(property), 'important');
    style.removeProperty(property);
    eq(`${label}-removed`, style.getPropertyValue(property), '');
  }
  return failures.length ? failures.slice(0, 30).join('|') : 'PASS';
})()
"#,
        )
        .expect("Stylo-owned -webkit-text-fill-color CSSOM writes should evaluate");

    assert_eq!(result, "PASS");
}
#[test]
fn css_style_declaration_webkit_mask_aliases_use_native_declarations() {
    let mut vm = new_storage_test_vm("https://css-style-webkit-mask-aliases.test/");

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
  const surfaces = () => {
    const doc = new DOMParser().parseFromString('<html><body></body></html>', 'text/html');
    const sheet = new CSSStyleSheet();
    sheet.insertRule('div {}');
    return [
      ['live', document.createElement('div').style],
      ['detached', doc.createElement('div').style],
      ['rule', sheet.cssRules[0].style]
    ];
  };
  const cases = [
    ['webkitMask', '-webkit-mask', 'none'],
    ['webkitMaskBoxImage', '-webkit-mask-box-image', 'none'],
    ['webkitMaskBoxImageOutset', '-webkit-mask-box-image-outset', '0'],
    ['webkitMaskBoxImageRepeat', '-webkit-mask-box-image-repeat', 'stretch'],
    ['webkitMaskBoxImageSlice', '-webkit-mask-box-image-slice', '0'],
    ['webkitMaskBoxImageSource', '-webkit-mask-box-image-source', 'none'],
    ['webkitMaskBoxImageWidth', '-webkit-mask-box-image-width', 'auto'],
    ['webkitMaskClip', '-webkit-mask-clip', 'border-box'],
    ['webkitMaskComposite', '-webkit-mask-composite', 'source-over'],
    ['webkitMaskImage', '-webkit-mask-image', 'none'],
    ['webkitMaskOrigin', '-webkit-mask-origin', 'border-box'],
    ['webkitMaskPosition', '-webkit-mask-position', '0% 0%'],
    ['webkitMaskRepeat', '-webkit-mask-repeat', 'repeat'],
    ['webkitMaskSize', '-webkit-mask-size', 'auto']
  ];

  for (const [idl, property, valid] of cases) {
    eq(`${property}-supports-valid`, CSS.supports(property, valid), true);
    eq(`${property}-supports-invalid`, CSS.supports(property, 'banana'), false);
    for (const [label, style] of surfaces()) {
      ok(`${label}-${property}-idl`, idl in style);
      ok(`${label}-${property}-kebab`, property in style);
      style[idl] = 'banana';
      eq(`${label}-${property}-invalid-empty`, style.getPropertyValue(property), '');
      eq(`${label}-${property}-invalid-length`, style.length, 0);
      eq(`${label}-${property}-invalid-named-value`, style[idl], '');
      eq(`${label}-${property}-invalid-own-property`, Object.hasOwn(style, idl), false);

      style[idl] = valid;
      const isBoxImage = property === '-webkit-mask-box-image';
      const serialized = isBoxImage ? '' : valid;
      const canonical = property.startsWith('-webkit-mask-box-image')
        ? property : property.slice('-webkit-'.length);
      const enumerated = canonical === 'mask' ? 'mask-image'
        : canonical === 'mask-position' ? '-webkit-mask-position-x'
        : isBoxImage ? '-webkit-mask-box-image-source' : canonical;
      const serializedEntry = isBoxImage ? enumerated : canonical;
      eq(`${label}-${property}-value`, style.getPropertyValue(property), serialized);
      eq(`${label}-${property}-idl-get`, style[idl], serialized);
      ok(`${label}-${property}-name`, names(style).includes(enumerated));
      ok(`${label}-${property}-cssText`, style.cssText.includes(`${serializedEntry}: ${valid};`));

      style.setProperty(property, 'banana', 'important');
      eq(`${label}-${property}-invalid-preserves-value`, style.getPropertyValue(property), serialized);
      eq(`${label}-${property}-invalid-preserves-priority`, style.getPropertyPriority(property), '');

      style.setProperty(property, 'inherit', 'important');
      eq(`${label}-${property}-css-wide-value`, style.getPropertyValue(property), 'inherit');
      eq(`${label}-${property}-css-wide-priority`, style.getPropertyPriority(property), 'important');
      style.removeProperty(property);
      eq(`${label}-${property}-removed`, style.getPropertyValue(property), '');
    }
  }
  return failures.length ? failures.slice(0, 30).join('|') : 'PASS';
})()
"#,
        )
        .expect("-webkit-mask compat CSSOM writes should evaluate");

    assert_eq!(result, "PASS");
}

#[test]
fn cssom_mask_position_aliases_share_native_declarations_across_sources() {
    let mut vm = new_storage_html_test_vm("https://mask-position-contract.test/");
    let result = vm.eval(r#"
(() => {
  let checks = 0; const failures = [];
  const equal = (actual, expected, label) => { checks++; if (actual !== expected) failures.push({label, actual, expected}); };
  const x = '-webkit-mask-position-x', y = '-webkit-mask-position-y';
  const sources = ['method', 'cssText', 'attribute', 'detached-document', 'rule'];
  const make = source => {
    const doc = source === 'detached-document' ? document.implementation.createHTMLDocument('') : document;
    const element = doc.createElement('div');
    const sheet = new CSSStyleSheet(); sheet.replaceSync('div {}');
    const style = source === 'rule' ? sheet.cssRules[0].style : element.style;
    return {style, seed(property, value, priority) {
      const text = property + ':' + value + (priority ? ' !important' : '') + ';';
      if (source === 'attribute') element.setAttribute('style', text);
      else if (source === 'cssText' || source === 'rule') style.cssText = text;
      else style.setProperty(property, value, priority);
    }};
  };
  for (const source of sources) {
    for (const property of ['mask', 'mask-position', '-webkit-mask-position']) {
      for (const priority of ['', 'important']) {
        const base = make(source); base.seed(property, 'initial', priority);
        const style = base.style, actualNames = [...style], names = property === 'mask' ? ['mask-image', x, y, 'mask-size', 'mask-repeat', 'mask-origin', 'mask-clip', 'mask-composite', 'mask-mode'] : [x, y], label = [source, property, priority].join(':');
        equal(actualNames.length, property === 'mask' ? 9 : 2, label + ': longhand count');
        equal(actualNames.includes(x), true, label + ': public horizontal name');
        equal(actualNames.includes(y), true, label + ': public vertical name');
        equal(actualNames.includes('mask-position-x'), false, label + ': hidden horizontal name');
        equal(actualNames.includes('mask-position-y'), false, label + ': hidden vertical name');
        equal(style.getPropertyValue(property), 'initial', label + ': initial shorthand');
        equal(style.getPropertyValue('-webkit-mask-position'), style.getPropertyValue('mask-position'), label + ': shorthand alias value');
        equal(style.getPropertyPriority('-webkit-mask-position'), priority, label + ': shorthand alias priority');
        const restored = make(source).style;
        for (const name of actualNames) restored.setProperty(name, 'initial', priority);
        for (const name of names) {
          equal(CSS.supports(name, 'initial'), true, label + ': writable ' + name);
          equal(style.getPropertyValue(name), 'initial', label + ': initial ' + name);
          equal(style.getPropertyPriority(name), priority, label + ': priority ' + name);
          const changed = make(source).style; changed.cssText = style.cssText;
          changed.setProperty(name, 'inherit', priority);
          equal(changed.getPropertyValue(property), '', label + ': mixed keyword ' + name);
          changed.cssText = style.cssText;
          changed.setProperty(name, 'initial', priority ? '' : 'important');
          equal(changed.getPropertyValue(property), '', label + ': mixed priority ' + name);
          changed.cssText = style.cssText;
          equal(changed.removeProperty(name), 'initial', label + ': removed value ' + name);
          equal(changed.getPropertyValue(property), '', label + ': missing longhand ' + name);
        }
        equal(restored.getPropertyValue(property), 'initial', label + ': restore from public names');
        equal(restored.getPropertyPriority(property), priority, label + ': restore priority');
      }
    }
    for (const property of ['mask-position', '-webkit-mask-position']) {
      const item = make(source); item.seed(property, '10px 20px, right bottom', 'important');
      const style = item.style, label = source + ':' + property + ':layers';
      equal(style.getPropertyValue('mask-position'), '10px 20px, right bottom', label + ': standard value');
      equal(style.getPropertyValue('-webkit-mask-position'), '10px 20px, right bottom', label + ': alias value');
      equal(style.getPropertyValue(x), '10px, right', label + ': horizontal list');
      equal(style.getPropertyValue(y), '20px, bottom', label + ': vertical list');
      equal(style.getPropertyPriority(x), 'important', label + ': horizontal priority');
      equal(style.getPropertyPriority(y), 'important', label + ': vertical priority');
    }
    const partial = make(source).style, literal = '"mask-position-x: keep; mask-position-y: keep"';
    partial.setProperty(x, '10px', 'important'); partial.setProperty('--text', literal);
    equal(partial.item(0), x, source + ': partial item');
    equal(partial.cssText.startsWith(x + ': 10px !important;'), true, source + ': partial cssText name');
    equal(partial.getPropertyValue('--text'), literal, source + ': custom tokens retained');
    const copy = make(source).style; copy.cssText = partial.cssText;
    equal(copy.getPropertyValue(x), '10px', source + ': partial roundtrip value');
    equal(copy.getPropertyPriority(x), 'important', source + ': partial roundtrip priority');
    equal(copy.getPropertyValue('--text'), literal, source + ': custom tokens roundtrip');
    copy.setProperty(y, '20px', 'important');
    equal(copy.getPropertyValue('mask-position'), '10px 20px', source + ': completed position');
    copy.setProperty('-webkit-mask-position', '30px 40px');
    equal(copy.getPropertyValue('mask-position'), '30px 40px', source + ': alias replaces axes');
    equal(copy.getPropertyPriority('mask-position'), '', source + ': alias replaces priority');
    equal(copy.removeProperty('-webkit-mask-position'), '30px 40px', source + ': alias removes both axes');
    equal(copy.length, 1, source + ': only custom property remains');
    for (const property of ['mask', 'mask-position', '-webkit-mask-position']) {
      for (const value of ['var(--pending)', 'env(test)']) {
        for (const priority of ['', 'important']) {
          const item = make(source); item.seed(property, value, priority);
          const style = item.style, label = [source, property, value, priority].join(':');
          equal(style.getPropertyValue(property), value, label + ': pending shorthand');
          equal(style.getPropertyValue(x), '', label + ': pending horizontal value');
          equal(style.getPropertyValue(y), '', label + ': pending vertical value');
          equal(style.getPropertyPriority(x), priority, label + ': pending horizontal priority');
          equal(style.getPropertyPriority(y), priority, label + ': pending vertical priority');
          style.setProperty('--side', 'kept');
          equal(style.getPropertyValue(property), value, label + ': unrelated mutation');
          const copy = make(source).style; copy.cssText = style.cssText;
          equal(copy.getPropertyValue(property), value, label + ': pending roundtrip');
          equal(copy.getPropertyPriority(property), priority, label + ': pending roundtrip priority');
          copy.setProperty(x, '12px', priority);
          equal(copy.getPropertyValue(property), '', label + ': override horizontal pending node');
          equal(copy.getPropertyValue(x), '12px', label + ': replaced horizontal value');
        }
      }
    }
    const style = make(source).style;
    for (const name of ['mask-position-x', 'mask-position-y']) {
      equal(CSS.supports(name, 'initial'), false, source + ': unsupported internal name ' + name);
      equal(name in style, false, source + ': no internal accessor ' + name);
      style.setProperty(name, '12px');
      equal(style.getPropertyValue(name), '', source + ': no internal value ' + name);
      equal(style.length, 0, source + ': no internal declaration ' + name);
    }
  }
  for (const keyframes of [false, true]) {
    const body = '-webkit-mask-position-x: 10px' + (keyframes ? '' : ' !important') + '; --text: "mask-position-y: keep";';
    const sheet = new CSSStyleSheet(); sheet.replaceSync(keyframes ? '@keyframes spin { from {' + body + '}}' : 'div {' + body + '}');
    const rule = keyframes ? sheet.cssRules[0].cssRules[0] : sheet.cssRules[0];
    const text = rule.cssText;
    equal(text.includes('-webkit-mask-position-x: 10px'), true, 'unmaterialized rule public name:' + keyframes);
    equal(rule.style.item(0), x, 'rule public first item:' + keyframes);
    equal(rule.style.getPropertyValue(x), '10px', 'rule axis value:' + keyframes);
    equal(rule.style.getPropertyValue('--text'), '"mask-position-y: keep"', 'rule custom tokens:' + keyframes);
  }
  {
    const sheet = new CSSStyleSheet(); sheet.replaceSync('.a { & .b { } }');
    const parent = sheet.cssRules[0];
    const index = parent.insertRule('-webkit-mask-position-x: 10px !important; --text: "mask-position-y: keep";', 1);
    const rule = parent.cssRules[index];
    const text = rule.cssText;
    equal(text.includes('-webkit-mask-position-x: 10px'), true, 'nested declaration public name');
    equal(rule.style.item(0), x, 'nested declaration public item');
    equal(rule.style.getPropertyValue(x), '10px', 'nested declaration axis value');
    equal(rule.style.getPropertyValue('--text'), '"mask-position-y: keep"', 'nested declaration custom tokens');
  }
  return JSON.stringify({checks, failures});
})()
"#).expect("mask position contract should evaluate");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["checks"], 1977, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}
#[test]
fn css_style_declaration_webkit_appearance_and_user_select_aliases_use_pdb_projection() {
    let mut vm = new_storage_test_vm("https://css-style-webkit-ui-aliases-pdb.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const live = document.createElement('div').style;
  live.setProperty('-webkit-appearance', 'none');
  live.webkitUserSelect = 'none';

  const doc = new DOMParser().parseFromString('<html><body></body></html>', 'text/html');
  const detached = doc.createElement('div').style;
  detached.cssText = '-webkit-appearance: auto; -webkit-user-select: text;';

  const sheet = new CSSStyleSheet();
  sheet.insertRule('div {}');
  const ruleStyle = sheet.cssRules[0].style;
  ruleStyle.WebkitAppearance = 'none';
  ruleStyle.setProperty('-webkit-user-select', 'all');

  const invalid = document.createElement('div').style;
  invalid.setProperty('-webkit-appearance', 'banana');
  invalid.setProperty('-webkit-user-select', 'banana');

  return [
    CSS.supports('-webkit-appearance', 'none'),
    CSS.supports('-webkit-appearance', 'banana'),
    CSS.supports('-webkit-user-select', 'all'),
    CSS.supports('-webkit-user-select', 'banana'),
    'webkitAppearance' in live,
    'WebkitAppearance' in live,
    'WebKitAppearance' in live,
    'webkitUserSelect' in live,
    'WebkitUserSelect' in live,
    'WebKitUserSelect' in live,
    live.length,
    Array.from({ length: live.length }, (_, index) => live.item(index)).join(','),
    live.getPropertyValue('appearance'),
    live.getPropertyValue('-webkit-appearance'),
    live.webkitAppearance,
    live.WebkitAppearance,
    live.getPropertyValue('user-select'),
    live.getPropertyValue('-webkit-user-select'),
    live.webkitUserSelect,
    live.WebkitUserSelect,
    live.cssText,
    detached.length,
    Array.from({ length: detached.length }, (_, index) => detached.item(index)).join(','),
    detached.getPropertyValue('appearance'),
    detached.getPropertyValue('-webkit-appearance'),
    detached.getPropertyValue('user-select'),
    detached.getPropertyValue('-webkit-user-select'),
    detached.cssText,
    ruleStyle.length,
    Array.from({ length: ruleStyle.length }, (_, index) => ruleStyle.item(index)).join(','),
    ruleStyle.getPropertyValue('appearance'),
    ruleStyle.getPropertyValue('-webkit-appearance'),
    ruleStyle.WebkitAppearance,
    ruleStyle.getPropertyValue('user-select'),
    ruleStyle.getPropertyValue('-webkit-user-select'),
    ruleStyle.cssText,
    invalid.length,
    invalid.cssText
  ].join('|');
})()
"#,
        )
        .expect("-webkit-appearance and -webkit-user-select aliases should use PDB projection");

    assert_eq!(
        result,
        "true|false|true|false|true|true|false|true|true|false|2|appearance,user-select|none|none|none|none|none|none|none|none|appearance: none; user-select: none;|2|appearance,user-select|auto|auto|text|text|appearance: auto; user-select: text;|2|appearance,user-select|none|none|none|all|all|appearance: none; user-select: all;|0|"
    );
}
#[test]
fn css_style_declaration_webkit_filter_rejects_invalid_alias_value() {
    let mut vm = new_storage_test_vm("https://css-style-webkit-filter-invalid.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const live = document.createElement('div').style;
  const sheet = new CSSStyleSheet();
  sheet.insertRule('div {}');
  const ruleStyle = sheet.cssRules[0].style;
  live.setProperty('-webkit-filter', 'banana');
  ruleStyle.webkitFilter = 'banana';
  return [
    CSS.supports('-webkit-filter', 'banana'),
    live.length,
    live.getPropertyValue('-webkit-filter'),
    live.cssText,
    ruleStyle.length,
    ruleStyle.getPropertyValue('filter'),
    ruleStyle.webkitFilter,
    ruleStyle.cssText
  ].join('|');
})()
"#,
        )
        .expect("invalid -webkit-filter alias CSSOM write should evaluate");

    assert_eq!(result, "false|0|||0|||");
}
#[test]
fn css_style_declaration_webkit_filter_alias_uses_pdb_projection() {
    let mut vm = new_storage_test_vm("https://css-style-webkit-filter-pdb.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const live = document.createElement('div').style;
  const sheet = new CSSStyleSheet();
  sheet.insertRule('div {}');
  const ruleStyle = sheet.cssRules[0].style;
  live.setProperty('-webkit-filter', 'blur(2px)');
  ruleStyle.webkitFilter = 'grayscale(20%)';
  return [
    CSS.supports('-webkit-filter', 'blur(2px)'),
    'filter' in live,
    '-webkit-filter' in live,
    'webkitFilter' in live,
    live.length,
    live.getPropertyValue('filter'),
    live.getPropertyValue('-webkit-filter'),
    live.webkitFilter,
    live.cssText,
    ruleStyle.length,
    ruleStyle.getPropertyValue('filter'),
    ruleStyle.getPropertyValue('-webkit-filter'),
    ruleStyle.webkitFilter,
    ruleStyle.cssText
  ].join('|');
})()
"#,
        )
        .expect("-webkit-filter alias PDB projection should evaluate");

    assert_eq!(
        result,
        "true|true|true|true|1|blur(2px)|blur(2px)|blur(2px)|filter: blur(2px);|1|grayscale(20%)|grayscale(20%)|grayscale(20%)|filter: grayscale(20%);"
    );
}
#[test]
fn css_style_declaration_webkit_transform_alias_uses_pdb_projection() {
    let mut vm = new_storage_test_vm("https://css-style-webkit-transform-pdb.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const live = document.createElement('div').style;
  const sheet = new CSSStyleSheet();
  sheet.insertRule('div {}');
  const ruleStyle = sheet.cssRules[0].style;
  live.setProperty('-webkit-transform', 'rotate(calc((0.25turn error)))');
  ruleStyle.webkitTransform = 'rotate(calc((0.25turn error)))';
  const invalid = [
    CSS.supports('-webkit-transform', 'rotate(calc((0.25turn error)))'),
    live.length,
    live.cssText,
    ruleStyle.length,
    ruleStyle.cssText
  ].join(',');
  live.setProperty('-webkit-transform', 'rotate(45deg)');
  ruleStyle.webkitTransform = 'scale(2)';
  const valid = [
    CSS.supports('-webkit-transform', 'rotate(45deg)'),
    'transform' in live,
    '-webkit-transform' in live,
    'webkitTransform' in live,
    live.length,
    live.getPropertyValue('transform'),
    live.getPropertyValue('-webkit-transform'),
    live.webkitTransform,
    live.cssText,
    ruleStyle.length,
    ruleStyle.getPropertyValue('transform'),
    ruleStyle.getPropertyValue('-webkit-transform'),
    ruleStyle.cssText
  ].join(',');
  return [invalid, valid].join('|');
})()
"#,
        )
        .expect("-webkit-transform alias PDB projection should evaluate");

    assert_eq!(
        result,
        "false,0,,0,|true,true,true,true,1,rotate(45deg),rotate(45deg),rotate(45deg),transform: rotate(45deg);,1,scale(2),scale(2),transform: scale(2);"
    );
}
#[test]
fn css_style_declaration_webkit_border_radius_alias_uses_pdb_projection() {
    let mut vm = new_storage_test_vm("https://css-style-webkit-border-radius-pdb.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const live = document.createElement('div').style;
  const sheet = new CSSStyleSheet();
  sheet.insertRule('div {}');
  const ruleStyle = sheet.cssRules[0].style;
  live.setProperty('-webkit-border-radius', 'banana');
  ruleStyle.webkitBorderRadius = 'banana';
  const invalid = [
    CSS.supports('-webkit-border-radius', 'banana'),
    live.length,
    live.cssText,
    ruleStyle.length,
    ruleStyle.cssText
  ].join(',');
  live.setProperty('-webkit-border-radius', '3px');
  ruleStyle.webkitBorderRadius = '4px 5px';
  const valid = [
    CSS.supports('-webkit-border-radius', '3px'),
    live.length,
    live.getPropertyValue('border-radius'),
    live.getPropertyValue('-webkit-border-radius'),
    live.webkitBorderRadius,
    live.cssText,
    ruleStyle.length,
    ruleStyle.getPropertyValue('border-radius'),
    ruleStyle.getPropertyValue('-webkit-border-radius'),
    ruleStyle.webkitBorderRadius,
    ruleStyle.cssText
  ].join(',');
  return [invalid, valid].join('|');
})()
"#,
        )
        .expect("-webkit-border-radius alias PDB projection should evaluate");

    assert_eq!(
        result,
        "false,0,,0,|true,4,3px,3px,3px,border-radius: 3px;,4,4px 5px,4px 5px,4px 5px,border-radius: 4px 5px;"
    );
}
#[test]
fn css_style_declaration_webkit_border_radius_longhand_aliases_use_pdb_projection() {
    let mut vm = new_storage_test_vm("https://css-style-webkit-radius-longhands-pdb.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const live = document.createElement('div').style;
  const sheet = new CSSStyleSheet();
  sheet.insertRule('div {}');
  const ruleStyle = sheet.cssRules[0].style;
  live.setProperty('-webkit-border-top-left-radius', 'banana');
  ruleStyle.webkitBorderTopRightRadius = 'banana';
  const invalid = [
    CSS.supports('-webkit-border-top-left-radius', 'banana'),
    live.length,
    live.cssText,
    ruleStyle.length,
    ruleStyle.cssText
  ].join(',');

  live.setProperty('-webkit-border-top-left-radius', '7px');
  live.webkitBorderTopRightRadius = '8px';
  live.setProperty('-webkit-border-bottom-right-radius', '9px');
  live.webkitBorderBottomLeftRadius = '10px';
  ruleStyle.webkitBorderTopLeftRadius = '11px';
  ruleStyle.setProperty('-webkit-border-bottom-right-radius', '12px');
  const valid = [
    CSS.supports('-webkit-border-bottom-left-radius', '10px'),
    'border-top-right-radius' in live,
    '-webkit-border-top-right-radius' in live,
    'webkitBorderTopRightRadius' in live,
    live.length,
    live.getPropertyValue('border-top-left-radius'),
    live.getPropertyValue('-webkit-border-top-left-radius'),
    live.webkitBorderTopLeftRadius,
    live.getPropertyValue('border-top-right-radius'),
    live.getPropertyValue('-webkit-border-top-right-radius'),
    live.webkitBorderTopRightRadius,
    live.getPropertyValue('border-bottom-right-radius'),
    live.getPropertyValue('-webkit-border-bottom-right-radius'),
    live.webkitBorderBottomRightRadius,
    live.getPropertyValue('border-bottom-left-radius'),
    live.getPropertyValue('-webkit-border-bottom-left-radius'),
    live.webkitBorderBottomLeftRadius,
    live.cssText,
    ruleStyle.length,
    ruleStyle.getPropertyValue('border-top-left-radius'),
    ruleStyle.getPropertyValue('-webkit-border-top-left-radius'),
    ruleStyle.webkitBorderTopLeftRadius,
    ruleStyle.getPropertyValue('border-bottom-right-radius'),
    ruleStyle.getPropertyValue('-webkit-border-bottom-right-radius'),
    ruleStyle.webkitBorderBottomRightRadius,
    ruleStyle.cssText
  ].join('|');
  return [invalid, valid].join('||');
})()
"#,
        )
        .expect("-webkit-border-*radius aliases should use PDB projection");

    assert_eq!(
        result,
        "false,0,,0,||true|true|true|true|4|7px|7px|7px|8px|8px|8px|9px|9px|9px|10px|10px|10px|border-radius: 7px 8px 9px 10px;|2|11px|11px|11px|12px|12px|12px|border-top-left-radius: 11px; border-bottom-right-radius: 12px;"
    );
}
#[test]
fn css_style_declaration_keeps_unitless_perspective_in_prefixed_setters() {
    let mut vm = new_parsed_test_vm("https://example.test/perspective", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
    const sheet = new CSSStyleSheet();
    sheet.insertRule('div {}');
    for (const [property, suffix, input, expected, invalid] of [
        ['perspective', 'Perspective', '25', '25px', 'calc(25)'],
        ['transform', 'Transform', 'translateX(1px) perspective(25)',
            'translateX(1px) perspective(25px)', 'perspective(calc(25))'],
    ]) {
        const prefixed = '-webkit-' + property;
        for (const style of [document.createElement('div').style, sheet.cssRules[0].style]) {
            for (const name of [prefixed, 'webkit' + suffix, 'Webkit' + suffix]) {
                style.cssText = '';
                style[name] = input;
                if (style.getPropertyValue(prefixed) !== expected || style[property] !== expected)
                    return name + ' wrote ' + style.cssText;
                if (style.length !== 1 || style[0] !== property)
                    return name + ' stored as ' + style[0];
                style[name] = invalid;
                style[property] = input;
                if (style[name] !== expected)
                    return name + ' accepted an invalid update';
                style[name] = '';
                if (style.length !== 0) return name + ' was not removed';
            }
        }
    }
    return 'ok';
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn css_supports_uses_prefixed_perspective_grammar_in_both_forms() {
    let mut vm = new_parsed_test_vm("https://example.test/perspective", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
    for (const [property, value, supported] of [
        ['-webkit-perspective', '25', true],
        ['-WebKit-Perspective', '25', true],
        ['-webkit-transform', 'perspective(25)', true],
        ['perspective', '25', false],
        ['transform', 'perspective(25)', false],
        ['block-step-size', '25', false],
        ['-webkit-perspective', 'calc(25)', false],
        ['-webkit-transform', 'perspective(calc(25))', false],
    ]) {
        const condition = '(' + property + ': ' + value + ')';
        if (CSS.supports(condition) !== supported) return 'condition ' + condition;
        if (CSS.supports(property, value) !== supported) return 'property ' + condition;
    }
    return 'ok';
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn css_style_declaration_webkit_perspective_alias_uses_pdb_projection() {
    let mut vm = new_storage_test_vm("https://css-style-webkit-perspective-pdb.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const live = document.createElement('div').style;
  const sheet = new CSSStyleSheet();
  sheet.insertRule('div {}');
  const ruleStyle = sheet.cssRules[0].style;
  live.setProperty('-webkit-perspective', 'banana');
  ruleStyle.webkitPerspective = 'banana';
  const invalid = [
    CSS.supports('-webkit-perspective', 'banana'),
    live.length,
    live.cssText,
    ruleStyle.length,
    ruleStyle.cssText
  ].join(',');
  live.setProperty('-webkit-perspective', '12px');
  ruleStyle.webkitPerspective = 'none';
  const valid = [
    CSS.supports('-webkit-perspective', '12px'),
    live.length,
    live.getPropertyValue('perspective'),
    live.getPropertyValue('-webkit-perspective'),
    live.webkitPerspective,
    live.cssText,
    ruleStyle.length,
    ruleStyle.getPropertyValue('perspective'),
    ruleStyle.getPropertyValue('-webkit-perspective'),
    ruleStyle.webkitPerspective,
    ruleStyle.cssText
  ].join(',');
  return [invalid, valid].join('|');
})()
"#,
        )
        .expect("-webkit-perspective alias PDB projection should evaluate");

    assert_eq!(
        result,
        "false,0,,0,|true,1,12px,12px,12px,perspective: 12px;,1,none,none,none,perspective: none;"
    );
}
#[test]
fn css_style_declaration_webkit_perspective_origin_alias_uses_pdb_projection() {
    let mut vm = new_storage_test_vm("https://css-style-webkit-perspective-origin-pdb.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const live = document.createElement('div').style;
  const sheet = new CSSStyleSheet();
  sheet.insertRule('div {}');
  const ruleStyle = sheet.cssRules[0].style;
  live.setProperty('-webkit-perspective-origin', 'banana');
  ruleStyle.webkitPerspectiveOrigin = 'banana';
  const invalid = [
    CSS.supports('-webkit-perspective-origin', 'banana'),
    live.length,
    live.cssText,
    ruleStyle.length,
    ruleStyle.cssText
  ].join(',');
  live.setProperty('-webkit-perspective-origin', '20px 30px');
  ruleStyle.webkitPerspectiveOrigin = 'left top';
  const valid = [
    CSS.supports('-webkit-perspective-origin', '20px 30px'),
    'perspective-origin' in live,
    '-webkit-perspective-origin' in live,
    'perspectiveOrigin' in live,
    'webkitPerspectiveOrigin' in live,
    live.length,
    live.getPropertyValue('perspective-origin'),
    live.getPropertyValue('-webkit-perspective-origin'),
    live.perspectiveOrigin,
    live.webkitPerspectiveOrigin,
    live.cssText,
    ruleStyle.length,
    ruleStyle.getPropertyValue('perspective-origin'),
    ruleStyle.getPropertyValue('-webkit-perspective-origin'),
    ruleStyle.perspectiveOrigin,
    ruleStyle.webkitPerspectiveOrigin,
    ruleStyle.cssText
  ].join('|');
  return [invalid, valid].join('||');
})()
"#,
        )
        .expect("-webkit-perspective-origin alias PDB projection should evaluate");

    assert_eq!(
        result,
        "false,0,,0,||true|true|true|true|true|1|20px 30px|20px 30px|20px 30px|20px 30px|perspective-origin: 20px 30px;|1|left top|left top|left top|left top|perspective-origin: left top;"
    );
}
#[test]
fn css_style_declaration_webkit_standard_alias_batch_uses_pdb_projection() {
    let mut vm = new_storage_test_vm("https://css-style-webkit-standard-alias-pdb.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const failures = [];
  const eq = (label, actual, expected) => {
    if (actual !== expected) failures.push(`${label}:${actual}!=${expected}`);
  };
  const cases = [
    ['-webkit-align-content', 'center', 'banana', 'align-content', 'webkitAlignContent', 'align-content', 'center'],
    ['-webkit-align-items', 'flex-end', 'banana', 'align-items', 'webkitAlignItems', 'align-items', 'flex-end'],
    ['-webkit-align-self', 'stretch', 'banana', 'align-self', 'webkitAlignSelf', 'align-self', 'stretch'],
    ['-webkit-backface-visibility', 'visible', 'banana', 'backface-visibility', 'webkitBackfaceVisibility', 'backface-visibility', 'visible'],
    ['-webkit-background-clip', 'text', 'banana', 'background-clip', 'webkitBackgroundClip', 'background-clip', 'text'],
    ['-webkit-background-origin', 'content-box', 'banana', 'background-origin', 'webkitBackgroundOrigin', 'background-origin', 'content-box'],
    ['-webkit-background-size', '10px 20px', 'banana', 'background-size', 'webkitBackgroundSize', 'background-size', '10px 20px'],
    ['-webkit-box-shadow', '1px 2px 3px red', 'banana', 'box-shadow', 'webkitBoxShadow', 'box-shadow', 'red 1px 2px 3px'],
    ['-webkit-box-sizing', 'border-box', 'banana', 'box-sizing', 'webkitBoxSizing', 'box-sizing', 'border-box'],
    ['-webkit-flex', '1 2 3px', 'banana ???', 'flex', 'webkitFlex', 'flex-grow', '1 2 3px'],
    ['-webkit-flex-basis', '12px', 'banana', 'flex-basis', 'webkitFlexBasis', 'flex-basis', '12px'],
    ['-webkit-flex-direction', 'column', 'banana', 'flex-direction', 'webkitFlexDirection', 'flex-direction', 'column'],
    ['-webkit-flex-flow', 'column wrap', 'banana', 'flex-flow', 'webkitFlexFlow', 'flex-direction', 'column wrap'],
    ['-webkit-flex-grow', '2', 'banana', 'flex-grow', 'webkitFlexGrow', 'flex-grow', '2'],
    ['-webkit-flex-shrink', '3', 'banana', 'flex-shrink', 'webkitFlexShrink', 'flex-shrink', '3'],
    ['-webkit-flex-wrap', 'wrap', 'banana', 'flex-wrap', 'webkitFlexWrap', 'flex-wrap', 'wrap'],
    ['-webkit-justify-content', 'center', 'banana', 'justify-content', 'webkitJustifyContent', 'justify-content', 'center'],
    ['-webkit-order', '2', 'banana', 'order', 'webkitOrder', 'order', '2'],
    ['-webkit-transform-style', 'preserve-3d', 'banana', 'transform-style', 'webkitTransformStyle', 'transform-style', 'preserve-3d'],
    ['-webkit-transition', 'opacity 1s', '1s 2s 3s', 'transition', 'webkitTransition', 'transition-property', 'opacity 1s'],
    ['-webkit-transition-delay', '2s', '1px', 'transition-delay', 'webkitTransitionDelay', 'transition-delay', '2s'],
    ['-webkit-transition-duration', '3s', '1px', 'transition-duration', 'webkitTransitionDuration', 'transition-duration', '3s'],
    ['-webkit-transition-property', 'opacity', '123', 'transition-property', 'webkitTransitionProperty', 'transition-property', 'opacity'],
    ['-webkit-transition-timing-function', 'ease-in-out', 'banana', 'transition-timing-function', 'webkitTransitionTimingFunction', 'transition-timing-function', 'ease-in-out']
  ];
  const sheet = new CSSStyleSheet();
  sheet.insertRule('div {}');
  const ruleStyle = sheet.cssRules[0].style;
  for (const [prefixed, valid, invalid, standard, idl, firstName, expectedValue] of cases) {
    const live = document.createElement('div').style;
    live.setProperty(prefixed, invalid);
    ruleStyle[idl] = invalid;
    eq(`${prefixed}-invalid-supports`, CSS.supports(prefixed, invalid), false);
    eq(`${prefixed}-invalid-live-length`, live.length, 0);
    eq(`${prefixed}-invalid-rule-standard`, ruleStyle.getPropertyValue(standard), '');
    eq(`${prefixed}-invalid-rule-cssText`, ruleStyle.cssText, '');

    live.setProperty(prefixed, valid);
    ruleStyle[idl] = valid;
    eq(`${prefixed}-valid-supports`, CSS.supports(prefixed, valid), true);
    eq(`${prefixed}-live-first`, live[0], firstName);
    eq(`${prefixed}-live-standard`, live.getPropertyValue(standard), expectedValue);
    eq(`${prefixed}-live-prefixed`, live.getPropertyValue(prefixed), expectedValue);
    eq(`${prefixed}-live-idl`, live[idl], expectedValue);
    eq(`${prefixed}-live-cssText`, live.cssText, `${standard}: ${expectedValue};`);
    eq(`${prefixed}-rule-standard`, ruleStyle.getPropertyValue(standard), expectedValue);
    eq(`${prefixed}-rule-prefixed`, ruleStyle.getPropertyValue(prefixed), expectedValue);
    eq(`${prefixed}-rule-idl`, ruleStyle[idl], expectedValue);
    eq(`${prefixed}-rule-cssText`, ruleStyle.cssText, `${standard}: ${expectedValue};`);
    ruleStyle.removeProperty(standard);
  }
  return failures.length ? failures.slice(0, 20).join('|') : 'PASS';
})()
"#,
        )
        .expect("WebKit standard aliases should use PDB projection");

    assert_eq!(result, "PASS");
}
#[test]
fn css_style_declaration_webkit_animation_alias_uses_pdb_projection() {
    let mut vm = new_storage_test_vm("https://css-style-webkit-animation-pdb.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const failures = [];
  const eq = (label, actual, expected) => {
    if (actual !== expected) failures.push(`${label}:${actual}!=${expected}`);
  };
  const animationLonghands = [
    'animation-duration',
    'animation-timing-function',
    'animation-delay',
    'animation-iteration-count',
    'animation-direction',
    'animation-fill-mode',
    'animation-play-state',
    'animation-name',
    'animation-timeline',
    'animation-range-start',
    'animation-range-end'
  ];
  const names = style => Array.from({ length: style.length }, (_, index) => style.item(index));
  const hasAll = (label, style) => {
    const actual = names(style);
    for (const name of animationLonghands) {
      if (!actual.includes(name)) failures.push(`${label}:missing:${name}:${actual.join(',')}`);
    }
  };

  const value = 'fade 1s linear 2s 3 reverse both paused';
  const expected = '1s linear 2s 3 reverse both paused fade';
  const invalid = document.createElement('div').style;
  invalid.setProperty('-webkit-animation', 'banana ???');
  eq('invalid-supports', CSS.supports('-webkit-animation', 'banana ???'), false);
  eq('invalid-length', invalid.length, 0);

  const live = document.createElement('div').style;
  live.setProperty('-webkit-animation', value, 'important');
  eq('live-supports', CSS.supports('-webkit-animation', value), true);
  eq('live-length', live.length, 11);
  eq('live-item0', live.item(0), 'animation-duration');
  eq('live-animation', live.getPropertyValue('animation'), expected);
  eq('live-webkit-animation', live.getPropertyValue('-webkit-animation'), expected);
  eq('live-idl', live.webkitAnimation, expected);
  eq('live-priority', live.getPropertyPriority('-webkit-animation'), 'important');
  hasAll('live-names', live);
  eq('live-cssText', live.cssText, `animation: ${expected} !important;`);
  const removed = live.removeProperty('-webkit-animation');
  eq('live-removed', removed, expected);
  eq('live-after-length', live.length, 0);

  const sheet = new CSSStyleSheet();
  sheet.insertRule('div { -webkit-animation: fade 1s linear 2s 3 reverse both paused; }');
  const rule = sheet.cssRules[0];
  eq('rule-length', rule.style.length, 11);
  eq('rule-item0', rule.style.item(0), 'animation-duration');
  eq('rule-animation', rule.style.getPropertyValue('animation'), expected);
  eq('rule-webkit-animation', rule.style.getPropertyValue('-webkit-animation'), expected);
  eq('rule-idl', rule.style.webkitAnimation, expected);
  hasAll('rule-names', rule.style);
  eq('rule-cssText', rule.cssText, `div { animation: ${expected}; }`);
  const ruleRemoved = rule.style.removeProperty('-webkit-animation');
  eq('rule-removed', ruleRemoved, expected);
  eq('rule-after-length', rule.style.length, 0);
  eq('rule-after-cssText', rule.cssText, 'div { }');

  return failures.length ? failures.slice(0, 20).join('|') : 'PASS';
})()
"#,
        )
        .expect("-webkit-animation alias PDB projection should evaluate");

    assert_eq!(result, "PASS");
}
#[test]
fn css_style_declaration_webkit_aliases_match_css_supports_surface() {
    let mut vm = new_storage_test_vm("https://css-style-webkit-supports-surface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const style = document.createElement('div').style;
  const probes = [
    CSS.supports('-webkit-align-content', 'inherit'),
    '-webkit-align-content' in style,
    'WebkitAlignContent' in style,
    'webkitAlignContent' in style,
    CSS.supports('-webkit-background-clip', 'inherit'),
    '-webkit-background-clip' in style,
    'WebkitBackgroundClip' in style,
    'webkitBackgroundClip' in style,
    'WebKitBackgroundClip' in style
  ].join(',');
  style.WebkitAlignContent = 'center';
  const align = [
    style.getPropertyValue('-webkit-align-content'),
    style['-webkit-align-content'],
    style.WebkitAlignContent,
    style.webkitAlignContent
  ].join(',');
  return [probes, align].join('|');
})()
"#,
        )
        .expect("CSSStyleDeclaration webkit alias surface should match CSS.supports");

    assert_eq!(
        result,
        "true,true,true,true,true,true,true,true,true|center,center,center,center"
    );
}
#[test]
fn css_style_declaration_rejects_moz_user_select_compat_alias() {
    let mut vm = new_storage_test_vm("https://css-style-moz-user-select-unsupported.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const live = document.createElement('div').style;
  const sheet = new CSSStyleSheet();
  sheet.insertRule('div {}');
  const ruleStyle = sheet.cssRules[0].style;
  live.setProperty('-moz-user-select', 'none');
  ruleStyle.setProperty('-moz-user-select', 'none');
  return [
    CSS.supports('-moz-user-select', 'none'),
    '-moz-user-select' in live,
    live.getPropertyValue('-moz-user-select'),
    live.length,
    live.cssText,
    ruleStyle.getPropertyValue('-moz-user-select'),
    ruleStyle.length,
    ruleStyle.cssText
  ].join('|');
})()
"#,
        )
        .expect("-moz-user-select unsupported CSSOM surface should evaluate");

    assert_eq!(result, "false|false||0|||0|");
}

#[test]
fn cssom_rejects_invalid_outline_offsets_without_overwriting_a_declaration() {
    let mut vm = new_storage_html_test_vm("https://outline-offset.test/");
    let result = vm
        .eval(
            r#"(() => {
              const declaration = "outline-offset: 12px !important; color: red;";
              const attribute = document.createElement("div");
              attribute.setAttribute("style", declaration);
              const inline = document.createElement("div");
              inline.style.cssText = declaration;
              const detached = document.implementation.createHTMLDocument("").createElement("div");
              detached.style.cssText = declaration;
              const sheet = new CSSStyleSheet();
              sheet.replaceSync("div {" + declaration + "}");
              const rule = sheet.cssRules[0];
              const styles = [
                ["attribute", attribute.style], ["inline", inline.style],
                ["detached", detached.style], ["rule", rule.style],
              ];
              for (const [source, style] of styles) {
                const original = style.cssText;
                const count = style.length;
                for (const value of [
                  "calc(1px * pow(1))", "10%", "pow())", "hypot(1))", "1px]", "1px}",
                ]) {
                  if (CSS.supports("outline-offset", value)) return "supports " + value;
                  for (const priority of ["", "important"]) {
                    style.setProperty("outline-offset", value, priority);
                    if (style.cssText !== original || style.length !== count) {
                      return source + " replaced by " + value + " " + priority;
                    }
                  }
                }
                if (style.getPropertyValue("outline-offset") !== "12px" ||
                    style.getPropertyPriority("outline-offset") !== "important") {
                  return source + " lost initial declaration";
                }
              }
              return "ok";
            })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}
