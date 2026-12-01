(() => {
    "use strict";

    const apply = Reflect.apply;
    const evaluate = eval;
    const AsyncFunction = (async function () {}).constructor;
    const NativePromise = Promise;
    const resolve = Promise.resolve;
    const then = Promise.prototype.then;
    const map = Array.prototype.map;
    const isArray = Array.isArray;
    const {hasOwn, keys} = Object;
    const tag = Object.prototype.toString;

    const awaitResult = (value, fulfilled, rejected) =>
        apply(then, apply(resolve, NativePromise, [value]), [fulfilled, rejected]);

    return (native, classic) => {
        if (!classic) {
            return {__proto__: null, evaluate, call: apply};
        }

        return {
            __proto__: native,
            // Passing the body as data gives it its own parse and lexical scope.
            compileBody: body => new AsyncFunction(body),
            newPromise: executor => new NativePromise(executor),
            awaitResult,
            mapArray: (value, callback) => apply(map, value, [callback]),
            call: apply,
            hasOwn,
            isArray,
            keys,
            objectTag: value => apply(tag, value, []),
        };
    };
})()
