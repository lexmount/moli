use super::*;

#[test]
fn typed_svg_stroke_numbers_preserve_specified_units_and_compute_as_lengths() {
    let mut vm = new_parsed_test_vm(
        "https://typed-svg-stroke.test/",
        "<!doctype html><svg><rect id=target></rect></svg>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const map = target.attributeStyleMap;
  const computed = target.computedStyleMap();
  for (const property of ['stroke-width', 'stroke-dashoffset', 'stroke-dasharray']) {
    const assert = (condition, message) => {
      if (!condition) throw new Error(property + ' ' + message);
    };
    const parsed = CSSStyleValue.parse(property, '3.125');
    assert(parsed.unit === 'number' && parsed.value === 3.125, 'parse user units');
    map.set(property, CSS.number(3.125));
    assert(map.get(property).equals(parsed), 'retain the typed number');
    assert(computed.get(property).equals(CSS.px(3.125)), 'compute to pixels');

    map.set(property, 'calc(4.5 - 1.375)');
    const calculation = map.get(property);
    assert(calculation instanceof CSSMathSum && calculation.to('number').value === 3.125,
           'reify the authored unitless calculation');
    assert(computed.get(property).equals(CSS.px(3.125)), 'compute the calculation');

    map.set(property, CSS.number(-2.5));
    const negative = map.get(property);
    const signed = property === 'stroke-dashoffset';
    assert(signed ? negative.equals(CSS.number(-2.5)) :
           negative instanceof CSSMathSum && negative.to('number').value === -2.5,
           'retain the specified negative number');
    assert(computed.get(property).equals(CSS.px(signed ? -2.5 : 0)),
           'apply the native computed range');

    target.style.setProperty(property, '2px');
    assert(map.get(property).equals(CSS.px(2)), 'replace declaration-owned metadata');
  }
  try {
    map.set('width', CSS.number(0));
  } catch (error) {
    if (error instanceof TypeError) return true;
    throw error;
  }
  throw new Error('ordinary CSS lengths should still reject a typed number');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn typed_color_objects_parse_serialize_and_validate_mutation() {
    let mut vm = new_parsed_test_vm("https://typed-colors.test/", "<!doctype html><body></body>");
    let result = vm
        .eval(
            r#"
(() => {
  function assert(ok, message) { if (!ok) throw new Error(message); }
  function throws(name, operation) {
    try { operation(); } catch (error) {
      assert(error.name === name, 'expected ' + name + ', got ' + error.name);
      return;
    }
    throw new Error('expected ' + name);
  }

  const r = new CSSMathSum(CSS.percent(10), CSS.percent(20));
  const rgb = new CSSRGB(r, 0.5, CSS.number(255), 0.25);
  assert(rgb instanceof CSSColorValue && rgb instanceof CSSStyleValue, 'color inheritance');
  assert(rgb.r === r && rgb.g.value === 50 && rgb.alpha.value === 25, 'RGB components');
  throws('SyntaxError', () => { rgb.r = CSS.px(1); });
  assert(rgb.r === r, 'invalid write preserves the component');
  const element = document.createElement('div');
  element.attributeStyleMap.set('color', rgb);
  assert(element.style.color !== '', 'typed color declaration');
  const missing = new CSSKeywordValue('none');
  rgb.r = missing;
  assert(rgb.r === missing && rgb.toString().startsWith('rgb(none'), 'missing component');

  const hsl = CSSColorValue.parse('hsl(195, 100%, 50%)');
  assert(hsl instanceof CSSHSL && hsl.h.unit === 'deg' && hsl.h.value === 195, 'HSL parsing');
  assert(CSSColorValue.parse('#00bfff').b.value === 255, 'RGB parsing');
  assert(CSSColorValue.parse('GrayText').value === 'graytext', 'system color keyword');
  throws('SyntaxError', () => CSSColorValue.parse('initial'));
  throws('TypeError', () => new CSSHSL(CSS.px(1), 0.5, 0.5));

  const color = CSSColorValue.parse('color(display-p3 0 0.5 1 / 0.25)');
  assert(color instanceof CSSColor && color.colorSpace.value === 'display-p3', 'predefined space');
  const channels = color.channels;
  assert(Array.isArray(channels) && channels.length === 3 && channels[1].value === 50, 'channels');
  throws('SyntaxError', () => channels.push(CSS.px(2)));
  assert(channels.length === 3 && !Reflect.set(channels, '5', 1), 'dense channels');
  assert(!Reflect.deleteProperty(channels, '0') && !Reflect.set(channels, 'length', 4), 'no holes');
  color.channels = [0.4, CSS.percent(50), 'none'];
  assert(color.channels === channels && channels[0].value === 40 && channels[2].value === 'none',
         'replace contents of the same array');
  Object.defineProperty(channels, '1', { value: 0.3 });
  assert(channels[1].value === 30 && CSSStyleValue.prototype.toString.call(color) ===
         'color(display-p3 40% 30% none / 25%)', 'native serialization after mutation');
  Object.defineProperty(channels, 'label', {
    get() { return this.marker; },
    set(value) { this.marker = value; },
  });
  const derived = Object.create(channels);
  derived.label = 'derived array';
  assert(derived.label === 'derived array' && channels.label === undefined,
         'ordinary property access preserves the receiver');
  return true;
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_color_missing_components_survive_style_serialization_and_mixing() {
    let mut vm = new_parsed_test_vm(
        "https://missing-color-components.test/",
        "<!doctype html><div id=target></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const computedMap = target.computedStyleMap();
  const equal = (actual, expected, label) => {
    if (actual !== expected) throw new Error(label + ': expected ' + expected + ', got ' + actual);
  };
  for (const [source, expected] of [
    ['rgb(255 none 0 / none)', 'color(srgb 1 none 0 / none)'],
    ['hsla(none 40% 50% / none)', 'hsl(none 40% 50% / none)'],
    ['hwb(120 none 50%)', 'hwb(120 none 50%)'],
  ]) {
    target.style.color = source;
    equal(target.style.color, expected, source + ' specified');
    equal(String(target.attributeStyleMap.get('color')), expected, source + ' attribute map');
    equal(computed.color, expected, source + ' computed');
    equal(String(computedMap.get('color')), expected, source + ' computed map');
  }
  target.style.color = 'color-mix(in hsl, hsl(none 40% 50%), hsl(none 40% 50%))';
  equal(computed.color, 'hsl(none 40% 50%)', 'mixed missing hue');
  target.style.color = 'hsl(120 100% 50%)';
  equal(computed.color, 'rgb(0, 255, 0)', 'fully specified HSL');
  return true;
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_relative_colors_preserve_missing_channel_references() {
    let mut vm = new_parsed_test_vm(
        "https://relative-color-components.test/",
        "<!doctype html><div id=target></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const computedMap = target.computedStyleMap();
  const cases = [
    ['rgb(from rgb(255 none 0 / none) r g b / alpha)', 'color(srgb 1 none 0 / none)'],
    ['hsl(from hsl(none 40% 50%) h s l)', 'hsl(none 40% 50%)'],
    ['hwb(from hwb(120 none 50%) h w b)', 'hwb(120 none 50%)'],
    ['alpha(from rgb(0 255 0 / none) / alpha)', 'color(srgb 0 1 0 / none)'],
    ['color(from color(display-p3 1 none 0 / none) display-p3 r g b / alpha)',
      'color(display-p3 1 none 0 / none)'],
    ['rgb(from rgb(255 none 0 / none) r calc(g + 255) b / calc(alpha + 0.25))',
      'color(srgb 1 1 0 / 0.25)'],
  ];
  for (const [source, expected] of cases) {
    target.style.color = '';
    target.style.color = source;
    for (const actual of [computed.color, String(computedMap.get('color'))]) {
      if (actual !== expected) throw new Error(source + ': expected ' + expected + ', got ' + actual);
    }
  }
  return true;
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_color_conversion_carries_missing_analogous_components() {
    let mut vm = new_parsed_test_vm(
        "https://analogous-color-components.test/",
        "<!doctype html><div id=target></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const computedMap = target.computedStyleMap();
  const cases = [
    ['hsl(from hwb(none 25% 25%) h s l)', 'hsl(none 50% 50%)'],
    ['hsl(from hwb(180 none none) h s l)', 'hsl(180 none none)'],
    ['lch(from lab(50 none none) l c h)', 'lch(50 none none)'],
    ['rgb(from color(display-p3 none 0 0) r g b)', 'color(srgb none 0 0)'],
    ['color(from color(display-p3 none none none / none) xyz-d65 x y z / alpha)',
      'color(xyz-d65 none none none / none)'],
    ['color(from lab(0 none 0) display-p3 r g b)', 'color(display-p3 0 0 0)'],
    ['color-mix(in hsl, hwb(180 none none))', 'hsl(180 none none)'],
    ['color-mix(in srgb, color(display-p3 none 0 0), color(srgb 0.5 0 0))',
      'color(srgb 0.5 0 0)'],
  ];
  for (const [source, expected] of cases) {
    target.style.color = '';
    target.style.color = source;
    for (const actual of [computed.color, String(computedMap.get('color'))]) {
      if (actual !== expected) throw new Error(source + ': expected ' + expected + ', got ' + actual);
    }
  }
  return true;
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_hsl_colors_round_trip_extended_components() {
    let mut vm = new_parsed_test_vm(
        "https://extended-hsl.test/",
        "<!doctype html><div id=target></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  for (const [source, expected] of [
    ['hsl(from lch(none 20 180) h s l)', 'hsl(339.803 266.585% none)'],
    ['color-mix(in hsl, oklch(0.2 0.2 none))', 'hsl(none 250.473% 8.44444%)'],
    ['hsl(120 150% 40% / none)', 'hsl(120 150% 40% / none)'],
    ['hsl(120 none 120%)', 'hsl(120 none 120%)'],
    ['hsl(120 none -15%)', 'hsl(120 none -15%)'],
    ['hsl(120 -20% none)', 'hsl(120 0% none)'],
    ['color(from hsl(0, 150%, 50%) srgb r g b)', 'color(srgb 1.25 -0.25 -0.25)'],
    ['color(from hsl(0 50% 125%) srgb r g b)', 'color(srgb 1.125 1.375 1.375)'],
  ]) {
    target.style.color = '';
    target.style.color = source;
    const resolved = computed.color;
    if (resolved !== expected) throw new Error(source + ' computed as ' + resolved);
    target.style.color = resolved;
    if (computed.color !== expected) throw new Error(resolved + ' reparsed as ' + computed.color);
  }
  return true;
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_color_conversion_sets_powerless_hues_to_missing() {
    let mut vm = new_parsed_test_vm(
        "https://powerless-color-hue.test/",
        "<!doctype html><div id=target></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const computedMap = target.computedStyleMap();
  const cases = [
    ['hsl(from hwb(180 100% 25%) h s l)', 'hsl(none 0% 80%)'],
    ['hsl(from hwb(180 49.999% 50%) h calc(s * 1000) l)', 'hsl(none 0% 49.999%)'],
    ['hsl(from hwb(180 49.998% 50%) h 100% 50%)', 'color(srgb 0 1 1)'],
    ['hsl(from color(srgb 0.000001 0.000007 0.000001) h s 50%)', 'hsl(none 0% 50%)'],
    ['hsl(from color(srgb 0.999995 0.999999 0.999995) h s 50%)', 'hsl(none 0% 50%)'],
    ['hsl(from color(srgb 0.000005 0.000025 0.000005) h 100% 50%)', 'color(srgb 0 1 0)'],
    ['hsl(from color(srgb 0.999975 0.999995 0.999975) h 100% 50%)', 'color(srgb 0 1 0)'],
    ['hsl(from hsl(180 0% 50%) h 100% l)', 'color(srgb 0 1 1)'],
    ['lch(from lab(50 0.0015 0) l calc(c * 1000) h)', 'lch(50 0 none)'],
    ['oklch(from oklab(0.5 0.000004 0) l calc(c * 1000) h)', 'oklch(0.5 0 none)'],
    ['color-mix(in hsl, hwb(180 100% 25%), hsl(0 100% 20%))', 'color(srgb 0.75 0.25 0.25)'],
    ['color-mix(in hsl, oklch(100% 0 0), blue)', 'color(srgb 0.625 0.625 0.875)'],
    ['hsl(from color(srgb -0.5 -0.1 -0.1) h 100% 50%)', 'color(srgb 1 0 0)'],
  ];
  for (const [source, expected] of cases) {
    target.style.color = '';
    target.style.color = source;
    for (const actual of [computed.color, String(computedMap.get('color'))]) {
      if (actual !== expected) throw new Error(source + ': expected ' + expected + ', got ' + actual);
    }
  }
  target.style.color = 'hsl(180 0.001% 50%)';
  for (const actual of [target.style.color, computed.color]) {
    if (actual !== 'rgb(127, 128, 128)') throw new Error('authored HSL rounded to ' + actual);
  }
  return true;
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_color_conversions_retain_low_chroma_precision() {
    let mut vm = new_parsed_test_vm(
        "https://low-chroma-color-conversion.test/",
        "<!doctype html><div id=target></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const computedMap = target.computedStyleMap();
  const cases = [
    ['lch(from hwb(180 49.9% 50%) l calc(c * 1000) h)', 'lch', [53.36673188, 105.15489315, 199.68771363]],
    ['oklch(from hwb(180 99.96% 0%) l calc(c * 1000) h)', 'oklch', [0.9999228, 0.10809394, 197.15662501]],
    ['oklch(from lch(20 0.01 180) l calc(c * 1000) h)', 'oklch', [0.31034162, 0.02954142, 179.50905119]],
    ['oklch(from color(display-p3 0.08626827 0.08598627 0.08606127) l c h)', 'oklch', [0.19996544, 0.00015056, 359.99644831]],
    ['color-mix(in oklch, lch(20 0.00151 180), oklch(0.11 0.33 0.44))', 'oklch', [0.21017217, 0.16500223, 89.97450216]],
  ];
  for (const [source, space, expected] of cases) {
    const tolerance = space === 'lch' ? [0.0001, 0.01, 0.01] : [0.00001, 0.0001, 0.01];
    target.style.color = '';
    target.style.color = source;
    for (const actual of [computed.color, String(computedMap.get('color'))]) {
      const channels = actual.slice(space.length + 1, -1).split(' ').map(Number);
      if (!actual.startsWith(space + '(') || !actual.endsWith(')') ||
          channels.length !== expected.length ||
          !channels.every((channel, i) => Math.abs(channel - expected[i]) < tolerance[i])) {
        throw new Error(source + ': unexpected computed color ' + actual);
      }
    }
  }
  return true;
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_color_calculations_preserve_extended_lab_lightness() {
    let mut vm = new_parsed_test_vm(
        "https://extended-lab-lightness.test/",
        "<!doctype html><div id=target></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const computedMap = target.computedStyleMap();
  const colors = source => {
    target.style.color = '';
    target.style.color = source;
    return [computed.color, String(computedMap.get('color'))];
  };
  for (const [source, space, expected] of [
    ['color-mix(in lch, oklch(0 0.2 0))', 'lch', [-0.00996014, 2.6503948, 1.20369565]],
    ['color-mix(in oklch, lch(0 20 180), oklch(0.11 0.33 0.44))', 'oklch', [0.02666949, 0.29706278, 87.85566456]],
    ['color-mix(in oklch, lch(0 20 180))', 'oklch', [-0.05666101, 0.26412556, 175.27132911]],
    ['color-mix(in lab, color(xyz-d65 1 1 1))', 'lab', [100.115438, 9.064489, 5.801761]],
    ['color-mix(in lab, color(xyz-d65 1 1 1), black)', 'lab', [50.057719, 4.532245, 2.900881]],
    ['color-mix(in oklab, color(srgb-linear 8 8 8))', 'oklab', [2, 0, 0]],
    ['lab(from color(xyz-d65 1 1 1) calc(l * 0.5) a b)', 'lab', [50.057719, 9.064489, 5.801761]],
  ]) {
    for (const actual of colors(source)) {
      const channels = actual.slice(space.length + 1, -1).split(' ').map(Number);
      if (!actual.startsWith(space + '(') || !actual.endsWith(')') ||
          channels.length !== expected.length ||
          !channels.every((channel, i) => Math.abs(channel - expected[i]) < 0.001)) {
        throw new Error(source + ': unexpected computed color ' + actual);
      }
    }
  }
  for (const [source, expected] of [
    ['lab(120 1 2)', 'lab(100 1 2)'],
    ['lch(-10 -2 3)', 'lch(0 0 3)'],
    ['lch(none -2 180 / none)', 'lch(none 0 180 / none)'],
    ['oklab(-0.2 0.1 0.2)', 'oklab(0 0.1 0.2)'],
    ['oklch(1.3 -0.15 270)', 'oklch(1 0 270)'],
    ['lab(from lab(55 2 3) 120 a b)', 'lab(100 2 3)'],
  ]) {
    for (const actual of colors(source)) {
      if (actual !== expected) throw new Error(source + ': unexpected computed color ' + actual);
    }
  }
  return true;
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_color_conversion_uses_rec2020_display_gamma() {
    let mut vm = new_parsed_test_vm(
        "https://rec2020-color-conversion.test/",
        "<!doctype html><div id=target></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const computedMap = target.computedStyleMap();
  const cases = [
    ['color(from color(rec2020 0.25 0.5 0.75) srgb r g b)', 'srgb', [-0.328686, 0.491201, 0.761852]],
    ['color(from color(srgb 0.25 0.5 0.75) rec2020 r g b)', 'rec2020', [0.420493, 0.518024, 0.741381]],
    ['color(from color(rec2020 -0.5 -0.5 -0.5) srgb r g b)', 'srgb', [-0.4725, -0.4725, -0.4725]],
    ['color(from color(srgb-linear -1 -1 4) rec2020 r g b)', 'rec2020', [-0.903305, -0.975924, 1.680942]],
  ];
  for (const [source, expectedSpace, expectedChannels] of cases) {
    target.style.color = '';
    target.style.color = source;
    for (const actual of [computed.color, String(computedMap.get('color'))]) {
      const [space, ...channels] = actual.slice(6, -1).split(' ');
      if (!actual.startsWith('color(') || !actual.endsWith(')') || space !== expectedSpace ||
          channels.length !== expectedChannels.length ||
          !channels.every((channel, i) => Math.abs(Number(channel) - expectedChannels[i]) < 0.00001)) {
        throw new Error(source + ': unexpected computed color ' + actual);
      }
    }
  }
  return true;
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_hwb_preserves_extended_whiteness_and_blackness() {
    let mut vm = new_parsed_test_vm(
        "https://extended-hwb.test/",
        "<!doctype html><div id=target></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const computedMap = target.computedStyleMap();
  const cases = [
    ['hwb(180 200% 100%)', 'rgb(170, 170, 170)'],
    ['hwb(180 100% 200%)', 'rgb(85, 85, 85)'],
    ['hwb(180 calc(100% + 50%) 50 / 0.5)', 'rgba(191, 191, 191, 0.5)'],
    ['hwb(180 200% none)', 'hwb(180 200% none)'],
    ['hwb(180 calc(infinity) 20%)', 'rgb(255, 255, 255)'],
    ['color(from hwb(180 -20% 20%) srgb r g b)', 'color(srgb -0.2 0.8 0.8)'],
    ['color(from hwb(180 20% -20%) srgb r g b)', 'color(srgb 0.2 1.2 1.2)'],
    ['hsl(from hwb(180 200% 100%) h s l)', 'hsl(none 0% 66.6667%)'],
  ];
  for (const [source, expected] of cases) {
    target.style.color = '';
    target.style.color = source;
    for (const actual of [computed.color, String(computedMap.get('color'))]) {
      if (actual !== expected) throw new Error(source + ': expected ' + expected + ', got ' + actual);
    }
  }
  return true;
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_color_normalizes_non_finite_computed_lch_hues() {
    let mut vm = new_parsed_test_vm(
        "https://computed-lch-hue.test/",
        "<!doctype html><div id=target></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const computedMap = target.computedStyleMap();
  const cases = [
    ['lch(50 10 calc(infinity))', 'lch(50 10 0)'],
    ['lch(50 10 calc(-infinity))', 'lch(50 10 0)'],
    ['lch(50 10 calc(NaN))', 'lch(50 10 0)'],
    ['lch(50 10 calc(0 / 0))', 'lch(50 10 0)'],
    ['oklch(0.5 0.1 calc(infinity))', 'oklch(0.5 0.1 0)'],
    ['oklch(0.5 0.1 calc(-infinity))', 'oklch(0.5 0.1 0)'],
    ['oklch(0.5 0.1 calc(NaN))', 'oklch(0.5 0.1 0)'],
    ['oklch(0.5 0.1 calc(0 / 0))', 'oklch(0.5 0.1 0)'],
    ['lch(50 10 none)', 'lch(50 10 none)'],
    ['oklch(0.5 0.1 none)', 'oklch(0.5 0.1 none)'],
    ['lch(50 10 -30deg)', 'lch(50 10 330)'],
    ['oklch(0.5 0.1 390deg)', 'oklch(0.5 0.1 30)'],
    ['lch(from red 50 10 calc(NaN))', 'lch(50 10 0)'],
    ['oklch(from currentcolor 0.5 0.1 calc(infinity))', 'oklch(0.5 0.1 0)'],
    ['lch(from lch(50 10 calc(infinity)) l c calc(h + 120))', 'lch(50 10 120)'],
  ];
  for (const [source, expected] of cases) {
    target.style.color = '';
    target.style.color = source;
    for (const actual of [computed.color, String(computedMap.get('color'))]) {
      if (actual !== expected) throw new Error(source + ': expected ' + expected + ', got ' + actual);
    }
  }
  target.style.color = 'lch(50 10 calc(0 / 0))';
  if (target.style.color !== 'lch(50 10 calc(NaN))') {
    throw new Error('Specified hue serialized as ' + target.style.color);
  }
  return true;
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_color_specified_math_preserves_absolute_expressions() {
    let mut vm = new_parsed_test_vm(
        "https://specified-color-math.test/",
        "<!doctype html><div id=target style='font-size:20px'></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const computed = getComputedStyle(target);
  const computedMap = target.computedStyleMap();
  const cases = [
    ['color(display-p3 calc(20% + 30%) 25% 0.75 / calc(50% * 3))',
      'color(display-p3 calc(50%) 0.25 0.75 / calc(150%))', 'color(display-p3 0.5 0.25 0.75)'],
    ['color(srgb calc(NaN) 0 0)', 'color(srgb calc(NaN) 0 0)', 'color(srgb 0 0 0)'],
    ['lab(200 calc(50%) 0.5 / 25%)', 'lab(100 calc(50%) 0.5 / 0.25)', 'lab(100 62.5 0.5 / 0.25)'],
    ['lab(calc(0 / 0) 0 0)', 'lab(calc(NaN) 0 0)', 'lab(0 0 0)'],
    ['lch(50 10 calc(-infinity))', 'lch(50 10 calc(-infinity))', 'lch(50 10 0)'],
    ['oklab(calc(50%) 0.2 none / calc(1))', 'oklab(calc(50%) 0.2 none / calc(1))', 'oklab(0.5 0.2 none)'],
    ['oklch(calc(0.5 + (sign(1em - 10px) * 0.1)) 0.3 50deg / 50%)',
      'oklch(calc(0.5 + (0.1 * sign(1em - 10px))) 0.3 50 / 0.5)', 'oklch(0.6 0.3 50 / 0.5)'],
  ];
  for (const [source, specified, resolved] of cases) {
    target.style.color = '';
    target.style.color = source;
    if (target.style.color !== specified) {
      throw new Error(source + ': expected specified ' + specified + ', got ' + target.style.color);
    }
    for (const actual of [computed.color, String(computedMap.get('color'))]) {
      if (actual !== resolved) throw new Error(source + ': expected computed ' + resolved + ', got ' + actual);
    }
  }
  return true;
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_math_style_api_uses_stylo_parser_and_serialization() {
    let mut vm = new_storage_test_vm("https://css-math-style-api.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.createElement('div');
  (document.body || document.documentElement || document).appendChild(target);
  const style = target.style;

  const supports = [
    CSS.supports('width', 'calc(10px + 1vmin + 10%)'),
    CSS.supports('width', 'calc(7px * up)'),
    CSS.supports('margin-top', 'clamp(1px,2px,3px)'),
    CSS.supports('transform', 'rotate(calc((0.25turn error)))'),
    CSS.supports('tab-size', 'calc(2 * 3)')
  ].join(',');

  style.width = 'calc(7px * up)';
  const invalidWidth = style.width;
  style.width = 'calc(10px + 1vmin + 10%)';
  const validWidth = style.width;
  style.marginTop = 'clamp(1px,2px,3px)';
  const marginTop = style.marginTop;
  style.border = 'calc(calc(10px)) solid pink';
  const border = style.border;
  const borderColor = style.borderColor;
  const borderStyle = style.borderStyle;
  const borderWidthFromBorder = style.borderWidth;
  style.borderTop = 'calc(calc(11px)) solid pink';
  const borderTop = style.borderTop;
  style.borderWidth = 'calc(calc(12px))';
  const borderWidth = style.borderWidth;

  target.setAttribute('style', 'width: calc(7px * up); margin-top: clamp(1px,2px,3px); tab-size: calc(2 * 3);');
  const inlineValues = [
    target.style.width,
    target.style.marginTop,
    target.style.tabSize,
    getComputedStyle(target).tabSize
  ].join(',');

  return [supports, invalidWidth, validWidth, marginTop, border, borderColor, borderStyle, borderWidthFromBorder, borderTop, borderWidth, inlineValues].join('|');
})()
"#,
        )
        .expect("CSS math style API probe should evaluate");

    assert_eq!(
        result,
        "true,false,true,false,true||calc(10% + 10px + 1vmin)|calc(2px)|calc(10px) solid pink|pink|solid|calc(10px)|calc(11px) solid pink|calc(12px)|,calc(2px),calc(6),6"
    );
}
#[test]
fn css_style_border_side_idl_setter_preserves_css_math_shorthand() {
    let mut vm = new_storage_test_vm("https://css-border-side-idl-math.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const style = document.createElement('div').style;
  style.borderTop = 'calc(calc(11px)) solid pink';
  const direct = [
    style.length,
    style.item(0),
    style.item(1),
    style.item(2),
    style.borderTop,
    style.getPropertyValue('border-top'),
    style.cssText
  ].join('|');
  style.cssText = '';
  style.border = 'calc(calc(10px)) solid pink';
  void style.borderColor;
  void style.borderStyle;
  void style.borderWidth;
  style.borderTop = 'calc(calc(11px)) solid pink';
  const afterBorder = [
    style.length,
    style.item(0),
    style.item(1),
    style.borderTop,
    style.getPropertyValue('border-top'),
    style.cssText
  ].join('|');
  return [direct, afterBorder].join('/');
})()
"#,
        )
        .expect("border side CSS math IDL setter should evaluate");

    assert_eq!(
        result,
        "3|border-top-width|border-top-style|border-top-color|calc(11px) solid pink|calc(11px) solid pink|border-top: calc(11px) solid pink;/17|border-top-width|border-top-style|calc(11px) solid pink|calc(11px) solid pink|border-width: calc(11px) calc(10px) calc(10px); border-style: solid; border-color: pink; border-image: none;"
    );
}
#[test]
fn css_math_computed_values_resolve_known_percentage_basis() {
    let mut vm = new_storage_test_vm("https://css-math-computed-basis.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const head = document.head || root.appendChild(document.createElement('head'));
  const body = document.body || root.appendChild(document.createElement('body'));
  const parent = document.createElement('div');
  parent.style.cssText = 'width: 100px; height: 570px;';
  const target = document.createElement('div');
  target.style.fontSize = '16px';
  parent.appendChild(target);
  body.appendChild(parent);

  target.style.backgroundPosition = 'calc(100% - 100% + 20em)';
  const backgroundPosition = getComputedStyle(target).backgroundPosition;
  target.style.height = 'calc(60% - 50% + 3em)';
  const height = getComputedStyle(target).height;
  target.style.marginLeft = 'min(20px, 10%)';
  const marginLeft = getComputedStyle(target).marginLeft;
  target.style.width = 'max((min(10%, 30px) + 10px) * 2 + 10px, 5em + 5%)';
  const width = getComputedStyle(target).width;
  target.style.marginLeft = 'min(1cm)';
  const minCm = getComputedStyle(target).marginLeft;
  target.style.marginLeft = '1cm';
  const cm = getComputedStyle(target).marginLeft;
  const absoluteLengthEquivalent = String(minCm === cm);

  root.style.fontSize = '30px';
  const remParent = document.createElement('div');
  remParent.style.width = '520px';
  const remTarget = document.createElement('div');
  remParent.appendChild(remTarget);
  body.appendChild(remParent);
  remTarget.style.width = 'calc(5% + 4rem)';
  const remWidth = getComputedStyle(remTarget).width;

  return [backgroundPosition, height, marginLeft, width, absoluteLengthEquivalent, remWidth].join('|');
})()
"#,
        )
        .expect("CSS math computed basis probe should evaluate");

    assert_eq!(result, "calc(0% + 320px) 50%|105px|10px|85px|true|146px");
}
#[test]
fn css_math_length_surface_and_steps_integer_syntax_match_css_values() {
    let mut vm = new_storage_test_vm("https://css-math-length-steps.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.createElement('div');
  (document.body || document.documentElement || document).appendChild(target);
  target.style.letterSpacing = 'clamp(10px, 20px, 30px)';
  const computed = getComputedStyle(target);

  const timing = document.createElement('div').style;
  timing.animationTimingFunction = 'steps(10)';
  const initial = timing.animationTimingFunction;
  timing.animationTimingFunction = 'steps(1e1)';
  const bareExponent = timing.animationTimingFunction;
  timing.animationTimingFunction = 'steps(calc(1e1))';
  const calcExponent = timing.animationTimingFunction;

  return [
    'letter-spacing' in computed,
    CSS.supports('letter-spacing', 'clamp(10px, 20px, 30px)'),
    computed.letterSpacing,
    CSS.supports('animation-timing-function', 'steps(1e1)'),
    CSS.supports('animation-timing-function', 'steps(calc(1e1))'),
    initial,
    bareExponent,
    calcExponent
  ].join('|');
})()
"#,
        )
        .expect("CSS math letter-spacing and steps integer syntax probe should evaluate");

    assert_eq!(
        result,
        "true|true|20px|false|true|steps(10)|steps(10)|steps(calc(10))"
    );
}
#[test]
fn css_math_individual_transform_properties_use_stylo() {
    let mut vm = new_storage_test_vm("https://css-math-individual-transform.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.createElement('div');
  (document.body || document.documentElement || document).appendChild(target);
  target.style.scale = 'min(0.2, max(0.1, 0.15))';
  target.style.rotate = 'min(1deg, 2deg)';
  const computed = getComputedStyle(target);
  return [
    'scale' in computed,
    'rotate' in computed,
    CSS.supports('scale', 'min(0.2, max(0.1, 0.15))'),
    CSS.supports('rotate', 'min(1deg, 2deg)'),
    computed.scale,
    computed.rotate
  ].join('|');
})()
"#,
        )
        .expect("CSS math individual transform probe should evaluate");

    assert_eq!(result, "true|true|true|true|0.15|1deg");
}
