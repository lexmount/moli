use super::*;

fn check_owning_stream(body: &str) {
    let mut vm = stream_test_vm();
    vm.eval(&format!(
        r#"
        globalThis.streamResult = 'pending';
        (async () => {{
            const check = (ok, message) => {{ if (!ok) throw new Error(message); }};
            {body}
        }})().then(
            () => streamResult = 'ok',
            error => streamResult = String(error)
        );
        "#
    ))
    .unwrap();
    for _ in 0..16 {
        let result = vm.eval("streamResult").unwrap();
        if result != "pending" {
            assert_eq!(result, "ok");
            return;
        }
    }
    panic!("owning stream did not settle");
}

#[test]
fn owning_stream_snapshots_after_sizing_and_transfers_to_pending_reads() {
    check_owning_stream(
        r#"
        let controller;
        const seen = [];
        const stream = new ReadableStream({
            type: 'owning',
            start(c) { controller = c; }
        }, {
            highWaterMark: 8,
            size(chunk) { seen.push(chunk); return chunk.data.byteLength; }
        });
        const chunk = { data: new Uint8Array([5, 6, 7]) };
        chunk.self = chunk;
        const original = chunk.data.buffer;
        let reads = 0;
        globalThis.structuredClone = () => { throw Error('author clone'); };
        controller.enqueue(chunk, { get transfer() { ++reads; return new Set([original]); } });
        check(reads === 1 && original.byteLength === 0, 'transfer exactly once');
        check(seen[0] === chunk && controller.desiredSize === 5, 'size before transfer');
        const reader = stream.getReader();
        const {value} = await reader.read();
        check(value !== chunk && value.self === value && value.data[1] === 6, 'preserve graph');
        check(controller.desiredSize === 8, 'restore queue capacity');
        const pending = reader.read();
        const data = new Uint8Array([11]);
        controller.enqueue(data, { transfer: [data.buffer] });
        check(data.byteLength === 0 && (await pending).value[0] === 11, 'direct transfer');
        check(seen.length === 1, 'direct reads must not invoke size');
        controller.close();
        "#,
    );
}

#[test]
fn owning_stream_separates_option_conversion_from_clone_failure() {
    check_owning_stream(
        r#"
        for (const pending of [false, true]) {
            let controller;
            const stream = new ReadableStream({ type: 'owning', start(c) { controller = c; } });
            const reader = stream.getReader();
            const read = pending ? reader.read() : null;
            const sentinel = {};
            let thrown;
            try { controller.enqueue({}, { get transfer() { throw sentinel; } }); }
            catch (e) { thrown = e; }
            check(thrown === sentinel && controller.desiredSize === 1, 'option failure');
            const buffer = new ArrayBuffer(4);
            try { controller.enqueue(buffer, { transfer: [buffer, buffer] }); }
            catch (e) { thrown = e; }
            check(thrown.name === 'DataCloneError' && buffer.byteLength === 4, 'atomic failure');
            const failures = await Promise.allSettled([read ?? reader.read(), reader.closed]);
            check(failures.every(r => r.status === 'rejected' && r.reason === thrown),
                  'both reads and closed reject with the clone exception');
        }
        "#,
    );
}

#[test]
fn owning_stream_tee_clones_each_branch_and_pipe_observes_snapshot() {
    check_owning_stream(
        r#"
        const chunk = { nested: { n: 1 } };
        const stream = () => new ReadableStream({
            type: 'owning',
            start(c) { c.enqueue(chunk); c.close(); }
        });
        const [left, right] = stream().tee();
        const received = [];
        const done = stream().pipeTo(new WritableStream({ write(v) { received.push(v); } }));
        chunk.nested.n = 2;
        const first = (await left.getReader().read()).value;
        const second = (await right.getReader().read()).value;
        first.nested.n = 3;
        await done;
        check(second.nested.n === 1 && received[0].nested.n === 1, 'independent snapshots');
        check(chunk.nested.n === 2, 'source remains independent');
        "#,
    );
}

#[test]
fn ordinary_streams_keep_chunk_identity_and_reject_transfers_without_detaching() {
    check_owning_stream(
        r#"
        let controller;
        const stream = new ReadableStream({ start(c) { controller = c; } });
        const buffer = new ArrayBuffer(4);
        let thrown;
        try { controller.enqueue(buffer, { transfer: [buffer] }); }
        catch (e) { thrown = e; }
        check(thrown instanceof TypeError && buffer.byteLength === 4, 'ordinary transfer');
        controller.enqueue(buffer, { transfer: [] });
        check((await stream.getReader().read()).value === buffer, 'keep identity');
        const ignored = { get transfer() { throw Error('unexpected options'); } };
        new ReadableStream({ type: 'bytes', start(c) { c.enqueue(new Uint8Array(1), ignored); } });
        new TransformStream({ start(c) { c.enqueue(1, ignored); } });
        "#,
    );
}
