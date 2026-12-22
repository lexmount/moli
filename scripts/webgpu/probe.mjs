export async function probe() {
    const make = () =>
        typeof document === 'object' ? document.createElement('canvas') : new OffscreenCanvas(3, 2);
    const canvas = make();
    canvas.width = 3;
    canvas.height = 2;
    const ctx = canvas.getContext('webgpu');
    const api = navigator.gpu;
    const out = {
        secure: isSecureContext,
        gpuProperty: 'gpu' in navigator,
        gpuInterface: typeof GPU,
        canvasInterface: typeof GPUCanvasContext,
        context: ctx?.constructor.name ?? null,
        sameContext: !!ctx && ctx === canvas.getContext('webgpu'),
        canSwitchTo2D: !!canvas.getContext('2d'),
    };
    if (!api) return out;
    out.globals = Object.getOwnPropertyNames(globalThis).filter(k => /^(GPU|WGSL)/.test(k));
    out.namespace = [Object.prototype.toString.call(GPUBufferUsage), GPUBufferUsage.MAP_READ];
    out.labelSetter = Object.getOwnPropertyDescriptor(GPUBuffer.prototype, 'label').set.name;
    out.sameGPU = api === navigator.gpu;
    out.preferred = api.getPreferredCanvasFormat();
    const features = api.wgslLanguageFeatures;
    const visited = [];
    features.forEach(function (value, key, owner) {
        if (key === value && owner === features && this === api) visited.push(value);
    }, api);
    out.language = {
        tag: Object.prototype.toString.call(features),
        same: features === api.wgslLanguageFeatures,
        readonly: !('add' in features || 'delete' in features || 'clear' in features),
        iterable: features[Symbol.iterator] === features.values,
        entries: [...features.entries()].every(([k, v]) => k === v && features.has(k)),
        values: [...features],
        size: features.size,
        visited,
    };
    out.canvasOwner = ctx.canvas === canvas;
    out.configuration = ctx.getConfiguration();
    try {
        ctx.getCurrentTexture();
    } catch (e) {
        out.beforeConfigure = e.name;
    }
    const error = new GPUValidationError('test');
    const event = new GPUUncapturedErrorEvent('uncapturederror', { error });
    out.errors = [
        error instanceof GPUError,
        event.error === error,
        event.error.message,
        new GPUPipelineError('test', { reason: 'validation' }).reason,
    ];
    const request = api.requestAdapter();
    out.promise = request instanceof Promise;
    const adapter = await request;
    out.adapter = adapter?.constructor.name ?? null;
    if (!adapter) {
        try {
            const invalid = api.requestAdapter({ powerPreference: 'invalid' });
            out.rejected = invalid instanceof Promise;
            await invalid;
        } catch (e) {
            out.badPreference = e.name;
        }
        out.fallback = await api.requestAdapter({ forceFallbackAdapter: true });
        out.compatibility = await api.requestAdapter({ featureLevel: 'compatibility' });
        return out;
    }
    out.fallback = adapter.info.isFallbackAdapter;
    const dev = await adapter.requestDevice();
    try {
        out.capabilities = [adapter.features, dev.features].every(
            (set) => set instanceof GPUSupportedFeatures && !('add' in set),
        );
        out.limit = adapter.limits.maxTextureDimension2D;
        ctx.configure({ device: dev, format: out.preferred });
        dev.pushErrorScope('validation');
        dev.createShaderModule({ code: 'invalid shader' });
        out.invalidWGSL = (await dev.popErrorScope())?.constructor.name;
        // The native build must accept the language extensions it advertises.
        const requires = [...features].map(name => 'requires ' + name + ';').join('\n');
        const module = dev.createShaderModule({
            code: `${requires}
@group(0) @binding(0) var<storage, read_write> dst: array<u32>;
@compute @workgroup_size(1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    dst[id.x] = id.x * id.x + 1u;
}

@vertex
fn vs(@builtin(vertex_index) n: u32) -> @builtin(position) vec4f {
    let v = array(vec2f(-1, -1), vec2f(3, -1), vec2f(-1, 3));
    return vec4f(v[n], 0, 1);
}

@fragment
fn fs(@builtin(position) p: vec4f) -> @location(0) vec4f {
    return vec4f(select(0., 1., p.x < 1.), select(0., 1., p.y < 1.),
                 select(0., 1., p.x > 2.), 1.);
}
`,
        });
        const compute = dev.createComputePipeline({
            layout: 'auto',
            compute: { module, entryPoint: 'main' },
        });
        const draw = dev.createRenderPipeline({
            layout: 'auto',
            vertex: { module, entryPoint: 'vs' },
            fragment: { module, entryPoint: 'fs', targets: [{ format: out.preferred }] },
        });
        const output = dev.createBuffer({
            size: 16,
            usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC,
        });
        const read = dev.createBuffer({
            size: 16,
            usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST,
        });
        const group = dev.createBindGroup({
            layout: compute.getBindGroupLayout(0),
            entries: [{ binding: 0, resource: { buffer: output } }],
        });
        const enc = dev.createCommandEncoder();
        const cp = enc.beginComputePass();
        cp.setPipeline(compute);
        cp.setBindGroup(0, group);
        cp.dispatchWorkgroups(4);
        cp.end();
        enc.copyBufferToBuffer(output, 0, read, 0, 16);
        // Acquire after asynchronous work. The previous texture can expire at a rendering update.
        const texture = ctx.getCurrentTexture();
        out.sameTexture = texture === ctx.getCurrentTexture();
        const rp = enc.beginRenderPass({
            colorAttachments: [
                {
                    view: texture.createView(),
                    loadOp: 'clear',
                    clearValue: [1, 0, 1, 1],
                    storeOp: 'store',
                },
            ],
        });
        rp.setPipeline(draw);
        rp.draw(3);
        rp.end();
        dev.queue.submit([enc.finish()]);
        out.sameAfterSubmit = texture === ctx.getCurrentTexture();
        const dest = new OffscreenCanvas(3, 2).getContext('2d');
        dest.drawImage(canvas, 0, 0);
        out.pixels = Array.from(dest.getImageData(0, 0, 3, 2).data);
        await read.mapAsync(GPUMapMode.READ);
        const range = read.getMappedRange();
        out.result = Array.from(new Uint32Array(range));
        read.unmap();
        out.bytesAfterUnmap = range.byteLength;
    } finally {
        dev.destroy();
    }
    out.lostReason = (await dev.lost).reason;
    return out;
}

export async function lifecycle() {
    const device = await (await navigator.gpu.requestAdapter()).requestDevice();
    const out = {};
    try {
        device.createBuffer({ size: 6, usage: GPUBufferUsage.INDEX, mappedAtCreation: true });
    } catch (e) {
        out.unaligned = e.name;
    }
    const canvas = new OffscreenCanvas(2, 1);
    const ctx = canvas.getContext('webgpu');
    const format = 'rgba8unorm';
    const read = (source) => {
        const c = new OffscreenCanvas(1, 1).getContext('2d');
        c.drawImage(source, 0, 0);
        return Array.from(c.getImageData(0, 0, 1, 1).data);
    };
    ctx.configure({ device, format, usage: GPUTextureUsage.COPY_DST, alphaMode: 'premultiplied' });
    const old = ctx.getCurrentTexture();
    canvas.width = 3;
    const texture = ctx.getCurrentTexture();
    out.resized = [texture !== old, texture.width, texture.usage];
    device.queue.writeTexture({ texture }, new Uint8Array([128, 0, 0, 128]), {}, [1, 1]);
    out.alpha = read(canvas);
    out.bitmap = read(canvas.transferToImageBitmap());
    out.reset = read(canvas);
    ctx.unconfigure();
    out.unconfigured = ctx.getConfiguration() === null;
    ctx.configure({
        device,
        format: 'bgra8unorm',
        alphaMode: 'premultiplied',
        usage: GPUTextureUsage.COPY_DST | GPUTextureUsage.RENDER_ATTACHMENT,
    });
    const source = new ImageData(new Uint8ClampedArray([255, 0, 0, 128]), 1, 1);
    device.queue.copyExternalImageToTexture(
        { source },
        { texture: ctx.getCurrentTexture(), premultipliedAlpha: true },
        [1, 1],
    );
    source.data.fill(0);
    out.external = read(canvas);
    ctx.configure({ device, format });
    const encoder = device.createCommandEncoder();
    encoder
        .beginRenderPass({
            colorAttachments: [
                {
                    view: ctx.getCurrentTexture().createView(),
                    loadOp: 'clear',
                    clearValue: [0, 1, 0, 1],
                    storeOp: 'store',
                },
            ],
        })
        .end();
    device.queue.submit([encoder.finish()]);
    out.snapshot = read(await createImageBitmap(canvas));
    const blob = await canvas.convertToBlob();
    out.png = blob.type === 'image/png' && blob.size > 0;
    device.pushErrorScope('validation');
    const shader = device.createShaderModule({ code: '/* abc */ Invalid shader' });
    const errors = await shader.getCompilationInfo();
    out.diagnostic = errors.messages[0].type;
    await device.popErrorScope();
    out.uncaptured = await new Promise((resolve) => {
        device.onuncapturederror = (e) =>
            resolve(e.error instanceof GPUValidationError && e.target === device);
        device.createBuffer({ size: 4, usage: 0 });
        // Flush the queue on engines that batch device validation messages.
        void device.queue.onSubmittedWorkDone();
    });
    device.onuncapturederror = null;
    const buffer = device.createBuffer({
        usage: GPUBufferUsage.MAP_WRITE | GPUBufferUsage.COPY_SRC,
        mappedAtCreation: true,
        size: 16,
    });
    const data = buffer.getMappedRange();
    new Uint32Array(data)[1] = 1234;
    try {
        structuredClone(data, { transfer: [data] });
    } catch (e) {
        out.transfer = e.name;
    }
    buffer.unmap();
    await buffer.mapAsync(GPUMapMode.WRITE);
    const next = buffer.getMappedRange();
    out.remapped = new Uint32Array(next)[1];
    device.destroy();
    out.detached = next.byteLength;
    return out;
}

// Exercise explicit layouts, the asynchronous pipeline and writeBuffer element offsets.
export async function explicitLayout() {
    const device = await (await navigator.gpu.requestAdapter()).requestDevice();
    const m = device.createShaderModule({
        code: '@group(0) @binding(0) var<storage, read_write> dst: array<u32>; @compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3u) { dst[id.x] += 42u; }',
    });
    const layout = device.createBindGroupLayout({
        entries: [{ binding: 0, visibility: GPUShaderStage.COMPUTE, buffer: { type: 'storage' } }],
    });
    device.pushErrorScope('validation');
    try {
        await device.createComputePipelineAsync({
            layout: 'auto',
            compute: { module: m, entryPoint: 'missing' },
        });
        throw new Error('Invalid entry point accepted');
    } catch (e) {
        if (!(e instanceof GPUPipelineError && e instanceof DOMException && e.reason === 'validation'))
            throw e;
    }
    if (await device.popErrorScope()) throw new Error('Async error reached device error scope');
    const pipeline = await device.createComputePipelineAsync({
        layout: device.createPipelineLayout({ bindGroupLayouts: [layout] }),
        compute: { module: m, entryPoint: 'main' },
    });
    const buffer = device.createBuffer({
        size: 16,
        usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST | GPUBufferUsage.COPY_SRC,
    });
    const result = device.createBuffer({
        size: 16,
        usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST,
    });
    const source = new Uint32Array([0, 1, 2, 3, 4, 0]);
    device.queue.writeBuffer(buffer, 0, source, 1, 4);
    source.fill(0);
    const group = device.createBindGroup({ layout, entries: [{ binding: 0, resource: { buffer } }] });
    const encoder = device.createCommandEncoder();
    const pass = encoder.beginComputePass();
    pass.setPipeline(pipeline);
    pass.setBindGroup(0, group);
    pass.dispatchWorkgroups(4);
    pass.end();
    encoder.copyBufferToBuffer(buffer, 0, result, 0, 16);
    device.queue.submit([encoder.finish()]);
    await result.mapAsync(GPUMapMode.READ);
    const read = Array.from(new Uint32Array(result.getMappedRange()));
    result.unmap();
    device.destroy();
    return read;
}

// Exercise WebIDL conversion through real work. Treating a Set as an empty
// array-like object would leave the sentinel in the mapped buffer.
export async function conversions() {
    const adapter = await navigator.gpu.requestAdapter();
    const bad = await adapter.requestDevice({ requiredFeatures: new Set(['invalid-feature-name']) }).then(
        () => 'accepted',
        (e) => e.name,
    );
    const sentinel = new Error('iterator');
    const throws = {
        get [Symbol.iterator]() {
            throw sentinel;
        },
    };
    const rejected = await adapter.requestDevice({ requiredFeatures: throws }).then(
        () => false,
        (e) => e === sentinel,
    );
    const device = await adapter.requestDevice();
    const buffer = device.createBuffer({ size: 4, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST });
    device.queue.writeBuffer(buffer, 0, new Uint32Array([42]));
    const encoder = device.createCommandEncoder();
    encoder.clearBuffer(buffer);
    device.queue.submit(new Set([encoder.finish()]));
    await buffer.mapAsync(GPUMapMode.READ);
    const cleared = new Uint32Array(buffer.getMappedRange())[0];
    buffer.unmap();
    let reads = 0;
    const texture = (size) =>
        device.createTexture({
            size,
            format: 'rgba8unorm',
            usage: GPUTextureUsage.RENDER_ATTACHMENT,
        });
    const sized = texture({
        get [Symbol.iterator]() {
            reads++;
            return function* () {
                yield 5;
                yield 2;
            };
        },
        get width() {
            throw new Error('unexpected dictionary conversion');
        },
    });
    const errors = [
        () => device.queue.submit({ length: 0 }),
        () => device.queue.submit([{}]),
        () => texture([]),
        () => texture({ height: 2 }),
        () => texture([-1]),
        () => texture([1, 2, 3, 4]),
        () =>
            device.createCommandEncoder().beginRenderPass({
                colorAttachments: [
                    {
                        view: sized.createView(),
                        loadOp: 'clear',
                        storeOp: 'store',
                        clearValue: [1, 2],
                    },
                ],
            }),
    ].map((fn) => {
        try {
            fn();
            return 'accepted';
        } catch (e) {
            return e.name;
        }
    });
    const result = { bad, rejected, cleared, reads, size: [sized.width, sized.height], errors };
    device.destroy();
    return result;
}

// A presentation readback must never grant the application COPY_SRC.
// A rejected command buffer must not execute even its otherwise valid prefix.
export async function copyValidation() {
    const device = await (await navigator.gpu.requestAdapter()).requestDevice();
    const { queue } = device;
    const canvas = new OffscreenCanvas(1, 1);
    const context = canvas.getContext('webgpu');
    const format = 'rgba8unorm';
    const { COPY_SRC, COPY_DST, RENDER_ATTACHMENT } = GPUTextureUsage;
    const buffer = device.createBuffer({ size: 4, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST });
    const read = async () => {
        await buffer.mapAsync(GPUMapMode.READ);
        const value = [...new Uint8Array(buffer.getMappedRange())];
        buffer.unmap();
        return value;
    };
    const error = async () => (await device.popErrorScope())?.constructor.name ?? null;
    const output = {};
    for (const toBuffer of [true, false]) {
        context.configure({ device, format });
        const source = { texture: context.getCurrentTexture() };
        const dest = device.createTexture({ size: [1], format, usage: COPY_DST });
        queue.writeBuffer(buffer, 0, new Uint8Array([9, 8, 7, 6]));
        device.pushErrorScope('validation');
        const enc = device.createCommandEncoder();
        enc.clearBuffer(buffer);
        if (toBuffer) enc.copyTextureToBuffer(source, { buffer }, [1]);
        else enc.copyTextureToTexture(source, { texture: dest }, [1]);
        const commands = enc.finish();
        const finishError = await error();
        device.pushErrorScope('validation');
        queue.submit([commands]);
        output[toBuffer ? 'buffer' : 'texture'] = [finishError, await error(), await read()];
    }
    const source = new ImageData(new Uint8ClampedArray([255, 0, 0, 255]), 1, 1);
    for (const usage of [COPY_SRC | COPY_DST, COPY_SRC | COPY_DST | RENDER_ATTACHMENT]) {
        const texture = device.createTexture({ size: [1], format, usage });
        device.pushErrorScope('validation');
        queue.copyExternalImageToTexture({ source }, { texture }, [1]);
        const captured = await error();
        const enc = device.createCommandEncoder();
        enc.copyTextureToBuffer({ texture }, { buffer }, [1]);
        queue.submit([enc.finish()]);
        output[usage & RENDER_ATTACHMENT ? 'allowed' : 'denied'] = [captured, await read()];
    }
    device.destroy();
    return output;
}

export async function configuration() {
    const device = await (await navigator.gpu.requestAdapter()).requestDevice();
    const canvas = new OffscreenCanvas(2, 2);
    const context = canvas.getContext('webgpu');
    const format = 'rgba8unorm';
    const sample = () => {
        const ctx = new OffscreenCanvas(2, 2).getContext('2d');
        ctx.drawImage(canvas, 0, 0);
        return [...ctx.getImageData(0, 0, 1, 1).data];
    };
    const get = () => {
        const config = context.getConfiguration();
        return { ...config, device: config.device === device };
    };
    context.configure({ device, format });
    const defaults = get();
    const initial = sample();
    const texture = context.getCurrentTexture();
    const acquired = sample();
    const views = new Set(['rgba8unorm-srgb']);
    const tone = { mode: 'extended' };
    context.configure({
        device,
        format,
        viewFormats: views,
        colorSpace: 'display-p3',
        toneMapping: tone,
        alphaMode: 'premultiplied',
    });
    views.clear();
    tone.mode = 'standard';
    const first = context.getConfiguration();
    first.viewFormats.length = 0;
    first.toneMapping.mode = 'standard';
    const current = get();
    const replaced = context.getCurrentTexture() !== texture;
    const transparent = sample();
    context.unconfigure();
    const unconfigured = context.getConfiguration();
    device.destroy();
    return { defaults, initial, acquired, current, replaced, transparent, unconfigured };
}
