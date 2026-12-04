(async () => {
    const observe = shouldThrow => new Promise(resolve => {
        const order = [];
        const first = new PerformanceObserver(() => {
            order.push("A");
            queueMicrotask(() => {
                order.push("microtask");
                if (!shouldThrow) second.disconnect();
            });
            if (shouldThrow) throw new Error("observer threw");
        });
        const second = new PerformanceObserver(() => order.push("B"));
        const last = new PerformanceObserver(() => {
            first.disconnect();
            last.disconnect();
            resolve(order);
        });

        if (shouldThrow) {
            addEventListener("error", event => {
                event.preventDefault();
                order.push("error");
                queueMicrotask(() => {
                    order.push("error microtask");
                    second.disconnect();
                });
            }, { once: true });
            addEventListener("error", () => order.push("next error listener"), { once: true });
        }
        for (const observer of [first, second, last]) {
            observer.observe({ type: "mark" });
        }
        performance.mark("between-observers");
    });
    return [await observe(false), await observe(true)];
})()
