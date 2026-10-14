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
    check_canvas_operations(include_str!("canvas_gradients.js"), "", 360);
}

#[test]
fn clipping_checks_path_and_context_brands_before_conversion() {
    check_canvas_operations(include_str!("canvas_clipping.js"), "", 392);
}

#[test]
fn window_canvas_2d_mixin_checks_its_specific_context_type() {
    super::declarative_receivers::check_window_members(
        r#"
        const {getters} = receiverChecks;
        const proto = realm.CanvasRenderingContext2D.prototype;
        const alpha = Object.getOwnPropertyDescriptor(proto, 'globalAlpha');
        const context = other.document.createElement('canvas').getContext('2d');
        const offscreen = new other.OffscreenCanvas(2, 2).getContext('2d');
        getters(realm, 'CanvasRenderingContext2D', context, ['canvas', 'globalAlpha', 'lineWidth']);
        for (const fn of [alpha.set, proto.save, proto.fillRect]) {
          check(realm, context, fn);
          let error;
          try { fn.call(offscreen, 1, 1, 1, 1); } catch (e) { error = e; }
          assert(error instanceof realm.TypeError, 'offscreen context accepted');
        }
        Object.setPrototypeOf(context, null);
        proto.save.call(context);
        alpha.set.call(context, 0.25);
        assert(alpha.get.call(context) === 0.25, 'bare context state');
        proto.restore.call(context);
        assert(alpha.get.call(context) === 1, 'restore');
        "#,
    );
}

#[test]
fn composite_operations_restore_after_erasing_part_of_a_row() {
    let mut vm = new_parsed_test_vm("https://canvas.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 4;
  canvas.height = 2;
  const ctx = canvas.getContext('2d');
  const pixel = x => Array.from(ctx.getImageData(x, 0, 1, 1).data);

  ctx.fillStyle = 'red';
  ctx.fillRect(0, 0, 3, 1);
  ctx.save();
  ctx.globalCompositeOperation = 'destination-out';
  ctx.fillRect(0, 0, 1, 1);
  ctx.restore();
  return [pixel(0), pixel(1), ctx.globalCompositeOperation].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "0,0,0,0|255,0,0,255|source-over");
}

#[test]
fn negative_source_width_crops_before_applying_the_destination_transform() {
    let mut vm = new_parsed_test_vm("https://canvas.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 4;
  canvas.height = 2;
  const ctx = canvas.getContext('2d');
  const pixel = x => Array.from(ctx.getImageData(x, 0, 1, 1).data);

  const source = document.createElement('canvas');
  source.width = 2;
  source.height = 1;
  const paint = source.getContext('2d');
  paint.fillStyle = 'red';
  paint.fillRect(0, 0, 1, 1);
  paint.fillStyle = 'blue';
  paint.fillRect(1, 0, 1, 1);
  ctx.translate(1, 0);
  ctx.drawImage(source, 2, 0, -2, 1, 0, 0, 2, 1);
  return [0, 1, 2, 3].map(pixel).join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "0,0,0,0|255,0,0,255|0,0,255,255|0,0,0,0");
}
