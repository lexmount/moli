(() => {
  const check = (value, message) => { if (!value) throw new Error(message); };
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
      for (const location of ["detached", "attached", "fragment"]) {
        for (const kind of ["new", "other parent", "foreign node", "fragment", "next"]) {
          run([name, borrowed, location, kind].join("/"), () => {
            const parent = location === "fragment" ? owner.createDocumentFragment() : owner.createElement("parent");
            const left = owner.createElement("left"), old = owner.createElement("old"), right = owner.createElement("right");
            const text = old.appendChild(owner.createTextNode("old contents"));
            parent.append(left, old, right);
            if (location === "attached") (owner.body || owner.documentElement).appendChild(parent);
            const foreign = kind.startsWith("foreign");
            const source = foreign ? (owner === document ? document.implementation.createHTMLDocument("") : document) : owner;
            const sourceParent = source.createElement("source");
            const input = kind === "next" ? right :
              kind === "fragment" ? source.createDocumentFragment() : source.createElement("input");
            const fragment = input.nodeType === 11;
            if (fragment) input.append(source.createElement("one"), source.createTextNode("two"));
            if (kind === "other parent" || kind === "foreign node") sourceParent.appendChild(input);
            const added = fragment ? [...input.childNodes] : [input];
            const cachedChildren = parent.childNodes;
            const fragmentChildren = fragment ? input.childNodes : null;
            const range = owner.createRange(); range.selectNodeContents(text);
            const iterator = owner.createNodeIterator(parent, NodeFilter.SHOW_ALL);
            check(iterator.nextNode() === parent && iterator.nextNode() === left && iterator.nextNode() === old, "iterator setup");
            const xpath = location === "fragment" ? null : owner.evaluate("*", parent, null, XPathResult.UNORDERED_NODE_ITERATOR_TYPE, null);
            const observer = new MutationObserver(() => {});
            observer.observe(parent, {childList: true});
            observer.observe(sourceParent, {childList: true});
            if (fragment) observer.observe(input, {childList: true});
            try {
              const marker = owner.createComment("prior");
              parent.appendChild(marker); parent.removeChild(marker);
              check(replace(parent, borrowed, input, old) === old, "return original old child");
              const records = observer.takeRecords();
              const hasSourceRemoval = ["other parent", "foreign node", "next"].includes(kind) || added.length > 0 && fragment;
              check(records.length === 3 + Number(hasSourceRemoval), "record count " + records.length);
              record(records[0], parent, [marker], [], right, null);
              record(records[1], parent, [], [marker], right, null);
              let index = 2;
              if (kind === "other parent" || kind === "foreign node") record(records[index++], sourceParent, [], [input], null, null);
              else if (kind === "next") record(records[index++], parent, [], [right], old, null);
              else if (fragment && added.length) record(records[index++], input, [], added, null, null);
              // DOM replace snapshots previousSibling before adopting its input.
              record(records[index], parent, added, [old], left, kind === "next" ? null : right);
              const expected = kind === "next" ? [left, right] : [left, ...added, right];
              check(same(cachedChildren, expected), "cached childNodes reflect replacement");
              check(old.parentNode === null, "old child parent");
              check(added.every(node => node.parentNode === parent && node.ownerDocument === owner), "inserted node parent and document");
              if (fragment) {
                check(fragmentChildren.length === 0, "fragment emptied");
                check(input.ownerDocument === owner, "replace adopts the fragment itself");
              }
              const offset = 1;
              check(range.startContainer === parent && range.endContainer === parent &&
                range.startOffset === offset && range.endOffset === offset, "range follows removal");
              check(iterator.nextNode() === (added[0] || right), "iterator follows removal");
              if (xpath) check(xpath.invalidIteratorState, "XPath iterator invalidated");
              if (added.length) {
                parent.removeChild(added[0]);
                check(same(records[index].addedNodes, added), "record retains static nodes");
              }
            } finally {
              observer.disconnect();
              if (parent.parentNode) parent.parentNode.removeChild(parent);
            }
          });
        }
      }
    }
  }
  // Keep the iframe live throughout the matrix before testing removal of the
  // main document's root, which disconnects its browsing context.
  for (const [name, owner] of [...documents].reverse()) {
    for (const borrowed of [false, true]) {
      run([name, borrowed, "document root self"].join("/"), () => {
        const root = owner.documentElement, children = [...owner.childNodes];
        const previous = root.previousSibling, next = root.nextSibling;
        const observer = new MutationObserver(() => {}); observer.observe(owner, {childList: true});
        try {
          check(replace(owner, borrowed, root, root) === root, "root self return");
          const records = observer.takeRecords(); check(records.length === 2, "root self removes and inserts");
          record(records[0], owner, [], [root], previous, next);
          record(records[1], owner, [root], [], previous, next);
          check(same(owner.childNodes, children), "document shape preserved");
        } finally { observer.disconnect(); }
      });
    }
  }
  globalThis.__nodeReplacementResults = {cases, failures};
  if (failures.length) throw new Error(failures.join("\n"));
  return true;
})()
