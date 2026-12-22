#!/usr/bin/env node
// Run with Node 22+, a WPT checkout and the out/ from GPUWeb CTS (npm run standalone).
// node scripts/webgpu/conformance.mjs target/debug/moli ../wpt ../cts/out
import assert from 'node:assert/strict';
import { readFileSync, realpathSync } from 'node:fs';
import { resolve, sep } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { runBrowser } from './browser.mjs';

const [, , binary, wpt, cts] = process.argv;
const canvasPath = '/html/canvas/offscreen/manual/the-offscreen-canvas/';
const canvasFiles = [
    'constructor',
    'resize',
    'transfercontrol.to.offscreen',
    'transfercontrol.to.offscreen.w',
    'transferrable',
    'transferrable.w',
].map((name) => canvasPath + 'offscreencanvas.' + name + '.html');
const operations = [
    'adapter,requestAdapter:*',
    ...['default', 'invalid', 'stale', 'features,unknown', 'limits,unknown'].map(
        (test) => 'adapter,requestDevice:' + test + ':*',
    ),
    'device,lost:*',
    'uncapturederror:iff_uncaptured:*',
    'uncapturederror:onuncapturederror_order_wrt_addEventListener:*',
    'queue,writeBuffer:*',
    'compute_pipeline,overrides:*',
    ...['stencil8', 'depth24plus-stencil8'].map(
        (format) => `render_pass,clear_value:stencil_clear_value:stencilFormat="${format}";*`,
    ),
    'rendering,basic:clear:*',
    'rendering,basic:fullscreen_quad:*',
    'rendering,depth:depth_test_fail:*',
    'rendering,depth_bias:*',
    ...['stencil8', 'depth24plus-stencil8'].flatMap((format) =>
        [
            'stencil_compare_func',
            'stencil_passOp_operation',
            'stencil_failOp_operation',
            'stencil_read_write_mask',
            'stencil_reference_initialized',
        ].map((test) => `rendering,stencil:${test}:format="${format}";*`),
    ),
    'rendering,stencil:stencil_depthFailOp_operation:format="depth24plus-stencil8";*',
    ...['rgba8unorm', 'bgra8unorm'].map(
        (format) =>
            `render_pass,storeOp:render_pass_store_op,color_attachment_only:colorFormat="${format}";*`,
    ),
    'buffers,map_detach:*',
    'buffers,map_ArrayBuffer:*',
    ...[
        'mappedAtCreation,mapState',
        'mapAsync,mapState',
        'remapped_for_write',
        'mapAsync,write',
        'mapAsync,read',
        'mappedAtCreation',
    ].map((test) => 'buffers,map:' + test + ':*'),
    'command_buffer,basic:*',
    'command_buffer,clearBuffer:*',
    'command_buffer,copyBufferToBuffer:*',
    'onSubmittedWorkDone:*',
    'shader_module,compilation_info:*',
];

const validation = [
    'createSampler:*',
    'buffer,destroy:*',
    'buffer,mapping:mapAsync,*',
    'buffer,mapping:getMappedRange,*',
    'buffer,mapping:unmap,*',
    'compute_pipeline:basic:*',
    'compute_pipeline:overrides,value,type_error:*',
    'compute_pipeline:shader_module,*',
    'error_scope:*',
    'queue,submit:*',
    'queue,buffer_mapped:*',
    'queue,writeBuffer:*',
    'render_pipeline,depth_stencil_state:depth_bias:*',
    ...[
        'destination_texture,usage',
        'destination_texture,state',
        'destination_texture,sample_count',
        'destination_texture,mipLevel',
        'destination_texture,device_mismatch',
        'OOB,source',
        'OOB,destination',
    ].map((test) => `queue,copyToTexture,CopyExternalImageToTexture:${test}:*`),
];

// Keep both upstream test suites unmodified. Substitute a CDP-readable
// reporter for testharnessreport.js on the local server.
const reporter = `<script>
    globalThis.report = null;
    add_completion_callback((tests, harness) => {
        report = {count: tests.length, status: harness.status, message: harness.message,
            failures: tests.filter(t => t.status).map(t => [t.name, t.message])};
    });
</script>`;

// The CTS WPT adapter treats skips as passes. Read the underlying result
// here so missing capabilities can't turn into green browser coverage.
const ctsRunner = `<!doctype html><meta charset="utf-8"><script type="module">
    import { DefaultTestFileLoader } from "/out/common/internal/file_loader.js";
    import { parseQuery } from "/out/common/internal/query/parseQuery.js";
    import { Logger } from "/out/common/internal/logging/logger.js";

    (async () => {
        const query = parseQuery(new URL(location.href).searchParams.get("q"));
        const cases = await new DefaultTestFileLoader().loadCases(query);
        const log = new Logger();
        const failures = [];
        for (const test of cases) {
            const name = test.query.toString();
            const [recorder, result] = log.record(name);
            await test.run(recorder, []);
            if (result.status !== "pass") {
                const detail = result.logs?.find(entry => entry.message !== 'subcase ran');
                failures.push([name, result.status, detail?.message]);
            }
        }
        globalThis.report = {count: log.results.size, failures, status: 0};
    })().catch(e => globalThis.report = {status: 1, message: String(e)});
</script>`;

function serve(req, res) {
    const { pathname } = new URL(req.url, 'http://localhost');
    if (pathname === '/cts') {
        res.writeHead(200, { 'Content-Type': 'text/html' });
        return res.end(ctsRunner);
    }
    const fromCts = pathname.startsWith('/out/');
    const relative = pathname.slice(fromCts ? 5 : 1);
    if (!pathname.endsWith('.js') && !canvasFiles.includes(pathname)) return res.writeHead(404).end();
    try {
        const root = realpathSync(fromCts ? cts : wpt);
        const file = realpathSync(resolve(root, relative));
        assert(file.startsWith(root + sep));
        const source = readFileSync(file, 'utf8');
        if (canvasFiles.includes(pathname)) {
            return res
                .writeHead(200, { 'Content-Type': 'text/html' })
                .end(source.replace('<script src="/resources/testharnessreport.js"></script>', reporter));
        }
        res.writeHead(200, { 'Content-Type': 'application/javascript' }).end(source);
    } catch {
        res.writeHead(404).end();
    }
}

async function runSuites({ origin, navigate, evaluate }) {
    let count = 0;
    for (const path of [
        ...canvasFiles,
        ...operations.map((q) => '/cts?q=webgpu:api,operation,' + encodeURI(q)),
        ...validation.map((q) => '/cts?q=webgpu:api,validation,' + encodeURI(q)),
    ]) {
        await navigate(origin + path);
        let report;
        // The error scope stress cases push and pop 100,000 scopes per filter.
        const timeout = path.includes('validation,error_scope:') ? 180_000 : 30_000;
        const deadline = performance.now() + timeout;
        while (!report && performance.now() < deadline) {
            report = await evaluate('globalThis.report');
            if (!report) await delay(50);
        }
        assert(report, 'No results for ' + path);
        assert.equal(report.status, 0, report.message);
        assert(report.count > 0, 'No cases for ' + path);
        assert.equal(report.failures.length, 0, JSON.stringify(report.failures[0]));
        count += report.count;
        console.log(path, report.count);
    }
    console.log('Passed', count, 'WPT and CTS cases');
}

// Resize WPT reads computed dimensions after animation frames. Use the
// live layout policy here and keep the normal CLI smoke on lazy layout.
await runBrowser(binary, serve, runSuites, '--realtime');
