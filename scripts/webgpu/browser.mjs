import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { on, once } from 'node:events';
import { createServer } from 'node:http';
import { setTimeout as delay } from 'node:timers/promises';

const cdpTimeout = 20_000;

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
            const timer = setTimeout(() => {
                ws.removeEventListener('message', receive);
                reject(new Error('CDP timeout ' + method));
            }, cdpTimeout);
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
        await call('Page.enable', {}, sessionId);
        await call('Page.setLifecycleEventsEnabled', { enabled: true }, sessionId);
        const navigate = async (url) => {
            // Subscribe before navigating so a fast load cannot race the command response.
            const messages = on(ws, 'message', {
                signal: AbortSignal.timeout(cdpTimeout),
                close: ['close'],
            });
            try {
                const { frameId, loaderId, errorText } = await call(
                    'Page.navigate',
                    { url },
                    sessionId,
                );
                assert(!errorText, errorText);
                assert(loaderId, 'Expected a new document');
                for await (const [{ data }] of messages) {
                    const event = JSON.parse(data);
                    if (
                        event.sessionId === sessionId &&
                        event.method === 'Page.lifecycleEvent' &&
                        event.params.frameId === frameId &&
                        event.params.loaderId === loaderId &&
                        event.params.name === 'load'
                    ) {
                        assert.deepEqual(await evaluate('[location.href, document.readyState]'), [
                            new URL(url).href,
                            'complete',
                        ]);
                        return;
                    }
                }
                throw new Error('CDP connection closed');
            } catch (cause) {
                throw new Error('Navigation failed for ' + url, { cause });
            } finally {
                await messages.return();
            }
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
