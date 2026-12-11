(view => {
    const isolated = view.crossOriginIsolated;
    const ticks = isolated ? 200 : 10;
    const performance = view.performance;
    const onGrid = (value, scale) =>
        Math.abs(value * scale - Math.round(value * scale)) < 1e-7;
    const matchesPrecision = samples =>
        samples.every(value => onGrid(value, ticks)) &&
        samples.some(value => !onGrid(value, 10)) === isolated;

    const now = [];
    const events = [];
    for (let index = 0; index < 512; index++) {
        now.push(performance.now());
        events.push(new view.Event("clock").timeStamp);
    }

    // Multiplying an epoch-sized double can move the result by a fraction
    // of a tick even when it represents a quantized time origin.
    const originTicks = performance.timeOrigin * ticks;
    return {
        isolated,
        now: matchesPrecision(now),
        events: matchesPrecision(events),
        eventTimeline: events.every((stamp, index) => stamp >= now[index]) &&
            events.at(-1) <= performance.now(),
        origin: performance.timeOrigin > 0 &&
            Math.abs(originTicks - Math.round(originTicks)) < 0.06
    };
})
