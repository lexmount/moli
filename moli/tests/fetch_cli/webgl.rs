use serde_json::{Value, json};
use std::process::Command;

fn run(script: &str, invalid_backend: Option<&str>) -> Value {
    // Exercise the real executable, which also hosts the graphics helper.
    let mut command = Command::new(env!("CARGO_BIN_EXE_moli"));
    if let Some(backend) = invalid_backend {
        command.env("MOLI_WEBGL_BACKEND", backend);
        command.env_remove("MOLI_VROOOM_ICD");
        // A joint build with Molio can share a WebGL-capable renderer. Even
        // a configured helper path must not opt the default CLI into it.
        command.env("MOLI_WEBGL_EXECUTABLE", env!("CARGO_BIN_EXE_moli"));
    }
    let output = command
        .args(["fetch", "--lazy", "--eval", script, "data:text/html,<body>"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn webgl_acquisition_with_an_unavailable_backend() {
    let result = run(
        r#"(() => {
        return ["webgl", "webgl2"].map(version => {
            const c = document.createElement("canvas");
            const events = [];
            c.addEventListener("webglcontextcreationerror", e =>
                events.push([e instanceof WebGLContextEvent, e.isTrusted, !!e.statusMessage]));
            const gl = c.getContext(version);
            const bytes = new Uint8Array([5,6,7,8]);
            if (gl) {
                gl.clearColor(1,0,0,1);
                gl.clear(gl.COLOR_BUFFER_BIT);
                gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,bytes);
            }
            return [!!gl, [...bytes], !!c.getContext("2d"), events];
        });
    })()"#,
        Some("unsupported"),
    );
    #[cfg(feature = "webgl")]
    let expected = json!([false, [5, 6, 7, 8], true, [[true, true, true]]]);
    #[cfg(not(feature = "webgl"))]
    let expected = json!([true, [5, 6, 7, 8], false, []]);
    assert_eq!(result, json!([expected, expected]));
}

#[cfg(feature = "webgl")]
#[test]
fn webgl_vrooom_requires_an_explicit_driver_manifest() {
    let result = run(
        r#"["webgl", "webgl2"].map(api => {
            const c = document.createElement("canvas");
            return [!!c.getContext(api), !!c.getContext("2d")];
        })"#,
        Some("vrooom"),
    );
    assert_eq!(result, json!([[false, true], [false, true]]));
}

#[cfg(feature = "webgl")]
#[test]
#[ignore = "requires a working graphics driver"]
fn webgl_native_canvas_pixels_and_lifetime() {
    let result = run(
        include_str!("../../../scripts/fixtures/webgl-canvases.js"),
        None,
    );
    assert_eq!(result, json!({"passed": true}));
}
