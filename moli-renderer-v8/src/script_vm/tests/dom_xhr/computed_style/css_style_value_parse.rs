use super::*;

#[test]
fn css_style_value_parse_validates_property_grammar_and_preserves_native_realms() {
    let mut vm = new_parsed_test_vm(
        "https://css-style-value.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_style_value_parse.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_style_value_parse_reifies_unparsed_shorthands_and_empty_fallbacks() {
    let mut vm = new_storage_test_vm("https://css-style-value-variables.test/");
    assert_eq!(
        vm.eval(include_str!("css_style_value_variables.js"))
            .unwrap(),
        "true"
    );
}

#[test]
fn css_style_value_parse_preserves_mixed_items_and_relative_transform_units() {
    let mut vm = new_storage_test_vm("https://typed-parse-items.test/");
    let result = vm.eval(r#"(() => {
        const layers = CSSStyleValue.parseAll('background-size', '23% auto, 2px 4px, contain, 3.14px');
        if (layers.length !== 4 || layers[0].unit !== 'percent' || layers[0].value !== 23 ||
            layers[1].constructor !== CSSStyleValue || String(layers[1]) !== '2px 4px' ||
            layers[2].value !== 'contain' || layers[3].value !== 3.14) return 'layers ' + layers;
        const images = CSSStyleValue.parseAll('background-image', 'url("a,b"),linear-gradient(red, blue), none');
        if (images.length !== 3 || !(images[0] instanceof CSSImageValue) ||
            String(images[0]) !== 'url("a,b")' || images[1].constructor !== CSSImageValue ||
            images[2].value !== 'none') return 'images ' + images;
        const t = CSSStyleValue.parse('transform', 'translateX(2em) scale(3)');
        if (!(t instanceof CSSTransformValue) || t.length !== 2 || t[0].x.unit !== 'em' ||
            t[1].x.value !== 3) return 'transform ' + t;
        if (CSSStyleValue.parse('all', 'inherit').value !== 'inherit') return 'all';
        if (!(CSSStyleValue.parse('width', 'calc(50% + 3px)') instanceof CSSMathSum)) return 'calc';
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn typed_om_preserves_object_operands_and_folds_property_text() {
    let mut vm = new_parsed_test_vm(
        "https://typed-om-operands.test/",
        "<!doctype html><style>div {}</style><body><div id=target></div>",
    );
    let result = vm.eval(r#"(() => {
        const rule = document.styleSheets[0].cssRules[0];
        for (const [style, map] of [[target.style, target.attributeStyleMap], [rule.style, rule.styleMap]]) {
            const first = CSS.px(1);
            map.set('width', new CSSMathSum(first, CSS.px(2)));
            first.value = 9;
            const sum = map.get('width');
            if (!(sum instanceof CSSMathSum) || sum.values.length !== 2 ||
                sum.values[0].value !== 1 || sum.values[1].value !== 2 ||
                style.width !== 'calc(3px)') return 'sum ' + sum + ' / ' + style.width;
            map.set('width', 'calc(1px + 2px)');
            const folded = map.get('width');
            if (!(folded instanceof CSSUnitValue) || folded.value !== 3 ||
                folded.unit !== 'px' || style.width !== 'calc(3px)') return 'text ' + folded;
            map.set('width', new CSSMathSum(CSS.px(2), CSS.px(1)));
            if (String(map.get('width')) !== 'calc(2px + 1px)') return 'replaced sum';
            style.width = 'calc(1px + 2px)';
            if (map.get('width').value !== 3) return 'CSSOM replacement';
            for (const zero of [-0, 0, -0, 0]) {
                map.set('width', CSS.px(zero));
                if (!Object.is(map.get('width').value, zero)) return 'zero sign';
            }
            map.set('z-index', new CSSMathSum(2, 1));
            if (String(map.get('z-index')) !== 'calc(2 + 1)') return 'integer sum';
            map.set('order', new CSSMathSum(2));
            if (map.get('order').value !== 2) return 'single integer';
            map.set('order', CSS.number(2.1));
            if (map.get('order').values[0].value !== 2.1) return 'deferred integer';
            const shared = CSS.s(1.25);
            map.set('transition-duration', 'calc(1s + 2s)', new CSSMathSum(shared, shared));
            map.append('transition-duration', CSS.s(1.234567890123));
            try { map.append('transition-duration', CSS.s(2), CSS.px(1)); return 'accepted length'; }
            catch (error) { if (!(error instanceof TypeError)) throw error; }
            const items = map.getAll('transition-duration');
            if (items.length !== 3 || items[0].value !== 3 || items[2].value !== 1.234567890123 ||
                !(items[1] instanceof CSSMathSum) || items[1].values.length !== 2 ||
                items[1].values[0] !== items[1].values[1]) return 'list ' + items;
        }
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn typed_om_preserves_nonzero_specified_values_below_float_range() {
    let mut vm = new_parsed_test_vm(
        "https://typed-om-underflow.test/",
        "<!doctype html><body><div id=target></div>",
    );
    let result = vm
        .eval(
            r#"(() => {
        const map = target.attributeStyleMap;
        const style = target.style;
        for (const value of ['1e-60px', CSS.px(1e-60)]) {
            map.set('width', value);
            if (map.get('width').value !== 1e-60 || style.width !== '1e-60px' ||
                style.cssText !== 'width: 1e-60px;') return 'positive ' + style.cssText;
            style.width = '0px';
            if (map.get('width').value !== 0 || style.width !== '0px') return 'reset';
        }
        map.set('width', CSS.px(-1e-60));
        try { map.set('width', '-1e-60px'); return 'accepted negative text'; }
        catch (error) { if (!(error instanceof TypeError)) throw error; }
        if (style.width !== 'calc(-1e-60px)' || map.get('width').values[0].value !== -1e-60 ||
            target.computedStyleMap().get('width').value !== 0) return 'deferred ' + style.width;
        return 'ok';
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn css_image_values_survive_frame_removal_and_write_as_native_layers() {
    let mut vm = new_parsed_test_vm(
        "https://typed-images.test/",
        "<!doctype html><body><iframe></iframe><div id=target></div></body>",
    );
    let result = vm
        .eval(
            r#"(() => {
        const [image, gradient] = frames[0].CSSStyleValue.parseAll(
            'background-image', 'url("a,b.png"), linear-gradient(red, blue)');
        if (!(image instanceof frames[0].CSSImageValue)) return 'realm';
        document.querySelector('iframe').remove();
        if (String(image) !== 'url("a,b.png")') return 'detached image';
        image[Symbol.toPrimitive] = gradient.toString = () => { throw new Error('coerced'); };
        const map = target.attributeStyleMap;
        map.set('background-image', image);
        map.append('background-image', gradient);
        const layers = map.getAll('background-image');
        if (layers.length !== 2 || String(layers[0]) !== 'url("a,b.png")' ||
            !String(layers[1]).startsWith('linear-gradient(')) return 'layers ' + layers;
        const computed = target.computedStyleMap().get('background-image');
        if (!(computed instanceof CSSImageValue)) return 'computed image';
        map.set('list-style-image', computed);
        if (String(map.get('list-style-image')) !== String(computed)) return 'computed URL';
        for (const name of ['width', 'background', '--image']) {
            try { map.set(name, image); return 'accepted ' + name; }
            catch (error) { if (!(error instanceof TypeError)) throw error; }
        }
        try { map.set('background-image', image, CSS.px(1)); return 'accepted invalid layer'; }
        catch (error) { if (!(error instanceof TypeError)) throw error; }
        if (map.getAll('background-image').length !== 2) return 'partial write';
        return 'ok';
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn css_image_values_rebase_specified_urls_and_snapshot_computed_images() {
    let mut vm = new_parsed_test_vm(
        "https://typed-images.test/",
        "<!doctype html><base href='https://assets.test/one/'><body><div id=target></div>",
    );
    let result = vm.eval(r#"(() => {
        const name = 'background-image';
        const inline = target.attributeStyleMap;
        const computed = target.computedStyleMap();
        const base = document.querySelector('base');
        const parsed = CSSStyleValue.parse(name, 'image-set("a b.png" 1x, url(../hi.png) 2x)');
        inline.set(name, parsed);
        const specified = inline.get(name);
        const resolved = computed.get(name);
        const first = String(resolved);
        if (!first.includes('https://assets.test/one/a%20b.png') ||
            !first.includes('https://assets.test/hi.png')) return 'first ' + first;
        base.href = 'https://assets.test/two/';
        inline.set(name, specified);
        if (!String(computed.get(name)).includes('https://assets.test/two/a%20b.png'))
            return 'relative ' + computed.get(name);
        inline.set(name, resolved);
        if (String(computed.get(name)) !== first) return 'absolute ' + computed.get(name);

        CSS.registerProperty({name:'--icon', syntax:'<image>', inherits:false, initialValue:'url(https://assets.test/i)'});
        target.style.setProperty('--icon', 'url("icon.svg#badge")');
        const icon = computed.get('--icon');
        if (!(icon instanceof CSSImageValue)) return 'registered image';
        base.href = 'https://assets.test/three/';
        inline.set(name, icon);
        if (String(computed.get(name)) !== 'url("https://assets.test/two/icon.svg#badge")')
            return 'registered URL ' + computed.get(name);

        target.style.fontSize = '10px';
        target.style.setProperty('--stop', '1.25em');
        const unparsed = CSSStyleValue.parse(name,
            'linear-gradient(.25turn, red var(--stop), blue calc(100% - 2px))');
        if (!(unparsed instanceof CSSUnparsedValue)) return 'variable';
        inline.set(name, unparsed);
        const gradient = computed.get(name);
        if (!(gradient instanceof CSSImageValue) || !String(gradient).includes('12.5px') ||
            !String(gradient).includes('calc(100% - 2px)')) return 'gradient ' + gradient;
        target.style.fontSize = '20px';
        if (!String(computed.get(name)).includes('25px')) return 'live variable';
        inline.set(name, gradient);
        target.style.setProperty('--stop', '4px');
        if (String(computed.get(name)) !== String(gradient)) return 'snapshot ' + computed.get(name);
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn css_numeric_parse_uses_stylo_dimension_algebra_and_the_callee_realm() {
    let mut vm = new_parsed_test_vm(
        "https://typed-numeric-parse.test/",
        "<!doctype html><body><iframe></iframe>",
    );
    let result = vm.eval(r#"(() => {
        const parse = CSSNumericValue.parse;
        if (parse.length !== 1 || parse.call(null, '0.12345678912345678px').value !== 0.12345678912345678)
            return 'precision';
        for (const unit of ['px','em','rad','s','Hz','kHz','fr','dpi','x']) {
            const v = parse('2.71828' + unit);
            if (!(v instanceof CSSUnitValue) || v.unit !== unit.toLowerCase() || v.value !== 2.71828) return unit;
        }
        for (const text of ['', '1s 2s', '10unknown', '1number', '1percent', 'calc(1px + 1deg)', 'min(1fr, 1Hz)', 'var(--v)']) {
            try { parse(text); return 'accepted ' + text; }
            catch(e) { if (e.name !== 'SyntaxError') throw e; }
        }
        const n = parse('calc(1 + 2)');
        if (!(n instanceof CSSMathSum) || String(n) !== 'calc(3)') return 'numeric ' + n;
        const mixed = parse('calc(25% + 2px)');
        if (mixed.type().percentHint !== 'length' || mixed.values.length !== 2) return 'percentages';
        if (parse('calc(1kHz + 2Hz)').to('hz').value !== 1002) return 'frequency arithmetic';
        if (parse('calc(2fr * 3)').to('fr').value !== 6) return 'flex arithmetic';
        if (parse('min(2fr, 1fr)').to('fr').value !== 1) return 'minimum';
        if (parse('max(1kHz, 2Hz)').to('hz').value !== 1000) return 'maximum';
        if (parse('clamp(1Hz, 2Hz, 3Hz)').to('hz').value !== 2) return 'clamp';
        if (parse('calc(2px * 3s)').type().time !== 1) return 'products';
        if (parse('calc(1s + 2ms)').type().time !== 1) return 'time';
        if (parse('calc(1dpi + 2dppx)').type().resolution !== 1) return 'resolution';
        if (!(parse('clamp(1px, 50%, 3px)') instanceof CSSMathClamp)) return 'clamp';
        const child = frames[0];
        if (!(child.CSSNumericValue.parse('20%') instanceof child.CSSUnitValue)) return 'realm';
        try { child.CSSNumericValue.parse('invalid'); return 'invalid'; }
        catch (e) { if (!(e instanceof child.DOMException)) throw e; }
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn css_style_value_parse_and_maps_distinguish_keywords_from_compound_values() {
    let mut vm = new_parsed_test_vm("https://typed-keywords.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"(() => {
        const body = document.body;
        const computed = body.computedStyleMap();
        const inline = body.attributeStyleMap;
        const defaults = {
            'grid-row-start': 'auto', 'grid-row-end': 'auto',
            'grid-column-start': 'auto', 'grid-column-end': 'auto',
            'paint-order': 'normal', 'position-area': 'none',
            'view-transition-name': 'none', 'text-overflow': 'clip',
        };
        for (const [name, keyword] of Object.entries(defaults)) {
            const value = computed.get(name);
            if (!(value instanceof CSSKeywordValue) || value.value !== keyword)
                return 'default ' + name + ' ' + value;
        }
        for (const [name, css, keyword] of [
            ...Object.entries(defaults).map(([name, value]) => [name, value, value]),
            ['grid-row-end', 'a\\ b', 'a b'],
            ['view-transition-name', 'card', 'card'],
            ['text-overflow', 'ellipsis', 'ellipsis'],
            ['position-area', 'span-all', 'span-all'],
            ['grid-column-start', 'span foo'],
            ['grid-row-start', '2'],
            ['paint-order', 'fill', 'fill'],
            ['paint-order', 'fill stroke'],
            ['position-area', 'top left'],
        ]) {
            body.style.setProperty(name, css);
            const values = [CSSStyleValue.parse(name, css), inline.get(name), computed.get(name)];
            for (const [index, value] of values.entries()) {
                if (keyword === undefined ? value?.constructor !== CSSStyleValue :
                    !(value instanceof CSSKeywordValue) || value.value !== keyword)
                    return [name, css, index, value?.constructor.name, value].join(' ');
            }
        }
        body.style.setProperty('position-area', 'start span-all');
        const specified = inline.get('position-area');
        const area = computed.get('position-area');
        if (specified?.constructor !== CSSStyleValue || String(specified) !== 'start span-all' ||
            !(area instanceof CSSKeywordValue) || area.value !== 'block-start')
            return 'position-area ' + specified + ' / ' + area;
        return 'ok';
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn typed_om_scalar_variants_and_computed_ranges_share_the_native_grammar() {
    let mut vm = new_parsed_test_vm(
        "https://typed-om-grammar.test/",
        "<!doctype html><body><div></div><div id=target></div></body>",
    );
    let result = vm.eval(r#"(() => {
        const specified = target.attributeStyleMap;
        const computed = target.computedStyleMap();
        const css = getComputedStyle(target);
        specified.set('animation-timeline', '--track, scroll(), none');
        for (const items of [
            CSSStyleValue.parseAll('animation-timeline', '--track, scroll(), none'),
            specified.getAll('animation-timeline'), computed.getAll('animation-timeline')
        ]) {
            if (items.length !== 3 || !(items[0] instanceof CSSKeywordValue) ||
                items[0].value !== '--track' || items[1].constructor !== CSSStyleValue ||
                items[2].value !== 'none') return 'timeline ' + items;
        }
        specified.set('position-anchor', new CSSKeywordValue('--anchor name'));
        if (computed.get('position-anchor').value !== '--anchor name') return 'anchor';
        for (const [text, value] of [['none', 100], ['25%', 25], ['calc(-25%)', 0],
                                    ['calc(10% * sibling-index())', 20]]) {
            specified.set('text-size-adjust', text);
            const item = computed.get('text-size-adjust');
            if (!(item instanceof CSSUnitValue) || item.unit !== 'percent' || item.value !== value ||
                css.getPropertyValue('text-size-adjust') !== value + '%')
                return text + ' computed ' + item + ' / ' + css.getPropertyValue('text-size-adjust');
            if (text === 'none' && specified.get('text-size-adjust').value !== 'none')
                return 'declared none';
        }
        specified.set('bookmark-level', 'calc(1.5)');
        try { specified.set('bookmark-level', '1.5'); return 'accepted fractional level'; }
        catch (error) { if (!(error instanceof TypeError)) throw error; }
        const declared = specified.get('bookmark-level');
        const level = computed.get('bookmark-level');
        if (!(declared instanceof CSSUnitValue) || declared.value !== 1.5 || declared.unit !== 'number' ||
            target.style.getPropertyValue('bookmark-level') !== 'calc(1.5)' ||
            !(level instanceof CSSUnitValue) || level.value !== 2 || level.unit !== 'number')
            return 'level ' + declared + ' / ' + level;
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn css_numeric_parse_handles_wide_expressions_and_recovers_after_excessive_nesting() {
    let mut vm = new_storage_test_vm("https://css-numeric-parse-limits.test/");
    let result = vm
        .eval(
            r#"(() => {
        const px = s => CSSNumericValue.parse(s).to("px").value;
        const nested = n => "calc(".repeat(n) + "1px" + ")".repeat(n);
        const results = [px(nested(64))];
        try {
            px(nested(2000));
            return "unexpectedly accepted excessive nesting";
        } catch (e) {
            results.push(e.name);
        }
        const terms = Array(40000).fill("1px");
        results.push(px("calc(" + terms.join(" + ") + ")"));
        results.push(px("min(" + terms.join(",") + ")"));
        results.push(px("calc(1px + 2px)"));
        return results.join("|");
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "1|SyntaxError|40000|1|3");
}

#[test]
fn css_generated_images_reify_native_lists_computed_values_and_typed_writes() {
    let mut vm = new_parsed_test_vm(
        "https://css-generated-images.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_generated_images.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_image_values_reify_native_urls_and_preserve_brands_realms_and_writes() {
    let mut vm = new_parsed_test_vm(
        "https://css-image-values.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_image_values.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_all_keywords_preserve_native_realms_and_property_independent_values() {
    let mut vm = new_parsed_test_vm(
        "https://css-all-keywords.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_all_keywords.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_style_value_parse_reifies_declared_math_with_native_brands_and_realms() {
    let mut vm = new_parsed_test_vm(
        "https://css-declared-math.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_declared_math.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_declared_math_keeps_calculations_until_computed_value_resolution() {
    let mut vm = new_parsed_test_vm(
        "https://css-declared-math-ranges.test/",
        "<!doctype html><body><div id=target></div>",
    );
    assert_eq!(vm.eval(r#"(() => {
        const check = (ok, label) => { if (!ok) throw new Error(label); };
        const scalar = (value, expected, unit) => {
            check(value instanceof CSSMathSum && value.values.length === 1, 'declared calculation wrapper');
            check(value.values[0] instanceof CSSUnitValue, 'native scalar');
            check(value.values[0].unit === unit && value.values[0].value === expected, 'scalar magnitude and unit');
        };
        for (const [property, text, expected, unit] of [
            ['width', 'calc(1in + 2px)', 98, 'px'],
            ['width', 'calc(16777217px + 2px)', 16777219, 'px'],
            ['width', 'calc(-3.14%)', -3.14, 'percent'],
            ['width', 'min(1px, 2px)', 1, 'px'],
            ['width', 'round(3.3px, 1px)', 3, 'px'],
            ['opacity', 'calc(0% + 0%)', 0, 'percent'],
            ['z-index', 'calc(3.14)', 3.14, 'number'],
        ]) scalar(CSSStyleValue.parse(property, text), expected, unit);
        const list = CSSStyleValue.parseAll('transition-duration', 'calc(0.1234567890123456s + 1s), 2s, min(3.123456789012345s, 5s)');
        check(list.length === 3, 'property controls list cardinality');
        scalar(list[0], 1.1234567890123457, 's');
        check(list[1] instanceof CSSUnitValue && list[1].value === 2, 'second item');
        scalar(list[2], 3.123456789012345, 's');
        const element = document.getElementById('target');
        const map = element.attributeStyleMap;
        for (const property of ['width', 'height', 'padding-left']) {
            map.set(property, CSS.percent(-12.5));
            scalar(map.get(property), -12.5, 'percent');
            const computed = element.computedStyleMap().get(property);
            check(computed instanceof CSSUnitValue && computed.value === 0 && computed.unit === 'percent', 'computed range clamp');
        }
        map.set('z-index', CSS.number(3.14));
        scalar(map.get('z-index'), 3.14, 'number');
        check(element.computedStyleMap().get('z-index').value === 3, 'computed integer rounding');
        element.style.width = 'calc(1in + 2px)';
        const declared = map.get('width');
        check(declared instanceof CSSUnitValue && declared.value === 98 && declared.unit === 'px', 'CSSOM declaration folds compatible units');
        check(element.style.width === 'calc(98px)', 'CSSOM preserves the calculation text');
        const computed = element.computedStyleMap().get('width');
        check(computed instanceof CSSUnitValue && computed.value === 98 && computed.unit === 'px', 'computed scalar has no sum wrapper');
        return true;
    })()"#).unwrap(), "true");
}
