#!/usr/bin/env node
// Node 22+, no npm dependencies. Usage: node scripts/webgpu/smoke.mjs BINARY enabled|facade|unavailable
import assert from 'node:assert/strict';
import { runBrowser } from './browser.mjs';
import { configuration, conversions, copyValidation, explicitLayout, lifecycle, probe } from './probe.mjs';

const [, , binary, mode] = process.argv;
assert(['enabled', 'facade', 'unavailable'].includes(mode));

// Captured in Window and DedicatedWorker on Chromium 145 under Xvfb.
const globals = `
    GPU GPUAdapter GPUAdapterInfo GPUBindGroup GPUBindGroupLayout GPUBuffer GPUBufferUsage
    GPUCanvasContext GPUColorWrite GPUCommandBuffer GPUCommandEncoder GPUCompilationInfo
    GPUCompilationMessage GPUComputePassEncoder GPUComputePipeline GPUDevice GPUDeviceLostInfo
    GPUError GPUExternalTexture GPUInternalError GPUMapMode GPUOutOfMemoryError
    GPUPipelineError GPUPipelineLayout GPUQuerySet GPUQueue GPURenderBundle
    GPURenderBundleEncoder GPURenderPassEncoder GPURenderPipeline GPUSampler GPUShaderModule
    GPUShaderStage GPUSupportedFeatures GPUSupportedLimits GPUTexture GPUTextureUsage
    GPUTextureView GPUUncapturedErrorEvent GPUValidationError WGSLLanguageFeatures
`.trim().split(/\s+/);

function check(out) {
    assert.equal(out.secure, true);
    assert.equal(out.gpuProperty, true);
    assert.equal(out.gpuInterface, 'function');
    assert.equal(out.canvasInterface, 'function');
    assert.equal(out.context, 'GPUCanvasContext');
    assert.equal(out.sameContext, true);
    assert.equal(out.canSwitchTo2D, false);
    assert.equal(out.canvasOwner, true);
    assert.equal(out.configuration, null);
    assert.equal(out.beforeConfigure, 'InvalidStateError');
    assert.deepEqual(out.globals, globals);
    assert.deepEqual(out.namespace, ['[object GPUBufferUsage]', 1]);
    assert.equal(out.labelSetter, 'set label');
    assert.equal(out.sameGPU, true);
    assert.equal(out.promise, true);
    assert.deepEqual(out.errors, [true, true, 'test', 'validation']);
    const { values, ...language } = out.language;
    assert.deepEqual(language, {
        tag: '[object WGSLLanguageFeatures]',
        same: true,
        readonly: true,
        iterable: true,
        entries: true,
        size: values.length,
        visited: values,
    });
    if (mode === 'facade') {
        // Chromium 145 with no adapter on Xvfb. Set iteration order can vary.
        assert.equal(out.preferred, process.platform === 'darwin' ? 'bgra8unorm' : 'rgba8unorm');
        assert.deepEqual(values.sort(), [
            'packed_4x8_integer_dot_product',
            'pointer_composite_access',
            'readonly_and_readwrite_storage_textures',
            'subgroup_id',
            'subgroup_uniformity',
            'uniform_buffer_standard_layout',
            'unrestricted_pointer_parameters',
        ]);
    }
    if (mode !== 'enabled') {
        assert.equal(out.adapter, null);
        assert.equal(out.rejected, true);
        assert.equal(out.badPreference, 'TypeError');
        assert.equal(out.fallback, null);
        assert.equal(out.compatibility, null);
        return;
    }
    assert.equal(out.adapter, 'GPUAdapter');
    assert.equal(out.capabilities, true);
    assert.ok(out.limit > 0);
    assert.equal(out.invalidWGSL, 'GPUValidationError');
    assert.equal(out.sameTexture, true);
    assert.equal(out.sameAfterSubmit, true);
    assert.deepEqual(out.result, [1, 2, 5, 10]);
    assert.deepEqual(
        out.pixels,
        [255, 255, 0, 255, 0, 255, 0, 255, 0, 255, 255, 255, 255, 0, 0, 255, 0, 0, 0, 255, 0, 0, 255, 255],
    );
    assert.equal(out.bytesAfterUnmap, 0);
    assert.equal(out.lostReason, 'destroyed');
}

async function workerProbe(source, transfer) {
    const url = URL.createObjectURL(new Blob([source], { type: 'text/javascript' }));
    const worker = new Worker(url);
    try {
        return await new Promise((resolve, reject) => {
            worker.onmessage = (event) => resolve(event.data);
            worker.onerror = (event) => reject(new Error(event.message));
            if (transfer) worker.postMessage(transfer, [transfer]);
        });
    } finally {
        worker.terminate();
        URL.revokeObjectURL(url);
    }
}

async function clear(canvas) {
    const device = await (await navigator.gpu.requestAdapter()).requestDevice();
    const ctx = canvas.getContext('webgpu');
    ctx.configure({ device, format: 'bgra8unorm' });
    canvas.width = canvas.height = 8;
    for (const clearValue of [
        [0, 1, 0, 1],
        [1, 0, 0, 1],
    ]) {
        const enc = device.createCommandEncoder();
        enc.beginRenderPass({
            colorAttachments: [
                {
                    view: ctx.getCurrentTexture().createView(),
                    loadOp: 'clear',
                    clearValue,
                    storeOp: 'store',
                },
            ],
        }).end();
        device.queue.submit([enc.finish()]);
    }
    await device.queue.onSubmittedWorkDone();
    return [canvas.width, canvas.height];
}

async function inspectPixels(source) {
    if (typeof source === 'string') {
        const image = new Image();
        image.src = 'data:image/png;base64,' + source;
        await image.decode();
        source = image;
    }
    const ctx = new OffscreenCanvas(8, 8).getContext('2d');
    ctx.drawImage(source, 0, 0);
    return [...ctx.getImageData(4, 4, 1, 1).data];
}

async function bitmapFrames(readPixel) {
    const canvas = document.body.appendChild(document.createElement('canvas'));
    canvas.width = canvas.height = 8;
    const offscreen = canvas.transferControlToOffscreen();
    const ctx = offscreen.getContext('2d');
    const frames = [];
    for (const [size, color] of [
        [9, 'red'],
        [10, 'blue'],
    ]) {
        offscreen.width = size;
        ctx.fillStyle = color;
        ctx.fillRect(0, 0, size, offscreen.height);
        for (let i = 0; i < 60 && canvas.width !== size; i++) {
            await new Promise(requestAnimationFrame);
        }
        frames.push([canvas.width, await readPixel(canvas)]);
    }
    return frames;
}

await runBrowser(
    binary,
    (_, res) => {
        res.writeHead(200, { 'Content-Type': 'text/html' });
        res.end('<!doctype html><body style="margin:0">');
    },
    async ({ origin, evaluate, navigate, command }) => {
        await navigate(origin);
        check(await evaluate('(' + probe + ')()'));
        const script = '(' + probe + ')().then(x=>postMessage(x),e=>postMessage(String(e)))';
        check(await evaluate('(' + workerProbe + ')(' + JSON.stringify(script) + ')'));
        console.log(mode, 'Window and DedicatedWorker passed');
        if (mode === 'enabled') {
            assert.deepEqual(await evaluate('(' + conversions + ')()'), {
                bad: 'TypeError',
                rejected: true,
                cleared: 0,
                reads: 1,
                size: [5, 2],
                errors: Array(7).fill('TypeError'),
            });
            console.log('Iterable commands, dictionary unions and conversion failures passed');
            assert.deepEqual(await evaluate('(' + explicitLayout + ')()'), [43, 44, 45, 46]);
            const invalidBuffer = ['GPUValidationError', 'GPUValidationError', [9, 8, 7, 6]];
            assert.deepEqual(await evaluate('(' + copyValidation + ')()'), {
                buffer: invalidBuffer,
                texture: invalidBuffer,
                denied: ['GPUValidationError', [0, 0, 0, 0]],
                allowed: [null, [255, 0, 0, 255]],
            });
            console.log('Canvas copy permissions and invalid command buffers passed');
            const defaults = {
                device: true,
                format: 'rgba8unorm',
                usage: 16,
                alphaMode: 'opaque',
                colorSpace: 'srgb',
                toneMapping: { mode: 'standard' },
                viewFormats: [],
            };
            assert.deepEqual(await evaluate('(' + configuration + ')()'), {
                defaults,
                initial: [0, 0, 0, 0],
                acquired: [0, 0, 0, 255],
                current: {
                    ...defaults,
                    alphaMode: 'premultiplied',
                    colorSpace: 'display-p3',
                    toneMapping: { mode: 'extended' },
                    viewFormats: ['rgba8unorm-srgb'],
                },
                replaced: true,
                transparent: [0, 0, 0, 0],
                unconfigured: null,
            });
            console.log('Configuration snapshots and initial canvas pixels passed');
            const lifecycleResult = await evaluate('(' + lifecycle + ')()');
            assert.deepEqual(lifecycleResult, {
                unaligned: 'RangeError',
                resized: [true, 3, 2],
                alpha: [255, 0, 0, 128],
                bitmap: [255, 0, 0, 128],
                reset: [0, 0, 0, 0],
                unconfigured: true,
                external: [255, 0, 0, 128],
                snapshot: [0, 255, 0, 255],
                png: true,
                diagnostic: 'error',
                uncaptured: true,
                transfer: 'TypeError',
                remapped: 1234,
                detached: 0,
            });
            console.log('Reconfiguration, alpha, snapshots, error events and device cleanup passed');
            const draw =
                'onmessage = e => (' + clear + ')(e.data).then(x=>postMessage(x),e=>postMessage(String(e)))';
            const result = await evaluate(`(async () => {
            const c = document.body.appendChild(document.createElement('canvas'));
            c.width = c.height = 4;
            c.style.display = 'block';
            const off = c.transferControlToOffscreen();
            let failed;
            try { structuredClone({off, f(){}}, { transfer: [off] }); } catch(e) { failed = e.name; }
            const size = await (${workerProbe})(${JSON.stringify(draw)}, off);
            let detached;
            try { off.getContext('webgpu'); } catch(e) { detached = e.name; }
            // The worker message and presentation use separate task queues.
            for (let i=0; i<60 && (c.width !== 8 || c.height !== 8); ++i) {
                await new Promise(requestAnimationFrame);
            }
            const rect = c.getBoundingClientRect();
            return [failed, size, off.width, detached, [rect.width,rect.height], await (${inspectPixels})(c)];
        })()`);
            assert.deepEqual(result, [
                'DataCloneError',
                [8, 8],
                0,
                'InvalidStateError',
                [8, 8],
                [255, 0, 0, 255],
            ]);
            const { data } = await command('Page.captureScreenshot', { format: 'png' });
            assert.deepEqual(
                await evaluate('(' + inspectPixels + ')(' + JSON.stringify(data) + ')'),
                [255, 0, 0, 255],
            );
            console.log('Transferred OffscreenCanvas and CDP screenshot passed');
            assert.deepEqual(await evaluate('(' + bitmapFrames + ')(' + inspectPixels + ')'), [
                [9, [255, 0, 0, 255]],
                [10, [0, 0, 255, 255]],
            ]);
            console.log('Repeated OffscreenCanvas 2D bitmap and dimension updates passed');
            // Retire a realm with a device and an unobserved, pending loss
            // notification. A new page must still be able to run GPU work.
            await evaluate(
                '(async()=>{ globalThis.liveDevice = await (await navigator.gpu.requestAdapter()).requestDevice(); })()',
            );
            await navigate(origin + '/next');
            check(await evaluate('(' + probe + ')()'));
        }
        await navigate('data:text/html,probe');
        // The global interfaces are secure-only. Chromium still accepts the
        // canvas context name on an insecure document.
        assert.deepEqual(
            await evaluate(`[
                'gpu' in navigator,
                Object.getOwnPropertyNames(globalThis).filter(k => /^(GPU|WGSL)/.test(k)),
                document.createElement('canvas').getContext('webgpu')?.constructor.name
            ]`),
            [false, [], 'GPUCanvasContext'],
        );
    },
);
