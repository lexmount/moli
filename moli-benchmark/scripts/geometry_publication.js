// Called by bench-geometry-publication.py in fresh or retained CDP targets.
async function geometry(task, {kind, count, density, widths, batch, step, state}) {
    const byId = id => document.getElementById(id);
    const simple = ["sibling", "fixed", "percent", "move", "density", "deep", "translate"].includes(kind);
    const frame = '<iframe id="frame" srcdoc="<style>body{margin:0}'
        + 'div{width:70%;height:60%;background:green}</style><div id=tile></div>"></iframe>';
    const svg = '<svg id="plot"><rect id="bar" width="50%" height="100%" fill="navy"/></svg>';
    const styles = `body{margin:0;font:13px/16px sans-serif} #a{width:155px}
        #b>div{width:32px;height:1px;background:#037} #b>.relative{width:50%}
        iframe,svg{display:block;border:0;width:80%;height:34px}
        article{background:#cef} header{position:sticky;top:0;background:gold}
        table{border-collapse:collapse;width:100%} td{border:1px solid #489}`;

    function fixture() {
        const n = count;
        if (simple) {
            const moving = ["move", "deep", "translate"].includes(kind);
            const relative = kind === "density" ? Math.round(n * density / 100)
                : moving || kind === "percent" ? n : 0;
            const rows = '<div class="relative"></div>'.repeat(relative) + '<div></div>'.repeat(n - relative);
            const style = moving ? 'style="width:80px;height:72px;margin-left:auto"' : '';
            const branch = `<div id="b" ${style}>${rows}</div>`;
            if (kind === "deep")
                return '<div id="a">' + "<div>".repeat(48) + branch + "</div>".repeat(49);
            return kind === "sibling" ? '<div id="a"></div>' + branch : `<div id="a">${branch}</div>`;
        }
        const section = content => `<div id="a">${content}</div>`;
        const filler = '<aside><div style="height:1px;background:#eee"></div></aside>'.repeat(120);
        switch (kind) {
            case "list":
                return section('<div id="b" style="height:160px;overflow:auto"><header id="nav">Sticky</header>'
                    + '<article>Text in a wrapping list row.</article>'.repeat(n) + '</div>');
            case "table":
                return section('<table><tbody id="b">' + '<tr><td>left</td><td>right</td></tr>'.repeat(n)
                    + '</tbody></table>');
            case "svg":
                return section('<div id="b">' + svg
                    + '<svg><rect width="60%" height="60%" fill="#078"/></svg>'.repeat(n - 1) + '</div>');
            case "iframe":
                return section('<div id="b">' + frame + '<article>Below the frame.</article>'.repeat(n - 1) + '</div>');
            case "wrap":
                return section(`<div id="text" style="height:36px;background:#dfd">Words that can wrap between multiple lines.</div>
                    <article id="chip">small</article><article id="below">below</article>`) + filler;
            case "branches":
                return section(`<div id="pane" style="margin-left:auto;width:85px;height:68px;background:#ece">
                    <div id="inner" style="margin-left:auto;width:45px;background:orange">
                    <div id="leaf" style="height:19px;width:50%;background:navy"></div></div></div>
                    <div id="other" style="width:54px;margin-left:auto;height:16px;background:#078"></div>`) + filler;
            case "scroll":
                return section(`<div id="clip" style="width:100%;height:100px;overflow:scroll">
                    <header id="sticky">Sticky header</header>
                    <div id="wide" style="width:350px;height:160px;background:coral"></div>
                    <div id="tail" style="height:125px;background:green"></div></div>`) + filler;
            case "history":
                return section(`<div id="pane" style="width:84px;height:80px;overflow:auto;scrollbar-width:none">
                    <div id="content" style="width:360px;height:250px;background:coral"></div></div>`) + filler;
            case "embedded":
                return section(`<div id="left">${svg}${frame}</div><div id="right" style="width:70%"></div>`) + filler;
            default:
                throw new Error(kind);
        }
    }

    if (task === "load") {
        const size = state?.width ? `#a{width:${state.width}}` : "";
        const html = state?.html ?? `<!doctype html><style>${styles}${size}</style>${fixture()}`;
        document.open();
        document.write(html);
        document.close();
        if (innerWidth !== 450 || innerHeight !== 200 || devicePixelRatio !== 1)
            throw new Error("Unexpected viewport " + [innerWidth, innerHeight, devicePixelRatio]);
        if (state?.scroll) {
            for (const [id, x, y] of state.scroll) {
                byId(id).scrollLeft = x;
                byId(id).scrollTop = y;
            }
            scrollTo(...state.viewport);
        } else if (kind === "list") {
            byId("b").scrollTop = 64;
        }
        return;
    }

    const a = byId("a");
    const b = byId("b");
    const win = byId("frame");
    const identify = el => el && (el.id || el.localName);
    const rect = r => [r.left, r.top, r.width, r.height];
    if (task === "inspect") {
        const group = b && [b.firstElementChild, b.children[Math.floor(b.childElementCount / 2)], b.lastElementChild];
        const elements = Array.from(document.querySelectorAll("[id]"), el => {
            const range = document.createRange();
            if (el.id === "text") range.selectNodeContents(el);
            return [el.id, rect(el.getBoundingClientRect()), el.offsetWidth, el.offsetHeight,
                el.offsetLeft, el.offsetTop, identify(el.offsetParent), el.scrollWidth, el.scrollHeight,
                el.scrollLeft, el.scrollTop, el.clientWidth, el.clientHeight,
                el.id === "text" ? Array.from(range.getClientRects(), rect) : null];
        });
        const hits = [];
        for (const y of [2, 13, 31, 54, 74, 93, 120, 178])
            for (const x of [3, 37, 68, 87, 114, 138, 153, 174, 195, 221, 255, 342])
                hits.push(identify(document.elementFromPoint(x, y)));
        const child = win?.contentDocument;
        return {elements, hits, body: [document.body.scrollWidth, document.body.scrollHeight, scrollX, scrollY],
            rows: group?.map(el => [el.offsetWidth, el.offsetLeft, el.offsetTop, rect(el.getBoundingClientRect())]),
            frame: child && [win.contentWindow.innerWidth, win.contentWindow.innerHeight,
                rect(child.getElementById("tile").getBoundingClientRect()),
                ...[1, 27, 69, 107].map(x => identify(child.elementFromPoint(x, 5)))]};
    }
    if (task === "state") {
        if (b && kind !== "translate") return {width: a.style.width};
        return {html: "<!doctype html>" + document.documentElement.outerHTML, viewport: [scrollX, scrollY],
            scroll: Array.from(document.querySelectorAll("[id]"), el => [el.id, el.scrollLeft, el.scrollTop])
                .filter(([, x, y]) => x || y)};
    }
    if (task === "edit") {
        const style = (id, values) => Object.assign(byId(id).style, values);
        const width = w => a.style.width = w + "px";
        if (b && kind !== "translate") {
            if (step) width(widths[step - 1]);
            return widths.length;
        }
        if (kind === "history") {
            // A cold document cannot tell us the position saved before an
            // element stopped scrolling. Check the retained history explicitly.
            const pane = byId("pane");
            const actions = [
                [() => pane.scrollTo(85, 65), 85, 65],
                [() => style("pane", {overflow:"clip"}), 0, 0],
                [() => {pane.scrollTop = 0; pane.scrollLeft = 44;}, 0, 0],
                [() => style("pane", {overflow:"auto"}), 85, 65],
                [() => {style("pane", {display:"none"}); pane.scrollTo(0, 0);}, 0, 0],
                [() => style("pane", {display:"block"}), 85, 65],
                [() => {style("a", {display:"none"}); pane.scrollTo(44, 19);}, 0, 0],
                [() => style("a", {display:"block"}), 85, 65],
                [() => {style("pane", {overflow:"visible"}); pane.scrollTop = 19;}, 0, 0],
                [() => style("pane", {overflow:"auto"}), 85, 65],
                [() => {style("pane", {overflow:"hidden"}); pane.scrollTo(44, 19);}, 44, 19],
                [() => style("content", {width:"108px", height:"98px"}), 24, 18],
                [() => style("content", {width:"360px", height:"250px"}), 24, 18],
            ];
            if (step) {
                const [edit, x, y] = actions[step - 1];
                edit();
                if (pane.scrollLeft !== x || pane.scrollTop !== y)
                    throw new Error("Unexpected scroll history at step " + step + ": " + [pane.scrollLeft, pane.scrollTop]);
            }
            return actions.length;
        }
        const actions = {
            translate: [
                () => width(184),
                () => width(211.25),
                () => width(99.75),
                () => width(155),
                () => {width(208); scrollTo(0, 37);},
                () => width(183.5),
                () => {width(222); b.firstElementChild.style.width = "70%";},
                () => {width(154); style("b", {transform:"scale(0.9)"});},
                () => {width(207); style("b", {transform:"none"});},
                () => {width(153); style("b", {overflow:"hidden"});},
                () => {width(217); style("b", {overflow:"visible"});},
                () => width(193),
                () => {width(200); style("a", {overflow:"auto", height:"62px"}); a.scrollTop = 12;},
                () => {a.removeAttribute("style"); width(190);},
            ],
            wrap: [
                () => width(155),
                () => {width(60); width(155);},
                () => width(210),
                () => width(91.25),
                () => {width(230); style("chip", {position:"relative", top:"12px", zIndex:"4"});},
                () => {width(176); style("below", {opacity:"0.6", position:"relative", zIndex:"5"});},
                () => {width(205); byId("text").textContent = "New lines, different ranges and different fragments.";},
                () => byId("chip").outerHTML = '<article id="replacement">replaced</article>',
            ],
            branches: [
                () => width(245),
                () => {width(180.25); style("inner", {width:"66px"});},
                () => {width(236.75); style("pane", {height:"49px"});},
                () => {width(217); style("inner", {transform:"translateX(-12.5px) scale(1.25)"});},
                () => {width(152); style("pane", {zoom:"1.25"});},
                () => {width(201); style("pane", {direction:"rtl"});},
                () => byId("other").append(byId("leaf")),
                () => {width(155); byId("inner").append(byId("leaf"));},
            ],
            scroll: [
                () => {byId("clip").scrollLeft = 140; byId("clip").scrollTop = 154;},
                () => {width(252); style("wide", {height:"80px"});},
                () => {width(126.5); style("clip", {direction:"rtl"});},
                () => byId("clip").scrollLeft = -200,
                () => {width(195); style("wide", {marginLeft:"-35px", width:"240px"});},
                () => {width(171); style("clip", {overflowX:"hidden", height:"142px"});},
                () => {style("wide", {width:"115px"}); style("tail", {height:"12px"});},
            ],
            embedded: [
                () => width(192.5),
                () => {width(233); style("plot", {height:"47px"});},
                () => style("frame", {width:"114px", height:"56px"}),
                () => byId("right").append(byId("plot")),
                () => byId("right").prepend(win),
                () => {width(164); byId("bar").setAttribute("width", "74%");},
                () => {byId("left").append(win); style("frame", {width:"80%"});},
                () => byId("plot").remove(),
                () => win.remove(),
            ],
        }[kind];
        if (step) actions[step - 1]();
        return actions.length;
    }

    const last = b.lastElementChild;
    if (task === "animate") {
        const times = [];
        for (const w of widths) {
            times.push(await new Promise(resolve => requestAnimationFrame(resolve)));
            a.style.width = w + "px";
        }
        times.push(await new Promise(resolve => requestAnimationFrame(resolve)));
        return {frame_ms: times.slice(1).map((t, i) => t - times[i])};
    }
    const samples = {layout: [], first: [], repeat: [], batch: [], hit: []};
    const values = [];
    const nodes = b.children;
    const length = task === "read" ? Math.min(batch, nodes.length) : 0;
    const targets = Array.from({length}, (_, i) => nodes[Math.floor(i * nodes.length / length)]);
    const start = performance.now();
    for (const w of widths) {
        const t = performance.now();
        a.style.width = w + "px";
        const size = a.offsetWidth;
        const read = () => [size, last.offsetWidth, last.offsetLeft, a.scrollHeight];
        if (task === "read") {
            samples.layout.push(performance.now() - t);
            let t0 = performance.now();
            const first = rect(last.getBoundingClientRect());
            samples.first.push(performance.now() - t0);
            t0 = performance.now();
            let again;
            for (let i = 0; i < 32; i++) again = rect(last.getBoundingClientRect());
            samples.repeat.push(performance.now() - t0);
            t0 = performance.now();
            let checked = 0;
            for (const el of targets) {
                const r = el.getBoundingClientRect();
                checked += r.x + r.y + r.width + r.height;
            }
            samples.batch.push(performance.now() - t0);
            t0 = performance.now();
            const hits = [15, 90, 126, 152, 187].map(x => identify(document.elementFromPoint(x, 9)));
            samples.hit.push(performance.now() - t0);
            values.push([...read(), first, again, checked, hits]);
        } else {
            const result = read();
            if (kind === "density") result.push(b.firstElementChild.offsetWidth);
            samples.layout.push(performance.now() - t);
            values.push(result);
        }
    }
    return {elapsed_ms: performance.now() - start, samples, values, length};
}
