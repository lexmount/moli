(() => {
    'use strict';
    const check = (condition, message) => { if (!condition) throw new Error(message); };
    const throws = (fn, C = TypeError) => {
        try { fn(); } catch (error) { check(error instanceof C, String(error)); return; }
        throw new Error('expected ' + C.name);
    };
    {
        const first = CSS.px(1);
        const sum = new CSSMathSum(first, CSS.em(2), CSS.percent(3), CSS.in(1));
        const list = new CSSTransformValue([
            new CSSTranslate(sum, CSS.px(0)),
            new CSSRotate(new CSSMathSum(CSS.deg(90), CSS.turn(1))),
            new CSSSkew(new CSSMathProduct(CSS.deg(90), 2), new CSSMathProduct(CSS.turn(1), 2)),
        ]);
        check(String(list) === 'translate(calc(3% + 2em + 1px + 96px), 0px) rotate(calc(90deg + 360deg)) skew(calc(2 * 90deg), calc(2 * 360deg))', 'canonical transform arguments');
        check(String(sum) === 'calc(1px + 2em + 3% + 1in)' && sum.values[0] === first, 'standalone graph remains in source order');
        first.value = 4;
        check(String(list).includes('2em + 4px + 96px'), 'fresh operand snapshot');
        const nested = new CSSMathSum(CSS.px(7), new CSSMathSum(CSS.em(3), CSS.px(2)));
        check(String(new CSSPerspective(nested)) === 'perspective(calc(3em + 7px + 2px))', 'stable nested sum');
        const diff = new CSSMathSum(CSS.px(2), new CSSMathNegate(CSS.em(1)));
        check(String(new CSSPerspective(diff)) === 'perspective(calc(-1em + 2px))', 'preserve sign when sorting');
        const neg = x => new CSSMathNegate(x);
        check(String(new CSSPerspective(neg(neg(CSS.px(1))))) === 'perspective(calc(1px))', 'double negation');
        check(String(new CSSPerspective(neg(CSS.px(-1)))) === 'perspective(calc(1px))', 'negated negative literal');
        const pair = new CSSMathSum(CSS.px(1), CSS.em(2));
        check(String(new CSSPerspective(neg(pair))) === 'perspective(calc(-2em - 1px))', 'distribute sign over sum');
        check(String(new CSSPerspective(new CSSMathSum(pair, neg(pair)))) === 'perspective(calc(2em - 2em + 1px - 1px))', 'signed shared subgraph');
        check(String(new CSSPerspective(neg(new CSSMathMin(CSS.px(1), CSS.em(2))))) === 'perspective(calc(-1 * min(1px, 2em)))', 'negated expression');
        check(String(new CSSRotate(new CSSMathMin(CSS.deg(90), CSS.turn(1)))) === 'rotate(calc(90deg))', 'absolute comparison');
        check(String(new CSSScale(new CSSMathInvert(2), 2)) === 'scale(calc(0.5), 2)', 'root inverse');
        const product = new CSSMathProduct(CSS.px(7), new CSSMathInvert(CSS.number(2)));
        check(String(new CSSPerspective(product)) === 'perspective(calc(0.5 * 7px))', 'unitless reciprocal');
    }
    const matrix = (actual, expected) => {
        check(actual instanceof DOMMatrix, 'native matrix result');
        const a = actual.toFloat64Array(), b = expected.toFloat64Array();
        check(a.every((v, i) => Math.abs(v - b[i]) < 1e-10), 'matrix components');
    };
    throws(() => new CSSTransformComponent());
    throws(() => CSSScale(1, 2));
    throws(() => new CSSTransformValue([]));
    throws(() => new CSSRotate(CSS.deg(1), 2));
    for (const axis of [1e200, 1e-200]) {
        const rotation = new CSSRotate(axis, 0, 0, CSS.deg(90)).toMatrix();
        matrix(rotation, new DOMMatrix().rotateAxisAngle(axis, 0, 0, 90));
        check(rotation.m11 === 1 && Math.abs(rotation.m23 - 1) < 1e-12, 'scaled rotation axis');
    }
    const x = CSS.cm(2.54), y = CSS.px(12), z = CSS.px(3);
    const t = new CSSTranslate(x, y, z);
    check(t.x === x && t.z === z && !t.is2D, 'operand identity and dimensionality');
    throws(() => new CSSTranslate(CSS.em(3), y).toMatrix());
    t.is2D = true;
    matrix(t.toMatrix(), new DOMMatrix().translate(96, 12));
    check(t.z === z && String(t) === 'translate(2.54cm, 12px)', 'flatten without mutating operands');
    throws(() => t.x = CSS.s(1));
    throws(() => t.z = CSS.percent(0));
    check(t.x === x && t.z === z, 'failed setters are atomic');
    x.value = 5.08;
    check(t.toMatrix().e === 192, 'live operand mutation');
    const mixed = new CSSTranslate(new CSSMathSum(CSS.px(1), CSS.percent(2)), CSS.px(0));
    throws(() => mixed.toMatrix());
    throws(() => new CSSTranslate(CSS.number(0), y));
    throws(() => new CSSScale(CSS.percent(2), 1));
    const scale = new CSSScale(new CSSMathProduct(CSS.px(6), new CSSMathInvert(CSS.px(2))), 2);
    matrix(scale.toMatrix(), new DOMMatrix().scale(3, 2));
    const rotate = new CSSRotate(1, 2, 3, CSS.turn(.25));
    matrix(rotate.toMatrix(), new DOMMatrix().rotateAxisAngle(1, 2, 3, 90));
    rotate.is2D = true;
    matrix(rotate.toMatrix(), new DOMMatrix().rotate(90));
    for (const skew of [new CSSSkew(CSS.deg(0), CSS.deg(0)), new CSSSkewX(CSS.deg(0)), new CSSSkewY(CSS.deg(0))]) {
        skew.is2D = false;
        check(skew.is2D, 'skew dimensions are fixed');
        matrix(skew.toMatrix(), new DOMMatrix());
    }
    const perspective = new CSSPerspective('none');
    perspective.is2D = true;
    check(!perspective.is2D && perspective.length instanceof CSSKeywordValue, 'perspective keyword');
    matrix(perspective.toMatrix(), new DOMMatrix());
    throws(() => perspective.length = 'auto');
    const transform = new CSSTransformValue([perspective]);
    const style = document.createElement('div').attributeStyleMap;
    perspective.length.value = 'auto';
    throws(() => perspective.toMatrix());
    throws(() => style.set('transform', transform));
    check(!style.has('transform'), 'invalid keyword leaves style untouched');
    perspective.length.value = 'NoNe';
    matrix(transform.toMatrix(), new DOMMatrix());
    style.set('transform', transform);
    check(style.has('transform'), 'keyword restored through the same object');
    check(String(new CSSPerspective(CSS.px(-1))) === 'perspective(calc(-1px))', 'negative perspective serialization');

    const source = new DOMMatrix([1, 2, 3, 4, 5, 6]);
    const component = new CSSMatrixComponent(source, { get is2D() { source.e = 7; return false; } });
    check(component.matrix !== source && component.matrix.e === 7 && !component.is2D, 'matrix snapshot follows options conversion');
    source.e = 9;
    check(component.matrix.e === 7, 'constructor copies matrix');
    component.matrix = source;
    check(component.matrix === source, 'setter retains matrix identity');
    throws(() => component.matrix = new DOMMatrixReadOnly());
    check(String(component).startsWith('matrix3d('), 'explicit matrix dimension in serialization');

    const list = new CSSTransformValue([t, scale]);
    check(list[0] === t && list.length === 2 && list.is2D, 'transform list identity');
    matrix(list.toMatrix(), new DOMMatrix().translate(192, 12).scale(3, 2));
    check(list.keys === Array.prototype.keys && list[Symbol.iterator] === Array.prototype.values, 'value iterable intrinsics');
    list[2] = rotate;
    check([...list.entries()][2][1] === rotate && [...list.values()].length === 3, 'append and iteration');
    throws(() => list[4] = scale, RangeError);
    throws(() => list[0] = {});
    const desc = Object.getOwnPropertyDescriptor(list, '0');
    check(desc.value === t && desc.writable && desc.enumerable && desc.configurable, 'indexed descriptor');
    check(!Reflect.deleteProperty(list, '0') && !Reflect.preventExtensions(list), 'indexed object invariants');
    throws(() => Object.defineProperty(list, '0', {get() {return scale;}}));
    check(Reflect.defineProperty(list, '0', {value: t}), 'indexed defineProperty');
    const derived = Object.create(list);
    derived[0] = scale;
    check(derived[0] === scale && list[0] === t && Object.hasOwn(derived, '0'), 'inherited indexed assignment');
    const log = [];
    const generator = (function* () {try {yield scale; yield {};} finally {log.push('closed');}})();
    throws(() => new CSSTransformValue(generator));
    check(log.length === 0 && generator.next().done && log.join() === 'closed', 'sequence conversion propagates without IteratorClose');

    let conversions = 0, traps = 0;
    const number = {valueOf() {conversions++; return 2;}};
    const setter = Object.getOwnPropertyDescriptor(CSSScale.prototype, 'x').set;
    const revoked = Proxy.revocable(scale, {}); revoked.revoke();
    for (const bad of [{}, Object.create(scale), Object.create(CSSScale.prototype), new Proxy(scale, {get() {traps++;}}), revoked.proxy]) {
        throws(() => setter.call(bad, number));
        throws(() => CSSTransformComponent.prototype.toMatrix.call(bad));
    }
    check(conversions === 0 && traps === 0, 'brand check before conversion and Proxy traps');
    const sentinel = {};
    try {new CSSScale(CSS.px(1), {valueOf() {throw sentinel;}}); throw new Error('no exception');}
    catch (error) {check(error === sentinel, 'IDL conversion before dimension validation');}

    const other = document.querySelector('iframe').contentWindow;
    const foreign = new other.CSSScale(2, 3);
    const result = CSSTransformComponent.prototype.toMatrix.call(foreign);
    check(result instanceof other.DOMMatrix && !(result instanceof DOMMatrix), 'result owner realm');
    throws(() => other.CSSTransformComponent.prototype.toMatrix.call({}), other.TypeError);
    check(new CSSTransformValue([foreign])[0] === foreign, 'cross realm component argument');
    const NativeMatrix = other.DOMMatrix;
    other.DOMMatrix = () => {throw new Error('author constructor');};
    check(foreign.toMatrix() instanceof NativeMatrix, 'intrinsic result constructor');
    other.DOMMatrix = NativeMatrix;
    Object.defineProperties(scale, {x: {get() {throw new Error('public x');}}, toMatrix: {value() {throw new Error('public matrix');}}});
    const protectedList = new CSSTransformValue([scale]);
    matrix(protectedList.toMatrix(), new DOMMatrix().scale(3, 2));
    check(String(protectedList).startsWith('scale('), 'native stringification');
    return true;
})()
