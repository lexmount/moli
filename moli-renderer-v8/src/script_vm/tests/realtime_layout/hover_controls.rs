use super::*;
use crate::runtime::RendererScreencastPaintSession;
use moli_layout::{LayoutFlushReason, LayoutPassRequest, PaintCaptureRequest, PaintSnapshot};

fn paint(
    vm: &mut crate::script_vm::ScriptVm,
    session: &RendererScreencastPaintSession,
) -> PaintSnapshot {
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    let document = host.borrow().document_handle();
    let viewport = host.borrow().layout_viewport_for_document(document);
    vm.paint_current_screen_layout(
        Some(session),
        viewport,
        PaintCaptureRequest::viewport(),
        LayoutFlushReason::RenderingOpportunity,
    )
    .unwrap()
    .unwrap()
}

fn check_fresh_paint(vm: &crate::script_vm::ScriptVm, snapshot: &PaintSnapshot, edit: &str) {
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    let host = host.borrow();
    let document = host.document_handle();
    let viewport = host.layout_viewport_for_document(document);
    let fresh = host
        .build_layout_pass_for_document(
            document,
            LayoutPassRequest::with_paint(viewport, LayoutFlushReason::Screenshot),
        )
        .unwrap()
        .unwrap();
    assert_eq!(Some(snapshot), fresh.paint_snapshot(), "{edit}");
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_repaint_anonymous_text_and_keep_transition_timing() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0; height:2000px }
                    a { display:flex; height:40px; width:160px; color:black;
                        background:white; font:16px/40px monospace }
                    a:hover { color:blue; background:lime }
                    #grid { display:grid }
                    .button { transition:color 80ms, background-color 80ms }
                    .button:hover { transition-duration:80ms }
                    #resize:hover { width:210px }
                </style><a id=tag>plain text</a><a id=grid>grid text</a>
                <a class=button id=action><span>Action</span></a>
                <a class=button id=resize>Resize</a>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            // The retained and fresh paints compare the same transition sample.
            let _sample = vm.enter_animation_task_time(false);
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            for (scroll, expected) in [
                (0, "tag"),
                (40, "grid"),
                (80, "action"),
                (0, "tag"),
                (120, "resize"),
            ] {
                let builds = vm.layout_pass_observability_for_test().1;
                vm.eval(&format!("scrollTo(0,{scroll})")).unwrap();
                let hit = vm.mouse_input_surface_hit(10., 20., "mousemove").unwrap();
                assert!(
                    host.borrow_mut()
                        .set_hovered_element_for_input(hit.hover_source())
                );
                assert_eq!(
                    vm.eval("getComputedStyle(action).transitionDuration")
                        .unwrap(),
                    if expected == "action" {
                        "0.08s"
                    } else {
                        "0.08s, 0.08s"
                    }
                );
                let snapshot = paint(&mut vm, &session);
                assert_eq!(
                    vm.layout_pass_observability_for_test().1,
                    builds + u64::from(expected == "resize"),
                    "{expected}"
                );
                assert_eq!(
                    vm.eval("document.querySelector('a:hover').id").unwrap(),
                    expected
                );
                if expected == "resize" {
                    assert_eq!(
                        vm.eval("document.getElementById('resize').offsetWidth")
                            .unwrap(),
                        "210"
                    );
                }
                check_fresh_paint(&vm, &snapshot, expected);
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_reuses_geometry_across_text_controls_and_generated_boxes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
            body {margin:0; font:16px/24px monospace}
            #decor:hover {text-decoration:underline double red 4px; text-underline-offset:50px}
            #ink:hover {text-shadow:3px 30px 4px orange; -webkit-text-stroke:1px blue}
            #label::before {content:'Before '}
            #label::after {content:' After'}
            #label:hover {color:blue}
            #label:hover::before {color:red; box-shadow:1px 3px 2px orange}
            #label:hover::after {background:lime}
            #move {transform:translateX(1px)}
            #move::before {content:'item '}
            #move:hover {transform:translateX(10px)}
            #move:hover::before {text-shadow:3px 4px 1px red}
            #mixed {transform:translateX(1px)}
            #mixed::before {content:'inline '}
            #mixed:hover {transform:translateX(12px)}
            td:hover, button:hover, input:hover {background-color:lime; color:red}
            #round:hover {border-radius:8px; box-shadow:1px 3px 2px orange; background:linear-gradient(red,blue)}
            #round {background:black; height:40px}
            #geometry:hover {font-size:30px; text-decoration:underline}
            #generated:hover::before {content:'changed'}
            #sized::before {content:'size'}
            #sized:hover {text-decoration:underline}
            #sized:hover::before {font-size:30px}
        </style>
        <div id=decor>outer <span>inner</span></div><div id=ink>ink</div>
        <div id=label>label</div><div id=move>move</div>
        <div id=mixed>text<div>block</div>tail</div>
        <button id=action>Button</button><input id=field value=Text>
        <table><tr><td id=cell>table</td></tr></table><div id=round></div>
        <div id=geometry>geometry</div><div id=generated>generated</div><div id=sized>size</div>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            let initial = paint(&mut vm, &session);
            for (id, needs_layout) in [
                ("decor", false),
                ("ink", false),
                ("label", false),
                ("move", false),
                ("mixed", false),
                ("action", false),
                ("field", false),
                ("cell", false),
                ("round", false),
                ("geometry", true),
                ("generated", true),
                ("sized", true),
            ] {
                let node = host.borrow().dom_host().element_handle_by_id(id).unwrap();
                for target in [Some(node), None] {
                    let builds = vm.layout_pass_observability_for_test().1;
                    assert!(host.borrow_mut().set_hovered_element_for_input(target));
                    let snapshot = paint(&mut vm, &session);
                    assert_eq!(
                        vm.layout_pass_observability_for_test().1,
                        builds + u64::from(needs_layout),
                        "{id} {target:?}"
                    );
                    assert_eq!(snapshot != initial, target.is_some(), "{id} {target:?}");
                    check_fresh_paint(&vm, &snapshot, id);
                }
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_samples_inherited_transition_and_keyframes_without_layout() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
            #link {color:black;transition:color 100ms linear}
            #link:hover {color:red}
            @keyframes paint {from {background-color:blue} to {background-color:lime}}
            #badge {animation: paint 100ms linear}
            #badge::before {content:'icon';animation:paint 100ms linear reverse}
        </style><div id=link><span id=child>Label</span></div><div id=badge>Badge</div>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            let start = std::time::Instant::now();
            let sample = |ms| {
                host.borrow()
                    .common
                    .animation_clock
                    .enter_script_time(start + std::time::Duration::from_millis(ms))
            };
            let initial = sample(0);
            paint(&mut vm, &session);
            let node = host
                .borrow()
                .dom_host()
                .element_handle_by_id("link")
                .unwrap();
            assert!(host.borrow_mut().set_hovered_element_for_input(Some(node)));
            drop(initial);
            for ms in [0, 50, 120, 150, 200, 270] {
                let _sample = sample(ms);
                let builds = vm.layout_pass_observability_for_test().1;
                if ms == 150 {
                    assert!(host.borrow_mut().set_hovered_element_for_input(None));
                }
                let snapshot = paint(&mut vm, &session);
                assert_eq!(vm.layout_pass_observability_for_test().1, builds, "{ms}ms");
                check_fresh_paint(&vm, &snapshot, &format!("{ms}ms"));
                let color = vm.eval("getComputedStyle(child).color").unwrap();
                match ms {
                    0 | 270 => assert_eq!(color, "rgb(0, 0, 0)", "{ms}ms"),
                    120 | 150 => assert_eq!(color, "rgb(255, 0, 0)", "{ms}ms"),
                    _ => assert!(
                        color != "rgb(0, 0, 0)" && color != "rgb(255, 0, 0)",
                        "{ms}ms {color}"
                    ),
                }
            }
        })
        .await;
}

fn svg_shape_geometry<N>(
    svg: &moli_layout::SvgLayoutResult<N>,
    index: usize,
) -> &std::sync::Arc<moli_layout::svg::SvgShapeGeometry> {
    let moli_layout::svg::SvgSceneNode::Shape(shape) = &svg.scene.children[index] else {
        panic!("expected an SVG shape");
    };
    &shape.geometry
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_reuses_clean_svg_branches_and_revalidates_changed_paths() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body {margin:0} svg {display:block}
                    #color:hover {fill:blue}
                    #resize:hover {d:path("M20 0H35V10H20Z")}
                </style><svg id="chart" width="100" height="20">
                  <path id="color" d="M0 0H10V10H0Z"/>
                  <path id="resize" d="M20 0H30V10H20Z"/>
                  <g><path d="M40 0H50V10H40Z"/><rect x="60" width="10" height="10"/></g>
                </svg>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            let metrics = "JSON.stringify([resize.getBoundingClientRect().width,
                document.elementFromPoint(32,5)===resize])";
            assert_eq!(vm.eval(metrics).unwrap(), "[10,false]");
            let original = vm.retained_inline_svg_for_test("chart").unwrap();
            for (id, expected, reused) in [("color", "[10,false]", 4), ("resize", "[15,true]", 3)] {
                let builds = vm.layout_pass_observability_for_test().1;
                let target = host.borrow().dom_host().element_handle_by_id(id).unwrap();
                assert!(
                    host.borrow_mut()
                        .set_hovered_element_for_input(Some(target))
                );
                assert_eq!(vm.eval(metrics).unwrap(), expected);
                let current = vm.retained_inline_svg_for_test("chart").unwrap();
                assert_eq!(current.reused_node_count, reused, "{id}");
                for i in 0..2 {
                    let shared = std::sync::Arc::ptr_eq(
                        svg_shape_geometry(&original, i),
                        svg_shape_geometry(&current, i),
                    );
                    assert_eq!(shared, i == 0 || id == "color", "{id}, path {i}");
                }
                let snapshot = paint(&mut vm, &session);
                assert_eq!(vm.layout_pass_observability_for_test().1, builds, "{id}");
                let raster = moli_paint::raster_snapshot(&snapshot).unwrap();
                let offset = (5 * raster.width as usize + 5) * 4;
                let blue = if id == "color" { 255 } else { 0 };
                assert_eq!(raster.rgba[offset..offset + 4], [0, 0, blue, 255]);
                check_fresh_paint(&vm, &snapshot, id);
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_repaints_inherited_svg_color_without_layout() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    summary {display:inline-block;width:100%;color:black;transition:color 80ms linear}
                    summary:hover {color:blue}
                </style><details open><summary>
                    <span id=label>Activity</span>
                    <span style="float:right">
                        <svg id="symbol" width="16" height="16" fill="currentColor"><path id=icon d="M0 0H16V16H0Z"/></svg>
                        <span hidden><svg width="16" height="16" fill="currentColor"><path d="M0 0H8V8H0Z"/></svg></span>
                    </span>
                </summary></details>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            let clock = host.borrow().common.clone();
            let start = std::time::Instant::now();
            let label = host.borrow().dom_host().element_handle_by_id("label").unwrap();
            let mut geometry = None;
            for ms in [0, 10, 50, 100, 120, 160, 210] {
                let time = start + std::time::Duration::from_millis(ms);
                let _time = clock.animation_clock.enter_script_time(time);
                let builds = vm.layout_pass_observability_for_test().1;
                if ms == 10 || ms == 120 {
                    let hovered = (ms == 10).then_some(label);
                    assert!(host.borrow_mut().set_hovered_element_for_input(hovered));
                }
                // Observing a path can put it in Stylo's damage set directly.
                let fill = vm.eval("getComputedStyle(icon).fill").unwrap();
                let snapshot = paint(&mut vm, &session);
                assert_eq!(fill, vm.eval("getComputedStyle(label).color").unwrap(), "{ms}ms");
                assert_eq!(vm.eval("icon.getBoundingClientRect().width").unwrap(), "16");
                let svg = vm.retained_inline_svg_for_test("symbol").unwrap();
                let path = svg_shape_geometry(&svg, 0);
                assert!(std::sync::Arc::ptr_eq(geometry.get_or_insert_with(|| path.clone()), path), "{ms}ms");
                if ms > 0 {
                    assert_eq!(vm.layout_pass_observability_for_test().1, builds, "{ms}ms");
                }
                check_fresh_paint(&vm, &snapshot, &format!("{ms}ms"));
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_refreshes_svg_hit_geometry_and_rechecks_viewport_size() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body {margin:0} svg {display:block}
                    #row:hover path {transform:translateX(10px);fill:red}
                    #resize:hover svg {width:40px}
                </style><div id=row><svg width="20" height="10"><path id=shape d="M0 0H10V10H0Z"/></svg></div>
                <div id=resize><svg id=other width="20" height="10"><rect width="100%" height="10"/></svg></div>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            let read = "JSON.stringify([shape.getBoundingClientRect().x,
                document.elementFromPoint(5,5)===shape,document.elementFromPoint(15,5)===shape,
                other.getBoundingClientRect().width])";
            assert_eq!(vm.eval(read).unwrap(), "[0,true,false,20]");
            let other = vm.retained_inline_svg_for_test("other").unwrap();
            let row = host.borrow().dom_host().element_handle_by_id("row").unwrap();
            let resize = host.borrow().dom_host().element_handle_by_id("resize").unwrap();
            for (target, expected) in [
                (Some(row), "[10,false,true,20]"),
                (None, "[0,true,false,20]"),
                (Some(resize), "[0,true,false,40]"),
            ] {
                let builds = vm.layout_pass_observability_for_test().1;
                assert!(host.borrow_mut().set_hovered_element_for_input(target));
                assert_eq!(vm.eval(read).unwrap(), expected);
                let snapshot = paint(&mut vm, &session);
                if target == Some(resize) {
                    assert!(vm.layout_pass_observability_for_test().1 > builds);
                } else {
                    let current = vm.retained_inline_svg_for_test("other").unwrap();
                    assert!(std::sync::Arc::ptr_eq(&other, &current));
                }
                check_fresh_paint(&vm, &snapshot, expected);
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_refreshes_paint_referencing_a_hidden_svg() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    stop {stop-color:red} #row:hover stop {stop-color:blue}
                </style><div id=row>Label<span hidden><svg>
                    <linearGradient id=ink><stop/><stop offset="1"/></linearGradient>
                </svg></span></div>
                <svg width="20" height="10"><rect width="20" height="10" fill="url(#ink)"/></svg>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            let initial = paint(&mut vm, &session);
            let row = host
                .borrow()
                .dom_host()
                .element_handle_by_id("row")
                .unwrap();
            assert!(host.borrow_mut().set_hovered_element_for_input(Some(row)));
            let snapshot = paint(&mut vm, &session);
            check_fresh_paint(&vm, &snapshot, "external gradient");
            assert_ne!(initial, snapshot);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_rechecks_actual_geometry_for_animated_sizes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
            #box {width:100px;height:20px;transition:width 100ms linear}
            #box:hover {width:200px}
        </style><div id=box>Size</div>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            let start = std::time::Instant::now();
            let initial = host
                .borrow()
                .common
                .animation_clock
                .enter_script_time(start);
            paint(&mut vm, &session);
            let node = host
                .borrow()
                .dom_host()
                .element_handle_by_id("box")
                .unwrap();
            assert!(host.borrow_mut().set_hovered_element_for_input(Some(node)));
            paint(&mut vm, &session);
            drop(initial);
            for (ms, width) in [(50, 150), (120, 200)] {
                let _sample = host
                    .borrow()
                    .common
                    .animation_clock
                    .enter_script_time(start + std::time::Duration::from_millis(ms));
                let builds = vm.layout_pass_observability_for_test().1;
                let snapshot = paint(&mut vm, &session);
                assert!(vm.layout_pass_observability_for_test().1 > builds, "{ms}ms");
                assert_eq!(vm.eval("box.offsetWidth").unwrap(), width.to_string());
                check_fresh_paint(&vm, &snapshot, &format!("{ms}ms"));
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_starts_and_removes_effects_on_the_same_visible_boxes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
            @keyframes paint {from {color:red} to {color:blue}}
            a {display:flex; background:white}
            a:hover {transition:background-color 100ms ease-out; background-color:black}
            span:hover {animation: paint 100ms linear}
            .hidden {display:none}
            a:hover .hidden {color:red}
        </style><a><span id=label>Label</span><span class=hidden>Hidden</span></a>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            let start = std::time::Instant::now();
            let node = host
                .borrow()
                .dom_host()
                .element_handle_by_id("label")
                .unwrap();
            for ms in [0, 10, 60, 70] {
                let _sample = host
                    .borrow()
                    .common
                    .animation_clock
                    .enter_script_time(start + std::time::Duration::from_millis(ms));
                let builds = vm.layout_pass_observability_for_test().1;
                if ms == 10 || ms == 70 {
                    assert!(
                        host.borrow_mut()
                            .set_hovered_element_for_input((ms == 10).then_some(node))
                    );
                }
                let snapshot = paint(&mut vm, &session);
                if ms != 0 {
                    assert_eq!(vm.layout_pass_observability_for_test().1, builds, "{ms}ms");
                    check_fresh_paint(&vm, &snapshot, &format!("new effect {ms}ms"));
                }
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_equal_calc_inputs_survive_reparsed_paint_styles() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body {margin:0;position:relative;width:200px;height:80px}
                    #panel {position:absolute;height:20px;background:orange}
                </style><div id=panel style="width:calc(100% - 10px);top:calc(100% + 8px)"></div>"#,
            );
            let session = RendererScreencastPaintSession::default();
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let solves = || host.borrow().realtime_main_numeric_solves_for_test();
            paint(&mut vm, &session);
            let before = solves();
            for (inset, gap, opacity, expected) in [
                (8, 10, 0.5, "88,190"),
                (8, 10, 0.8, "88,190"),
                (12, 10, 0.8, "92,190"),
                (12, 25, 0.4, "92,175"),
            ] {
                let edit = format!(
                    "width:calc(100% - {gap}px);top:calc(100% + {inset}px);opacity:{opacity}"
                );
                assert_eq!(
                    vm.eval(&format!(
                        r#"
                        panel.style.cssText='{edit}';
                        var r=panel.getBoundingClientRect(); [r.top,r.width].join(',')
                    "#
                    ))
                    .unwrap(),
                    expected
                );
                let snapshot = paint(&mut vm, &session);
                if inset == 8 {
                    assert_eq!(solves(), before, "{edit}");
                }
                check_fresh_paint(&vm, &snapshot, &edit);
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_refreshes_ink_reaching_into_the_viewport() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
            body {margin:0}
            div {position:absolute;top:-150px;left:0;font:16px/20px monospace}
            div:hover {text-decoration:underline solid red 3px;text-underline-offset:160px}
        </style><div id=offscreen>Text</div>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            let initial = paint(&mut vm, &session);
            let node = host
                .borrow()
                .dom_host()
                .element_handle_by_id("offscreen")
                .unwrap();
            for target in [Some(node), None] {
                let builds = vm.layout_pass_observability_for_test().1;
                assert!(host.borrow_mut().set_hovered_element_for_input(target));
                let snapshot = paint(&mut vm, &session);
                assert_eq!(vm.layout_pass_observability_for_test().1, builds);
                assert_eq!(snapshot != initial, target.is_some());
                check_fresh_paint(&vm, &snapshot, "offscreen underline");
            }
        })
        .await;
}

#[test]
fn realtime_popover_offsets_switch_even_when_the_box_stays_visible() {
    let mut vm = realtime_vm(
        r#"<!doctype html><style>
            body { margin:0 }
            section { position:relative; margin:120px 0 0 160px; width:150px; height:90px }
            #tip { display:block; position:absolute; inset:12px auto auto 24px;
                   width:50px; height:22px; border:0; margin:0; padding:0 }
        </style><section id=panel><div id=tip popover=manual>Help</div></section>"#,
    );
    let read = r#"[tip.getBoundingClientRect().left, tip.getBoundingClientRect().top,
        tip.offsetParent?.id || '-', tip.offsetLeft, tip.offsetTop].join(',')"#;
    for (edit, expected) in [
        ("", "184,132,panel,24,12"),
        ("tip.showPopover()", "24,12,-,24,12"),
        ("tip.hidePopover()", "184,132,panel,24,12"),
    ] {
        assert_eq!(
            vm.eval(&format!("{edit}; {read}")).unwrap(),
            expected,
            "{edit}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_popover_position_escapes_ancestor_offsets_transforms_and_clips() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0; height:1800px }
                    section { position:absolute; left:300px; top:200px; transform:translate(20px,30px);
                              width:120px; height:80px; clip:rect(0,100px,80px,0); overflow:hidden }
                    #tip { position:absolute; inset:var(--y) auto auto var(--x);
                           width:80px; height:24px; padding:0; margin:0; border:0; background:orange }
                    #tip.fixed { position:fixed }
                    #tip::after { content:""; position:absolute; left:0; right:0; top:100%; height:4px }
                    #child { position:absolute; left:8px; top:5px }
                    #pinned { position:fixed; left:140px; top:80px }
                </style><section id=panel>
                <x-hint id=tip popover=manual><span id=child>Help</span><div id=pinned>Fixed</div></x-hint>
                </section>"#,
            );
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            vm.eval(r#"
                tip.attachShadow({mode:'open'}).innerHTML = '<slot></slot>';
                tip.showPopover();
                tip.style.setProperty('--x','40px');
                tip.style.setProperty('--y','110px');
            "#).unwrap();
            for (edit, top) in [
                ("", 110),
                ("scrollTo(0,40)", 70),
                ("tip.className='fixed'", 110),
                ("scrollTo(0,60)", 110),
                ("tip.className=''; tip.style.setProperty('--y','145px')", 85),
                ("tip.hidePopover(); tip.showPopover()", 85),
            ] {
                let script = format!(r#"{edit};
                    [tip.getBoundingClientRect().left, tip.getBoundingClientRect().top,
                     child.getBoundingClientRect().left, child.getBoundingClientRect().top,
                     document.elementFromPoint(42,{top}+2).id, panel.scrollWidth].join(',')"#);
                assert_eq!(
                    vm.eval(&script).unwrap(),
                    format!("40,{top},48,{},tip,120", top + 5),
                    "{edit}"
                );
                let offsets = r#"[child.offsetParent === tip, pinned.offsetParent === null,
                    pinned.offsetLeft, pinned.offsetTop, pinned.getBoundingClientRect().left,
                    pinned.getBoundingClientRect().top].join(',')"#;
                assert_eq!(vm.eval(offsets).unwrap(), "true,true,140,80,140,80", "{edit}");
                let snapshot = paint(&mut vm, &session);
                check_fresh_paint(&vm, &snapshot, edit);
            }
        })
        .await;
}

#[test]
fn realtime_hover_controls_popover_keeps_local_damage_and_refreshes_dependent_siblings() {
    let mut vm = realtime_vm(
        r#"<!doctype html><style>
            #tip { position:absolute; width:90px; height:20px; padding:0; border:0 }
            #sibling { width:30px }
            #tip:popover-open + #sibling { width:60px }
        </style>
        <section><div><p>unrelated</p><p>content</p></div></section>
        <span popover id=tip>Hint</span><div id=sibling></div>"#,
    );
    let read = "String([tip.getBoundingClientRect().width,sibling.getBoundingClientRect().width])";
    assert_eq!(vm.eval(read).unwrap(), "0,30");
    for (change, expected) in [
        ("tip.showPopover()", "90,60"),
        ("tip.hidePopover()", "0,30"),
    ] {
        assert_eq!(vm.eval(&format!("{change}; {read}")).unwrap(), expected);
        let metrics = vm.layout_pass_observability_for_test().3.unwrap();
        assert!(metrics.pruned_source_count > 0, "{change}: {metrics:?}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_respect_float_formatting_boundaries() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for (outside, isolated) in [
                (r#"<img alt="missing" src="data:image/png;base64,AAAA">"#, true),
                ("<aside style='display:flow-root'><i></i>wrapped text</aside>", true),
                ("<aside><i></i>wrapped text</aside>", false),
            ] {
                let mut vm = realtime_vm(&format!(
                    r#"<!doctype html><style>
                        nav {{ display:flex }}
                        a {{ display:inline-flex; height:30px }}
                        #tip {{ position:absolute; width:90px; height:20px; padding:0; border:0 }}
                        aside {{ width:100px }}
                        i {{ float:left; width:40px; height:35px; background:red }}
                    </style><nav><div><a><span>Action</span></a><span popover id=tip>Help</span></div></nav>
                    {outside}<footer><p>unchanged content</p><p>another line</p></footer>"#
                ));
                let session = RendererScreencastPaintSession::default();
                paint(&mut vm, &session);
                for (edit, width) in [
                    ("tip.showPopover()", "90"),
                    ("tip.hidePopover()", "0"),
                    ("tip.showPopover()", "90"),
                ] {
                    let script = format!("{edit}; tip.getBoundingClientRect().width");
                    assert_eq!(vm.eval(&script).unwrap(), width);
                    let snapshot = paint(&mut vm, &session);
                    let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                    assert_eq!(
                        metrics.retained_numeric_layout_hits > 0,
                        isolated,
                        "{outside} {edit} {metrics:?}"
                    );
                    check_fresh_paint(&vm, &snapshot, edit);
                }
            }
        }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_repeated_popover_geometry_and_paint_match_fresh() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0; height:2000px }
                    ul { display:flex; list-style:none; margin:0; padding:0 }
                    a { display:inline-flex; height:30px; background:white;
                        transition:color 80ms, background-color 80ms }
                    a:hover { background:lime; transition-duration:80ms }
                    #tip { position:absolute; margin:0; top:40px; left:20px;
                        width:90px; height:20px; padding:0; border:0 }
                    table { width:500px; table-layout:fixed; border-spacing:0 }
                    td { border:1px solid }
                    #collapsed { border-collapse:collapse }
                    #collapsed td { border:3px solid purple }
                    #other { display:grid; grid-template-columns:45px 60px }
                </style><ul><li><a id=link><span>Action</span></a><span id=tip popover>Hint</span></li></ul>
                <table><tr><td>Keep this line</td><td>and this</td></tr>
                <tr><td colspan=2>Another line</td></tr></table>
                <table id=collapsed><tr><td>Keep full borders</td></tr></table>
                <div id=other><div>grid</div><div>tracks</div></div>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            // The retained and fresh paints compare the same transition sample.
            let _sample = vm.enter_animation_task_time(false);
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            let initial = vm.layout_pass_observability_for_test().3.unwrap().box_count;
            let table_height = "collapsed.getBoundingClientRect().height";
            let height = vm.eval(table_height).unwrap();
            for step in 0..3 {
                for (hover, edit, width) in [
                    (true, "tip.showPopover()", 90),
                    (true, "tip.style.top = (55+scrollY)+'px'", 90),
                    (false, "tip.hidePopover()", 0),
                ] {
                    let prior = host.borrow().fragment_updates_for_test();
                    let x = if hover { 5. } else { 190. };
                    let hit = vm.mouse_input_surface_hit(x, 5., "mousemove").unwrap();
                    host.borrow_mut().set_hovered_element_for_input(hit.hover_source());
                    let script = format!(
                        "scrollTo(0,{step}); {edit}; tip.getBoundingClientRect().width"
                    );
                    let value = vm.eval(&script).unwrap();
                    if edit.starts_with("tip.style") {
                        assert_eq!(vm.eval("tip.getBoundingClientRect().top").unwrap(), "55");
                    }
                    assert_eq!(value, width.to_string());
                    assert_eq!(vm.eval(table_height).unwrap(), height, "{step} {edit}");
                    let snapshot = paint(&mut vm, &session);
                    let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                    assert!(
                        metrics.retained_numeric_layout_hits > 0,
                        "{step} {edit} {metrics:?}"
                    );
                    assert!(metrics.reused_overflow_projection, "{step} {edit} {metrics:?}");
                    assert!(metrics.retained_numeric_tree, "{step} {edit} {metrics:?}");
                    assert_eq!(host.borrow().fragment_updates_for_test(),prior+1,"{step} {edit}");
                    if width == 0 {
                        assert_eq!(metrics.box_count, initial);
                    }
                    check_fresh_paint(&vm, &snapshot, edit);
                }
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn scrolling_a_link_under_the_pointer_repaints_its_offset_underline() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0; height:2000px; font:16px/40px monospace }
                    a { text-decoration:none; text-underline-offset:.05rem }
                    a:hover { text-decoration:underline }
                    #raised { text-underline-offset:-.2em }
                </style><div><a href="/">Website</a></div>
                <div><a id=raised href="/">Raised</a></div>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            for scroll in [0, 40, 80, 40, 0, 80] {
                let builds = vm.layout_pass_observability_for_test().1;
                let edit = format!("scrollTo(0,{scroll})");
                vm.eval(&edit).unwrap();
                let hit = vm.mouse_input_surface_hit(10., 20., "mousemove").unwrap();
                host.borrow_mut().set_stationary_hover(hit.hover_source());
                let snapshot = paint(&mut vm, &session);
                assert_eq!(vm.layout_pass_observability_for_test().1, builds, "{edit}");
                assert_eq!(
                    snapshot.fragments.iter().any(|fragment| matches!(
                        fragment,
                        moli_layout::PaintFragment::TextDecoration(_)
                    )),
                    scroll != 80,
                    "{edit}"
                );
                check_fresh_paint(&vm, &snapshot, &edit);
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_order_positioned_groups_across_nested_clips() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let session = RendererScreencastPaintSession::default();
            for (extra, positioned, top_layer) in [
                ("z-index:5; opacity:.8", "tip", "tip"),
                ("z-index:5; pointer-events:none", "under", "under"),
                ("z-index:-1", "under", "tip"),
                ("z-index:auto", "under", "tip"),
            ] {
                let mut vm = realtime_vm(&format!(
                    r#"<!doctype html><style>
                    body {{ margin:0 }} section {{ isolation:isolate; overflow:hidden; width:180px }}
                    nav {{display:flex; overflow:auto; position:relative; height:100px}}
                    a {{ display:inline-flex; height:30px }}
                    #tip,#under {{ position:absolute; margin:0; left:10px; top:40px;
                        width:90px; height:40px; padding:0; border:0; background:orange }}
                    #tip {{ {extra} }}
                    #tip::after {{ content:'!'; position:absolute; left:60px; top:6px }}
                    #under {{ z-index:2; background:blue }}
                    </style><section><nav><div><a><span>Open</span></a><span id=tip popover>Hint</span></div>
                    <div id=under>Behind</div></nav></section>"#
                ));
                paint(&mut vm, &session);
                for (edit, hit) in [
                    ("tip.showPopover()", top_layer),
                    ("tip.hidePopover()", "under"),
                    ("tip.style.display='block'", positioned),
                ] {
                    let actual = vm.eval(&format!("{edit}; document.elementFromPoint(16, 48).id")).unwrap();
                    assert_eq!(actual, hit, "{extra}: {edit}");
                    let snapshot=paint(&mut vm,&session);
                    check_fresh_paint(&vm,&snapshot,extra);
                }
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_diff_decoration_and_timing_together() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0 }
                    a { display:block; width:160px; height:40px; font:16px/40px monospace;
                        transition:color 80ms, background-color 80ms }
                    a:hover { transition-duration:80ms; text-decoration:underline; color:blue }
                    #move { transform:translateX(0) }
                    #move:hover { transform:translateX(40px) }
                    #resize:hover { width:210px }
                    #remove:hover { display:none }
                </style><a id=plain>Plain</a><a id=move>Move</a>
                <a id=resize>Resize</a><a id=remove>Remove</a>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            // The retained and fresh paints compare the same transition sample.
            let _sample = vm.enter_animation_task_time(false);
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            for (y, id, rect, relayout) in [
                (20., "plain", "0,160", false),
                (60., "move", "40,160", false),
                (20., "plain", "0,160", false),
                (100., "resize", "0,210", true),
                (140., "remove", "0,0", true),
            ] {
                let builds = vm.layout_pass_observability_for_test().1;
                let hit = vm.mouse_input_surface_hit(10., y, "mousemove").unwrap();
                assert!(host.borrow_mut().set_hovered_element_for_input(hit.hover_source()));
                let snapshot = paint(&mut vm, &session);
                assert_eq!(
                    vm.layout_pass_observability_for_test().1,
                    builds + u64::from(relayout),
                    "{id}"
                );
                assert_eq!(
                    vm.eval(&format!("(()=>{{const a=document.getElementById('{id}'),r=a.getBoundingClientRect(),s=getComputedStyle(a);return [r.x,r.width,s.transitionDuration,s.textDecorationLine].join(',')}})()")).unwrap(),
                    format!("{rect},0.08s,underline")
                );
                check_fresh_paint(&vm, &snapshot, id);
            }
        }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_reuse_settled_popover_styles_after_scrolling() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0; height:2000px }
                    #tip { position:absolute; inset:50px auto auto 0; margin:0;
                           width:90px; height:20px; padding:0; border:0 }
                    #peer { width:30px }
                    #tip:popover-open + #peer { width:60px }
                </style><span id=tip popover=manual>Hint</span><div id=peer></div>"#,
            );
            let session = RendererScreencastPaintSession::default();
            vm.eval("tip.showPopover()").unwrap();
            paint(&mut vm, &session);
            let builds = vm.layout_pass_observability_for_test().1;
            let read =
                "String([tip.getBoundingClientRect().top,peer.getBoundingClientRect().width])";
            let edit = "scrollTo(0,12); tip.hidePopover(); tip.showPopover()";
            assert_eq!(vm.eval(&format!("{edit}; {read}")).unwrap(), "38,60");
            let snapshot = paint(&mut vm, &session);
            assert_eq!(vm.layout_pass_observability_for_test().1, builds);
            check_fresh_paint(&vm, &snapshot, edit);

            // An intervening geometry read must observe the intermediate state.
            let both = format!(
                "tip.hidePopover(); let hidden={read}; tip.showPopover(); hidden+','+{read}"
            );
            assert_eq!(vm.eval(&both).unwrap(), "0,30,38,60");
            let edit = "tip.hidePopover(); tip.textContent='Other'; tip.showPopover()";
            vm.eval(edit).unwrap();
            let snapshot = paint(&mut vm, &session);
            check_fresh_paint(&vm, &snapshot, edit);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_positioned_tooltip_keeps_generated_text_inside_its_layout_scope() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0; height:1500px }
                    #tip { position:absolute; left:180px; top:100px }
                    #tip.open::after { content:attr(data-text); position:absolute;
                        right:50%; bottom:6px; transform:translateX(50%); white-space:pre;
                        padding:4px; color:white; background:black }
                </style><span id=tip data-text="Member"></span>
                <main>Unrelated text outside the tooltip</main>"#,
            );
            let session = RendererScreencastPaintSession::default();
            let closed = paint(&mut vm, &session);
            for (edit, open) in [
                ("tip.className='open'", true),
                ("tip.dataset.text='Organization member'", true),
                ("tip.className=''", false),
            ] {
                vm.eval(edit).unwrap();
                let snapshot = paint(&mut vm, &session);
                let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                assert_eq!(metrics.subtree_layout_root_count, 1, "{edit} {metrics:?}");
                check_fresh_paint(&vm, &snapshot, edit);
                assert_eq!(snapshot != closed, open, "{edit}");
            }
        })
        .await;
}

#[test]
fn realtime_closing_an_animating_tooltip_reuses_the_settled_geometry() {
    let mut vm = realtime_vm(
        r#"<!doctype html><style>
            #tip { position:absolute; left:100px; top:80px }
            @keyframes appear { from { opacity:0 } to { opacity:1 } }
            #tip.open::after { content:"Member"; position:absolute; bottom:4px;
                right:0; padding:4px; animation:appear 1s linear }
        </style><span id=tip></span><main>Other content</main>"#,
    );
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    let clock = host.borrow().common.clone();
    let start = std::time::Instant::now();
    let initial = clock.animation_clock.enter_script_time(start);
    vm.eval("tip.getBoundingClientRect()").unwrap();
    vm.eval("tip.className='open'; tip.getBoundingClientRect()")
        .unwrap();
    assert!(host.borrow().animation_service().has_ticking_effects());
    let opened = vm.layout_pass_observability_for_test().1;
    let visual = host.borrow().visual_state_generation();
    drop(initial);

    // Move off the badge between frames while its pseudo is still fading in.
    let _sample = clock
        .animation_clock
        .enter_script_time(start + std::time::Duration::from_millis(50));
    vm.eval("tip.getBoundingClientRect()").unwrap();
    assert_eq!(vm.layout_pass_observability_for_test().1, opened);
    assert_ne!(host.borrow().visual_state_generation(), visual);
    vm.eval("tip.className=''; tip.getBoundingClientRect()")
        .unwrap();
    assert!(!host.borrow().animation_service().has_ticking_effects());
    let (_, passes, _, metrics) = vm.layout_pass_observability_for_test();
    assert_eq!(passes, opened + 1);
    assert_eq!(metrics.unwrap().subtree_layout_root_count, 1);
    vm.eval("document.elementFromPoint(100,80); tip.getBoundingClientRect()")
        .unwrap();
    assert_eq!(vm.layout_pass_observability_for_test().1, passes);
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_reposition_generated_content_without_rebuilding_the_document() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for after in [
                r#"content:"?""#,
                r#"content:"";position:absolute;top:-3px;left:8px;width:6px;height:6px;background:black"#,
            ] {
                let html = r#"<!doctype html><style>
                    body { margin:0 }
                    nav { display:flex }
                    a { display:inline-flex; height:30px }
                    #tip { position:absolute; margin:0; left:10px; top:44px;
                        width:144px; height:24px; padding:0; border:0; background:orange; z-index:5 }
                    #tip::before { content:"!" }
                    #tip::after { AFTER }
                    #tip.styled::before { color:purple; font-weight:bold }
                    #tip.changed::before { content:"more"; color:blue }
                    </style><nav><div><a><span>Action</span></a><span id=tip popover=manual>Help</span></div></nav>
                    <p>Unchanged sibling</p>"#.replace("AFTER", after);
                let mut vm = realtime_vm(&html);
                let session = RendererScreencastPaintSession::default();
                paint(&mut vm, &session);
                vm.eval("tip.showPopover(); tip.getBoundingClientRect().height").unwrap();
                for y in [88, 44, 128] {
                    let script = format!("tip.style.top='{y}px'; [tip.getBoundingClientRect().top, document.elementFromPoint(16,{y}+3).id].join(',')");
                    assert_eq!(vm.eval(&script).unwrap(), format!("{y},tip"));
                    assert!(vm.layout_pass_observability_for_test().3.unwrap().reused_overflow_projection);
                    let snapshot = paint(&mut vm, &session);
                    check_fresh_paint(&vm, &snapshot, "move with generated content");
                }
                for edit in ["tip.className='styled'", "tip.className='changed'", "tip.className=''", "tip.hidePopover()"] {
                    vm.eval(edit).unwrap();
                    let snapshot = paint(&mut vm, &session);
                    check_fresh_paint(&vm, &snapshot, edit);
                }
            }
        }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_switch_positioned_shadow_hosts_beside_a_table() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0; height:2000px }
                    section { position:relative; margin:90px 0 0 120px }
                    #wrap { overflow-x:auto; overflow-y:hidden }
                    x-hint { position:absolute; margin:0; inset:var(--y,0px) auto auto 24px;
                             width:max-content; border:0; padding:4px; background:orange }
                </style><section><div id=wrap>
                <x-hint id=a popover=manual>A</x-hint><x-hint id=b popover=manual>Not shown</x-hint><div style="height:5px"></div><x-hint id=c popover=manual>Longer text</x-hint>
                <table><tr><td>Keep the table</td></tr></table>
                </div></section><div style="float:left">Unrelated float</div>"#,
            );
            vm.eval(r#"for (const el of [a,b,c]) {
                el.attachShadow({mode:'open'}).innerHTML = `<style>
                    :host::after { content:""; position:absolute; display:block;
                        left:0; right:0; height:4px; background:purple }
                    :host(.above)::after { top:100% }
                </style><slot></slot>`;
            }"#).unwrap();
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            let first = r#"a.showPopover(); a.style.setProperty('--y','60px');
                a.className='above'; a.getBoundingClientRect().top"#;
            assert_eq!(vm.eval(first).unwrap(), "60");
            let metrics = vm.layout_pass_observability_for_test().3.unwrap();
            assert_eq!(metrics.subtree_layout_root_count, 1, "{first} {metrics:?}");
            assert!(metrics.retained_numeric_tree, "{first} {metrics:?}");
            let snapshot = paint(&mut vm, &session);
            check_fresh_paint(&vm, &snapshot, first);
            for (old, next, scroll, gap) in [
                ("a", "c", 12, false),
                ("c", "a", 0, false),
                ("a", "c", 24, true),
                ("c", "c", 16, true),
            ] {
                let hide = format!(r#"
                    scrollTo(0,{scroll});
                    {old}.hidePopover(); {old}.className=''; {old}.style.removeProperty('--y');"#);
                vm.eval(&hide).unwrap();
                if gap {
                    // A frame between targets has no visible hint.
                    assert_eq!(vm.eval(&format!("{old}.offsetWidth")).unwrap(), "0");
                    let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                    assert_eq!(metrics.subtree_layout_root_count, 1, "{hide} {metrics:?}");
                    let snapshot = paint(&mut vm, &session);
                    check_fresh_paint(&vm, &snapshot, &hide);
                    // Relayout the surrounding page before opening another hint.
                    vm.eval(&format!("wrap.style.width = '{}px'; wrap.offsetWidth", 300 + scroll)).unwrap();
                    paint(&mut vm, &session);
                }
                let switch = format!(r#"
                    {next}.showPopover();
                    [{next}.offsetWidth > 0, {next}.getBoundingClientRect().top].join(',')"#);
                assert_eq!(vm.eval(&switch).unwrap(), format!("true,{}", -scroll));
                if old != next {
                    assert_eq!(vm.eval(&format!("{old}.offsetWidth")).unwrap(), "0");
                }
                let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                assert_eq!(metrics.subtree_layout_root_count, 1, "{switch} {metrics:?}");
                assert!(metrics.retained_numeric_tree, "{switch} {metrics:?}");
                let snapshot = paint(&mut vm, &session);
                check_fresh_paint(&vm, &snapshot, &switch);
                let position = format!(r#"
                    {old}.className='hidden'; {next}.style.setProperty('--y','64px');
                    {next}.className='above'; {next}.getBoundingClientRect().top"#);
                assert_eq!(vm.eval(&position).unwrap(), (64-scroll).to_string());
                let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                assert_eq!(metrics.subtree_layout_root_count, 1, "{position} {metrics:?}");
                let hit = format!("document.elementFromPoint(26, {}) === {next}", 66 - scroll);
                assert_eq!(vm.eval(&hit).unwrap(), "true", "{position}");
                let snapshot = paint(&mut vm, &session);
                check_fresh_paint(&vm, &snapshot, &position);
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_patch_tip_switches_beside_a_split_inline() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0 }
                    x-tip { position:absolute; inset:0 auto auto 0; margin:0; border:0;
                        overflow:visible; width:max-content; padding:4px; background:orange }
                    td { position:relative; z-index:999; width:150px; height:40px }
                    em { display:block; height:20px }
                </style><section><x-tip id=a popover=manual>Today</x-tip><x-tip id=b popover=manual>Another date</x-tip>
                <table><tr><td id=day></td></tr></table></section>
                <section><x-tip id=c popover=manual>Plain</x-tip></section>
                <span id=split>before<em></em>after</span>"#,
            );
            vm.eval(r#"for (const tip of [a,b]) {
                tip.attachShadow({mode:'open'}).innerHTML = `<style>
                    :host::after { content:""; position:absolute; left:0; top:100%;
                        width:4px; height:4px; background:purple }
                </style><slot></slot>`;
            }"#).unwrap();
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            let rects = "JSON.stringify(Array.from(split.getClientRects(), r => [r.x, r.y, r.width, r.height]))";
            let initial = vm.eval(rects).unwrap();
            assert_eq!(vm.eval("split.getClientRects().length").unwrap(), "3");
            for (edit, hit) in [
                ("a.showPopover()", "a"),
                ("a.style.left='2px'", "a"),
                ("a.hidePopover(); b.showPopover()", "b"),
                // The plain tip belongs to another parent and has no arrow.
                ("b.hidePopover(); c.showPopover()", "c"),
                ("c.hidePopover(); a.showPopover()", "a"),
                ("a.hidePopover()", "day"),
                ("b.showPopover()", "b"),
            ] {
                let before = host.borrow().fragment_updates_for_test();
                assert_eq!(
                    vm.eval(&format!("{edit}; document.elementFromPoint(8,8).id")).unwrap(),
                    hit, "{edit}"
                );
                assert_eq!(host.borrow().fragment_updates_for_test(), before + 1, "{edit}");
                assert_eq!(vm.eval(rects).unwrap(), initial, "{edit}");
                let snapshot = paint(&mut vm, &session);
                check_fresh_paint(&vm, &snapshot, edit);
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_retire_furthest_overflow_and_static_probes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0 }
                    #scroller { width:180px; height:90px; overflow:auto }
                    #owner { position:relative }
                    #tip { position:absolute; margin:0; left:340px; top:10px;
                        width:60px; height:24px; padding:0; border:0 }
                    #probe { position:absolute; width:12px; height:12px; background:blue }
                </style><div id=scroller><div id=owner><span>Action</span><span id=tip popover>Hint</span></div></div>
                <div><div style="line-height:19px">stable</div><div id=probe></div></div>"#,
            );
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            // Keep the popover closed and toggle only its display so it
            // still contributes to the local scroller's overflow.
            for (edit, expected) in [
                ("tip.style.display='block'", "400,0"),
                ("scroller.scrollLeft=220", "400,-220"),
                ("tip.style.display='none'", "180,0"),
                ("scroller.scrollLeft=220", "180,0"),
                ("tip.style.display='block'", "400,0"),
            ] {
                // Inspect the applied offset in the published geometry. The
                // live DOM scroll property stores the last requested value.
                let script = format!("{edit}; [scroller.scrollWidth,owner.getBoundingClientRect().left].join(',')");
                assert_eq!(vm.eval(&script).unwrap(), expected, "{edit}");
                let snapshot = paint(&mut vm, &session);
                // A local scroll can widen the next edit to a document pass.
                // Both paths must agree on clipping and static positioning.
                assert_eq!(vm.eval("probe.getBoundingClientRect().top").unwrap(), "109");
                check_fresh_paint(&vm, &snapshot, edit);
            }
        }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_retain_results_when_an_earlier_sibling_retires() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for overflow in ["auto", "hidden"] {
            let html = r#"<!doctype html><style>
                    body { margin:0 }
                    #scroller { width:180px; height:100px; overflow:OVERFLOW }
                    #owner { position:relative }
                    #first, #second { position:absolute; margin:0; top:10px; width:60px;
                        height:24px; padding:0; border:0; background:orange }
                    #first { left:340px }
                    #second { left:210px }
                </style><div id=scroller><div id=owner><span>Action</span><span id=first hidden>A</span><span id=second hidden>B</span></div></div>
                <div>Unrelated text</div>"#.replace("OVERFLOW", overflow);
            let mut vm = realtime_vm(&html);
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            for (edit, expected) in [
                ("first.hidden=false", "400,340,0"),
                ("second.hidden=false", "400,340,210"),
                // Retire a non-tail range, then use its slots again. The
                // surviving sibling owns the furthest edge after removal.
                ("first.hidden=true", "270,0,210"),
                ("first.hidden=false", "400,340,210"),
                ("second.hidden=true", "400,340,0"),
                ("first.hidden=true", "180,0,0"),
            ] {
                let prior = host.borrow().fragment_updates_for_test();
                let script = format!("{edit}; [scroller.scrollWidth,first.getBoundingClientRect().left,second.getBoundingClientRect().left].join(',')");
                assert_eq!(vm.eval(&script).unwrap(), expected, "{edit}");
                let snapshot = paint(&mut vm, &session);
                let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                assert!(metrics.reused_overflow_projection, "{edit} {metrics:?}");
                assert!(metrics.retained_numeric_tree,"{edit} {metrics:?}");
                if overflow == "hidden" {
                    assert_eq!(host.borrow().fragment_updates_for_test(),prior+1,"{edit}");
                }
                check_fresh_paint(&vm, &snapshot, edit);
            }
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_top_layer_paints_over_positioned_cells() {
    use moli_layout::{PaintBrush, PaintColor, PaintFragment};

    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0 }
                    section { position:relative; z-index:0; overflow:hidden }
                    #tip { position:absolute; inset:0 auto auto 0; margin:0; padding:0;
                        border:0; width:80px; height:24px; background:blue; pointer-events:none }
                    table { border-spacing:0 }
                    td { position:relative; z-index:2147483647; background:lime;
                        width:100px; height:30px }
                </style><section><x-hint id=tip popover=manual>Hint</x-hint></section>
                <table><tr><td id=day></td></tr></table>"#,
            );
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            for (edit, hit) in [
                ("tip.showPopover()", "day"),
                ("tip.style.pointerEvents='auto'", "tip"),
                ("tip.style.zIndex='-1'", "tip"),
                ("tip.hidePopover()", "day"),
                ("tip.showPopover()", "tip"),
            ] {
                assert_eq!(
                    vm.eval(&format!("{edit}; document.elementFromPoint(10,10).id"))
                        .unwrap(),
                    hit,
                    "{edit}"
                );
                let snapshot = paint(&mut vm, &session);
                check_fresh_paint(&vm, &snapshot, edit);
                let fills = snapshot
                    .fragments
                    .iter()
                    .filter_map(|fragment| match fragment {
                        PaintFragment::Fill {
                            brush: PaintBrush::Solid(color),
                            ..
                        } => Some(*color),
                        _ => None,
                    });
                let cell = PaintColor::new(0., 1., 0., 1.);
                let hint = PaintColor::new(0., 0., 1., 1.);
                let colors: Vec<_> = fills.filter(|&c| c == cell || c == hint).collect();
                if edit == "tip.hidePopover()" {
                    assert_eq!(colors, [cell], "{edit}");
                } else {
                    assert_eq!(colors, [cell, hint], "{edit}");
                }
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn z_index_and_will_change_isolate_descendants_only_where_applicable() {
    use moli_layout::PaintColor;

    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin: 0 }
                    #host { position: relative; width: 96px; height: 40px }
                    #leaf, #cover { width: 96px; height: 40px }
                    #leaf { position: relative; z-index: 2; background: lime }
                    #cover { position: absolute; inset: 0; z-index: 1; background: blue }
                </style>
                <div id="host"><div id="wrapper"><div id="leaf"></div></div><div id="cover"></div></div>"#,
            );
            let session = RendererScreencastPaintSession::default();
            let green = PaintColor::new(0., 1., 0., 1.);
            let blue = PaintColor::new(0., 0., 1., 1.);
            // The leaf outranks the cover unless the wrapper isolates it at level zero.
            for (display, style, expected, computed_z) in [
                ("block", "z-index:0", "leaf", "0"),
                ("block", "will-change:z-index", "leaf", "auto"),
                ("block", "will-change:z-index;z-index:3", "leaf", "3"),
                ("block", "will-change:opacity,z-index", "cover", "auto"),
                ("block", "position:relative;will-change:z-index", "cover", "auto"),
                ("block", "position:relative;will-change:z-index;z-index:3", "leaf", "3"),
                ("block", "position:relative;z-index:auto", "leaf", "auto"),
                ("block", "position:relative;z-index:0", "cover", "0"),
                ("block", "position:sticky", "cover", "auto"),
                ("block", "transform:translateX(0);z-index:3", "cover", "3"),
                ("flex", "transform:translateX(0);z-index:3", "leaf", "3"),
                ("flex", "will-change:z-index", "cover", "auto"),
                ("grid", "will-change:z-index", "cover", "auto"),
                ("block", "will-change:z-index", "leaf", "auto"),
            ] {
                let edit = format!(
                    "document.getElementById('host').style.display='{display}';
                     document.getElementById('wrapper').style.cssText='{style}';"
                );
                let hit = vm
                    .eval(&format!("{edit} document.elementFromPoint(10,10).id"))
                    .unwrap();
                assert_eq!(hit, expected, "{edit}");
                assert_eq!(
                    vm.eval("getComputedStyle(document.getElementById('wrapper')).zIndex")
                        .unwrap(),
                    computed_z,
                    "{edit}"
                );
                let snapshot = paint(&mut vm, &session);
                check_fresh_paint(&vm, &snapshot, &edit);
                let colors = snapshot
                    .fragments
                    .iter()
                    .filter_map(|f| f.solid_fill().map(|(_, color, _)| color))
                    .filter(|&c| c == green || c == blue)
                    .collect::<Vec<_>>();
                let order = if expected == "leaf" { [blue, green] } else { [green, blue] };
                assert_eq!(colors, order, "{edit}");
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_retain_groups_open_before_the_first_capture() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for z in [5, 6] {
                let html = r#"<!doctype html><style>
                    body { margin:0 }
                    ul { margin:0; padding:0; display:flex; list-style:none }
                    li { position:relative }
                    a { display:inline-flex; height:30px }
                    [popover] { position:absolute; margin:0; top:44px; left:8px; width:144px;
                        height:24px; padding:0; border:0; color:white; background:navy; z-index:5 }
                    #first::before { content:"!" }
                    #second { z-index:LEVEL; background:orange }
                    footer { height:1800px }
                </style><nav><ul><li><a><span>Action</span></a><span id=first popover=manual>A</span><span id=second popover=manual>B</span></li></ul></nav>
                <footer>Outside the edit</footer>"#.replace("LEVEL", &z.to_string());
                let mut vm = realtime_vm(&html);
                let host = vm.context_host_weak_for_test().upgrade().unwrap();
                vm.eval(
                    "document.body.getBoundingClientRect(); \
                     first.showPopover(); first.offsetHeight; \
                     second.showPopover(); second.offsetHeight",
                )
                .unwrap();
                let session = RendererScreencastPaintSession::default();
                paint(&mut vm, &session);

                // Repeat after both groups have retired and reused slots.
                for _ in 0..2 {
                    for (edit, hit) in [
                        ("first.hidePopover()", "second"),
                        ("first.showPopover()", "first"),
                        ("second.hidePopover()", "first"),
                        ("second.showPopover()", "second"),
                    ] {
                        let before = host.borrow().fragment_updates_for_test();
                        let actual = vm
                            .eval(&format!("{edit}; document.elementFromPoint(20,54).id"))
                            .unwrap();
                        assert_eq!(actual, hit, "{z} {edit}");
                        let snapshot = paint(&mut vm, &session);
                        check_fresh_paint(&vm, &snapshot, edit);
                        assert_eq!(
                            host.borrow().fragment_updates_for_test(),
                            before + 1,
                            "{z} {edit}",
                        );
                    }
                }
                // There may be no intervening layout to observe a closed state.
                let reopen = "first.hidePopover(); first.showPopover()";
                assert_eq!(
                    vm.eval(&format!("{reopen}; document.elementFromPoint(20,54).id")).unwrap(),
                    "first"
                );
                let snapshot = paint(&mut vm, &session);
                check_fresh_paint(&vm, &snapshot, reopen);
            }
        }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_scope_is_independent_of_a_sibling_table() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0 }
                    section { display:flow-root; overflow:hidden; width:210px; height:24px }
                    table { border-collapse:collapse; table-layout:fixed; width:400px }
                    td { border:3px solid purple }
                </style><table><tr><td rowspan=2>Always here</td>
                  <td><section id=inside><div>Cell</div></section></td></tr>
                  <tr><td>Keep borders</td></tr></table>
                  <section id=panel><div style="width:20px;height:5px"></div></section>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            vm.eval("window.extra=document.createElement('div');extra.style.height='6px'")
                .unwrap();
            for (edit, height, scoped) in [
                ("panel.append(extra)", "6", true),
                ("extra.remove()", "0", true),
                ("inside.append(extra)", "6", false),
                ("extra.remove()", "0", false),
            ] {
                let old = host.borrow().fragment_updates_for_test();
                assert_eq!(
                    vm.eval(&format!("{edit}; panel.offsetHeight; extra.offsetHeight"))
                        .unwrap(),
                    height,
                );
                let snapshot = paint(&mut vm, &session);
                let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                assert_eq!(
                    metrics.subtree_layout_root_count,
                    usize::from(scoped),
                    "{edit} {metrics:?}"
                );
                if scoped {
                    assert!(metrics.reused_overflow_projection);
                    assert!(metrics.retained_numeric_tree);
                    assert_eq!(host.borrow().fragment_updates_for_test(), old + 1, "{edit}");
                }
                check_fresh_paint(&vm, &snapshot, edit);
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_reconnect_inline_geometry_before_the_first_capture() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0 }
                    #button { display:inline-flex; height:30px }
                    #tip { position:absolute; margin:0; left:10px; top:80px;
                        width:90px; height:20px; padding:0; border:0; background:orange }
                    table { display:block; border-collapse:collapse } td { border:2px solid }
                </style><nav><a id=button>Action</a><span id=tip popover=manual>Hint</span></nav>
                <table id=tbl><tr><td>Keep the original border</td></tr></table>"#,
            );
            let initial = vm.eval("tbl.getBoundingClientRect().height").unwrap();
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let before = host.borrow().fragment_updates_for_test();
            for open in [true, false, true, false, true] {
                let action = if open { "showPopover" } else { "hidePopover" };
                let hit = vm
                    .eval(&format!(
                        "tip.{action}(); document.elementFromPoint(20, 86) === tip"
                    ))
                    .unwrap();
                assert_eq!(hit, open.to_string());
                assert_eq!(
                    vm.eval("tbl.getBoundingClientRect().height").unwrap(),
                    initial
                );
                let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                assert!(metrics.retained_numeric_tree, "{metrics:?}");
                assert!(!vm.has_screencast_paint_for_test());
            }
            // The first edit seeds the index with a visible top-layer group.
            // Even the first removal can reuse the anonymous button text.
            assert_eq!(host.borrow().fragment_updates_for_test(), before + 4);
            let session = RendererScreencastPaintSession::default();
            let snapshot = paint(&mut vm, &session);
            check_fresh_paint(&vm, &snapshot, "first capture after inline changes");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_first_capture_after_a_geometry_only_table_layout() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    table { border-collapse:collapse } td { border:4px solid red }
                    section { display:flow-root; width:150px; height:40px; overflow:hidden }
                </style><table><tr><td>Keep border</td></tr></table>
                <section id=panel><div style="height:5px"></div></section>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let document = host.borrow().document_handle();
            let viewport = host.borrow().layout_viewport_for_document(document);
            assert_eq!(
                vm.eval("panel.getBoundingClientRect().height").unwrap(),
                "40"
            );
            let before = host.borrow().fragment_updates_for_test();
            for edit in [
                "panel.append(document.createElement('div'))",
                "panel.lastChild.remove()",
                "panel.append(document.createElement('div'))",
                "panel.lastChild.remove()",
            ] {
                assert_eq!(
                    vm.eval(&format!(
                        "{edit}; panel.offsetHeight; panel.getBoundingClientRect().height"
                    ))
                    .unwrap(),
                    "40",
                );
                let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                assert_eq!(metrics.subtree_layout_root_count, 1, "{metrics:?}");
                assert!(!vm.has_screencast_paint_for_test());
                let snapshot = vm
                    .paint_current_screen_layout(
                        None,
                        viewport,
                        PaintCaptureRequest::viewport(),
                        LayoutFlushReason::Screenshot,
                    )
                    .unwrap()
                    .expect("accepted table edges available for a one-shot capture");
                check_fresh_paint(&vm, &snapshot, edit);
            }
            assert!(host.borrow().fragment_updates_for_test() > before);
            vm.eval(
                "document.querySelector('td').style.border = '8px solid blue'; panel.offsetHeight",
            )
            .unwrap();
            let session = RendererScreencastPaintSession::default();
            let snapshot = paint(&mut vm, &session);
            check_fresh_paint(&vm, &snapshot, "first capture");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_reproject_transforms_in_the_published_fragment_tree() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0 }
                    #area { width:240px; height:100px; overflow:hidden }
                    #target { position:relative; transform:translateX(10px); width:60px; height:40px; background:orange }
                    #fixed { position:fixed; left:5px; top:4px; width:24px; height:20px; background:blue }
                    #grid { display:grid; grid-template-columns:30px 60px }
                </style><div id=area><div id=target><div id=fixed></div></div></div>
                <div id=grid><div>one</div><div>two</div></div>"#,
            );
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let document = host.borrow().document_handle();
            let storage = || host.borrow().with_latest_layout_tree_for_document(document, |tree| {
                (tree.boxes.as_ptr(), std::ptr::from_ref(tree.fragments.iter().next().unwrap()))
            }).unwrap();
            let grid_tracks = || host.borrow().with_latest_layout_tree_for_document(document, |tree| {
                tree.boxes.iter().find_map(|b| b.resolved_grid_tracks.clone()).unwrap()
            }).unwrap();
            let tracks = grid_tracks();
            let initial = storage();
            for x in [80, 320, 44] {
                let publications = vm.layout_pass_observability_for_test().1;
                let edit = format!("target.style.transform='translateX({x}px)'");
                let sample = format!("{edit}; [fixed.getBoundingClientRect().left,area.scrollWidth,getComputedStyle(grid).gridTemplateColumns].join('|')");
                assert_eq!(
                    vm.eval(&sample).unwrap(),
                    format!("{}|{}|30px 60px", x+5, (x+60).max(240)),
                );
                if x < 200 {
                    assert_eq!(vm.eval(&format!("document.elementFromPoint({},10).id", x+10)).unwrap(), "fixed");
                }
                let snapshot = paint(&mut vm, &session);
                assert_eq!(initial, storage(), "translateX({x}px)");
                assert_eq!(publications, vm.layout_pass_observability_for_test().1);
                check_fresh_paint(&vm, &snapshot, &edit);
            }
            // A new stacking rank needs a new ordering, even with no resize.
            let edit = "target.style.zIndex='4'; target.style.transform='translateX(100px)'";
            vm.eval(edit).unwrap();
            let snapshot = paint(&mut vm, &session);
            check_fresh_paint(&vm, &snapshot, edit);
            assert_ne!(initial, storage());
            assert!(std::sync::Arc::ptr_eq(&tracks, &grid_tracks()));
            assert_eq!(vm.eval("fixed.getBoundingClientRect().left").unwrap(), "105");

            // Inserting and removing a scrollbar changes the controls index.
            vm.eval("area.style.overflow='auto'").unwrap();
            paint(&mut vm, &session);
            for x in [320, 44] {
                let edit = format!("target.style.transform='translateX({x}px)'");
                vm.eval(&edit).unwrap();
                let snapshot = paint(&mut vm, &session);
                check_fresh_paint(&vm, &snapshot, &edit);
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_rejected_patch_leaves_published_fragments_intact() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                body { margin: 0 } nav { display:flex } a { display:inline-flex; height:30px }
                #tip { position:absolute; margin:0; left:10px; top:40px;
                    width:90px; height:40px; padding:0; border:0; background:orange; z-index:10 }
                footer { position:absolute; left:0; top:40px; width:150px; height:50px; z-index:0 }
                </style><nav><div><a><span>Open</span></a><span id=tip popover>Help</span></div></nav>
                <footer id=under>Behind</footer><p dir=rtl>אחד <b>two</b> שלוש</p>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            let current = || {
                let host = host.borrow();
                host.with_latest_layout_tree_for_document(host.document_handle(), |tree| {
                    (
                        tree.fragments.clone(),
                        tree.boxes
                            .iter()
                            .map(|b| b.fragments.clone())
                            .collect::<Vec<_>>(),
                    )
                })
                .unwrap()
            };
            let before = current();
            host.borrow().reject_fragment_update_for_test();
            assert!(
                vm.eval("tip.showPopover(); tip.getBoundingClientRect().width")
                    .is_err()
            );
            assert_eq!(current(), before);
            assert_eq!(host.borrow().fragment_updates_for_test(), 0);
            assert_eq!(vm.eval("tip.getBoundingClientRect().width").unwrap(), "90");
            assert_eq!(
                vm.eval("document.elementFromPoint(16, 48).id").unwrap(),
                "tip"
            );
            let snapshot = paint(&mut vm, &session);
            check_fresh_paint(&vm, &snapshot, "retry");
            assert_eq!(
                vm.eval("tip.hidePopover(); document.elementFromPoint(16, 48).id")
                    .unwrap(),
                "under"
            );
            let snapshot = paint(&mut vm, &session);
            check_fresh_paint(&vm, &snapshot, "close after retry");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_preserve_sticky_and_fixed_coordinates_across_edits() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0; height:2000px }
                    header { position:sticky; top:0; height:40px; background:green }
                    aside { position:fixed; top:100px; height:20px; background:purple }
                    #wrapper { transform:translateX(10px) } nav { display:flex } a { display:inline-flex; height:30px }
                    #tip { position:absolute; margin:0; padding:0; border:0;
                        left:20px; top:60px; width:90px; height:20px }
                </style><header id=bar>sticky</header><aside id=side>fixed</aside>
                <nav><div><a><span>Action</span></a><span id=tip popover>Hint</span></div></nav><div id=wrapper>Translated</div>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            let initial = host.borrow().fragment_updates_for_test();
            for delta in [80, 0, 40] {
                vm.eval(&format!("scrollTo(0,{delta}); bar.offsetHeight")).unwrap();
                for edit in ["tip.showPopover()", "tip.hidePopover()"] {
                    let rects = vm.eval(&format!(
                        "{edit}; [bar.getBoundingClientRect().top, side.getBoundingClientRect().top, wrapper.getBoundingClientRect().left].join(',')"
                    )).unwrap();
                    assert_eq!(rects, "0,100,10", "{delta} {edit}");
                    let snapshot = paint(&mut vm, &session);
                    check_fresh_paint(&vm, &snapshot, edit);
                }
            }
            assert!(host.borrow().fragment_updates_for_test() > initial);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_keep_sticky_table_rows_and_cells_aligned_during_local_edits() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0 }
                    table { width:240px; table-layout:fixed; border-spacing:0 }
                    thead { position:sticky; top:0; background:white; z-index:2 }
                    th, td { padding:0 } th { height:24px } td { height:600px }
                    nav { display:flex } a { display:inline-flex; height:30px }
                    #tip { position:absolute; margin:0; padding:0; border:0;
                        left:20px; top:60px; width:90px; height:20px }
                </style><table><thead id=head><tr id=row><th id=label>Name</th></tr></thead>
                <tbody><tr><td>Body</td></tr></tbody></table>
                <nav><div><a><span>Action</span></a><span id=tip popover>Hint</span></div></nav>
                <div style="height:2000px"></div>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            let initial = host.borrow().fragment_updates_for_test();
            for (offset, edit) in [(80,"tip.showPopover()"),(160,"tip.hidePopover()"),(0,"tip.showPopover()")] {
                let read = format!("scrollTo(0,{offset}); {edit}; [scrollY, ...[head,row,label].map(el=>el.getBoundingClientRect().top),document.elementFromPoint(10,10).id].join(',')");
                assert_eq!(vm.eval(&read).unwrap(), format!("{offset},0,0,0,label"));
                let snapshot = paint(&mut vm, &session);
                check_fresh_paint(&vm, &snapshot, edit);
            }
            assert!(host.borrow().fragment_updates_for_test() > initial);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_patch_scrolled_groups_without_moving_siblings() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0; height:2000px }
                    header { position:sticky; top:0; height:20px }
                    aside { position:fixed; top:110px; height:20px; overflow:hidden; clip:rect(0px,40px,20px,0px) }
                    nav { display:flex } a { display:inline-flex; height:30px }
                    #tip { position:absolute; margin:0; left:10px; top:80px;
                        width:90px; height:20px; padding:0; border:0; background:orange; z-index:5 }
                    #tip::after { content:""; position:absolute; top:-3px; left:10px;
                        width:6px; height:6px; background:orange }
                    section { width:100px; height:42px; overflow:scroll }
                    footer { position:absolute; z-index:10; top:400px }
                </style><header id=bar>sticky</header><aside id=side>fixed</aside>
                <nav><div><a><span>Action</span></a><span id=tip popover>Hint</span></div></nav>
                <section id=scroller><p style="height:150px">scroll</p></section>
                <footer id=last>Last ordinary context</footer>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            vm.eval("tip.showPopover(); scroller.scrollTop=13").unwrap();
            paint(&mut vm, &session);
            let footer = vm.document_runtime.get_element_by_id("last").unwrap();
            let unchanged = || {
                let host = host.borrow();
                host.with_latest_layout_tree_for_document(host.document_handle(), |tree| {
                    // Warm storage has room for either state. An edit must not
                    // replace the arrays or renumber the footer below the top layer.
                    let (_, last) = tree.principal_box_for_source(footer).unwrap();
                    (
                        tree.boxes.as_ptr(),
                        std::ptr::from_ref(tree.fragments.iter().next().unwrap()),
                        tree.clip_chain.as_ptr(),
                        tree.fragment(last.fragments[0]).unwrap().paint_order.unwrap(),
                    )
                }).unwrap()
            };
            // Start the retained stream closed and reserve the tail on its first insertion.
            vm.eval("tip.hidePopover(); bar.offsetHeight").unwrap();
            paint(&mut vm, &session);
            vm.eval("tip.showPopover(); bar.offsetHeight").unwrap();
            paint(&mut vm, &session);
            let warm = unchanged();
            for delta in [7, 23, 0] {
                for (edit, height) in [("tip.hidePopover()",0),("tip.showPopover()",20)] {
                    let prior = host.borrow().fragment_updates_for_test();
                    let rects = vm.eval(&format!(
                        "scrollTo(0,{delta}); {edit}; [tip.getBoundingClientRect().height, bar.getBoundingClientRect().top, side.getBoundingClientRect().top, scroller.scrollTop].join(',')"
                    )).unwrap();
                    assert_eq!(rects, format!("{height},0,110,13"), "{delta} {edit}");
                    assert_eq!(host.borrow().fragment_updates_for_test(), prior+1,"{delta} {edit}");
                    assert_eq!(unchanged(), warm);
                    let snapshot = paint(&mut vm, &session);
                    check_fresh_paint(&vm, &snapshot, edit);
                }
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_insert_into_an_existing_local_scroll_space() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let html = r#"<!doctype html><style>
                    body { margin:0 }
                    section { position:relative; overflow:auto; height:120px; width:200px }
                    nav { display:flex } a { display:inline-flex; height:30px }
                    #tip { position:absolute; margin:0; left:10px; top:50px;
                        width:90px; height:20px; padding:0; border:0; background:orange; z-index:5 }
                    #tip::after { content:""; position:absolute; top:-3px; left:10px;
                        width:6px; height:6px; background:orange }
                </style><section id=scroller><nav><div><a><span>Action</span></a>
                <span id=tip STATE>Hint</span></div></nav><div style="height:600px"></div></section>"#;
            for (state, show) in [("hidden", "tip.hidden=false"), ("popover", "tip.showPopover()")] {
                let mut vm = realtime_vm(&html.replace("STATE", state));
                let host = vm.context_host_weak_for_test().upgrade().unwrap();
                let session = RendererScreencastPaintSession::default();
                paint(&mut vm, &session);
                let before = host.borrow().fragment_updates_for_test();
                vm.eval(&format!("{show}; tip.offsetHeight")).unwrap();
                assert_eq!(host.borrow().fragment_updates_for_test(), before + 1);
                for offset in [0, 15, 23, 0] {
                    let top = if state == "popover" { 50 } else { 50 - offset };
                    let script = format!(
                        "scroller.scrollTop={offset}; [tip.getBoundingClientRect().top, document.elementFromPoint(16, {top}+4).id].join(',')"
                    );
                    assert_eq!(vm.eval(&script).unwrap(), format!("{top},tip"));
                    let snapshot = paint(&mut vm, &session);
                    check_fresh_paint(&vm, &snapshot, state);
                }
            }
        }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_replace_a_paragraph_without_renumbering_its_neighbor() {
    tokio::task::LocalSet::new().run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body { margin:0; font:16px/20px monospace }
                    section { display:flow-root; overflow:hidden; width:320px; height:180px }
                    #para { width:300px }
                    footer { height:40px; background:blue }
                </style><section><div id=para>one two three four five six</div></section><footer id=last>Unrelated text</footer>"#,
            );
            let session = RendererScreencastPaintSession::default();
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            paint(&mut vm, &session);
            let sample = || {
                let host = host.borrow();
                host.with_latest_layout_tree_for_document(host.document_handle(), |tree| {
                    let neighbor = tree.fragments.iter().last().unwrap();
                    assert_eq!(tree.fragments.iter().count(), tree.fragments.len());
                    assert_eq!(tree.fragments.get(tree.fragments.len()), None);
                    for (i,fragment) in tree.fragments.iter().enumerate() {
                        assert_eq!(tree.fragments.get(i), Some(fragment));
                        assert_eq!(&tree.fragments[i],fragment);
                        assert_eq!(tree.fragment(fragment.id), Some(fragment));
                    }
                    for b in &tree.boxes {
                        for &id in &b.fragments {
                            assert!(tree.fragment(id).is_some());
                        }
                    }
                    (
                        std::ptr::from_ref(neighbor),
                        neighbor.id,
                        tree.fragments.len(),
                    )
                })
                .unwrap()
            };
            let initial = sample();
            for width in [65, 160, 300, 65] {
                let before = host.borrow().fragment_updates_for_test();
                let edit = format!("para.style.width='{width}px'");
                let height = vm
                    .eval(&format!("{edit}; document.elementFromPoint(10,185); para.offsetHeight"))
                    .unwrap()
                    .parse::<i32>()
                    .unwrap();
                let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                assert_eq!(metrics.subtree_layout_root_count, 1, "{edit} {metrics:?}");
                assert_eq!(
                    host.borrow().fragment_updates_for_test(),
                    before + 1,
                    "{edit}"
                );
                let after = sample();
                assert_eq!((after.0, after.1), (initial.0, initial.1));
                assert_eq!(after.2 > initial.2, width < 300);
                assert_eq!(height > 20, width < 300);
                assert_eq!(
                    vm.eval("document.elementFromPoint(10,185).id").unwrap(),
                    "last"
                );
                let snapshot = paint(&mut vm, &session);
                check_fresh_paint(&vm, &snapshot, &edit);
            }
            let before = sample();
            host.borrow().reject_fragment_update_for_test();
            assert!(
                vm.eval("para.style.width='300px'; document.elementFromPoint(10,185); para.offsetHeight")
                    .is_err()
            );
            assert_eq!(before, sample());
            assert_eq!(vm.eval("document.elementFromPoint(10,185); para.offsetHeight").unwrap(), "20");
            let snapshot = paint(&mut vm, &session);
            check_fresh_paint(&vm, &snapshot, "retry after rejected paragraph");
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_repaint_tracks_shared_inline_styles_across_text_replacement() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    .hot { color: red } .hot span { color: blue }
                </style><div id=para>first <span>middle</span> last</div>
                <div id=other>unchanged</div>"#,
            );
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            for text in ["middle", "replaced"] {
                if text == "replaced" {
                    vm.eval("para.innerHTML = '<span>replaced</span> trailing'")
                        .unwrap();
                    paint(&mut vm, &session);
                }
                for class in ["hot", ""] {
                    // The fresh reference below records a layout pass of its own.
                    let builds = vm.layout_pass_observability_for_test().1;
                    vm.eval(&format!("para.className = '{class}'")).unwrap();
                    let snapshot = paint(&mut vm, &session);
                    assert_eq!(
                        builds,
                        vm.layout_pass_observability_for_test().1,
                        "{text} {class}"
                    );
                    check_fresh_paint(&vm, &snapshot, text);
                }
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_mixed_styles_only_solve_the_dependent_branch() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body {margin:0}
                    #panel {display:flow-root;overflow:hidden;width:120px;height:40px}
                    #size {width:50px;height:25px;background:orange}
                    #tile,#ink {width:40px;height:20px;background:red}
                    #tile {transform:translateX(1px)}
                </style><div id=panel><div id=size></div></div>
                <div id=tile></div><div id=ink></div>"#,
            );
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            for (width, x) in [(70, 60), (45, 80)] {
                let edit = format!(
                    "size.style.width='{width}px'; ink.style.opacity='0.{width}';
                     tile.style.transform='translateX({x}px)'; size.offsetWidth"
                );
                assert_eq!(vm.eval(&edit).unwrap(), width.to_string());
                let hit = format!("document.elementFromPoint({},50)===tile", x + 5);
                assert_eq!(vm.eval(&hit).unwrap(), "true");
                let snapshot = paint(&mut vm, &session);
                let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                assert_eq!(metrics.subtree_layout_root_count, 1, "{metrics:?}");
                check_fresh_paint(&vm, &snapshot, &edit);
            }

            // Creating the first inline formatting context can require a
            // wider layout. Its text must still survive the style edit.
            vm.eval(
                "size.textContent='first'; size.style.opacity='0.35';
                 tile.style.transform='translateX(10px)'",
            )
            .unwrap();
            let snapshot = paint(&mut vm, &session);
            check_fresh_paint(&vm, &snapshot, "first inline content and placement");

            // Replacing existing text keeps the local root. The native edit
            // on this source must win over its simultaneous opacity change.
            vm.eval(
                "size.textContent='new'; size.style.opacity='0.5';
                 tile.style.transform='translateX(12px)'",
            )
            .unwrap();
            let snapshot = paint(&mut vm, &session);
            let metrics = vm.layout_pass_observability_for_test().3.unwrap();
            assert_eq!(metrics.subtree_layout_root_count, 1, "{metrics:?}");
            check_fresh_paint(&vm, &snapshot, "native edit and placement");

            // A later placement edit must retain the earlier observed width damage.
            vm.eval(
                "tile.style.width='90px'; getComputedStyle(tile).color;
                 size.style.width='65px'; tile.style.transform='translateX(20px)'",
            )
            .unwrap();
            let snapshot = paint(&mut vm, &session);
            assert_eq!(
                vm.eval("[size.offsetWidth,tile.offsetWidth].join(',')")
                    .unwrap(),
                "65,90"
            );
            check_fresh_paint(&vm, &snapshot, "mixed layout");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_mixed_animation_samples_use_the_same_dirty_paths_as_inline_styles() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let loader = crate::network::ResourceRequestClient::new(
                &moli_fetch::FetchConfig::default(),
            ).unwrap();
            let mut vm = new_parsed_page_task_executor_test_vm(
                "https://animation.test/",
                r#"<!doctype html><style>
                    body {margin:0}
                    #panel {display:flow-root;overflow:hidden;width:160px;height:40px}
                    #size {width:50px;height:20px;transition:width 1s linear;background:blue}
                    #tile {width:30px;height:20px;background:red;transform:translateX(0);
                           transition:transform 1s linear}
                </style><div id=panel><div id=size></div></div><div id=tile></div>"#,
                &loader,
            );
            vm.set_layout_policy(LayoutPolicy::Realtime);
            let session = RendererScreencastPaintSession::default();
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let clock = host.borrow().common.clone();
            let start = std::time::Instant::now();
            for ms in [0, 500, 1000] {
                let _time = clock.animation_clock.enter_script_time(
                    start + std::time::Duration::from_millis(ms),
                );
                if ms == 0 {
                    paint(&mut vm, &session);
                    vm.eval("size.style.width='150px'; tile.style.transform='translateX(100px)'").unwrap();
                }
                vm.run_animation_frame_for_test(&loader).await.unwrap();
                let snapshot = paint(&mut vm, &session);
                if ms != 0 {
                    let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                    assert_eq!(metrics.subtree_layout_root_count, 1, "{ms} {metrics:?}");
                    assert_eq!(
                        vm.eval(
                            "[size.offsetWidth, Math.round(tile.getBoundingClientRect().left)].join(',')"
                        ).unwrap(),
                        format!("{},{}", 50 + ms / 10, ms / 10)
                    );
                }
                check_fresh_paint(&vm, &snapshot, &ms.to_string());
            }
        }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_hover_controls_retain_paint_across_transition_samples() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let loader =
                crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
                    .unwrap();
            let mut vm = new_parsed_page_task_executor_test_vm(
                "https://transition.test/",
                r#"<!doctype html><style>
                    body { margin:0 }
                    ul { display:flex; list-style:none; margin:0; padding:0 }
                    #mark { display:inline-flex; width:124px; height:30px; background:#ddd;
                            color:black; transition:color 1s, background-color 1s }
                    #mark.hot { background:#777; color:white }
                    #hint { position:absolute; left:8px; top:44px; width:144px; height:24px;
                            padding:0; border:0; margin:0; z-index:5 }
                    #hint::before { content:"!" }
                </style>
                <ul><li><a id=mark><span id=label>Notifications</span></a><span
                    id=hint popover=manual>Helpful text</span></li></ul>
                <main>Unrelated content</main>"#,
                &loader,
            );
            vm.set_layout_policy(LayoutPolicy::Realtime);
            let session = RendererScreencastPaintSession::default();
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            paint(&mut vm, &session);
            vm.eval(
                r#"globalThis.heights = [];
                   function step() {
                     const open = heights.length % 2 === 0;
                     mark.classList.toggle('hot', open);
                     open ? hint.showPopover() : hint.hidePopover();
                     heights.push(hint.getBoundingClientRect().height);
                     if (heights.length < 7) requestAnimationFrame(step);
                   }
                   requestAnimationFrame(step)"#,
            )
            .unwrap();
            let common = host.borrow().common.clone();
            let start = std::time::Instant::now();
            let solves = || host.borrow().realtime_main_numeric_solves_for_test();
            for frame in 0..7 {
                // Both paints must see this frame's time. Advance the clock
                // between frames so an earlier sample cannot satisfy the read.
                let time = start + std::time::Duration::from_millis(frame * 50);
                let _sample = common.animation_clock.enter_script_time(time);
                let prior = host.borrow().fragment_updates_for_test();
                let before = solves();
                assert!(vm.run_animation_frame_for_test(&loader).await.unwrap());
                let _capture = vm.enter_screencast_sample(None);
                let snapshot = paint(&mut vm, &session);
                assert_eq!(
                    vm.eval("heights.at(-1)").unwrap(),
                    if frame % 2 == 0 { "24" } else { "0" },
                );
                assert_eq!(host.borrow().fragment_updates_for_test(), prior + 1);
                assert_eq!(solves(), before + 1, "extra solve in frame {frame}");
                check_fresh_paint(&vm, &snapshot, "transition and popover");
            }
            // A tick with no DOM changes still updates the button and its
            // inherited text color. It need not reconstruct the page.
            {
                let time = start + std::time::Duration::from_millis(350);
                let _sample = common.animation_clock.enter_script_time(time);
                let before = solves();
                assert!(vm.run_animation_frame_for_test(&loader).await.unwrap());
                let snapshot = paint(&mut vm, &session);
                assert_eq!(solves(), before, "color sample");
                check_fresh_paint(&vm, &snapshot, "transition alone");
            }
            let before = solves();
            let _sample = common
                .animation_clock
                .enter_script_time(start + std::time::Duration::from_secs(2));
            assert!(vm.run_animation_frame_for_test(&loader).await.unwrap());
            let snapshot = paint(&mut vm, &session);
            assert_eq!(solves(), before, "last color sample");
            check_fresh_paint(&vm, &snapshot, "finished transition");
            assert_eq!(
                vm.eval("getComputedStyle(label).color").unwrap(),
                "rgb(255, 255, 255)"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_styled_paragraph_replays_inline_edits_until_wrapping_moves_its_sibling() {
    tokio::task::LocalSet::new().run_until(async {
        let mut vm = realtime_vm(
            r#"<!doctype html><style>
            body {margin:0;font:16px/20px monospace}
            main {width:190px}
            </style><main><div id=p><span><strong id=t>one</strong></span></div><div id=next>two</div></main>"#,
        );
        let session = RendererScreencastPaintSession::default();
        paint(&mut vm, &session);
        let host = vm.context_host_weak_for_test().upgrade().unwrap();
        for (edit, roots, wraps, patch) in [
            ("t.firstChild.data='three'", 1, false, true),
            ("t.style.letterSpacing='2px'", 1, false, true),
            ("t.textContent='six'", 1, false, false),
            ("t.firstChild.data='a long line of words that wraps'", 0, true, false),
            ("p.textContent='one'", 0, false, false),
            ("p.textContent='two'", 1, false, false),
        ] {
            let before = host.borrow().fragment_updates_for_test();
            let top = vm.eval(&format!("{edit}; next.getBoundingClientRect().top"))
                .unwrap().parse::<i32>().unwrap();
            let metrics = vm.layout_pass_observability_for_test().3.unwrap();
            assert_eq!(metrics.subtree_layout_root_count, roots, "{edit} {metrics:?}");
            assert_eq!(top > 20, wraps, "{edit}");
            let hit = vm.eval(&format!("document.elementFromPoint(5,{}).id", top + 2)).unwrap();
            assert_eq!(hit, "next", "{edit}");
            if patch {
                assert_eq!(host.borrow().fragment_updates_for_test(), before + 1, "{edit}");
            }
            let snapshot = paint(&mut vm, &session);
            check_fresh_paint(&vm, &snapshot, edit);
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_responsive_grid_keeps_an_unrelated_frame_outside_its_solve() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
              body { margin:0 }
              main { width:400px }
              section { display:grid; width:50% }
              #item { width:60px;height:20px;background:red }
              iframe { display:block;width:128px;height:48px;border:0 }
            </style><main><section><div id=item></div></section><iframe id=frame></iframe></main>"#,
            );
            vm.eval("frame.contentDocument.body.textContent='external'")
                .unwrap();
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            for width in [95, 140, 50] {
                let edit = format!(
                "item.style.width='{width}px'; [item.offsetWidth, item.parentElement.offsetWidth,
                 frame.getBoundingClientRect().top, document.elementFromPoint({},10).id].join(',')",
                width - 1
            );
                assert_eq!(vm.eval(&edit).unwrap(), format!("{width},200,20,item"));
                let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                assert_eq!(metrics.subtree_layout_root_count, 1, "{edit} {metrics:?}");
                let snapshot = paint(&mut vm, &session);
                check_fresh_paint(&vm, &snapshot, &edit);
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_auto_height_retry_keeps_outside_paragraphs_and_moves_their_hits() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
            body {margin:0;font:14px/20px monospace}
            section {display:flex}
            #item {width:64px;height:20px;background:red}
            </style><main><section><div id=item></div></section>
            <div id=next>following paragraph</div></main><footer><div>outside</div></footer>"#,
            );
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            for height in [50, 25, 45, 20] {
                let edit = format!(
                    "item.style.height='{height}px'; [next.getBoundingClientRect().top,
                 document.elementFromPoint(2, {height}+2).id].join(',')"
                );
                assert_eq!(vm.eval(&edit).unwrap(), format!("{height},next"));
                let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                assert_eq!(metrics.subtree_layout_root_count, 0);
                assert!(metrics.reused_overflow_projection);
                assert!(metrics.retained_numeric_layout_hits > 0, "{metrics:?}");
                assert_eq!(metrics.reused_inline_contexts, 0);
                let snapshot = paint(&mut vm, &session);
                check_fresh_paint(&vm, &snapshot, &edit);
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_project_transform_boundaries_without_positioned_dependents() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body {margin:0}
                    #tile {width:80px;height:40px;background:orange;transform-origin:top left}
                    #tile::before {content:"";display:block;width:10px;height:2px;background:red}
                    #tile.wide::before {height:12px}
                </style><div id=tile><div id=label>text</div></div>"#,
            );
            let session = RendererScreencastPaintSession::default();
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let solves = || host.borrow().realtime_main_numeric_solves_for_test();
            paint(&mut vm, &session);
            let before = solves();
            for (edit, expected) in [
                ("transform:translateX(60px)", "60,80,true"),
                ("transform:none", "0,80,false"),
                ("scale:2", "0,160,true"),
                ("scale:none", "0,80,false"),
            ] {
                let script = format!(r#"
                    tile.style.cssText='{edit}';
                    var rect = tile.getBoundingClientRect();
                    [rect.left,rect.width,tile.contains(document.elementFromPoint(110,25))].join(',')
                "#);
                assert_eq!(vm.eval(&script).unwrap(), expected);
                let snapshot = paint(&mut vm, &session);
                assert_eq!(solves(), before, "{edit}");
                check_fresh_paint(&vm, &snapshot, edit);
            }
            let resized = vm.eval(
                "tile.style.cssText='width:90px;transform:translateX(2px)';tile.getBoundingClientRect().width"
            ).unwrap();
            assert_eq!(resized, "90");
            assert!(solves() > before);
            let moved = vm.eval(
                "tile.className='wide';tile.style.transform='none';label.getBoundingClientRect().top"
            ).unwrap();
            assert_eq!(moved, "12");
            let snapshot = paint(&mut vm, &session);
            check_fresh_paint(&vm, &snapshot, "pseudo height");
        })
        .await;
}

#[test]
fn realtime_transform_boundaries_recheck_positioned_descendants() {
    let mut vm = realtime_vm(
        r#"<!doctype html><style>
            body {margin:0}
            #box {margin-left:50px}
            i {left:20px;top:10px;width:10px;height:10px}
        </style><div id=box><i id=a style="position:absolute"></i><div><i id=b style="position:fixed"></i></div></div>"#,
    );
    let read = "[a,b].map(n=>n.getBoundingClientRect().left).join(',')";
    assert_eq!(vm.eval(read).unwrap(), "20,20");
    assert_eq!(
        vm.eval(&format!("box.style.transform='translateX(5px)';{read}"))
            .unwrap(),
        "75,75"
    );
    assert_eq!(
        vm.eval(&format!("box.style.transform='none';{read}"))
            .unwrap(),
        "20,20"
    );
}

#[test]
fn realtime_projected_styles_preserve_image_and_pseudo_dependencies() {
    let mut vm = realtime_vm(
        r#"<!doctype html><style>
          #tile { width:80px }
          #tile::before { content:""; display:block; height:12px }
          #tile.move::before { transform:translateX(15px); mask-image:linear-gradient(red,blue) }
          #tile.grow::before { height:30px }
        </style><div id=tile></div>"#,
    );
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    let solves = || host.borrow().realtime_main_numeric_solves_for_test();
    assert_eq!(vm.eval("tile.offsetHeight").unwrap(), "12");
    let before = solves();
    assert_eq!(
        vm.eval("tile.className='move';tile.offsetHeight").unwrap(),
        "12"
    );
    assert_eq!(solves(), before);
    assert_eq!(
        vm.eval("tile.className='grow';tile.offsetHeight").unwrap(),
        "30"
    );
    assert!(solves() > before);
    for value in ["url(#mask)", "linear-gradient(red,blue)"] {
        let before = solves();
        vm.eval(&format!(
            "tile.style.maskImage='{value}';tile.getBoundingClientRect().width"
        ))
        .unwrap();
        assert!(solves() > before, "{value}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_gradient_mask_samples_repaint_without_hiding_width_damage() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let loader =
                crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
                    .unwrap();
            let mut vm = new_parsed_page_task_executor_test_vm(
                "https://animation.test/",
                r#"<!doctype html><style>
            #box { width:80px; height:40px; background:red; transform:translateX(1px);
                mask-image:linear-gradient(to right, transparent, black 10px); }
            </style><div id=box></div>"#,
                &loader,
            );
            vm.set_layout_policy(LayoutPolicy::Realtime);
            let session = RendererScreencastPaintSession::default();
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let clock = host.borrow().common.clone();
            let start = std::time::Instant::now();
            let solves = || host.borrow().realtime_main_numeric_solves_for_test();
            for ms in [0, 100, 400, 800, 900] {
                let _sample = clock
                    .animation_clock
                    .enter_script_time(start + std::time::Duration::from_millis(ms));
                if ms == 0 {
                    vm.eval(
                        r#"
                    box.animate({
                        maskSize:['80px 40px','160px 40px'],
                        maskImage:['linear-gradient(to right, transparent, black 10px)',
                                   'linear-gradient(to right, transparent, black 25px)'],
                        transform:['translateX(1px)','translateX(11px)']
                    }, 1000); void 0
                "#,
                    )
                    .unwrap();
                }
                if ms == 800 {
                    vm.eval("box.animate([{width:'80px'},{width:'160px'}],1000); void 0")
                        .unwrap();
                }
                let before = solves();
                vm.run_animation_frame_for_test(&loader).await.unwrap();
                let snapshot = paint(&mut vm, &session);
                if ms == 100 || ms == 400 {
                    assert_eq!(solves(), before);
                }
                if ms == 900 {
                    assert!(solves() > before);
                    assert_eq!(vm.eval("box.offsetWidth").unwrap(), "88");
                }
                check_fresh_paint(&vm, &snapshot, &ms.to_string());
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_inline_edit_replays_constraints_until_the_paragraph_grows() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
            body {margin:0;font:16px/20px monospace}
            main {width:190px}
            </style><main><div id=p>one</div><div id=next>two</div></main>"#,
            );
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            for (text, top, roots) in [
                ("three", 20, 1),
                ("four", 20, 1),
                ("a long line of words that wraps", 40, 0),
                ("one", 20, 0),
                ("two", 20, 1),
            ] {
                let edit = format!("p.firstChild.data='{text}'; next.getBoundingClientRect().top");
                assert_eq!(vm.eval(&edit).unwrap(), top.to_string());
                let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                assert_eq!(
                    metrics.subtree_layout_root_count, roots,
                    "{edit} {metrics:?}"
                );
                let snapshot = paint(&mut vm, &session);
                check_fresh_paint(&vm, &snapshot, &edit);
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_offset_reads_validate_inline_projection_before_measuring() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body {margin:0}
                    #tile {width:80px;height:40px;background:orange;transform:translateX(1px)}
                </style><div id=tile></div><div id=sibling></div>"#,
            );
            let session = RendererScreencastPaintSession::default();
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let solves = || host.borrow().realtime_main_numeric_solves_for_test();
            paint(&mut vm, &session);
            let before = solves();
            for x in [35, 67, 1] {
                let edit = format!(r#"
                    tile.style.transform='translateX({x}px)';
                    [tile.offsetWidth, sibling.offsetHeight, tile.getBoundingClientRect().left].join(',')
                "#);
                assert_eq!(vm.eval(&edit).unwrap(), format!("80,0,{x}"));
                let snapshot = paint(&mut vm, &session);
                assert_eq!(solves(), before, "translate {x}");
                check_fresh_paint(&vm, &snapshot, "offset");
            }
            let width = vm.eval("tile.style.width='103px'; tile.offsetWidth").unwrap();
            assert_eq!(width, "103");
            assert!(solves() > before);
            let snapshot = paint(&mut vm, &session);
            check_fresh_paint(&vm, &snapshot, "width");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_details_samples_validate_the_content_pseudo_before_reusing_layout() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let loader =
                crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
                    .unwrap();
            let mut vm = new_parsed_page_task_executor_test_vm(
                "https://animation.test/",
                r#"<!doctype html><style>
                    details { width:160px }
                    details::details-content { background-color:inherit }
                    summary { display:block }
                </style><details id=panel open><summary>title</summary>body</details>
                <details id=otherPanel><summary>second</summary>hidden</details>"#,
                &loader,
            );
            vm.set_layout_policy(LayoutPolicy::Realtime);
            let session = RendererScreencastPaintSession::default();
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let clock = host.borrow().common.clone();
            let start = std::time::Instant::now();
            let solves = || host.borrow().realtime_main_numeric_solves_for_test();
            for ms in [0, 100, 400, 800, 900] {
                let _sample = clock
                    .animation_clock
                    .enter_script_time(start + std::time::Duration::from_millis(ms));
                if ms == 0 {
                    vm.eval(
                        r#"
                        panel.animate([{backgroundColor:'red'}, {backgroundColor:'blue'}],1000);
                        otherPanel.animate([{opacity:0.2},{opacity:0.9}],1000);
                        void 0
                    "#,
                    )
                    .unwrap();
                }
                let before = solves();
                if ms == 900 {
                    vm.eval("panel.open=false; otherPanel.open=true").unwrap();
                }
                vm.run_animation_frame_for_test(&loader).await.unwrap();
                let snapshot = paint(&mut vm, &session);
                if (100..=800).contains(&ms) {
                    assert_eq!(solves(), before, "sample at {ms} ms");
                }
                if ms == 900 {
                    assert!(solves() > before);
                    assert_eq!(
                        vm.eval("panel.offsetHeight < otherPanel.offsetHeight")
                            .unwrap(),
                        "true"
                    );
                }
                check_fresh_paint(&vm, &snapshot, &ms.to_string());
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_background_samples_skip_an_unaffected_svg_and_respect_explicit_inheritance() {
    tokio::task::LocalSet::new().run_until(async {
        let loader = crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        let mut vm = new_parsed_page_task_executor_test_vm("https://animation.test/",
          r#"<!doctype html><style>
          #button {display:inline-flex;background-color:blue;width:100px;height:40px;
                 transition:background-color 1s linear,width 1s linear}
          #button.hot {background-color:red;transition-duration:800ms,1s}
          #button.wide {width:200px;transition-duration:600ms,1s}
          #inherited {background-color:inherit}
          </style>
          <a id=button><svg width=8 height=8><circle cx=4 cy=4 r=4 /></svg><span id=inherited>Fork</span></a>"#,&loader);
        vm.set_layout_policy(LayoutPolicy::Realtime);
        let session = RendererScreencastPaintSession::default();
        let host = vm.context_host_weak_for_test().upgrade().unwrap();
        let clock = host.borrow().common.clone();
        let start = std::time::Instant::now();
        let solves = || host.borrow().realtime_main_numeric_solves_for_test();
        for ms in [0, 100, 400, 800, 1100, 1200, 1700] {
            let time = start + std::time::Duration::from_millis(ms);
            let _sample = clock.animation_clock.enter_script_time(time);
            if ms == 0 {
                paint(&mut vm, &session);
                vm.eval("button.className='hot'").unwrap();
            }
            if ms == 400 {
                vm.eval("button.className=''").unwrap();
            }
            if ms == 1200 {
                vm.eval("button.className='hot wide'").unwrap();
            }
            let before = solves();
            vm.run_animation_frame_for_test(&loader).await.unwrap();
            let snapshot = paint(&mut vm,&session);
            if (100..=1100).contains(&ms) {
                assert_eq!(solves(), before, "pure background sample {ms}");
                assert_eq!(vm.eval("getComputedStyle(inherited).backgroundColor===getComputedStyle(button).backgroundColor").unwrap(),"true");
            }
            if ms == 1700 {
                assert!(solves() > before);
                assert_eq!(vm.eval("button.offsetWidth").unwrap(),"150");
            }
            check_fresh_paint(&vm,&snapshot,&ms.to_string());
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_layout_settles_all_dirty_branches_before_reusing_children() {
    tokio::task::LocalSet::new().run_until(async {
        let mut vm = realtime_vm(
            r#"<!doctype html><style>
            #panel {font-size:10px;--size:12px}
            #leaf {width:var(--size);height:2em;background:blue}
            #other {width:80px}
            #inheritor {width:inherit;height:10px;background:red}
            #row span {width:40px;height:20px;background:orange}
        </style><div id=panel><div><div id=leaf></div></div></div>
        <div id=other><div id=inheritor></div></div><div id=row><span></span><span id=item></span></div>
        <div id=last></div>"#,
        );
        let session = RendererScreencastPaintSession::default();
        paint(&mut vm, &session);
        let read = "[leaf.offsetWidth,leaf.offsetHeight,inheritor.offsetWidth,item.offsetWidth].join(',')";
        // Projection can reject an early edit before the other targets have cascaded.
        // Do not force style resolution with CSSOM reads before painting.
        for (display, size, expected) in [("flex", 20, "21,40,100,40"), ("block", 13, "14,26,93,0")] {
            let edit = format!(
                "last.style.height='{size}px';
                 panel.style.fontSize='{size}px'; panel.style.setProperty('--size','{}px');
                 other.style.width='{}px'; row.style.display='{display}'",
                size + 1, 80 + size,
            );
            vm.eval(&edit).unwrap();
            let snapshot = paint(&mut vm, &session);
            assert_eq!(vm.eval(read).unwrap(), expected);
            check_fresh_paint(&vm, &snapshot, &edit);
        }
        let edit = "last.style.height='2px'; panel.style.setProperty('--size','37px')";
        vm.eval(edit).unwrap();
        let snapshot = paint(&mut vm, &session);
        assert_eq!(vm.eval(read).unwrap(), "37,26,93,0");
        check_fresh_paint(&vm, &snapshot, edit);
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_sampled_font_propagates_without_another_inline_edit() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let loader =
                crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
                    .unwrap();
            let mut vm = new_parsed_page_task_executor_test_vm(
                "https://animation.test/",
                r#"<!doctype html><style>
                #panel {font-size:10px;transition:font-size 1s linear}
                #leaf {height:2em;background:blue}
            </style><div id=panel><div><div id=leaf></div></div></div>"#,
                &loader,
            );
            vm.set_layout_policy(LayoutPolicy::Realtime);
            let session = RendererScreencastPaintSession::default();
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let clock = host.borrow().common.clone();
            let start = std::time::Instant::now();
            for ms in [0, 250, 500, 1000] {
                let _time = clock
                    .animation_clock
                    .enter_script_time(start + std::time::Duration::from_millis(ms));
                if ms == 0 {
                    paint(&mut vm, &session);
                    vm.eval("panel.style.fontSize='30px'").unwrap();
                }
                vm.run_animation_frame_for_test(&loader).await.unwrap();
                let snapshot = paint(&mut vm, &session);
                assert_eq!(
                    vm.eval("leaf.offsetHeight").unwrap(),
                    (20 + ms / 25).to_string()
                );
                check_fresh_paint(&vm, &snapshot, &ms.to_string());
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_large_paint_group_does_not_consume_the_next_contexts_hit_order() {
    tokio::task::LocalSet::new().run_until(async {
        let html = format!(r#"<!doctype html><style>
            body {{margin:0}} nav {{display:flex}} a {{display:inline-flex;height:30px}}
            #tip {{position:absolute;left:8px;top:44px;width:144px;height:40px;
                         padding:0;border:0;margin:0;z-index:5;background:green}}
            i {{display:block;height:1px}}
            #front {{position:absolute;left:70px;top:44px;width:30px;height:25px;z-index:6;background:blue}}
            </style><nav><div><a><span>Action</span></a>
            <div id=tip hidden>{}</div></div></nav><div id=front></div>"#, "<i></i>".repeat(320));
        let mut vm = realtime_vm(&html);
        let host = vm.context_host_weak_for_test().upgrade().unwrap();
        let session = RendererScreencastPaintSession::default();
        paint(&mut vm, &session);
        for open in [true,false,true] {
            let before = host.borrow().fragment_updates_for_test();
            let edit = if open {"tip.hidden=false"} else {"tip.hidden=true"};
            assert_eq!(vm.eval(&format!("{edit};document.elementFromPoint(80,52).id")).unwrap(),"front");
            assert_eq!(vm.eval("document.elementFromPoint(15,52).closest('#tip')!==null").unwrap(),open.to_string());
            assert_eq!(host.borrow().fragment_updates_for_test(),before+1);
            let snapshot = paint(&mut vm,&session);
            check_fresh_paint(&vm,&snapshot,edit);
        }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_shadow_animation_samples_follow_distributed_children() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let loader = crate::network::ResourceRequestClient::new(
                &moli_fetch::FetchConfig::default(),
            ).unwrap();
            let mut vm = new_parsed_page_task_executor_test_vm(
                "https://animation.test/",
                r#"<!doctype html><div id=component><b id=assigned>slot</b></div>"#,
                &loader,
            );
            vm.set_layout_policy(LayoutPolicy::Realtime);
            let session = RendererScreencastPaintSession::default();
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let clock = host.borrow().common.clone();
            let start = std::time::Instant::now();
            let solves = || host.borrow().realtime_main_numeric_solves_for_test();
            for ms in [0, 100, 400, 800, 1100, 1600] {
                let _sample = clock.animation_clock.enter_script_time(
                    start + std::time::Duration::from_millis(ms),
                );
                if ms == 0 {
                    vm.eval(r#"
                        const root = component.attachShadow({mode:'open'});
                        root.innerHTML = '<div style="width:40px;height:40px;background:orange"><slot style="display:block"></slot></div>';
                        const box = root.firstChild;
                        box.animate([{opacity:0.2},{opacity:0.9}], 1000);
                        assigned.animate([{backgroundColor:'red'},{backgroundColor:'green'}],1000);
                        component.animate([{color:'red'},{color:'blue'}],1000);
                        void 0
                    "#).unwrap();
                }
                if ms == 1100 {
                    vm.eval("box.animate([{width:'40px'},{width:'100px'}],1000); void 0").unwrap();
                }
                let before = solves();
                vm.run_animation_frame_for_test(&loader).await.unwrap();
                let snapshot = paint(&mut vm, &session);
                if (100..=800).contains(&ms) {
                    assert_eq!(solves(), before, "sample at {ms} ms");
                }
                if ms == 1600 {
                    assert!(solves() > before);
                    assert_eq!(vm.eval("box.offsetWidth").unwrap(),"70");
                }
                check_fresh_paint(&vm, &snapshot, &ms.to_string());
            }
        }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_script_animation_commands_refresh_both_targets_without_erasing_layout() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body {margin:0}
                    section {display:flow-root;overflow:hidden;width:200px;height:50px}
                    div {width:80px;height:40px;transform:translateX(1px);background:red}
                </style><section><div id=first></div></section><div id=other></div>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let solves = || host.borrow().realtime_main_numeric_solves_for_test();
            let session = RendererScreencastPaintSession::default();
            let _sample = vm.enter_animation_task_time(false);
            let initial = paint(&mut vm, &session);
            let before = solves();
            vm.eval(
                r#"
                const effect = first.animate({transform:['translateX(1px)','translateX(101px)']},
                                             {duration:1000,fill:'both'});
                effect.pause();
                const positions = () => [first,other].map(e=>e.getBoundingClientRect().x).join(',');
            "#,
            )
            .unwrap();
            for (edit, expected) in [
                ("effect.currentTime = 250", "26,1"),
                ("effect.currentTime = 750", "76,1"),
                ("effect.effect.target = other", "1,76"),
                ("effect.effect.target = null", "1,1"),
                ("effect.effect.target = first; effect.finish()", "101,1"),
                ("effect.cancel()", "1,1"),
                (
                    "document.createElement('div').animate({width:['5px','7px']},1000)",
                    "1,1",
                ),
            ] {
                assert_eq!(vm.eval(&format!("{edit}; positions()")).unwrap(), expected);
                let snapshot = paint(&mut vm, &session);
                assert_eq!(solves(), before, "{edit}");
                assert_eq!(snapshot == initial, expected == "1,1");
                check_fresh_paint(&vm, &snapshot, edit);
            }
            assert_eq!(
                vm.eval(
                    r#"
                const resize = first.animate({width:['80px','160px']},1000);
                resize.pause(); resize.currentTime=500;
                first.getBoundingClientRect().width
            "#
                )
                .unwrap(),
                "120"
            );
            assert_eq!(solves(), before + 1);
            let metrics = vm.layout_pass_observability_for_test().3.unwrap();
            assert_eq!(metrics.subtree_layout_root_count, 1, "{metrics:?}");
            let snapshot = paint(&mut vm, &session);
            check_fresh_paint(&vm, &snapshot, "resize");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_nested_animations_replay_their_own_layout_roots() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let loader = crate::network::ResourceRequestClient::new(
                &moli_fetch::FetchConfig::default(),
            ).unwrap();
            let mut vm = new_parsed_page_task_executor_test_vm(
                "https://animation.test/",
                r#"<!doctype html><style>
                    body {margin:0}
                    main, section {display:flow-root;overflow:hidden;width:180px;height:100px}
                    section {height:40px}
                    div {height:20px;width:40px;background:blue;transition:width 1s linear}
                </style><main><section><div id=a></div></section>
                   <section><div id=b></div></section><aside></aside></main>"#,
                &loader,
            );
            vm.set_layout_policy(LayoutPolicy::Realtime);
            let session = RendererScreencastPaintSession::default();
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let clock = host.borrow().common.clone();
            let start = std::time::Instant::now();
            for ms in [0, 250, 500, 1000] {
                let _time = clock.animation_clock.enter_script_time(
                    start + std::time::Duration::from_millis(ms),
                );
                if ms == 0 {
                    paint(&mut vm, &session);
                    vm.eval("a.style.width='240px'; b.style.width='140px'").unwrap();
                }
                vm.run_animation_frame_for_test(&loader).await.unwrap();
                let snapshot = paint(&mut vm, &session);
                if ms != 0 {
                    let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                    assert_eq!(metrics.subtree_layout_root_count, 2, "{ms} {metrics:?}");
                    let width = 40 + ms / 5;
                    let hit = if width > 120 { "a" } else { "" };
                    assert_eq!(
                        vm.eval("[a.offsetWidth, b.offsetWidth, a.parentNode.scrollWidth, document.elementFromPoint(120, 10).id].join(',')").unwrap(),
                        format!("{width},{},{},{hit}", 40 + ms / 10, width.max(180))
                    );
                }
                check_fresh_paint(&vm, &snapshot, &ms.to_string());
            }
        }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_disjoint_roots_publish_one_fragment_update_or_retry_together() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body {margin:0}
                    section {display:flow-root;overflow:hidden;width:140px;height:40px}
                    div {height:20px;width:40px;background:blue}
                    #b {position:relative;background:red}
                </style><section id=left><div id=a></div></section>
                <aside style="height:10px">untouched</aside>
                <section id=right><div id=b></div></section>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            for (w, v, reorder) in [(210, 120, false), (100, 175, false), (85, 90, true), (180, 70, false)] {
                let before = host.borrow().fragment_updates_for_test();
                let edit = format!("a.style.width='{w}px'; b.style.width='{v}px';{}",
                    if reorder {"b.style.zIndex='5'"} else {""});
                vm.eval(&edit).unwrap();
                let snapshot = paint(&mut vm, &session);
                let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                assert_eq!(metrics.subtree_layout_root_count, 2, "{edit}: {metrics:?}");
                assert_eq!(host.borrow().fragment_updates_for_test(), before + usize::from(!reorder), "{edit}");
                assert_eq!(
                    vm.eval("[left.scrollWidth, right.scrollWidth, document.elementFromPoint(105, 10).id, document.elementFromPoint(105, 60).id].join(',')").unwrap(),
                    format!("{},{},{},{}", w.max(140), v.max(140), if w>105 {"a"} else {"left"}, if v>105 {"b"} else {"right"})
                );
                check_fresh_paint(&vm, &snapshot, &edit);
            }
        }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_projected_styles_preserve_independent_replay_constraints() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body {margin:0}
                    section {display:flow-root;width:160px;height:30px;overflow:hidden}
                    div {height:20px;width:50px;background:red}
                </style><section id=x><div id=a></div></section>
                <section id=y><div id=b></div></section>"#,
            );
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            for (edit, width) in [
                ("x.style.backgroundColor='green'", 190),
                ("x.style.opacity='.5'", 90),
                ("x.style.transform='translateX(2px)'", 210),
            ] {
                let builds = vm.layout_pass_observability_for_test().1;
                vm.eval(edit).unwrap();
                let painted = paint(&mut vm, &session);
                assert_eq!(vm.layout_pass_observability_for_test().1, builds, "{edit}");
                check_fresh_paint(&vm, &painted, edit);

                vm.eval(&format!("a.style.width='{width}px';b.style.width='{}px'", width / 2)).unwrap();
                let resized = paint(&mut vm, &session);
                let metrics = vm.layout_pass_observability_for_test().3.unwrap();
                assert_eq!(metrics.subtree_layout_root_count, 2, "{edit}: {metrics:?}");
                assert_eq!(
                    vm.eval("[a.offsetWidth, b.offsetWidth, x.scrollWidth, document.elementFromPoint(100, 10).id].join(',')").unwrap(),
                    format!("{width},{},{},{}", width/2, width.max(160), if width>100 {"a"} else {"x"})
                );
                check_fresh_paint(&vm, &resized, edit);
            }
        }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_pointer_events_follow_inheritance_without_numeric_layout() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body {margin:0}
                    #under, #over {position:absolute;inset:0 auto auto 0;width:180px;height:50px}
                    #under {background:green}
                    #over {background:orange}
                    #over div {width:80px;height:20px}
                    #allow {pointer-events:auto}
                </style><div id=under></div><div id=over><div id=label>sample</div><div id=allow></div></div>"#,
            );
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            for (edit, hit) in [
                ("over.style.pointerEvents='none'", "under,allow,under"),
                ("over.style.pointerEvents='auto'", "label,allow,over"),
                ("over.style.cssText='pointer-events:none;transform:translateX(10px)'", "under,allow,under"),
                ("over.style.pointerEvents='auto'", "label,allow,over"),
            ] {
                let before = vm.layout_pass_observability_for_test().1;
                assert_eq!(
                    vm.eval(&format!("{edit}; [[22,8],[22,26],[120,10]].map(([x,y])=>document.elementFromPoint(x,y).id).join(',')")).unwrap(),
                    hit, "{edit}"
                );
                let snapshot = paint(&mut vm, &session);
                assert_eq!(vm.layout_pass_observability_for_test().1, before, "{edit}");
                check_fresh_paint(&vm, &snapshot, edit);
            }
            // Real sizing damage in the same update must still be resolved.
            let before = vm.layout_pass_observability_for_test().1;
            assert_eq!(vm.eval("over.style.cssText='pointer-events:none;width:65px'; [over.offsetWidth, document.elementFromPoint(22,8).id].join(',')").unwrap(), "65,under");
            assert!(vm.layout_pass_observability_for_test().1 > before);
            assert_eq!(vm.layout_pass_observability_for_test().3.unwrap().subtree_layout_root_count, 1);
        }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_visibility_updates_inherited_hits_and_split_text_without_layout() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body {margin:0;font:14px/20px monospace}
                    #under,#over {position:absolute;left:0;top:0;width:180px;height:60px}
                    #under {background:green}
                    #over {background:orange}
                    #label,#allow {width:150px;height:20px}
                    #allow {visibility:visible;background:blue}
                </style><div id=under></div><div id=over><div id=label>sample</div><div id=allow>kept</div></div>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let solves = || host.borrow().realtime_main_numeric_solves_for_test();
            let session = RendererScreencastPaintSession::default();
            paint(&mut vm, &session);
            let before = solves();
            for (edit, hit) in [
                ("over.style.visibility='hidden'", "under,allow,under"),
                ("over.style.visibility='visible'", "label,allow,over"),
                ("over.style.cssText='visibility:hidden;pointer-events:none'", "under,under,under"),
                ("over.style.cssText='visibility:visible;transform:translateX(8px)'", "label,allow,over"),
            ] {
                assert_eq!(
                    vm.eval(&format!("{edit}; [8,26,51].map(y=>document.elementFromPoint(22,y).id).join(',')")).unwrap(),
                    hit, "{edit}"
                );
                let snapshot = paint(&mut vm, &session);
                assert_eq!(solves(), before, "{edit}");
                check_fresh_paint(&vm, &snapshot, edit);
            }
            vm.eval("label.innerHTML='left <span id=middle>middle</span> end'").unwrap();
            let original = paint(&mut vm, &session);
            let before = solves();
            // Different visibilities split the paragraph into paint events.
            // Restoring the same visibility must also restore the old order.
            for edit in [
                "middle.style.visibility='hidden'",
                "label.style.visibility='hidden';middle.style.visibility='visible'",
                "label.style.visibility='visible'",
            ] {
                vm.eval(edit).unwrap();
                let snapshot = paint(&mut vm, &session);
                assert_eq!(solves(), before, "{edit}");
                check_fresh_paint(&vm, &snapshot, edit);
                assert_eq!(snapshot == original, edit == "label.style.visibility='visible'");
            }
            assert_eq!(vm.eval("over.style.cssText='visibility:hidden;width:90px';over.offsetWidth").unwrap(), "90");
            assert!(solves() > before);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_filter_damage_repaints_and_preserves_simultaneous_sizing() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(
                r#"<!doctype html><style>
                    body {margin:0;background:linear-gradient(blue,white)}
                    #tile {width:80px;height:40px;background:rgba(200,100,0,.5)}
                </style><div id=tile>label</div>"#,
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let solves = || host.borrow().realtime_main_numeric_solves_for_test();
            let session = RendererScreencastPaintSession::default();
            let original = paint(&mut vm, &session);
            let before = solves();
            for property in ["filter", "backdrop-filter"] {
                for value in ["blur(1px)", "blur(3px)", "none"] {
                    let edit = format!("tile.style.setProperty('{property}','{value}')");
                    assert_eq!(
                        vm.eval(&format!("{edit};tile.getBoundingClientRect().width"))
                            .unwrap(),
                        "80"
                    );
                    let snapshot = paint(&mut vm, &session);
                    assert_eq!(solves(), before, "{edit}");
                    assert_eq!(snapshot == original, value == "none", "{edit}");
                    check_fresh_paint(&vm, &snapshot, &edit);
                }
            }
            assert_eq!(
                vm.eval("tile.style.cssText='filter:blur(1px);width:104px';tile.offsetWidth")
                    .unwrap(),
                "104"
            );
            assert!(solves() > before);
        })
        .await;
}

#[test]
fn realtime_filter_damage_rechecks_positioned_descendants_with_opacity() {
    let mut vm = realtime_vm(
        r#"<!doctype html><style>
            body {margin:0}
            #box {margin-left:50px;opacity:.5}
            i {left:20px;top:10px;width:10px;height:10px}
        </style><div id=box><i id=a style="position:absolute"></i><div><i id=b style="position:fixed"></i></div></div>"#,
    );
    let read = "[a,b].map(n=>n.getBoundingClientRect().left).join(',')";
    assert_eq!(vm.eval(read).unwrap(), "20,20");
    for property in ["filter", "backdrop-filter"] {
        for (value, expected) in [
            ("blur(2px)", "70,70"),
            ("blur(1px)", "70,70"),
            ("none", "20,20"),
        ] {
            assert_eq!(
                vm.eval(&format!(
                    "box.style.setProperty('{property}','{value}');{read}"
                ))
                .unwrap(),
                expected,
                "{property}={value}"
            );
        }
    }
}
