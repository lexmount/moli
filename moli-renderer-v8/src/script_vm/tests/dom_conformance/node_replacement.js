(() => {
  let count = 0;
  const check = (value, message) => { count++; if (!value) throw new Error(message); };
  const same = (actual, expected) => actual.length === expected.length &&
    expected.every((node, index) => actual[index] === node);
  const frame = globalThis.__observerCallbackFrame || document.querySelector("iframe");
  const documents = [
    ["main", document],
    ["iframe", frame.contentDocument],
    ["HTML", document.implementation.createHTMLDocument("")],
    ["XML", document.implementation.createDocument(null, "root")],
    ["parsed HTML", new DOMParser().parseFromString("<body></body>", "text/html")],
    ["parsed XML", new DOMParser().parseFromString("<root/>", "application/xml")],
  ];
  const failures = [];
  let cases = 0;
  function run(label, callback) {
    cases++;
    try { callback(); } catch (error) { failures.push(label + ": " + error.message); }
  }
  function record(actual, target, added, removed, previous, next) {
    check(actual && actual.type === "childList" && actual.target === target, "record target");
    check(same(actual.addedNodes, added) && same(actual.removedNodes, removed), "record nodes");
    check(actual.previousSibling === previous && actual.nextSibling === next, "record siblings");
  }
  const replace = (parent, borrowed, ...args) => borrowed ?
    Node.prototype.replaceChild.call(parent, ...args) : parent.replaceChild(...args);
  for (const [name, owner] of documents) {
    for (const borrowed of [false, true]) {
      run([name, borrowed, "validation precedes mutation"].join("/"), () => {
        const parent = owner.createElement("parent"), old = parent.appendChild(owner.createElement("old"));
        const source = document.implementation.createHTMLDocument("");
        const input = source.body.appendChild(source.createElement("input"));
        const observer = new MutationObserver(() => {});
        observer.observe(parent, {childList: true, subtree: true});
        observer.observe(source.body, {childList: true});
        try {
          for (const [target, args, expected] of [
            [parent, [input, owner.createComment("missing")], "NotFoundError"],
            [parent, [parent, old], "HierarchyRequestError"],
            [old.firstChild || owner.createTextNode("leaf"), [input, old], "HierarchyRequestError"],
            [parent, [input, null], "TypeError"],
            [parent, [null, old], "TypeError"],
            [parent, [input], "TypeError"],
          ]) {
            let error;
            try { replace(target, borrowed, ...args); } catch (caught) { error = caught; }
            check(error && error.name === expected, "validation error " + expected);
            check(parent.firstChild === old && old.parentNode === parent, "target not mutated");
            check(input.parentNode === source.body && input.ownerDocument === source, "input not removed or adopted");
            check(observer.takeRecords().length === 0, "failed replacement queues no records");
          }
        } finally { observer.disconnect(); }
      });
    }
  }
  globalThis.__nodeReplacementResults = {cases, failures};
  if (failures.length) throw new Error(failures.join("\n"));
  return count;
})()
