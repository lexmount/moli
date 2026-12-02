new Promise(resolve => {
    const order = [];
    const first = new PerformanceObserver(() => {
        order.push("A");
        queueMicrotask(() => {
            order.push("microtask");
            second.disconnect();
        });
    });
    const second = new PerformanceObserver(() => order.push("B"));
    const last = new PerformanceObserver(() => {
        first.disconnect();
        last.disconnect();
        resolve(order);
    });

    for (const observer of [first, second, last]) {
        observer.observe({ type: "mark" });
    }
    performance.mark("between-observers");
})
