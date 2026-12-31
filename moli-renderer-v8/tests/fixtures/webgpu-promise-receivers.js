(async () => {
    const failures = [];
    const marker = new Error("conversion");
    let reads = 0;
    const options = { get featureLevel() { ++reads; throw marker; } };
    const lost = Object.getOwnPropertyDescriptor(GPUDevice.prototype, "lost").get;
    const operations = [
        GPU.prototype.requestAdapter,
        GPUAdapter.prototype.requestDevice,
        GPUDevice.prototype.createComputePipelineAsync,
        GPUDevice.prototype.createRenderPipelineAsync,
        GPUDevice.prototype.popErrorScope,
        GPUQueue.prototype.onSubmittedWorkDone,
        GPUBuffer.prototype.mapAsync,
        GPUShaderModule.prototype.getCompilationInfo,
        lost,
    ];
    async function rejects(name, call, matches) {
        let result;
        try { result = call(); }
        catch { failures.push(name + " threw synchronously"); return; }
        if (!(result instanceof Promise)) {
            failures.push(name + " did not return a Promise");
            return;
        }
        await result.then(
            () => failures.push(name + " fulfilled"),
            error => { if (!matches(error)) failures.push(name + " rejected with " + error); },
        );
    }
    for (const operation of operations) {
        await rejects(operation.name, () => operation.call({}, options), e => e instanceof TypeError);
    }
    if (reads !== 0) failures.push("converted arguments before checking receiver");
    const gpu = navigator.gpu;
    await rejects("proxy", () => GPU.prototype.requestAdapter.call(new Proxy(gpu, {}), options),
        e => e instanceof TypeError);
    await rejects("conversion", () => gpu.requestAdapter(options), e => e === marker);
    if (reads !== 1) failures.push("unexpected conversion count");
    const unavailable = gpu.requestAdapter({featureLevel: "unknown"});
    if (!(unavailable instanceof Promise) || await unavailable !== null) failures.push("valid receiver");
    try {
        GPU.prototype.getPreferredCanvasFormat.call({});
        failures.push("synchronous method accepted invalid receiver");
    } catch (error) {
        if (!(error instanceof TypeError)) failures.push("wrong synchronous exception");
    }
    return failures;
})()
