(() => {
  // Count output DOM nodes, including text. The destination, fragment shell
  // and any synthetic parser nodes are excluded. All HTML is built once.
  const rows = 400;
  const html = (shape, size = rows, prefix = "SKU-") => {
    const parts = [];
    const text = [];
    for (let i = 0; i < size; ++i) {
      const key = prefix + i;
      const value = String((i * 31 + 17) % 10007);
      const attrs = shape === "attrs" ? ' class="row" data-row="' + i + '"' : "";
      const contents = shape === "empty" ? ""
        : shape === "plain" ? key + value
        : "<b>" + key + "</b><i>" + value + "</i>";
      parts.push("<li" + attrs + ">" + contents + "</li>");
      text.push(shape === "empty" ? "" : key + value);
    }
    const width = shape === "empty" ? 1 : shape === "plain" ? 2 : 5;
    return {
      source: parts.join(""), size, width, shape,
      first: text[0], last: text[size - 1], count: size * width,
    };
  };
  const empty = html("empty");
  const plain = html("plain");
  const nested = html("nested");
  const attrs = html("attrs");
  const replacements = [html("nested", 128), html("nested", 128, "ALT-")];

  // Check cardinality and both ends without materializing every JS wrapper.
  // Plain and nested rows have exactly the same text.
  function checkRows(root, data) {
    const n = root.childElementCount;
    const first = root.firstChild;
    const last = root.lastChild;
    if (n !== data.size || first.localName !== "li" || last.localName !== "li" ||
        first.textContent !== data.first || last.textContent !== data.last ||
        (data.width === 5 && (first.firstChild.localName !== "b" || last.lastChild.localName !== "i")) ||
        (data.shape === "attrs" && (first.getAttribute("class") !== "row" ||
          last.getAttribute("data-row") !== String(n - 1)))) {
      throw new Error("Incorrect parsed rows for " + data.shape);
    }
    return n * data.width + data.first.length + data.last.length;
  }

  // Keep the allocation loop free of DOM property reads. The result must
  // be fresh on every call. Inspect one sample at the end of each batch.
  function allocation(count, width, make, type, text) {
    return {
      count: count * width, unit: "nodes",
      run() {
        let last = null;
        let fresh = 0;
        for (let i = 0; i < count; ++i) {
          const node = make();
          fresh += node !== last;
          last = node;
        }
        if (fresh !== count || last.nodeType !== type || last.textContent !== text ||
            (width === 5 && last.childElementCount !== 2)) {
          throw new Error("Incorrect creation or clone result");
        }
        return fresh * width + last.nodeType;
      },
    };
  }

  // Lazily create DOM fixtures so unselected cases add no live roots or ranges.
  let seed;
  function clone(deep) {
    if (!seed) {
      seed = document.createElement("li");
      seed.innerHTML = "<b>SKU-0</b><i>17</i>";
    }
    return seed.cloneNode(deep);
  }

  // The range and innerHTML cases share context tag, source and checks.
  // A contextual fragment stops before insertion into the destination.
  function parse(data, batches, fragment) {
    let range;
    return {
      count: batches * data.count, unit: "nodes",
      run() {
        if (fragment && !range) {
          range = document.createRange();
          range.selectNodeContents(document.createElement("div"));
        }
        let sum = 0;
        for (let i = 0; i < batches; ++i) {
          let tree;
          if (fragment) {
            tree = range.createContextualFragment(data.source);
          } else {
            tree = document.createElement("div");
            tree.innerHTML = data.source;
          }
          sum += checkRows(tree, data);
        }
        return sum;
      },
    };
  }

  // Replace an existing tree of the same shape each time. Alternate equal
  // length content to require a real replacement. Count only new nodes.
  // Connected cases do no geometry reads and never request a layout flush.
  function replace(connected) {
    const boxes = [];
    const batches = 4;
    let version = 0;
    return {
      count: batches * replacements[0].count, unit: "nodes",
      run() {
        if (boxes.length === 0) {
          if (connected && !document.body) {
            document.documentElement.appendChild(document.createElement("body"));
          }
          for (let i = 0; i < batches; ++i) {
            const box = document.createElement("div");
            if (connected) document.body.appendChild(box);
            box.innerHTML = replacements[version].source;
            boxes.push(box);
          }
        }
        version ^= 1;
        const data = replacements[version];
        let sum = 0;
        for (const box of boxes) {
          box.innerHTML = data.source;
          if (box.isConnected !== connected) throw new Error("Wrong insertion scope");
          sum += checkRows(box, data);
        }
        return sum;
      },
    };
  }

  // Prebuild once during warmup. Move the exact same 400 leaf nodes between
  // two fragments, keeping all wrappers alive in both cases. No parsing,
  // cloning, allocation of new DOM nodes or per-row getters in the hot loop.
  function transfer(bulk, batches) {
    let source, target, items;
    return {
      count: rows * batches, unit: "nodes",
      run() {
        if (!source) {
          source = document.createDocumentFragment();
          target = document.createDocumentFragment();
          items = Array.from({ length: rows }, () => document.createElement("li"));
          for (const item of items) source.appendChild(item);
        }
        let sum = 0;
        for (let i = 0; i < batches; ++i) {
          if (bulk) {
            target.appendChild(source);
          } else {
            for (const item of items) target.appendChild(item);
          }
          if (source.firstChild !== null || target.firstChild !== items[0] ||
              target.lastChild !== items[rows - 1]) {
            throw new Error("Fragment transfer lost order or identity");
          }
          sum += target.childElementCount;
          const old = source;
          source = target;
          target = old;
        }
        if (sum !== rows * batches) throw new Error("Fragment transfer lost nodes");
        return sum;
      },
    };
  }

  return {
    createElement: allocation(4096, 1, () => document.createElement("li"), 1, ""),
    createTextNode: allocation(4096, 1, () => document.createTextNode("SKU-0"), 3, "SKU-0"),
    cloneShallow: allocation(4096, 1, () => clone(false), 1, ""),
    cloneDeep: allocation(800, 5, () => clone(true), 1, "SKU-017"),
    fragmentPlain: parse(plain, 8, true),
    fragmentNested: parse(nested, 4, true),
    fragmentAttrs: parse(attrs, 4, true),
    innerEmpty: parse(empty, 16, false),
    innerPlain: parse(plain, 8, false),
    innerNested: parse(nested, 4, false),
    innerAttrs: parse(attrs, 4, false),
    replaceDetached: replace(false),
    replaceConnected: replace(true),
    appendManual: transfer(false, 4),
    appendFragment: transfer(true, 24),
  };
})()
