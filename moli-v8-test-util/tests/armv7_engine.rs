#![cfg(all(target_os = "linux", target_arch = "arm"))]

#[test]
fn optimized_js_and_wasm_i64_survive_full_gc() {
    moli_v8_test_util::ensure_v8_with_flags_and_platform(
        Some("--allow-natives-syntax --expose-gc"),
        || v8::new_default_platform(0, false).make_shared(),
    );
    let mut isolate = v8::Isolate::new(Default::default());
    v8::scope!(let scope, &mut isolate);
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    v8::tc_scope!(let scope, scope);

    let source = v8::String::new(
        scope,
        r#"
        const values = Uint32Array.of(0xffffffff, 0x80000000, 4);
        function checksum() {
            let sum = 0;
            for (let i = 0; i < values.length; i++) sum = (sum + values[i]) >>> 0;
            return sum;
        }
        %PrepareFunctionForOptimization(checksum);
        checksum();
        checksum();
        %OptimizeFunctionOnNextCall(checksum);
        if (checksum() !== 0x80000003) throw new Error("optimized typed-array sum");
        // kOptimized in V8's mjsunit harness.
        if (!(%GetOptimizationStatus(checksum) & (1 << 3))) {
            throw new Error("expected optimized machine code");
        }

        // Export add(i64, i64) -> i64.
        const module = new WebAssembly.Module(new Uint8Array([
            0, 97, 115, 109, 1, 0, 0, 0,
            1, 7, 1, 96, 2, 126, 126, 1, 126,
            3, 2, 1, 0,
            7, 7, 1, 3, 97, 100, 100, 0, 0,
            10, 9, 1, 7, 0, 32, 0, 32, 1, 124, 11,
        ]));
        const { add } = new WebAssembly.Instance(module).exports;
        gc();
        if (checksum() !== 0x80000003) throw new Error("typed-array sum after GC");
        for (let i = 0n; i < 2048n; i++) {
            const lhs = 0x7ffffffffffff000n + i;
            const rhs = 0x200000001n * i;
            if (add(lhs, rhs) !== BigInt.asIntN(64, lhs + rhs)) {
                throw new Error("Wasm i64 result at " + i);
            }
        }
        "#,
    )
    .unwrap();

    let result = v8::Script::compile(scope, source, None).and_then(|script| script.run(scope));
    if result.is_none() {
        let exception = scope.exception().unwrap().to_rust_string_lossy(scope);
        panic!("ARMv7 engine check failed: {exception}");
    }
}
