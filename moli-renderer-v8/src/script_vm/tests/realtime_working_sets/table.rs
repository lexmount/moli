use super::*;

fn table_fixture(items: usize) -> StandaloneScriptVmHarness {
    let row = format!(
        "<tr>{}</tr>",
        "<td><div class=item>Alpha Beta Gamma</div></td>".repeat(4),
    );
    let markup = format!(
        "<!doctype html><meta charset=utf-8><style>body{{margin:0}}\
         #sheet{{width:1280px;border-spacing:2px;font:16px/20px MoliAhem}}\
         td{{padding:0}}.item{{display:block;width:100px;height:20px}}\
         </style><table id=sheet>{}</table>",
        row.repeat(items / 4),
    );
    let mut vm = new_parsed_test_vm("https://realtime-table-measure.test/", &markup);
    vm.set_layout_policy(LayoutPolicy::Realtime);
    vm.set_viewport_surface_for_bootstrap(Some(crate::protocol_types::ViewportSurface {
        inner_width: 1280,
        inner_height: 720,
        device_pixel_ratio: 1.0,
        ..Default::default()
    }));
    vm._context_host.borrow().register_layout_test_font(
        "MoliAhem",
        include_bytes!("../../../../../moli-layout/tests/fixtures/moli-ahem.ttf").to_vec(),
    );
    vm
}

const READ: &str = "JSON.stringify({boxes:Array.from(sheet.querySelectorAll('td,.item'),n=>{const r=n.getBoundingClientRect();return [r.x,r.y,r.width,r.height,n.scrollWidth,n.scrollHeight]}),table:[sheet.offsetWidth,sheet.offsetHeight],scroll:[document.documentElement.scrollWidth,document.documentElement.scrollHeight]})";

fn force_cold(vm: &mut StandaloneScriptVmHarness) {
    vm._context_host
        .borrow()
        .clear_realtime_layout_working_sets_for_test();
    let screen = viewport(vm);
    vm.with_fresh_layout_pass(
        LayoutPassRequest::new(screen, LayoutFlushReason::Test),
        LayoutPublicationRequest::Screen,
        |_| Ok(()),
    )
    .unwrap()
    .unwrap();
}

#[test]
fn realtime_large_table_updates_geometry_and_paint() {
    const ITEMS: usize = 1024;
    let mut vm = table_fixture(ITEMS);
    let initial = vm.eval(READ).unwrap();
    let cold = main_metrics(&vm).unwrap();
    assert!(cold.box_count >= 2 * ITEMS, "{cold:?}");
    let builds = vm.layout_pass_observability_for_test().1;
    vm.eval("sheet.querySelector('.item').style.width='333px'")
        .unwrap();
    let updated = vm.eval(READ).unwrap();
    assert_ne!(initial, updated);
    assert_eq!(vm.layout_pass_observability_for_test().1, builds + 1);
    assert_eq!(vm.eval(READ).unwrap(), updated);
    assert_eq!(vm.layout_pass_observability_for_test().1, builds + 1);

    // A color change must reach paint while preserving table geometry.
    vm.eval("sheet.querySelector('.item').style.color='red'")
        .unwrap();
    assert_eq!(vm.eval(READ).unwrap(), updated);
    let capture = |vm: &mut StandaloneScriptVmHarness| {
        let screen = viewport(vm);
        vm.with_fresh_layout_pass(
            LayoutPassRequest::with_paint(screen, LayoutFlushReason::Test),
            LayoutPublicationRequest::Screen,
            |pass| Ok(pass.paint_snapshot().cloned()),
        )
        .unwrap()
        .unwrap()
        .unwrap()
    };
    let warm_paint = capture(&mut vm);
    force_cold(&mut vm);
    assert_eq!(vm.eval(READ).unwrap(), updated);
    assert_eq!(main_metrics(&vm).unwrap().retained_box_count, 0);
    let cold_paint = capture(&mut vm);
    assert_eq!(warm_paint, cold_paint);
}

#[test]
fn realtime_table_width_change_matches_cold_layout() {
    const ITEMS: usize = 256;
    let mut vm = table_fixture(ITEMS);
    let initial = vm.eval(READ).unwrap();
    let cold = main_metrics(&vm).unwrap();
    assert!(cold.box_count >= 2 * ITEMS, "{cold:?}");
    vm.eval("sheet.querySelector('.item').style.width='333px'")
        .unwrap();
    let updated = vm.eval(READ).unwrap();
    assert_ne!(initial, updated);
    force_cold(&mut vm);
    assert_eq!(vm.eval(READ).unwrap(), updated);
}

#[test]
fn realtime_table_constraint_and_role_changes_match_evicted_layout() {
    let mut vm = table_fixture(16);
    vm.eval(READ).unwrap();
    for change in [
        "sheet.style.width='760px'",
        "sheet.style.height='180px';sheet.querySelector('.item').style.height='50%'",
        "sheet.querySelector('td').style.verticalAlign='bottom'",
        "sheet.style.tableLayout='fixed';sheet.querySelector('td').colSpan=2",
        "sheet.querySelector('td').rowSpan=2;sheet.style.borderCollapse='collapse'",
        "sheet.style.writingMode='vertical-rl'",
        "sheet.querySelector('.item').firstChild.data='changed text content'",
        "sheet.style.writingMode='horizontal-tb';sheet.querySelector('td').style.display='block'",
    ] {
        vm.eval(change).unwrap();
        let warm = vm.eval(READ).unwrap();
        force_cold(&mut vm);
        assert_eq!(vm.eval(READ).unwrap(), warm, "{change}");
    }
}
