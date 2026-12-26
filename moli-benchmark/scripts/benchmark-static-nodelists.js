// Installed once per fresh target. Timed calls return a scalar, never a remote
// object that could accidentally keep the measured snapshots alive in CDP.
({kind, width, read, observers = 1}) => {
    const check = (condition, message) => {
        if (!condition) throw Error(message);
    };
    const held = [];
    globalThis.release = () => { held.length = 0; };
    // Weak probes are installed only by the retention diagnostics.
    const probes = [];
    globalThis.watch = () => {
        const step = Math.ceil(held.length / 64);
        for (let i = 0; i < held.length; i += step) probes.push(new WeakRef(held[i]));
        return probes.length;
    };
    globalThis.survivors = () => probes.filter(ref => ref.deref() !== undefined).length;
    const elements = Array.from({length: width}, () => document.createElement("b"));
    const a = document.createDocumentFragment();
    const b = document.createDocumentFragment();
    for (const element of elements) a.appendChild(element);

    function consume(nodes) {
        if (read === "hold") {
            held.push(nodes);
            return 1;
        }
        check(nodes.length === width, "length");
        if (read === "edges") {
            check(nodes[0] === elements[0] && nodes.item(width - 1) === elements[width - 1], "edges");
        } else if (read === "all") {
            for (let i = 0; i < width; i++) check(nodes[i] === elements[i], "index");
        }
        return width;
    }
    globalThis.verify = () => {
        for (const list of held) {
            check(list.length === width, "held length");
            if (width) check(list[0] === elements[0] && list.item(width - 1) === elements[width - 1], "held order");
        }
        return held.length;
    };
    if (kind === "reuse") {
        // Time one access path per target on an already constructed snapshot.
        let nodes;
        if (observers) {
            const watcher = new MutationObserver(() => {});
            watcher.observe(a, {childList: true});
            b.appendChild(a);
            nodes = watcher.takeRecords()[0].removedNodes;
            watcher.disconnect();
        } else {
            nodes = a.querySelectorAll("b");
        }
        const i = width - 1;
        const expected = read === "length" ? width : elements[i];
        const lookup = {
            item: () => nodes.item(i),
            index: () => nodes[i],
            length: () => nodes.length,
        }[read];
        globalThis.run = count => {
            let hits = 0;
            for (let n = 0; n < count; ++n) hits += lookup() === expected;
            check(hits === count, "identity");
            return hits;
        };
    } else if (kind === "query" || kind === "live" || kind === "cached") {
        const root = document.createElement("div");
        root.appendChild(a);
        const cached = kind === "cached" ? root.querySelectorAll("b") : null;
        globalThis.run = count => {
            let sum = 0;
            for (let i = 0; i < count; ++i)
                sum += consume(cached ?? (kind === "live" ? root.children : root.querySelectorAll("b")));
            return sum;
        };
    } else if (kind === "app") {
        if (!document.documentElement) document.appendChild(document.createElement("html"));
        if (!document.body) document.documentElement.appendChild(document.createElement("body"));
        const list = document.createElement("section");
        document.body.appendChild(list);
        let callbacks = 0, added = 0, removed = 0;
        const observer = new MutationObserver(records => {
            ++callbacks;
            for (const record of records) {
                added += record.addedNodes.length;
                removed += record.removedNodes.length;
            }
        });
        const html = Array.from({length: width}, (_, i) =>
            '<div class="result" style="height:18px"><span>Item ' + i + '</span></div>').join("");
        list.innerHTML = html;
        if (observers) observer.observe(list, {childList: true});
        globalThis.run = async count => {
            callbacks = added = removed = 0;
            let sum = 0;
            for (let i = 0; i < count; ++i) {
                list.innerHTML = html;
                const rows = list.querySelectorAll(".result");
                rows[i % width].classList.add("active");
                check(rows.length === width && list.offsetHeight === 18 * width, "render");
                sum += rows.length;
                await Promise.resolve();
            }
            check(callbacks === observers * count && added === observers * sum && removed === added,
                  "app callbacks " + JSON.stringify([callbacks, added, removed]));
            return sum;
        };
    } else {
        let delivered = 0;
        function inspect(records) {
            let sum = 0;
            for (let i = 0; i < records.length; ++i) {
                const record = records[i];
                if (read === "unread") {
                    check(record.type === "childList", "record type");
                } else if (kind === "attr") {
                    check(record.addedNodes.length === 0 && record.removedNodes.length === 0, "attribute");
                } else {
                    const nodes = i % 2 ? record.addedNodes : record.removedNodes;
                    const empty = i % 2 ? record.removedNodes : record.addedNodes;
                    check(empty.length === 0 && consume(nodes) > 0, "child list");
                }
                ++sum;
            }
            return sum;
        }
        const watchers = Array.from({length: observers}, () => {
            const watcher = new MutationObserver(records => { delivered += inspect(records); });
            if (kind === "attr") {
                watcher.observe(elements[0], {attributes: true});
            } else {
                watcher.observe(a, {childList: true});
                watcher.observe(b, {childList: true});
            }
            return watcher;
        });
        const mutate = count => {
            for (let i = 0; i < count; ++i) {
                if (kind === "attr") {
                    elements[0].setAttribute("data-i", String(i));
                } else if (kind === "direct") {
                    b.appendChild(elements[0]);
                    a.appendChild(elements[0]);
                } else {
                    b.appendChild(a);
                    a.appendChild(b);
                }
            }
        };
        if (kind === "cached-pair") {
            mutate(1);
            const nodes = watchers[0].takeRecords()[0].removedNodes;
            globalThis.run = count => {
                let sum = 0;
                for (let i = 0; i < count; ++i) sum += consume(nodes);
                return sum;
            };
        } else if (kind === "callback" || kind === "direct") {
            globalThis.run = async count => {
                delivered = 0;
                for (let i = 0; i < count; ++i) {
                    mutate(1);
                    await Promise.resolve();
                }
                check(delivered === 4 * count * observers, "callback " + delivered);
                return delivered;
            };
        } else {
            globalThis.run = count => {
                mutate(count);
                if (!observers) return a.childNodes.length;
                let sum = 0;
                for (const observer of watchers) sum += inspect(observer.takeRecords());
                check(sum === (kind === "attr" ? 1 : 4) * count * observers, "records " + sum);
                return sum;
            };
        }
    }
    return true;
}
