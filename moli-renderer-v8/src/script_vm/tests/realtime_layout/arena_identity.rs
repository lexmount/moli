use super::realtime_vm;

#[test]
fn stable_box_handles_preserve_fresh_geometry_and_paint_across_reparenting() {
    let mut vm = realtime_vm(concat!(
        "<!doctype html><style>body{margin:0;overflow:hidden;font:16px/1.25 sans-serif}",
        "#columns{display:flex;align-items:start}section{width:180px;flex:none}",
        "#right{width:125px;direction:rtl}p{margin:0}#atomic{display:inline-block;width:30px}",
        "#grid{display:grid;grid-template-columns:40px 60px}td{padding:2px}",
        "#positioned{position:relative;height:35px}#absolute{position:absolute;left:3px;top:4px}",
        "#float{float:left;width:35px;height:30px}#scroll{overflow:scroll;width:120px;height:30px}",
        "#tall{height:100px}</style><div id=prefix></div><div id=columns>",
        "<section id=left><p id=paragraph><span id=text>alpha אבג beta gamma</span>",
        "<span id=atomic>inline</span> more words</p><div id=grid><div>A</div><div>B</div></div></section>",
        "<section id=right><table id=table><tbody id=rows><tr><td>one</td><td>two</td></tr></tbody></table>",
        "<div id=positioned><span id=absolute>absolute</span></div></section></div>",
        "<div id=float></div><p id=wrapped>Wrapping alongside a float with more words.</p>",
        "<div id=scroll><div id=tall>scroll content</div></div><ol><li id=marker>marker</li></ol>",
    ));
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    let document = host.borrow().document_handle();
    let viewport = host.borrow().layout_viewport_for_document(document);
    vm.screenshot_layout_snapshot(viewport).unwrap().unwrap();
    for edit in [
        "prefix.prepend(document.createElement('div'));prefix.firstChild.style.height='7px'",
        "right.prepend(paragraph)",
        "window.removed=grid.firstChild;removed.remove()",
        "grid.append(removed);grid.style.gridTemplateColumns='55px 45px'",
        "rows.insertAdjacentHTML('afterbegin','<tr><td colspan=2>new row</td></tr>')",
        "left.append(table);right.style.width='95px'",
        "atomic.style.display='block';positioned.style.position='static'",
        "float.style.width='65px';prefix.firstChild.remove()",
        "document.getElementById('scroll').scrollTop=20;columns.style.transform='translateX(3.25px)'",
        "const range=document.createRange();range.selectNodeContents(text);getSelection().addRange(range)",
    ] {
        vm.eval(edit).unwrap();
        let retained = vm.screenshot_layout_snapshot(viewport).unwrap().unwrap();
        let host = host.borrow();
        let fresh = host
            .build_layout_pass_for_document(
                document,
                moli_layout::LayoutPassRequest::with_paint(
                    viewport,
                    moli_layout::LayoutFlushReason::Screenshot,
                ),
            )
            .unwrap()
            .unwrap();
        assert_eq!(Some(&retained), fresh.paint_snapshot(), "{edit}");
        for name in [
            "paragraph",
            "text",
            "atomic",
            "grid",
            "table",
            "absolute",
            "wrapped",
            "scroll",
            "marker",
        ] {
            let node = vm.document_runtime.get_element_by_id(name).unwrap();
            let retained = host
                .with_latest_layout_tree_for_document(document, |tree| {
                    tree.client_rects_for_source(node)
                })
                .unwrap();
            assert_eq!(
                retained,
                fresh.client_rects_for_source(node),
                "{edit}: {name}"
            );
        }
    }
}

#[test]
fn reordered_inline_text_preserves_collapsed_space_hit_and_caret_order() {
    use moli_layout::{FrozenLayoutTree, LayoutFlushReason, LayoutPassRequest, LayoutPoint};

    let mut vm = realtime_vm(concat!(
        "<!doctype html><style>body,p{margin:0;font:20px/1 monospace}</style>",
        "<p id=paragraph><span id=a> A </span><span id=b> B </span></p>",
    ));
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    vm.publish_layout_for_test().unwrap();
    vm.eval("paragraph.insertBefore(b,a)").unwrap();
    vm.publish_layout_for_test().unwrap();
    let metrics = vm.layout_pass_observability_for_test().3.unwrap();
    assert_eq!(metrics.retained_box_count, metrics.box_count, "{metrics:?}");

    let host = host.borrow();
    let document = host.document_handle();
    let viewport = host.layout_viewport_for_document(document);
    let [a, b] = ["a", "b"].map(|id| {
        let span = vm.document_runtime.get_element_by_id(id).unwrap();
        host.dom_host().first_child(span).unwrap()
    });
    let fresh = host
        .build_layout_pass_for_document(
            document,
            LayoutPassRequest::new(viewport, LayoutFlushReason::SynchronousGeometry),
        )
        .unwrap()
        .unwrap();
    let space = fresh.text_range_rects(a, 0..1);
    assert_eq!(space, fresh.text_range_rects(b, 2..3));
    assert_eq!(space.len(), 1);
    let space = space[0].bounding_rect();
    assert!(space.width > 0.0 && space.height > 0.0, "{space:?}");
    for (fraction, offset) in [(0.25, 0), (0.75, 1)] {
        let point = LayoutPoint::new(
            space.x + space.width * fraction,
            space.y + space.height * 0.5,
        );
        let query = |tree: &FrozenLayoutTree<_>| {
            let hit = tree.hit_test(point, false).unwrap();
            let caret = tree.caret_position(point).unwrap();
            assert!(hit.is_text, "{hit:?}");
            (hit.source, caret.source, caret.utf16_offset)
        };
        let retained = host
            .with_latest_layout_tree_for_document(document, query)
            .unwrap();
        let expected = query(&fresh);
        assert_eq!(expected, (a, a, Some(offset)));
        assert_eq!(retained, expected, "shared space at {fraction}");
    }
}

fn assert_published_layout_matches_fresh(
    vm: &mut super::StandaloneScriptVmHarness,
    nodes: &[&str],
    step: &str,
) {
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    let document = host.borrow().document_handle();
    let viewport = host.borrow().layout_viewport_for_document(document);
    let retained = vm.screenshot_layout_snapshot(viewport).unwrap().unwrap();
    let host = host.borrow();
    let fresh = host
        .build_layout_pass_for_document(
            document,
            moli_layout::LayoutPassRequest::with_paint(
                viewport,
                moli_layout::LayoutFlushReason::Screenshot,
            ),
        )
        .unwrap()
        .unwrap();
    assert_eq!(Some(&retained), fresh.paint_snapshot(), "{step}");
    for name in nodes {
        let node = vm.document_runtime.get_element_by_id(name).unwrap();
        let current = host
            .with_latest_layout_tree_for_document(document, |tree| {
                tree.client_rects_for_source(node)
            })
            .unwrap();
        assert_eq!(
            current,
            fresh.client_rects_for_source(node),
            "{step}: {name}"
        );
    }
}

#[test]
fn unrelated_flex_edit_keeps_button_layout_and_checks_new_state() {
    let mut vm = realtime_vm(
        r#"<!doctype html><style>
            body { margin:0; display:flex }
            #spacer { width:10px }
            button { display:inline-flex; padding:0; border:0 }
            button:disabled span { width:60px }
            span { width:40px; height:15px }
        </style>
        <div id=spacer></div><button id=control><span>1</span></button>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
        const read=()=>[control.getBoundingClientRect().left,control.offsetWidth].join(',');
        read()
    "#
        )
        .unwrap(),
        "10,40"
    );
    assert_eq!(
        vm.eval("spacer.style.width='30px'; read()").unwrap(),
        "30,40"
    );
    let metrics = vm.layout_pass_observability_for_test().3.unwrap();
    assert!(metrics.retained_numeric_tree, "{metrics:?}");
    assert_published_layout_matches_fresh(&mut vm, &["spacer", "control"], "retained edit");
    assert_eq!(vm.eval("control.disabled=true; read()").unwrap(), "30,60");
    assert_eq!(
        vm.eval("control.append(control.firstChild.cloneNode(true)); read()")
            .unwrap(),
        "30,120"
    );
    assert_eq!(vm.eval("control.disabled=false; read()").unwrap(), "30,80");
    assert_published_layout_matches_fresh(&mut vm, &["spacer", "control"], "updated content");
}

#[test]
fn retained_size_container_rechecks_queries_when_its_parent_resizes() {
    let mut vm = realtime_vm(
        r#"<!doctype html><style>
            body { margin:0; display:flex }
            #spacer { width:10px }
            #outer { width:240px }
            #card { container-type:inline-size }
            #item { width:50cqw; height:10px }
            @container (min-width:300px) { #item { height:20px } }
        </style>
        <div id=spacer></div><div id=outer><div id=card><div id=item>item</div></div></div>"#,
    );
    assert_eq!(
        vm.eval("const read=()=>[item.getBoundingClientRect().left,item.offsetWidth,item.offsetHeight].join(','); read()").unwrap(),
        "10,120,10"
    );
    assert_eq!(
        vm.eval("spacer.style.width='30px'; read()").unwrap(),
        "30,120,10"
    );
    let metrics = vm.layout_pass_observability_for_test().3.unwrap();
    assert!(metrics.retained_numeric_tree, "{metrics:?}");
    assert_published_layout_matches_fresh(&mut vm, &["spacer", "card", "item"], "retained edit");
    assert_eq!(
        vm.eval("outer.style.width='320px'; read()").unwrap(),
        "30,160,20"
    );
    assert_eq!(
        vm.eval("outer.style.width='140px'; read()").unwrap(),
        "30,70,10"
    );
    assert_published_layout_matches_fresh(&mut vm, &["spacer", "card", "item"], "updated content");
}

#[test]
fn flex_whitespace_only_invalidates_numeric_links_when_it_gains_a_box() {
    let mut vm = realtime_vm(
        "<!doctype html><style>body{margin:0;display:flex}div{width:20px}</style>\
         <div id=first></div>\n<div id=second></div>",
    );
    assert_eq!(
        vm.eval("const left=()=>second.getBoundingClientRect().left; String(left())")
            .unwrap(),
        "20"
    );
    assert_eq!(
        vm.eval("first.style.width='32px'; String(left())").unwrap(),
        "32"
    );
    let metrics = vm.layout_pass_observability_for_test().3.unwrap();
    assert!(metrics.retained_numeric_tree, "{metrics:?}");
    assert_published_layout_matches_fresh(&mut vm, &["first", "second"], "retained edit");
    assert_eq!(
        vm.eval("first.nextSibling.data='text'; String(left() > 32)")
            .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval("first.nextSibling.data=' '; String(left())")
            .unwrap(),
        "32"
    );
    assert_published_layout_matches_fresh(&mut vm, &["first", "second"], "updated content");
}

#[test]
fn inline_block_pseudos_survive_edits_but_still_follow_content_changes() {
    let mut vm = realtime_vm(
        r#"<!doctype html><style>
            body { margin:0; display:flex }
            #row { display:inline-block; position:relative; white-space:nowrap }
            #row::after { display:inline-block; content:'\200b'; width:4px }
            #row.wide::after { content:''; width:18px }
            #row.filled::after { width:auto; content:'visible text' }
            #row.hidden::after { content:none }
            #digit { display:inline-block; width:10px }
        </style><div><span id=row><span id=digit>0</span></span></div>"#,
    );
    assert_eq!(
        vm.eval("const width=()=>row.getBoundingClientRect().width; String(width())")
            .unwrap(),
        "14"
    );
    assert_eq!(
        vm.eval("digit.style.width='20px'; String(width())")
            .unwrap(),
        "24"
    );
    let metrics = vm.layout_pass_observability_for_test().3.unwrap();
    assert!(metrics.retained_numeric_tree, "{metrics:?}");
    assert_published_layout_matches_fresh(&mut vm, &["row", "digit"], "retained edit");
    assert_eq!(
        vm.eval("row.className='wide'; String(width())").unwrap(),
        "38"
    );
    assert_eq!(
        vm.eval("digit.style.width='24px'; String(width())")
            .unwrap(),
        "42"
    );
    let metrics = vm.layout_pass_observability_for_test().3.unwrap();
    assert!(metrics.retained_numeric_tree, "{metrics:?}");
    assert_eq!(
        vm.eval("row.className='filled'; String(width()>24)")
            .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval("row.className='hidden'; String(width())").unwrap(),
        "24"
    );
    assert_eq!(vm.eval("row.className=''; String(width())").unwrap(), "28");
    assert_published_layout_matches_fresh(&mut vm, &["row", "digit"], "updated content");
}

#[test]
fn retained_paragraphs_keep_layout_cache_across_sibling_edits() {
    let mut vm = realtime_vm(
        r#"<!doctype html><style>
            body { margin:0; display:flex; font:16px/20px sans-serif }
            #first { flex:none; width:16px }
            section { flex:none; width:320px }
            p { margin:0 }
        </style><div id=first></div><section id=stable><p id=para>one two three four</p></section>"#,
    );
    assert_eq!(
        vm.eval("const read=()=>[stable.getBoundingClientRect().left,para.offsetHeight].join(','); read()").unwrap(),
        "16,20"
    );
    assert_eq!(
        vm.eval("first.style.width='30px'; read()").unwrap(),
        "30,20"
    );
    let metrics = vm.layout_pass_observability_for_test().3.unwrap();
    assert!(metrics.retained_numeric_tree, "{metrics:?}");
    assert!(metrics.retained_numeric_layout_hits > 0, "{metrics:?}");
    assert_published_layout_matches_fresh(&mut vm, &["stable", "para"], "moved");
    for edit in [
        "stable.style.width='52px'",
        "para.firstChild.data='two'",
        "para.firstChild.data='one two three four'",
        "stable.style.width='320px'",
        "stable.style.fontSize='24px'",
        "para.style.whiteSpace='nowrap'",
    ] {
        vm.eval(edit).unwrap();
        assert_published_layout_matches_fresh(&mut vm, &["stable", "para"], edit);
    }
}

#[test]
fn reconnecting_an_unrelated_paragraph_keeps_local_inline_block_placements() {
    let mut vm = realtime_vm(
        r#"<!doctype html><style>
            body { margin:0; font:16px/20px monospace }
            #row { width:220px }
            span { display:inline-block }
            .cell { position:relative; width:20% }
            .cell::after { display:inline-block; content:'x'; width:4px }
            .cell.hide::after { content:none }
            .number { width:75% }
            [inert] { position:absolute; inset:0 }
        </style>
        <div id=row><span class=cell id=changing><span id=one>1</span><span id=two inert>2</span></span><span class=cell id=stable><span class=number id=active>11</span><span id=absolute inert>22</span></span></div>"#,
    );
    let ids = [
        "row", "changing", "one", "two", "stable", "active", "absolute",
    ];
    vm.eval(
        "for(let i=0;i<6;i++){
            const extra=stable.cloneNode(true);
            extra.removeAttribute('id');
            for (const child of extra.children) child.removeAttribute('id');
            row.append(extra);
        }
        const flip=()=>{one.toggleAttribute('inert');two.toggleAttribute('inert');return stable.offsetWidth};
        stable.offsetWidth",
    ).unwrap();
    assert_eq!(vm.eval("String(flip())").unwrap(), "44");
    let metrics = vm.layout_pass_observability_for_test().3.unwrap();
    assert!(!metrics.retained_numeric_tree, "{metrics:?}");
    assert!(metrics.retained_numeric_layout_hits >= 6, "{metrics:?}");
    assert_published_layout_matches_fresh(&mut vm, &ids, "digit switch");
    for edit in [
        "row.style.width='110px'",
        "stable.classList.add('hide')",
        "active.firstChild.data='three words'",
        "stable.style.fontSize='24px'",
        "absolute.style.inset='auto'",
        "stable.style.position='static'",
        "row.style.direction='rtl'",
        "row.style.display='flex'",
        "row.style.writingMode='vertical-rl'",
        "row.style.cssText=''",
        "stable.append(active)",
        "changing.append(absolute)",
    ] {
        vm.eval(&format!("{edit};flip()")).unwrap();
        assert_published_layout_matches_fresh(&mut vm, &ids, edit);
    }
}

#[test]
fn retained_atomic_inlines_follow_new_constraints_and_child_edits() {
    let mut vm = realtime_vm(
        r#"<!doctype html><style>
            body { margin:0; display:flex; font:16px/20px sans-serif }
            #spacer { flex:none; width:16px }
            #row { flex:none; width:200px }
            #part { display:inline-block; position:relative; width:40%; height:24px }
            #mark { position:absolute; right:0; top:0; width:8px; height:8px }
        </style><div id=spacer></div><div id=row>before <span id=part>12<b id=mark></b></span> after</div>"#,
    );
    assert_eq!(
        vm.eval(
            "const read=()=>[row.offsetLeft,part.offsetWidth,mark.offsetLeft].join(','); read()"
        )
        .unwrap(),
        "16,80,72"
    );
    assert_eq!(
        vm.eval("spacer.style.width='30px'; read()").unwrap(),
        "30,80,72"
    );
    let metrics = vm.layout_pass_observability_for_test().3.unwrap();
    assert!(metrics.retained_numeric_tree, "{metrics:?}");
    assert!(metrics.retained_numeric_layout_hits > 0, "{metrics:?}");
    let nodes = ["row", "part", "mark"];
    assert_published_layout_matches_fresh(&mut vm, &nodes, "translated row");
    for (edit, expected) in [
        ("row.style.width='100px'", "30,40,32"),
        ("part.style.width='60%'", "30,60,52"),
        ("mark.style.width='16px'", "30,60,44"),
        ("row.firstChild.data='two lines of text '", "30,60,44"),
        ("row.dir='rtl'", "30,60,44"),
        ("part.style.fontSize='24px'", "30,60,44"),
        ("row.style.width='200px'", "30,120,104"),
    ] {
        assert_eq!(
            vm.eval(&format!("{edit}; read()")).unwrap(),
            expected,
            "{edit}"
        );
        assert_published_layout_matches_fresh(&mut vm, &nodes, edit);
    }
}

#[test]
fn retained_container_display_switches_match_fresh_after_warming_numeric_layout() {
    let mut vm = realtime_vm(concat!(
        "<!doctype html><style>body{margin:0;overflow:hidden;font:16px sans-serif}",
        "#switcher{width:240px}#switcher.flex{display:flex;gap:6px}",
        "#switcher.grid{display:grid;grid-template-columns:75px 100px}",
        "#switcher.flex::before{content:'before';color:green}",
        "#switcher.grid::after{content:'after';color:blue}",
        "#side{width:130px}p{margin:0}</style><div id=warm style='height:10px'></div>",
        "<div id=switcher><p id=firstCell>first paragraph with text</p>",
        "<p id=secondCell>second paragraph with text</p></div>",
        "<aside id=side>unmodified sibling content for reuse</aside>",
        "<section style='width:70px;height:20px'><div style='width:15px;height:4px'></div></section>",
    ));
    vm.publish_layout_for_test().unwrap();
    vm.eval("warm.style.height='13px';warm.getBoundingClientRect().height")
        .unwrap();
    let warmed = vm.layout_pass_observability_for_test().3.unwrap();
    assert!(warmed.retained_numeric_tree, "{warmed:?}");
    assert!(warmed.retained_numeric_layout_hits > 0, "{warmed:?}");

    for mode in ["flex", "grid", "", "grid", "flex", ""] {
        let edit = format!("switcher.className='{mode}'");
        vm.eval(&edit).unwrap();
        assert_published_layout_matches_fresh(
            &mut vm,
            &["switcher", "firstCell", "secondCell", "side"],
            &edit,
        );
    }
}

#[test]
fn retained_contents_streams_match_fresh_through_formatting_changes() {
    let mut vm = realtime_vm(concat!(
        "<!doctype html><style>body{margin:0;overflow:hidden;font:16px sans-serif}",
        "#switcher{width:240px}p{margin:0}.flat{display:contents}</style>",
        "<div id=switcher><div class=flat>Anonymous item <p id=first>first paragraph</p>",
        "<p id=second>second paragraph</p></div></div>",
        "<aside id=side>unmodified sibling content</aside>",
    ));
    vm.publish_layout_for_test().unwrap();

    for display in ["flex", "grid", "table", "block"] {
        vm.eval(&format!("switcher.style.display='{display}'"))
            .unwrap();
        assert_published_layout_matches_fresh(
            &mut vm,
            &["switcher", "first", "second", "side"],
            display,
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn reordered_box_storage_preserves_the_nested_scroll_projection() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = realtime_vm(concat!(
                "<!doctype html><style>body{margin:0;overflow:hidden;font:16px sans-serif}",
                "#frame{overflow:auto;width:210px;height:140px}",
                "#scroller{overflow:auto;width:160px;height:90px}",
                "#deleted,#spacer{height:24px}#sticky{position:sticky;top:0;height:20px;background:lime}",
                "#fixed{position:fixed;top:7px;left:165px;width:14px;height:16px;background:blue}",
                "#tall{height:320px;background:yellow}</style><div id=deleted></div>",
                "<div id=frame><div id=spacer></div><div id=scroller><div id=sticky></div>",
                "<div id=tall>scroll content</div><div id=fixed></div></div></div>",
                "<section id=holding><p id=moving>reparent me</p></section>",
            ));
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let (document, viewport) = {
                let host = host.borrow();
                let document = host.document_handle();
                (document, host.layout_viewport_for_document(document))
            };
            #[cfg(feature = "devtools")]
            let session = crate::runtime::RendererScreencastPaintSession::default();
            #[cfg(feature = "devtools")]
            let paint = |vm: &mut super::StandaloneScriptVmHarness, consumer| {
                vm.paint_current_screen_layout(
                    consumer,
                    viewport,
                    moli_layout::PaintCaptureRequest::viewport(),
                    moli_layout::LayoutFlushReason::RenderingOpportunity,
                )
                .unwrap()
                .unwrap()
            };
            #[cfg(feature = "devtools")]
            paint(&mut vm, Some(&session));
            #[cfg(not(feature = "devtools"))]
            vm.publish_layout_for_test().unwrap();
            vm.eval("deleted.remove()").unwrap();
            vm.publish_layout_for_test().unwrap();
            vm.eval("frame.prepend(document.createElement('hr'));scroller.prepend(moving)")
                .unwrap();
            vm.publish_layout_for_test().unwrap();

            let nodes = ["frame", "scroller", "sticky", "fixed", "moving", "tall"]
                .map(|name| (name, vm.document_runtime.get_element_by_id(name).unwrap()));
            for offset in [18, 61, 4] {
                let builds = vm.layout_pass_observability_for_test().1;
                let scroll_top = vm
                    .eval(&format!("scroller.scrollTop={offset};String(scroller.scrollTop)"))
                    .unwrap();
                assert_eq!(scroll_top, offset.to_string());

                // Sample the scroll projection before preparing the independent reference.
                let projected = {
                    let host = host.borrow();
                    host.ensure_observable_layout().unwrap();
                    host.with_latest_layout_tree_for_document(document, |tree| {
                        nodes.map(|(_, node)| tree.client_rects_for_source(node))
                    })
                    .unwrap()
                };
                #[cfg(feature = "devtools")]
                let projected_paint = paint(&mut vm, None);
                assert_eq!(
                    vm.layout_pass_observability_for_test().1,
                    builds,
                    "scrollTop={offset} must reuse the current layout"
                );

                let fresh = host
                    .borrow()
                    .build_layout_pass_for_document(
                        document,
                        moli_layout::LayoutPassRequest::with_paint(
                            viewport,
                            moli_layout::LayoutFlushReason::Screenshot,
                        ),
                    )
                    .unwrap()
                    .unwrap();
                for ((name, node), rects) in nodes.iter().zip(projected) {
                    assert_eq!(
                        rects,
                        fresh.client_rects_for_source(*node),
                        "scrollTop={offset}: {name}"
                    );
                }
                #[cfg(feature = "devtools")]
                assert_eq!(
                    Some(&projected_paint),
                    fresh.paint_snapshot(),
                    "scrollTop={offset}"
                );
            }
        })
        .await;
}

#[test]
fn split_inline_geometry_and_paint_survive_removing_an_earlier_box() {
    let mut vm = realtime_vm(concat!(
        "<!doctype html><style>body{margin:0;overflow:hidden;font:16px/1.25 sans-serif}",
        "#prefix{height:9px}#scroller{width:180px;height:75px;overflow:auto}",
        "#split{background:lime}#inner{background:red}",
        "#block{display:block;height:24px}#tail{height:180px}</style>",
        "<div id=prefix></div><div id=scroller><span id=split>",
        "<span id=inner>first</span><em id=block></em>last</span><div id=tail></div></div>",
    ));
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    let document = host.borrow().document_handle();
    let viewport = host.borrow().layout_viewport_for_document(document);
    let split = vm.document_runtime.get_element_by_id("split").unwrap();
    let block = vm.document_runtime.get_element_by_id("block").unwrap();
    vm.screenshot_layout_snapshot(viewport).unwrap().unwrap();
    vm.eval("prefix.remove()").unwrap();
    let retained = vm.screenshot_layout_snapshot(viewport).unwrap().unwrap();
    let host = host.borrow();
    let (rects, block_rects) = host
        .with_latest_layout_tree_for_document(document, |tree| {
            (
                tree.client_rects_for_source(split),
                tree.client_rects_for_source(block),
            )
        })
        .unwrap();
    // The promoted block contributes its own rect between the inline continuations.
    assert_eq!(rects.len(), 3, "{rects:?}");
    assert_eq!(block_rects, [rects[1]]);
    assert!(
        rects
            .windows(2)
            .all(|pair| { pair[0].bounding_rect().y < pair[1].bounding_rect().y }),
        "{rects:?}"
    );
    let fresh = host
        .build_layout_pass_for_document(
            document,
            moli_layout::LayoutPassRequest::with_paint(
                viewport,
                moli_layout::LayoutFlushReason::Screenshot,
            ),
        )
        .unwrap()
        .unwrap();
    assert_eq!(rects, fresh.client_rects_for_source(split));
    assert_eq!(Some(&retained), fresh.paint_snapshot());
}

#[test]
fn nested_inline_static_positions_match_fresh_layout_after_box_retirement() {
    let mut vm = realtime_vm(concat!(
        "<!doctype html><style>body{margin:0;overflow:hidden;font:16px/1.25 sans-serif}",
        "#prefix{height:12px}#host{margin-left:36px}",
        "#outer{position:absolute;display:inline-block;width:120px}",
        "#inner{position:fixed;display:inline-block;width:12px;height:12px;background:red}</style>",
        "<div id=prefix></div><div id=host>before <span id=outer>first <span id=inner></span></span></div>",
    ));
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    let document = host.borrow().document_handle();
    let viewport = host.borrow().layout_viewport_for_document(document);
    let nodes = ["outer", "inner"].map(|name| vm.document_runtime.get_element_by_id(name).unwrap());
    vm.publish_layout_for_test().unwrap();
    vm.eval("prefix.remove()").unwrap();
    vm.publish_layout_for_test().unwrap();

    let host = host.borrow();
    let rects = host
        .with_latest_layout_tree_for_document(document, |tree| {
            nodes.map(|node| tree.client_rects_for_source(node))
        })
        .unwrap();
    assert!(rects.iter().all(|rects| rects.len() == 1), "{rects:?}");
    let fresh = host
        .build_layout_pass_for_document(
            document,
            moli_layout::LayoutPassRequest::new(
                viewport,
                moli_layout::LayoutFlushReason::SynchronousGeometry,
            ),
        )
        .unwrap()
        .unwrap();
    assert_eq!(rects, nodes.map(|node| fresh.client_rects_for_source(node)));
}

#[test]
fn unchanged_markers_keep_direct_item_paragraphs_and_rebuild_changed_text() {
    let mut vm = realtime_vm(concat!(
        "<!doctype html><style>body{margin:0;font:16px sans-serif}",
        "#items{width:190px}li{list-style-position:inside}",
        "#items.custom li::marker{content:'item. ';color:blue}</style>",
        "<div id=prefix style='height:10px'></div>",
        "<ol id=items start=3><li id=first>first item keeps a direct paragraph",
        "<li id=second>second item keeps a direct paragraph</ol>",
    ));
    vm.publish_layout_for_test().unwrap();
    for height in [17, 19] {
        vm.eval(&format!(
            "prefix.style.height='{height}px';first.getBoundingClientRect().height"
        ))
        .unwrap();
        let metrics = vm.layout_pass_observability_for_test().3.unwrap();
        assert!(metrics.reused_inline_contexts >= 2, "{metrics:?}");
        // The first refresh reconciles the initial order, which still had
        // generated marker text appended to the end.
        if height == 19 {
            assert!(metrics.retained_numeric_tree, "{metrics:?}");
        }
    }
    for edit in [
        "items.start=21",
        "second.value=101;items.reversed=true",
        "items.prepend(second)",
        "items.className='custom'",
        "items.className='';second.style.listStyleType='none'",
        "second.style.listStyleType='decimal';second.style.listStylePosition='outside'",
    ] {
        vm.eval(edit).unwrap();
        assert_published_layout_matches_fresh(&mut vm, &["first", "second"], edit);
    }
}

#[test]
fn block_list_items_with_generated_content_keep_nested_paragraphs() {
    let mut vm = realtime_vm(concat!(
        "<!doctype html><style>body{margin:0;font:16px sans-serif}",
        "li{list-style:none}li::before,li::after{display:table;content:''}",
        "li::after{clear:both}li.changed::before{content:'new'}",
        "i{float:left;width:16px;height:16px}p{overflow:hidden}</style>",
        "<div id=prefix style='height:10px'></div><ol id=items>",
        "<li id=first><i></i><p id=one>first paragraph</p>",
        "<li id=second><i></i><p id=two>second paragraph</p></ol>",
    ));
    vm.publish_layout_for_test().unwrap();
    vm.eval("prefix.style.height='20px';first.getBoundingClientRect().height")
        .unwrap();
    let metrics = vm.layout_pass_observability_for_test().3.unwrap();
    assert!(metrics.reused_inline_contexts >= 2, "{metrics:?}");

    for edit in [
        "first.className='changed'",
        "second.style.listStyle='decimal inside'",
        "items.prepend(second)",
        "first.className='';one.textContent='updated paragraph'",
    ] {
        vm.eval(edit).unwrap();
        assert_published_layout_matches_fresh(&mut vm, &["first", "second", "one", "two"], edit);
    }
}

#[test]
fn realtime_fixed_size_formatting_contexts_replay_child_edits() {
    use moli_layout::{LayoutFlushReason, LayoutPassRequest};

    for (display, follower_x, tracks) in [
        ("display:block;overflow:hidden", 0, "none"),
        ("display:flex", 42, "none"),
        (
            "display:grid;grid-template-columns:auto 1fr 30px;grid-template-rows:40px",
            42,
            "42px 88px 30px",
        ),
    ] {
        let mut vm = realtime_vm(&format!(
            concat!(
                "<!doctype html><style>body{{margin:0}}",
                "#panel{{width:160px;height:80px;{display}}}",
                "#child{{width:24px;height:20px}}",
                "#follower,#extra{{width:12px;height:20px}}</style>",
                "<div id=panel><div id=child></div><div id=follower></div></div>",
                "<div id=outside style='height:10px'></div>",
            ),
            display = display
        ));
        assert_eq!(vm.eval("child.offsetWidth").unwrap(), "24");
        let host = vm.context_host_weak_for_test().upgrade().unwrap();
        let document = host.borrow().document_handle();
        let viewport = host.borrow().layout_viewport_for_document(document);
        let sample = concat!(
            "[child.offsetWidth,follower.getBoundingClientRect().x,panel.scrollWidth,",
            "getComputedStyle(panel).gridTemplateColumns,",
            "Number(!!document.getElementById('extra'))].join('|')",
        );

        for (edit, extra) in [
            ("child.style.width='42px'", 0),
            (
                "const added=document.createElement('div');added.id='extra';panel.append(added)",
                1,
            ),
            ("document.getElementById('extra').remove()", 0),
        ] {
            assert_eq!(
                vm.eval(&format!("{edit};{sample}")).unwrap(),
                format!("42|{follower_x}|160|{tracks}|{extra}"),
                "{display}: {edit}",
            );
            let metrics = vm.layout_pass_observability_for_test().3.unwrap();
            assert_eq!(metrics.subtree_layout_root_count, 1, "{display}: {edit}");
            assert!(metrics.retained_numeric_tree, "{display}: {edit}");
            let host = host.borrow();
            let fresh = host
                .build_layout_pass_for_document(
                    document,
                    LayoutPassRequest::new(viewport, LayoutFlushReason::Test),
                )
                .unwrap()
                .unwrap();
            host.with_latest_layout_tree_for_document(document, |tree| {
                for id in ["panel", "child", "follower", "outside"] {
                    let node = vm.document_runtime.get_element_by_id(id).unwrap();
                    assert_eq!(
                        tree.element_metrics_for_source(node),
                        fresh.element_metrics_for_source(node),
                        "{display}: {edit}: {id}",
                    );
                    assert_eq!(
                        tree.used_grid_tracks_for_source(node),
                        fresh.used_grid_tracks_for_source(node),
                        "{display}: {edit}: {id}",
                    );
                }
            })
            .unwrap();
        }
    }
}

#[test]
fn realtime_flow_root_keeps_grid_cssom_and_dom_geometry_in_sync() {
    use moli_layout::{LayoutFlushReason, LayoutPassRequest};

    let mut vm = realtime_vm(concat!(
        "<!doctype html><style>body{margin:0}",
        "#panel{display:flow-root;overflow:hidden;width:240px;height:70px}",
        "#inside{position:relative;display:grid;grid-template-columns:20px auto 1fr;",
        "width:200px;height:40px}",
        "#auto{grid-column:2;width:30px;height:20px}",
        "#pin{position:absolute;grid-column:3/4;left:0;top:0;width:5px;height:5px}",
        "#outside{display:grid;grid-template-columns:10px 40px}",
        ".tall{height:90px}</style>",
        "<div id=panel><div id=inside><div id=auto></div><div id=pin></div></div></div>",
        "<div id=outside><div></div></div>",
    ));
    let sample = concat!(
        "(() => {const {x,y}=pin.getBoundingClientRect();",
        "return [panel.scrollHeight,x,y,getComputedStyle(inside).gridTemplateColumns,",
        "getComputedStyle(outside).gridTemplateColumns].join('|')})()",
    );
    assert_eq!(
        vm.eval(sample).unwrap(),
        "70|50|0|20px 30px 150px|10px 40px"
    );
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    let document = host.borrow().document_handle();
    let viewport = host.borrow().layout_viewport_for_document(document);
    for (edit, expected) in [
        (
            "window.tall=document.createElement('div');tall.className='tall';panel.append(tall)",
            "130|50|0|20px 30px 150px|10px 40px",
        ),
        (
            "auto.style.width='65px'",
            "130|85|0|20px 65px 115px|10px 40px",
        ),
        (
            "auto.style.width='45px';panel.scrollTop=25",
            "130|65|-25|20px 45px 135px|10px 40px",
        ),
        ("tall.remove()", "70|65|0|20px 45px 135px|10px 40px"),
    ] {
        assert_eq!(
            vm.eval(&format!("{edit};{sample}")).unwrap(),
            expected,
            "{edit}"
        );
        let metrics = vm.layout_pass_observability_for_test().3.unwrap();
        assert_eq!(metrics.subtree_layout_root_count, 1, "{edit}: {metrics:?}");
        let host = host.borrow();
        let fresh = host
            .build_layout_pass_for_document(
                document,
                LayoutPassRequest::new(viewport, LayoutFlushReason::Test),
            )
            .unwrap()
            .unwrap();
        host.with_latest_layout_tree_for_document(document, |tree| {
            for id in ["panel", "inside", "auto", "pin", "outside"] {
                let node = vm.document_runtime.get_element_by_id(id).unwrap();
                assert_eq!(
                    tree.element_metrics_for_source(node),
                    fresh.element_metrics_for_source(node),
                    "{edit}: {id}",
                );
                assert_eq!(
                    tree.used_grid_tracks_for_source(node),
                    fresh.used_grid_tracks_for_source(node),
                    "{edit}: {id}",
                );
            }
        })
        .unwrap();
    }
}

#[test]
fn rejected_subtree_trial_preserves_vertical_sibling_geometry() {
    use moli_layout::{LayoutFlushReason, LayoutPassRequest};

    let mut vm = realtime_vm(concat!(
        "<!doctype html><style>body{margin:0}",
        "#panel{display:flow-root;overflow:hidden;width:400px;height:100px}",
        "#text{width:240px;height:30px;margin-top:8px;font:16px/20px monospace}",
        "#vertical{width:100px;height:60px;writing-mode:vertical-rl;direction:ltr}",
        "#leaf{width:20px;height:30px}</style>",
        "<div id=panel><div id=text>Baseline check</div></div>",
        "<div id=vertical><div id=leaf></div></div>",
    ));
    let sample = concat!(
        "(() => {const {x,y,width,height}=leaf.getBoundingClientRect();",
        "return [text.getBoundingClientRect().top,x,y,width,height].join('|')})()",
    );
    assert_eq!(vm.eval(sample).unwrap(), "8|80|100|20|30");
    assert_eq!(
        vm.eval(&format!("text.style.marginTop='24px';{sample}"))
            .unwrap(),
        "24|80|100|20|30",
    );
    let metrics = vm.layout_pass_observability_for_test().3.unwrap();
    assert_eq!(metrics.subtree_layout_root_count, 0, "{metrics:?}");
    // Ordinary document refresh would rebuild the unsupported vertical boxes.
    // The failed trial reaches the document solver with their topology intact.
    assert!(metrics.retained_numeric_tree, "{metrics:?}");
    assert_eq!(metrics.retained_numeric_layout_hits, 0, "{metrics:?}");
    assert!(!metrics.reused_overflow_projection, "{metrics:?}");

    let leaf = vm.document_runtime.get_element_by_id("leaf").unwrap();
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    let host = host.borrow();
    let document = host.document_handle();
    let viewport = host.layout_viewport_for_document(document);
    let fresh = host
        .build_layout_pass_for_document(
            document,
            LayoutPassRequest::new(viewport, LayoutFlushReason::Test),
        )
        .unwrap()
        .unwrap();
    let retained = host
        .with_latest_layout_tree_for_document(document, |tree| tree.client_rects_for_source(leaf))
        .unwrap();
    assert_eq!(retained, fresh.client_rects_for_source(leaf));
}

#[test]
fn scoped_width_change_preserves_overflow_tracks_of_an_ancestor_grid() {
    assert_grid_overflow_after_scoped_edits(
        "<div id=outer><div id=wrapper><div id=panel><div id=child></div></div></div></div>",
        &["child.style.width='20px'"],
    );
}

#[test]
fn scoped_child_list_edit_preserves_overflow_tracks_of_a_sibling_grid() {
    assert_grid_overflow_after_scoped_edits(
        "<div id=panel><div id=child></div></div><div id=outer><div id=wrapper></div></div>",
        &[
            "window.extra=document.createElement('div');extra.style.height='5px';panel.append(extra)",
            "extra.remove()",
        ],
    );
}

fn assert_grid_overflow_after_scoped_edits(body: &str, edits: &[&str]) {
    use moli_layout::{LayoutFlushReason, LayoutPassRequest};

    let style = concat!(
        "<!doctype html><style>body{margin:0}",
        "#outer{display:grid;grid-template-columns:300px;grid-template-rows:40px;",
        "width:100px;height:40px;overflow:hidden}",
        "#wrapper{width:100px;height:40px}",
        "#panel{display:flow-root;width:80px;height:30px;overflow:hidden}",
        "#child{width:10px;height:10px}</style>",
    );
    let mut vm = realtime_vm(&format!("{style}{body}"));
    let sample = "[outer.scrollWidth,getComputedStyle(outer).gridTemplateColumns].join('|')";
    assert_eq!(vm.eval(sample).unwrap(), "300|300px");

    let outer = vm.document_runtime.get_element_by_id("outer").unwrap();
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    let document = host.borrow().document_handle();
    let viewport = host.borrow().layout_viewport_for_document(document);
    for edit in edits {
        assert_eq!(
            vm.eval(&format!("{edit};{sample}")).unwrap(),
            "300|300px",
            "{edit}"
        );
        let metrics = vm.layout_pass_observability_for_test().3.unwrap();
        assert_eq!(metrics.subtree_layout_root_count, 1, "{edit}: {metrics:?}");
        assert!(metrics.reused_overflow_projection, "{edit}: {metrics:?}");

        let host = host.borrow();
        let fresh = host
            .build_layout_pass_for_document(
                document,
                LayoutPassRequest::new(viewport, LayoutFlushReason::Test),
            )
            .unwrap()
            .unwrap();
        host.with_latest_layout_tree_for_document(document, |tree| {
            assert_eq!(
                tree.element_metrics_for_source(outer),
                fresh.element_metrics_for_source(outer),
                "{edit}"
            );
            assert_eq!(
                tree.used_grid_tracks_for_source(outer),
                fresh.used_grid_tracks_for_source(outer),
                "{edit}"
            );
        })
        .unwrap();
    }
}
