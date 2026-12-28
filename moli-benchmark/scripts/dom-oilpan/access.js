(() => {
  // All reads use already materialized wrappers. Interleave a Text sibling
  // after every element so element navigation has to skip exactly one node.
  const tree = document.createElement("section");
  const rows = [];
  const leaves = [];
  const mixed = [];
  const plain = [];
  let expectedText = "";
  for (let i = 0; i < 256; i++) {
    const key = "sku-" + (100 + i);
    const row = document.createElement("span");
    row.setAttribute("data-key", key);
    row.setAttribute("data-state", "cold");
    const leaf = document.createTextNode(key);
    const gap = document.createTextNode(" ");
    row.appendChild(leaf);
    tree.appendChild(row);
    tree.appendChild(gap);
    rows.push(row);
    leaves.push(leaf);
    mixed.push(row, gap);
    plain.push({ nodeType: 1 }, { nodeType: 3 });
    expectedText += key + " ";
  }

  const ancestors = [document.createElement("div")];
  for (let i = 0; i < 64; i++) {
    ancestors.push(ancestors[i].appendChild(document.createElement("div")));
  }

  function read(count, run) {
    return { count, unit: "reads", run };
  }

  // The JS control uses a longer loop for timer resolution. Compare per read.
  function typeReads(objects, count) {
    return read(count, () => {
      let sum = 0;
      for (let i = 0; i < count; i++) sum += objects[i & 511].nodeType;
      return sum;
    });
  }

  function attributeWrites(change) {
    const passes = 8;
    return {
      count: passes * rows.length,
      unit: "writes",
      run() {
        let sum = 0;
        for (let pass = 0; pass < passes; pass++) {
          const value = change && pass % 2 === 0 ? "warm" : "cold";
          for (let i = 0; i < rows.length; i++) rows[i].setAttribute("data-state", value);
          // Check one write per pass, including both transitions. End cold.
          const actual = rows[pass].getAttribute("data-state");
          if (actual !== value) throw Error("attribute write");
          sum += actual.charCodeAt(0);
        }
        return sum;
      },
    };
  }

  function moves(observe, count) {
    const root = document.createElement("div");
    const left = root.appendChild(document.createElement("section"));
    const right = root.appendChild(document.createElement("section"));
    const item = left.appendChild(document.createElement("span"));
    let observer;
    return {
      count,
      unit: "moves",
      run() {
        // Register only for the selected case, during its first warmup.
        if (observe && !observer) {
          observer = new MutationObserver(() => {});
          observer.observe(root, { childList: true, subtree: true });
        }
        let sum = 0;
        for (let i = 0; i < count; i += 2) {
          sum += right.appendChild(item) === item;
          sum += left.appendChild(item) === item;
        }
        if (left.firstChild !== item || right.firstChild !== null) throw Error("reparent");
        if (observer) {
          // Include synchronous record materialization and empty the queue
          // before the next sample. Each move removes and inserts one node.
          const records = observer.takeRecords();
          if (records.length !== 2 * count || records[0].target !== left ||
              records[records.length - 1].target !== left) throw Error("mutation records");
          sum += records.length;
        }
        return sum;
      },
    };
  }

  function dispatch(listen, count) {
    const target = document.createElement("div");
    const event = new Event("probe");
    let calls = 0;
    let installed = false;
    return {
      count,
      unit: "dispatches",
      run() {
        if (listen && !installed) {
          target.addEventListener("probe", () => { calls++; });
          installed = true;
        }
        calls = 0;
        let sum = 0;
        for (let i = 0; i < count; i++) sum += target.dispatchEvent(event);
        if (calls !== (listen ? count : 0)) throw Error("listener delivery");
        return sum + calls;
      },
    };
  }

  const hops = 49152;
  const stringReads = 32768;
  const treeReads = 384;
  return {
    jsNodeType: typeReads(plain, 4194304),
    nodeType: typeReads(mixed, 98304),
    firstChild: read(hops, () => {
      let sum = 0;
      for (let i = 0; i < hops; i++) {
        const index = i & 255;
        sum += rows[index].firstChild === leaves[index];
      }
      return sum;
    }),
    parentNode: read(hops, () => {
      let sum = 0;
      for (let pass = 0; pass < hops / 64; pass++) {
        let node = ancestors[64];
        for (let i = 63; i >= 0; i--) {
          node = node.parentNode;
          sum += node === ancestors[i];
        }
      }
      return sum;
    }),
    nextSibling: read(hops, () => {
      let sum = 0;
      for (let pass = 0; pass < hops / mixed.length; pass++) {
        let node = mixed[0];
        for (let i = 0; i < mixed.length; i++) {
          sum += node === mixed[i];
          node = node.nextSibling;
        }
        if (node !== null) throw Error("sibling chain");
      }
      return sum;
    }),
    nextElementSibling: read(hops, () => {
      let sum = 0;
      for (let pass = 0; pass < hops / rows.length; pass++) {
        let node = rows[0];
        for (let i = 0; i < rows.length; i++) {
          sum += node === rows[i];
          node = node.nextElementSibling;
        }
        if (node !== null) throw Error("element sibling chain");
      }
      return sum;
    }),
    leafTextContent: read(stringReads, () => {
      let sum = 0;
      for (let i = 0; i < stringReads; i++) sum += leaves[i & 255].textContent.charCodeAt(6);
      return sum;
    }),
    // Each tree read visits 768 descendants and returns 2,048 ASCII characters.
    treeTextContent: read(treeReads, () => {
      let sum = 0;
      let text;
      for (let i = 0; i < treeReads; i++) {
        text = tree.textContent;
        sum += text.length + text.charCodeAt((i & 255) * 8 + 6);
      }
      if (text !== expectedText) throw Error("tree text");
      return sum;
    }),
    getAttributeHit: read(stringReads, () => {
      let sum = 0;
      for (let i = 0; i < stringReads; i++) {
        sum += rows[i & 255].getAttribute("data-key").charCodeAt(6);
      }
      return sum;
    }),
    getAttributeMiss: read(stringReads, () => {
      let sum = 0;
      for (let i = 0; i < stringReads; i++) sum += rows[i & 255].getAttribute("data-absent") === null;
      return sum;
    }),
    setAttributeSame: attributeWrites(false),
    setAttributeChange: attributeWrites(true),
    reparent: moves(false, 2048),
    reparentObserved: moves(true, 1024),
    dispatchEvent: dispatch(false, 2048),
    dispatchWithListener: dispatch(true, 1024),
  };
})()
