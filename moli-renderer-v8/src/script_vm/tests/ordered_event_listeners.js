(() => {
    const frame = document.body.appendChild(document.createElement("iframe"));
    for (const target of [document.createElement("button"), window, frame.contentWindow]) {
        const calls = [];
        const fire = () => target.dispatchEvent(new Event("click"));
        const check = expected => {
            fire();
            const actual = calls.splice(0).join(",");
            if (actual !== expected) throw new Error(target + " expected " + expected + " got " + actual);
        };
        function first() { calls.push("first"); }
        function second() { calls.push("second"); }
        function third() { calls.push("third"); }
        function replace() { target.onclick = second; calls.push("replace"); }

        let reads = 0;
        Object.defineProperty(target, "onprobe", {configurable: true, get() { ++reads; return first; }});
        target.dispatchEvent(new Event("probe"));
        if (reads) throw new Error("dispatch read an expando getter");
        delete target.onprobe;

        target.addEventListener("click", first);
        target.onclick = second;
        target.addEventListener("click", third);
        check("first,second,third");
        target.onclick = third;
        check("first,third,third");
        target.onclick = null;
        target.onclick = second;
        check("first,third,second");
        target.removeEventListener("click", first);
        target.removeEventListener("click", third);
        target.addEventListener("click", first);
        check("second,first");
        target.onclick = null;
        target.removeEventListener("click", first);

        target.addEventListener("click", replace, {once: true});
        target.onclick = first;
        check("replace,second");
        target.onclick = null;
        const controller = new AbortController();
        target.addEventListener("click", () => {
            calls.push("mutate");
            controller.abort();
            target.onclick = null;
            target.onclick = third;
            target.removeEventListener("click", second);
            target.addEventListener("click", second);
            fire();
        }, {once: true});
        target.onclick = first;
        target.addEventListener("click", first, {signal: controller.signal});
        target.addEventListener("click", second);
        check("mutate,third,second");
        target.onclick = event => {
            calls.push("stop");
            event.stopImmediatePropagation();
        };
        check("stop");
        target.onclick = null;
        target.removeEventListener("click", second);
    }
    const host = document.body.appendChild(document.createElement("div"));
    const inner = host.attachShadow({mode: "open"}).appendChild(document.createElement("button"));
    const phases = [];
    host.addEventListener("click", e => phases.push("capture:" + e.eventPhase), true);
    host.addEventListener("click", e => phases.push("bubble:" + e.eventPhase));
    host.onclick = e => phases.push("handler:" + e.eventPhase);
    inner.dispatchEvent(new Event("click", {composed: true}));
    if (phases.join() !== "capture:2,bubble:2,handler:2") throw new Error(phases);
    return "ok";
})()
