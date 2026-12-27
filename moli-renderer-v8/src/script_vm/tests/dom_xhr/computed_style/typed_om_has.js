(() => {
    const check = (map, name, present) => {
        const has = map.has(name);
        if (has !== present || (map.get(name) !== undefined) !== has ||
            (map.getAll(name).length !== 0) !== has) {
            throw new Error(`${name}: expected presence ${present}, got has=${has}, get=${map.get(name)}`);
        }
    };
    const unknown = map => {
        try { map.has('not-a-property'); }
        catch (e) { if (e instanceof TypeError) return; throw e; }
        throw new Error('has() accepted an unknown property');
    };
    const target = document.getElementById('target');
    const sheet = new CSSStyleSheet();
    sheet.replaceSync('div {}');
    const rule = sheet.cssRules[0];
    for (const [style, map] of [[target.style, target.attributeStyleMap], [rule.style, rule.styleMap]]) {
        unknown(map);
        style.cssText = 'margin-top: 1px';
        check(map, 'margin', false);
        style.cssText = 'margin: 1px; margin-left: 1px !important';
        check(map, 'margin', false);
        style.cssText = 'margin: inherit !important';
        check(map, 'margin', true);
        style.cssText = 'margin: inherit; margin-left: unset';
        check(map, 'margin', false);
        style.cssText = 'margin: var(--m)';
        check(map, 'margin', true);
        style.marginLeft = 'var(--m)';
        check(map, 'margin', false);
        style.cssText = 'all: initial; --Case: red';
        check(map, 'all', true);
        check(map, 'margin', false);
        check(map, 'margin-top', false);
        check(map, '--Case', true);
        check(map, '--case', false);
        style.cssText = 'gap: 2px; border-radius: 4px; break-inside: avoid-page';
        check(map, 'grid-gap', true);
        check(map, '-webkit-border-radius', true);
        check(map, 'page-break-inside', false);
        style.cssText = 'transition: opacity 1s; transition-duration: 1s, 2s';
        check(map, 'transition', false);
    }

    const computed = target.computedStyleMap();
    unknown(computed);
    // Computed lists are coordinated to transition-property before testing.
    check(computed, 'transition', true);
    check(computed, 'all', false);
    target.style.cssText = 'border: 2px solid red; border-left-color: blue; break-inside: avoid-page; --x: yes';
    check(computed, 'border', false);
    check(computed, 'border-block', true);
    check(computed, 'border-inline', false);
    check(computed, 'page-break-inside', false);
    target.style.writingMode = 'vertical-rl';
    check(computed, 'border-block', false);
    check(computed, 'border-inline', true);
    target.style.borderLeftColor = 'red';
    target.style.breakInside = 'avoid';
    for (const name of ['margin', 'padding-inline', 'grid-gap', 'border', 'background',
                        'page-break-inside', 'text-decoration', 'white-space', '--x']) {
        check(computed, name, true);
    }
    target.remove();
    for (const name of ['margin', 'margin-top', 'grid-gap', 'border', 'background', '--x']) {
        check(computed, name, false);
    }
    document.body.append(target);
    check(computed, 'border', true);
    return true;
})()
