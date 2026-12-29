use super::*;

fn check_canvas_operations(script: &str, argument: &str, expected: usize) {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-operations.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(&format!(
        r#"
globalThis.canvasChecks = (() => {{
  const run = ({script});
  const realms = [window, document.querySelector('iframe').contentWindow];
  const rows = [];
  for (const [i, owner] of realms.entries()) {{
    for (const [j, callee] of realms.entries()) {{
      for (const kind of ['element', 'offscreen']) {{
        rows.push(...run(owner, callee, kind, [i, j, kind].join('-'){argument}));
      }}
    }}
  }}
  return rows;
}})();
    "#
    ))
    .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(canvasChecks.filter(row => !row.passed).slice(0, 8))")
            .unwrap(),
        "[]"
    );
    assert_eq!(
        vm.eval("canvasChecks.length").unwrap(),
        expected.to_string()
    );
}

#[test]
fn canvas_patterns_preserve_source_snapshots_and_apply_pattern_transforms() {
    check_canvas_operations(include_str!("canvas_patterns.js"), "", 288);
}

#[test]
fn compositing_operators_agree_across_drawing_apis_and_realms() {
    let vectors = serde_json::to_string(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../moli-canvas/src/composite_chromium_145.tsv"
    )))
    .unwrap();
    check_canvas_operations(
        include_str!("canvas_compositing.js"),
        &format!(", {vectors}"),
        4792,
    );
}

#[test]
fn draw_image_overloads_sample_cropped_sources_in_the_drawing_transform() {
    check_canvas_operations(include_str!("canvas_draw_image.js"), "", 264);
}

#[test]
fn gradient_factories_and_stops_check_conversions_in_the_callee_realm() {
    check_canvas_operations(include_str!("canvas_gradients.js"), "", 192);
}

#[test]
fn clipping_checks_path_and_context_brands_before_conversion() {
    check_canvas_operations(include_str!("canvas_clipping.js"), "", 176);
}
