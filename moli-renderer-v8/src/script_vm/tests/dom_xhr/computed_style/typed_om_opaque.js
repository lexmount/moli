(() => {
    const source = document.getElementById('source');
    const target = document.getElementById('target');
    const dest = target.attributeStyleMap;
    const check = (v, msg) => { if (!v) throw new Error(msg); };
    const equal = (actual, expected) => check(actual === expected, JSON.stringify({actual, expected}));
    const rejects = op => {
        try { op(); }
        catch (e) { if (e instanceof TypeError) return; throw e; }
        throw new Error('Expected a TypeError');
    };
    const sheet = new CSSStyleSheet();
    sheet.replaceSync('div {}');
    const rule = sheet.cssRules[0];
    for (const [decl, map] of [[source.style, source.attributeStyleMap], [rule.style, rule.styleMap]]) {
        decl.cssText = 'color: red; margin: 1px 3% !important; background-size: 4px 7px, auto, 30% 9px';
        const color = map.get('color');
        const margin = map.get('margin');
        const layers = map.getAll('background-size');
        decl.cssText = '';
        equal(Object.getPrototypeOf(color), CSSStyleValue.prototype);
        equal(String(color), 'red');
        equal(String(margin), '1px 3%');
        equal(layers.map(String).join('|'), '4px 7px|auto|30% 9px');
        color.toString = margin.toString = () => { throw new Error('author toString called'); };
        dest.set('color', color);
        dest.set('margin', margin);
        equal(target.style.color, 'red');
        equal(target.style.margin, '1px 3%');
        equal(target.style.getPropertyPriority('margin-top'), '');
        dest.set('background-size', layers[2]);
        dest.append('background-size', layers[0], layers[1]);
        equal(dest.getAll('background-size').map(String).join('|'), '30% 9px|4px 7px|auto');
        rejects(() => dest.set('padding', margin));
        rejects(() => dest.set('background-size', layers[0], color));
        equal(dest.getAll('background-size').map(String).join('|'), '30% 9px|4px 7px|auto');
        map.set('margin', margin);
        equal(decl.margin, '1px 3%');
    }
    source.style.cssText = 'color: red; margin: 5px 2%; background-size: 12px 14px, 5px 6px; text-shadow: 1px 2px';
    const computed = source.computedStyleMap();
    const saved = ['color', 'margin', 'text-shadow', 'background-size'].map(n => [n, computed.get(n)]);
    source.style.cssText = 'color: blue';
    for (const [name, value] of saved) dest.set(name, value);
    equal(String(dest.get('color')), 'rgb(255, 0, 0)');
    equal(String(dest.get('margin')), '5px 2%');
    equal(String(dest.get('background-size')), '12px 14px');
    equal(dest.getAll('background-size').length, 1);
    check(String(dest.get('text-shadow')).includes('rgb(255, 0, 0)'), 'lost computed shadow color');
    for (const [property, input] of [['transform','translateX(1px)'], ['perspective','2px']]) {
        dest.set(property, CSSStyleValue.parse('-webkit-' + property, input));
        equal(target.style.getPropertyValue(property), input);
    }
    const parsed = CSSStyleValue.parseAll('background-size', '2px 3px, 1% 4%');
    dest.set('background-size', parsed[1], parsed[0]);
    equal(dest.getAll('background-size').map(String).join('|'), '1% 4%|2px 3px');
    dest.set('margin', CSSStyleValue.parse('margin', '4px 5px'));
    equal(target.style.margin, '4px 5px');
    source.style.cssText = 'transition: width 1s linear 3s, height 2s ease-in 1s; transition-delay: 4s;' +
        'animation: 1s linear move, 2s ease spin; animation-iteration-count: 3;' +
        'background-position: 25% 50%; background-image: url(a.png), url(b.png);';
    const groups = [
        ['animation', '1s linear 3 move, 2s 3 spin'],
        ['transition', 'width 1s linear 4s, height 2s ease-in 4s'],
        ['background-position', '25% 50%, 25% 50%'],
    ].map(([name, text]) => [name, text, computed.get(name)]);
    source.style.cssText = '';
    for (const [name, text, value] of groups) {
        equal(String(value), text);
        value.toString = () => { throw new Error('used author conversion'); };
        dest.set(name, value);
        equal(target.style.getPropertyValue(name), text);
        equal(String(dest.get(name)), text);
    }
    for (const [input, expected] of [
        ['move', 'auto'], ['0s move', 'auto'], ['0s 1s move', '0s'], ['1s a, 0s b', '1s, auto'],
    ]) {
        source.style.animation = input;
        for (const map of [source.attributeStyleMap, computed]) {
            dest.set('animation', map.get('animation'));
            equal(target.style.animationDuration, expected);
        }
    }
    source.style.font = 'condensed 16px serif';
    dest.set('font', computed.get('font'));
    equal(target.style.fontStretch, 'condensed');
    equal(target.style.fontWeight, 'normal');
    const legacy = CSSStyleValue.parse('-webkit-mask-box-image', 'url(a) 20');
    equal(String(legacy), '');
    rejects(() => dest.set('-webkit-mask-box-image', legacy));
    const mask = CSSStyleValue.parse('mask', 'none, url(b)');
    equal(String(mask), 'none, url("b")');
    dest.set('mask', mask);
    equal(target.style.maskImage, 'none, url("b")');
    source.style.margin = 'var(--gap)';
    const pending = source.attributeStyleMap.get('margin-left');
    equal(String(pending), '');
    target.style.marginLeft = '12px';
    rejects(() => dest.set('margin-left', pending));
    equal(target.style.marginLeft, '12px');
    dest.set('margin', source.attributeStyleMap.get('margin'));
    equal(target.style.margin, 'var(--gap)');
    source.style.marginLeft = 'var(--gap)';
    dest.set('margin-left', source.attributeStyleMap.get('margin-left'));
    equal(target.style.marginLeft, 'var(--gap)');
    source.style.font = 'small-caption';
    const system = source.attributeStyleMap;
    const size = system.get('font-size');
    equal(String(size), '');
    rejects(() => dest.set('font-size', size));
    dest.set('font', system.get('font'));
    equal(target.style.font, 'small-caption');
    dest.set('font-variant', system.get('font-variant'));
    equal(target.style.fontVariantCaps, 'normal');
    equal(String(computed.get('transform-origin')), '50% 50% 0px');
    source.style.cssText = 'zoom: 1.3; border: 2px solid; color: rebeccapurple; outline: 2px dotted; column-rule: 2px solid; border-image: url(old) 13 / 19px; background-image: none, none; background-size: 10px auto; background-repeat: repeat-x; background-origin: content-box; background-clip: padding-box';
    const projected = ['border', 'outline', 'column-rule', 'background'].map(name => {
        const value = computed.get(name);
        equal(String(value), getComputedStyle(source).getPropertyValue(name));
        value.toString = () => { throw new Error('used author conversion'); };
        return [name, value];
    });
    source.style.cssText = '';
    target.style.borderImage = 'url(another) 10 / 2';
    for (const [name, value] of projected) dest.set(name, value);
    equal(target.style.borderTopWidth, '1.53846px');
    equal(target.style.outlineWidth, '1.53846px');
    equal(target.style.columnRuleWidth, '1.53846px');
    equal(target.style.borderImageSource, 'none');
    equal(target.style.borderImageSlice, '100%');
    equal(target.style.backgroundSize, '10px auto, 10px auto');
    equal(target.style.backgroundOrigin, 'content-box, content-box');
    equal(target.style.backgroundClip, 'padding-box, padding-box');
    equal(target.style.backgroundRepeat, 'repeat-x, repeat-x');
    source.style.cssText = 'border-image: none 3; -webkit-mask-box-image: none 10';
    for (const name of ['border-image', '-webkit-mask-box-image']) {
        const value = computed.get(name);
        equal(String(value), 'none');
        dest.set(name, value);
    }
    equal(target.style.borderImageSlice, '100%');
    equal(target.style.getPropertyValue('-webkit-mask-box-image-slice'), 'initial');
    // The computed number must still be representable outside calc().
    for (const input of ['calc(infinity * 1%)', '1e55%']) {
        source.style.cssText = 'background-position-x:' + input + '; flex-basis:' + input;
        equal(String(computed.get('flex')), '0 1 3.40282e38%');
        equal(getComputedStyle(source).flex, '0 1 3.40282e38%');
        dest.set('background', computed.get('background'));
        equal(target.style.backgroundPositionX, '3.40282e38%');
    }
    source.style.cssText = 'zoom:.5; background-position-x:calc(infinity * 1px); background-image:image-set(url(test) 1e55x)';
    const huge = computed.get('background');
    equal(String(huge), getComputedStyle(source).background);
    dest.set('background', huge);
    equal(target.style.backgroundPositionX, '3.40282e38px');
    check(target.style.backgroundImage.includes('3.40282e38dppx'), 'unbounded resolution');
    const frame = document.createElement('iframe');
    document.body.appendChild(frame);
    const bg = frame.contentWindow.CSSStyleValue.parse('background', 'url(a.png) no-repeat');
    frame.remove();
    const original = CSSStyleValue.prototype.toString.call(bg);
    bg.toString = () => { throw new Error('coerced a detached value'); };
    dest.set('background', bg);
    equal(String(dest.get('background')), original);
    equal(target.style.backgroundImage, 'url("a.png")');
    return true;
})()
