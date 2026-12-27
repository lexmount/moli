(() => {
  let count = 0;
  const check = (value, message) => { count++; if (!value) throw new Error(message); };
  const same = (actual, expected) => actual.length === expected.length &&
    expected.every((node, index) => actual[index] === node);
  const failures = [];
  const factories = [
    ["iframe", () => document.body.appendChild(document.createElement("iframe")).contentDocument],
    ["main", () => document],
  ];
  function run(label, create, callback) {
    const owner = create();
    const original = [...owner.childNodes];
    const frame = owner !== document && owner.defaultView && owner.defaultView.frameElement;
    try { callback(owner); }
    catch (error) { failures.push(label + ": " + error.message); }
    finally {
      if (!same(owner.childNodes, original)) {
        for (const node of [...owner.childNodes]) owner.removeChild(node);
        for (const node of original) owner.appendChild(node);
      }
      if (frame) frame.remove();
    }
  }
  function errorFrom(callback) { try { callback(); } catch (error) { return error; } }
  function hierarchy(callback) {
    const error = errorFrom(callback);
    check(error && error.name === "HierarchyRequestError", "HierarchyRequestError required");
  }
  function invoke(target, method, borrowed, ...values) {
    if (!borrowed) return target[method](...values);
    const prototype = target.nodeType === 1 ? Element.prototype :
      target.nodeType === 10 ? DocumentType.prototype : CharacterData.prototype;
    return prototype[method].call(target, ...values);
  }
  function observe(...targets) {
    const observer = new MutationObserver(() => {});
    for (const target of targets) observer.observe(target, {childList: true});
    return observer;
  }
  function record(r, target, added, removed, before, after) {
    check(r && r.type === "childList" && r.target === target && same(r.addedNodes, added) &&
      same(r.removedNodes, removed) && r.previousSibling === before && r.nextSibling === after,
      "mutation record target, nodes and boundaries");
  }
  const kinds = [
    ["element", owner => owner.createElement("select")],
    ["text", owner => owner.createTextNode("text")],
    ["comment", owner => owner.createComment("comment")],
    ["PI", owner => owner.createProcessingInstruction("test", "value")],
    ["CDATA", owner => owner.adoptNode(document.implementation.createDocument(null, "root").createCDATASection("data"))],
  ];
  function setup(owner, kind) {
    const parent = owner.createElement("parent");
    const left = parent.appendChild(owner.createElement("left"));
    const target = parent.appendChild(kind(owner));
    const right = parent.appendChild(owner.createElement("right"));
    return {parent, left, target, right};
  }
  for (const [name, create] of factories) for (const borrowed of [false, true]) {
    for (const method of ["before", "after", "replaceWith"]) {
      const prefix = [name, borrowed, method].join("/");
      for (const [kindName, kind] of kinds) {
        const label = prefix + "/" + kindName;
        run(label + "/conversion failure", create, owner => {
          const {parent, left, target, right} = setup(owner, kind), sentinel = {};
          const observer = observe(parent);
          try {
            check(errorFrom(() => invoke(target, method, borrowed, left, {toString() { throw sentinel; }})) === sentinel,
              "preserve the conversion exception");
            check(same(parent.childNodes, [left, target, right]) && observer.takeRecords().length === 0,
              "conversion failure precedes tree mutations");
          } finally { observer.disconnect(); }
        });
        run(label + "/no arguments", create, owner => {
          const {parent, left, target, right} = setup(owner, kind), observer = observe(parent);
          try {
            invoke(target, method, borrowed);
            const records = observer.takeRecords(); check(records.length === (method === "replaceWith" ? 1 : 0), "empty input record count");
            check(same(parent.childNodes, method === "replaceWith" ? [left, right] : [left, target, right]), "empty input tree");
            if (method === "replaceWith") record(records[0], parent, [], [target], left, right);
          } finally { observer.disconnect(); }
        });
        run(label + "/single fragment", create, owner => {
          const {parent, left, target, right} = setup(owner, kind), input = owner.createDocumentFragment();
          const x = input.appendChild(owner.createElement("x")), y = input.appendChild(owner.createElement("y"));
          const observer = observe(parent, input);
          try {
            invoke(target, method, borrowed, input);
            const records = observer.takeRecords(); check(records.length === 2, "single fragment removal is batched");
            record(records[0], input, [], [x, y], null, null);
            record(records[1], parent, [x, y], method === "replaceWith" ? [target] : [],
              method === "after" ? target : left, method === "before" ? target : right);
          } finally { observer.disconnect(); }
        });
      }
    }
  }
  if (failures.length) throw new Error(failures.join("\n"));
  return count;
})()
