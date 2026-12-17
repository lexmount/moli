// WebIDL: attribute getters/setters and operations are built-in functions
// that are not constructors and have no own `prototype` property. Walk every
// such function reachable from the global object, every exposed interface
// object and its prototype, plus the main platform-object instances, in the
// given realm. Returns { checked, offenders } with offenders as labels.
(realm => {
  const offenders = [];
  const seen = new Set();
  let checked = 0;
  const isConstructor = fn => {
    try {
      realm.Reflect.construct(realm.String, [], fn);
      return true;
    } catch (error) {
      return false;
    }
  };
  const check = (label, fn) => {
    if (typeof fn !== "function" || seen.has(fn)) return;
    seen.add(fn);
    checked++;
    const ownPrototype = Object.prototype.hasOwnProperty.call(fn, "prototype");
    const constructible = isConstructor(fn);
    if (ownPrototype || constructible) {
      offenders.push(label + (ownPrototype ? " [prototype]" : "") + (constructible ? " [construct]" : ""));
    }
  };
  // Interface objects, legacy factory functions (Image, Audio, Option) and
  // aliases (webkitURL) are constructors by design; their `name` is the
  // interface name. Every operation name starts lowercase or is a symbol.
  const isOperation = (key, fn) => typeof key === "symbol" || !/^[A-Z]/.test(fn.name);
  const walk = (label, object) => {
    let keys;
    try {
      keys = Reflect.ownKeys(object);
    } catch (error) {
      return;
    }
    for (const key of keys) {
      const descriptor = Object.getOwnPropertyDescriptor(object, key);
      if (!descriptor) continue;
      const name = label + "." + String(key);
      check(name + " get", descriptor.get);
      check(name + " set", descriptor.set);
      if (typeof descriptor.value === "function" && key !== "constructor" && isOperation(key, descriptor.value)) {
        check(name, descriptor.value);
      }
    }
  };
  // ECMAScript and WebAssembly built-ins follow their own spec, not WebIDL.
  const ecmascript = new Set([
    "Object", "Function", "Array", "String", "Number", "Boolean", "Symbol", "Promise", "RegExp", "Date",
    "Map", "Set", "WeakMap", "WeakSet", "Proxy", "Reflect", "BigInt", "ArrayBuffer", "SharedArrayBuffer",
    "DataView", "WeakRef", "FinalizationRegistry", "Iterator", "AsyncIterator", "JSON", "Math", "Atomics",
    "Intl", "WebAssembly", "AsyncDisposableStack", "DisposableStack", "SuppressedError", "Temporal", "Float16Array",
  ]);
  walk("window", realm);
  for (const name of Object.getOwnPropertyNames(realm)) {
    if (!/^[A-Z]/.test(name) || ecmascript.has(name) || /Error$|Array$/.test(name)) continue;
    let value;
    try {
      value = realm[name];
    } catch (error) {
      continue;
    }
    if (typeof value !== "function") continue;
    walk(name, value);
    if (value.prototype) walk(name + ".prototype", value.prototype);
  }
  const document = realm.document;
  for (const [label, object] of [
    ["document", document],
    ["navigator", realm.navigator],
    ["location", realm.location],
    ["history", realm.history],
    ["screen", realm.screen],
    ["document.body", document.body],
    ["div", document.createElement("div")],
  ]) {
    if (object) walk(label, object);
  }
  return { checked, offenders };
})
