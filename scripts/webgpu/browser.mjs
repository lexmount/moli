import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { setTimeout as delay } from 'node:timers/promises';

export async function runBrowser(binary, serve, run, layout = '--layout') {
    const host = '127.0.0.1';
    const server = createServer(serve);
    server.listen(0, host);
    await once(server, 'listening');
    const origin = 'http://' + host + ':' + server.address().port;
    const proc = spawn(binary, ['serve', '--host', host, '--port', '0', layout], {
        env: { ...process.env, NO_PROXY: host, no_proxy: host },
        stdio: ['ignore', 'pipe', 'pipe'],
    });
    let port;
    for (const io of [proc.stderr, proc.stdout]) {
        io.on('data', (data) => {
            port ||= Number(/127\.0\.0\.1:(\d+)/.exec(data)?.[1]);
            process.stderr.write(data);
        });
    }
    let ws;
    let sequence = 0;
    function call(method, params = {}, sessionId) {
        const id = ++sequence;
        return new Promise((resolve, reject) => {
            const timer = setTimeout(() => reject(new Error('CDP timeout ' + method)), 20000);
            const receive = ({ data }) => {
                const message = JSON.parse(data);
                if (message.id !== id) return;
                ws.removeEventListener('message', receive);
                clearTimeout(timer);
                if (message.error) reject(new Error(JSON.stringify(message.error)));
                else resolve(message.result);
            };
            ws.addEventListener('message', receive);
            ws.send(JSON.stringify({ id, method, params, sessionId }));
        });
    }

    try {
        for (let i = 0; i < 500 && !port && proc.exitCode == null; i++) await delay(20);
        assert(port, 'server failed to start');
        const info = await (await fetch('http://' + host + ':' + port + '/json/version')).json();
        ws = new WebSocket(info.webSocketDebuggerUrl);
        await once(ws, 'open');
        const { targetId } = await call('Target.createTarget', { url: 'about:blank' });
        const { sessionId } = await call('Target.attachToTarget', { targetId, flatten: true });
        const evaluate = async (expression) => {
            const { result, exceptionDetails } = await call(
                'Runtime.evaluate',
                {
                    expression,
                    awaitPromise: true,
                    returnByValue: true,
                },
                sessionId,
            );
            assert(!exceptionDetails, JSON.stringify(exceptionDetails));
            return result.value;
        };
        const navigate = async (url) => {
            const result = await call('Page.navigate', { url }, sessionId);
            assert(!result.errorText, result.errorText);
            for (let i = 0; i < 100; ++i) {
                if (
                    await evaluate(
                        'document.readyState === "complete" && location.href.startsWith(' +
                            JSON.stringify(url) +
                            ')',
                    )
                )
                    return;
                await delay(20);
            }
            throw Error('navigation did not complete');
        };
        await run({
            origin,
            evaluate,
            navigate,
            command: (method, params) => call(method, params, sessionId),
        });
    } finally {
        ws?.close();
        proc.kill();
        server.close();
    }
}
