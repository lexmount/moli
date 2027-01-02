use super::*;

#[test]
fn a_new_box_starts_from_its_starting_style() {
    // A later rule wins over a starting style, as for `::before` here.
    let mut vm = new_parsed_test_vm(
        "https://starting-style.test/new-box",
        r#"<!doctype html><style>
          .s { width:200px; height:10px; transition:width 1s linear }
          @starting-style { .s { width:0 } .s::before { width:0 } }
          .s::before { content:''; display:block; width:50px; transition:width 1s linear }
        </style><div id=outer style="display:none"><div id=inner class=s></div></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    let result = vm
        .eval(
            r#"JSON.stringify((() => {
            void getComputedStyle(inner).width;
            outer.style.display = 'block';
            const added = document.createElement('div');
            added.className = 's';
            document.body.append(added);

            const widths = () => [inner, added].map(box => getComputedStyle(box).width);
            const start = [...widths(), getComputedStyle(inner, '::before').width];
            const effects = [inner, added].flatMap(box => box.getAnimations({subtree:true}));
            for (const effect of effects) { effect.pause(); effect.currentTime = 500; }
            const middle = widths();

            // The box is not new any more.
            inner.style.height = '20px';
            void getComputedStyle(inner).height;
            return [start, effects.length, middle, inner.getAnimations()[0] === effects[0]];
        })())"#,
        )
        .unwrap();
    assert_eq!(result, r#"[["0px","0px","50px"],2,["100px","100px"],true]"#);
}

#[test]
fn a_nested_starting_style_applies_at_each_opening() {
    let mut vm = new_parsed_test_vm(
        "https://starting-style.test/nested",
        r#"<!doctype html><style>
          #outer { font-size:10px; transition:font-size 1s linear }
          #outer.big { font-size:30px }
          #panel { display:none; width:100px; transition:width 1s linear }
          #panel.open { display:block; width:300px; @starting-style { width:2em } }
          #panel.still { transition:none }
        </style><div id=outer><div id=panel></div></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    let result = vm
        .eval(
            r#"JSON.stringify((() => {
            const open = name => {
                panel.className = name;
                const effects = panel.getAnimations();
                const width = getComputedStyle(panel).width;
                panel.className = '';
                return [effects.length, width, getComputedStyle(panel).display, effects[0]?.playState];
            };
            const first = [open('open'), open('open')];

            // A starting style inherits the new style of the parent.
            void getComputedStyle(outer).fontSize;
            outer.className = 'big';
            return [...first, open('open'), open('open still')];
        })())"#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"[[1,"20px","none","idle"],[1,"20px","none","idle"],[1,"60px","none","idle"],[0,"300px","none",null]]"#
    );
}

#[test]
fn a_late_stylesheet_does_not_treat_boxes_on_the_screen_as_new() {
    let mut vm = new_parsed_test_vm(
        "https://starting-style.test/late-stylesheet",
        r#"<!doctype html><style>.s { width:200px; height:10px }</style><div id=old class=s></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    let result = vm
        .eval(
            r#"JSON.stringify((() => {
            const measured = old.offsetWidth;
            const [sheet] = document.styleSheets;
            sheet.insertRule('.s { transition:width 1s linear }', 1);
            sheet.insertRule('@starting-style { .s { width:0 } }', 2);
            const added = document.createElement('div');
            added.className = 's';
            document.body.append(added);
            return [measured, old.getAnimations().length, added.getAnimations().length];
        })())"#,
        )
        .unwrap();
    assert_eq!(result, "[200,0,1]");
}

#[test]
fn a_new_pseudo_element_of_an_old_box_starts_from_its_starting_style() {
    let mut vm = new_parsed_test_vm(
        "https://starting-style.test/new-pseudo-element",
        r#"<!doctype html><style>
          .tagged::before, .tagged::after {
            content:''; display:block; opacity:1; transition:opacity 1s linear
          }
          @starting-style { .tagged::before, .tagged::after { opacity:0 } }
        </style><div id=box></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    let result = vm
        .eval(
            r#"JSON.stringify((() => {
            void box.offsetWidth;
            box.className = 'tagged';

            const opacities = () =>
                ['::before', '::after'].map(pseudo => getComputedStyle(box, pseudo).opacity);
            const start = opacities();
            const effects = box.getAnimations({subtree:true});
            for (const effect of effects) { effect.pause(); effect.currentTime = 500; }
            const middle = opacities();

            // The pseudo-elements are not new any more.
            box.style.height = '20px';
            void box.offsetWidth;
            const kept = box.getAnimations({subtree:true});
            return [start, effects.length, middle, kept.length, kept[0] === effects[0]];
        })())"#,
        )
        .unwrap();
    assert_eq!(result, r#"[["0","0"],2,["0.5","0.5"],2,true]"#);
}

#[test]
fn a_late_stylesheet_treats_only_new_pseudo_elements_as_new() {
    let mut vm = new_parsed_test_vm(
        "https://starting-style.test/late-pseudo-element",
        r#"<!doctype html><style>
          .tagged::before { content:''; display:block; opacity:1 }
        </style><div id=old class=tagged></div><div id=plain></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    let result = vm
        .eval(
            r#"JSON.stringify((() => {
            void old.offsetWidth;
            const [sheet] = document.styleSheets;
            sheet.insertRule('.tagged::before { transition:opacity 1s linear }', 1);
            sheet.insertRule('@starting-style { .tagged::before { opacity:0 } }', 2);
            plain.className = 'tagged';
            return [old, plain].map(box => box.getAnimations({subtree:true}).length);
        })())"#,
        )
        .unwrap();
    assert_eq!(result, "[0,1]");
}

#[test]
fn a_box_that_was_seen_to_disappear_is_new_again() {
    let mut vm = new_parsed_test_vm(
        "https://starting-style.test/seen-to-disappear",
        r#"<!doctype html><style>
          .panel { opacity:1 }
          .tagged::before { content:''; display:block; opacity:1 }
        </style><div id=box class=tagged></div><div id=panel class=panel></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    let result = vm
        .eval(
            r#"JSON.stringify((() => {
            void box.offsetWidth;
            const [sheet] = document.styleSheets;
            sheet.insertRule('.panel, .tagged::before { transition:opacity 1s linear }', 2);
            sheet.insertRule('@starting-style { .panel, .tagged::before { opacity:0 } }', 3);
            const counts = () => [box, panel].map(e => e.getAnimations({subtree:true}).length);
            const settled = counts();

            box.className = '';
            panel.style.display = 'none';
            const hidden = counts();

            box.className = 'tagged';
            panel.style.display = '';
            return [settled, hidden, counts()];
        })())"#,
        )
        .unwrap();
    assert_eq!(result, "[[0,0],[0,0],[1,1]]");
}

#[test]
fn a_hidden_ancestor_makes_the_boxes_of_its_descendants_new_again() {
    use moli_page_types::LayoutPolicy;

    // A geometry read is a layout only under the Realtime policy.
    for (policy, has_live_layout) in [(LayoutPolicy::Lazy, false), (LayoutPolicy::Realtime, true)] {
        // The slot of the child is in a shadow tree, so its box has two kinds of ancestors.
        let mut vm = new_parsed_test_vm(
            "https://starting-style.test/hidden-ancestor",
            r#"<!doctype html><style>
              .child { opacity:1 }
            </style><div id=outer><div id=host><div id=inner class=child></div></div></div>"#,
        );
        vm.set_layout_policy(policy);
        vm.eval(&format!("globalThis.hasLiveLayout = {has_live_layout}"))
            .unwrap();
        let result = vm
            .eval(
                r#"JSON.stringify((() => {
                const root = host.attachShadow({mode:'open'});
                root.innerHTML = '<div><slot></slot></div>';
                void inner.offsetWidth;
                const [sheet] = document.styleSheets;
                sheet.insertRule('.child { transition:opacity 1s linear }', 1);
                sheet.insertRule('@starting-style { .child { opacity:0 } }', 2);

                // Nothing asks for the animations of the child while it is hidden.
                const reopen = (ancestor, read) => {
                    ancestor.style.display = 'none';
                    read();
                    ancestor.style.display = '';
                    const effects = inner.getAnimations();
                    return [effects.length, effects[0]];
                };
                const wrapper = root.firstChild;
                const style = element => () => getComputedStyle(element).display;
                const layout = () => document.body.offsetWidth;
                const cases = [
                    [outer, style(outer)], [outer, style(host)], [wrapper, style(wrapper)],
                ];
                if (hasLiveLayout) {
                    cases.push([outer, layout], [wrapper, layout], [outer, style(host)]);
                }
                return cases.map(([ancestor, read]) => {
                    const [first, running] = reopen(ancestor, read);
                    const [second, restarted] = reopen(ancestor, read);
                    const canceled = running.playState;
                    restarted.finish();
                    const settled = inner.getAnimations().length;
                    const [third] = reopen(ancestor, read);
                    return [first, second, canceled, restarted !== running, settled, third];
                });
            })())"#,
            )
            .unwrap();
        let reopened = r#"[1,1,"idle",true,0,1]"#;
        let count = if has_live_layout { 6 } else { 3 };
        assert_eq!(
            result,
            format!("[{}]", vec![reopened; count].join(",")),
            "{policy:?}"
        );
    }
}

#[test]
fn an_ancestor_that_hides_an_idle_box_again_makes_it_new_again() {
    let mut vm = new_parsed_test_vm(
        "https://starting-style.test/hidden-twice",
        r#"<!doctype html><style>
          .child { opacity:1 }
          .animated { transition:opacity 1s linear }
          @starting-style { .child { opacity:0 } }
        </style><div id=outer><div id=inner class=child></div></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    let result = vm
        .eval(
            r#"JSON.stringify((() => {
            const reopen = () => {
                outer.style.display = 'none';
                void getComputedStyle(outer).display;
                outer.style.display = '';
            };
            const countAnimated = () => {
                inner.classList.add('animated');
                const count = inner.getAnimations().length;
                inner.classList.remove('animated');
                void getComputedStyle(inner).opacity;
                return count;
            };

            // Only the child is read while the ancestor is shown.
            reopen();
            void getComputedStyle(inner).opacity;
            const shown = countAnimated();
            reopen();
            return [shown, countAnimated()];
        })())"#,
        )
        .unwrap();
    assert_eq!(result, "[0,1]");
}

#[test]
fn a_layout_that_first_reads_a_late_stylesheet_keeps_the_boxes_on_the_screen() {
    use moli_page_types::LayoutPolicy;

    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        for captures_screen in [false, true] {
            let mut vm = new_parsed_test_vm(
                "https://starting-style.test/layout-first",
                r#"<!doctype html><style>
                  .s { opacity:1 }
                  .s::before { content:''; display:block; opacity:1 }
                </style><div id=old class=s></div>"#,
            );
            vm.set_layout_policy(policy);
            vm.eval("void old.offsetWidth").unwrap();

            vm.eval(
                r#"
                const [sheet] = document.styleSheets;
                sheet.insertRule('.s, .s::before { transition:opacity 1s linear }', 2);
                sheet.insertRule('@starting-style { .s, .s::before { opacity:0 } }', 3);
                globalThis.added = document.createElement('div');
                added.className = 's';
                document.body.append(added);
                "#,
            )
            .unwrap();
            if captures_screen {
                vm.publish_layout_for_test().unwrap();
            } else {
                vm.eval("void old.offsetWidth").unwrap();
            }

            let result = vm
                .eval(
                    r#"JSON.stringify([old, added].map(
                        box => box.getAnimations({subtree:true}).length))"#,
                )
                .unwrap();
            assert_eq!(result, "[0,2]", "{policy:?}, capture: {captures_screen}");
        }
    }
}

#[test]
fn a_layout_after_a_style_read_shows_which_boxes_are_not_new() {
    use moli_page_types::LayoutPolicy;

    // Under the Lazy policy only a screen publication is a new layout.
    for (policy, captures_screen) in [
        (LayoutPolicy::Lazy, true),
        (LayoutPolicy::Realtime, true),
        (LayoutPolicy::Realtime, false),
    ] {
        let mut vm = new_parsed_test_vm(
            "https://starting-style.test/read-before-layout",
            r#"<!doctype html><style>
              .tagged::before { content:''; display:block; opacity:1 }
              .panel { opacity:1 }
            </style><div id=box></div><div id=panel class=panel style="display:none"></div>"#,
        );
        vm.set_layout_policy(policy);
        let mut eval_and_lay_out = |script: &str| {
            let result = vm.eval(script).unwrap();
            if captures_screen {
                vm.publish_layout_for_test().unwrap();
            } else {
                vm.eval("void document.body.offsetWidth").unwrap();
            }
            result
        };

        eval_and_lay_out(
            r#"
            globalThis.counts = () => JSON.stringify(
                [box, panel].map(e => e.getAnimations({subtree:true}).length));
            "#,
        );

        // The styles are read without the boxes, the layout has them.
        eval_and_lay_out(
            r#"
            void getComputedStyle(box).opacity;
            void getComputedStyle(panel).opacity;
            box.className = 'tagged';
            panel.style.display = '';
            "#,
        );
        let late = eval_and_lay_out(
            r#"
            const [sheet] = document.styleSheets;
            sheet.insertRule('.panel, .tagged::before { transition:opacity 1s linear }', 2);
            sheet.insertRule('@starting-style { .panel, .tagged::before { opacity:0 } }', 3);
            const late = counts();
            box.className = '';
            panel.style.display = 'none';
            late
            "#,
        );
        let reopened = eval_and_lay_out(
            r#"
            box.className = 'tagged';
            panel.style.display = '';
            counts()
            "#,
        );
        assert_eq!(
            [late, reopened],
            ["[0,0]", "[1,1]"],
            "{policy:?}, capture: {captures_screen}"
        );
    }
}

#[test]
fn a_layout_shows_that_a_box_has_disappeared_since_its_style_was_read() {
    use moli_page_types::LayoutPolicy;

    // Under the Lazy policy only a screen publication is a new layout.
    for (policy, captures_screen) in [
        (LayoutPolicy::Lazy, true),
        (LayoutPolicy::Realtime, true),
        (LayoutPolicy::Realtime, false),
    ] {
        let mut vm = new_parsed_test_vm(
            "https://starting-style.test/layout-after-disappearance",
            r#"<!doctype html><style>
              .panel, .settled { opacity:1 }
              .tagged::before { content:''; display:block; opacity:1 }
              .contents { display:contents }
            </style><div id=box class=tagged></div><div id=panel class=panel></div>
            <div id=settled class=settled></div><div id=contents class=contents></div>
            <svg><rect id=shape width=10 height=10 /></svg>"#,
        );
        vm.set_layout_policy(policy);
        vm.eval(
            r#"
            globalThis.all = [box, panel, settled, contents, shape];
            for (const element of all) void getComputedStyle(element).opacity;
            box.className = '';
            panel.style.display = 'none';
            "#,
        )
        .unwrap();
        if captures_screen {
            vm.publish_layout_for_test().unwrap();
        } else {
            vm.eval("void document.body.offsetWidth").unwrap();
        }

        // `contents` and `shape` were rendered without a box of their own.
        let result = vm
            .eval(
                r#"
                const [sheet] = document.styleSheets;
                const animated = '.panel, .settled, .tagged::before, .contents, #shape';
                sheet.insertRule(`${animated} { transition:opacity 1s linear }`, 3);
                sheet.insertRule(
                    '@starting-style { .panel, .settled, .tagged::before { opacity:0 } }', 4);
                box.className = 'tagged';
                panel.style.display = '';
                contents.style.opacity = shape.style.opacity = 0.5;
                JSON.stringify(all.map(e => e.getAnimations({subtree:true}).length))
                "#,
            )
            .unwrap();
        assert_eq!(
            result, "[1,1,0,1,1]",
            "{policy:?}, capture: {captures_screen}"
        );
    }
}

/// Reads the styles of `all`, runs `prepare`, makes a new layout and compares
/// the opacities from which the transitions start that `change` causes.
fn assert_start_opacities(html: &str, prepare: &str, change: &str, expected: &str) {
    use moli_page_types::LayoutPolicy;

    // Under the Lazy policy only a screen publication is a new layout.
    for (policy, captures_screen) in [
        (LayoutPolicy::Lazy, true),
        (LayoutPolicy::Realtime, true),
        (LayoutPolicy::Realtime, false),
    ] {
        let mut vm = new_parsed_test_vm("https://starting-style.test/new-layout", html);
        vm.set_layout_policy(policy);
        vm.eval(&format!(
            r#"
            globalThis.all = [...document.querySelectorAll('[id]')];
            globalThis.opacity = element => getComputedStyle(
                element, element.matches('.check') ? '::before' : null).opacity;
            all.forEach(opacity);
            {prepare}
            "#
        ))
        .unwrap();
        if captures_screen {
            vm.publish_layout_for_test().unwrap();
        } else {
            vm.eval("void document.body.offsetWidth").unwrap();
        }

        let result = vm
            .eval(&format!(
                r#"
                {change}
                JSON.stringify(all.map(
                    element => element.getAnimations({{subtree:true}}).map(animation => {{
                        animation.pause();
                        animation.currentTime = 0;
                        return opacity(element);
                    }})))
                "#
            ))
            .unwrap();
        assert_eq!(result, expected, "{policy:?}, capture: {captures_screen}");
    }
}

#[test]
fn a_layout_tells_contents_from_hidden_elements() {
    // `ordinary` has no starting style.
    assert_start_opacities(
        r#"<!doctype html><style>
          .item { opacity:1 }
          .contents { display:contents }
          .hidden { display:none }
          #generated::before { content:'text' }
        </style><div id=ordinary class=item><b>text</b></div>
        <div id=settled class=item><b>text</b></div>
        <div id=generated class=item><b class=hidden>text</b></div>
        <div id=replaced class=item><b>text</b></div>
        <div id=returned class="item contents"><b>text</b></div>
        <div id=opened class="item contents"><b>text</b></div>"#,
        r#"
        for (const element of [ordinary, settled, generated, replaced]) {
            element.className = 'item contents';
        }
        returned.className = opened.className = 'item hidden';
        "#,
        r#"
        replaced.replaceChildren('replacement');
        const [sheet] = document.styleSheets;
        sheet.insertRule('.item { transition:opacity 1s linear }', 4);
        sheet.insertRule('@starting-style { .item:not(#ordinary) { opacity:0 } }', 5);
        for (const element of [ordinary, settled, generated, replaced]) {
            element.style.opacity = 0.5;
        }
        returned.className = 'item contents';
        opened.className = 'item';
        "#,
        r#"[["1"],["1"],["1"],["1"],["0"],["0"]]"#,
    );
}

#[test]
fn a_layout_without_the_boxes_inside_of_replaced_elements_makes_nothing_new() {
    // `ordinaryCheck` and `ordinaryForeign` have no starting style.
    assert_start_opacities(
        r#"<!doctype html><style>
          .item, .check::before { opacity:1 }
          .check::before { content:''; display:block }
          .check.off::before { opacity:0.5 }
        </style><input type=checkbox class=check id=ordinaryCheck>
        <input type=checkbox class=check id=check>
        <svg width=100 height=100>
          <rect class=item id=shape width=10 height=10 />
          <foreignObject width=50 height=50>
            <div class=item id=ordinaryForeign>text</div>
            <div class=item id=foreign>text</div>
          </foreignObject>
        </svg>"#,
        "",
        r#"
        const [sheet] = document.styleSheets;
        sheet.insertRule('.item, .check::before { transition:opacity 1s linear }', 3);
        sheet.insertRule('@starting-style { #check::before, #shape, #foreign { opacity:0 } }', 4);
        ordinaryCheck.classList.add('off');
        check.classList.add('off');
        for (const element of [shape, ordinaryForeign, foreign]) element.style.opacity = 0.5;
        "#,
        r#"[["1"],["1"],["1"],["1"],["1"]]"#,
    );
}

#[test]
fn a_measurement_that_no_paint_has_used_shows_which_boxes_are_not_new() {
    let mut vm = new_parsed_test_vm(
        "https://starting-style.test/unpublished-measurement",
        r#"<!doctype html><style>
          #panel { position:absolute }
          .item { width:20px; height:10px; opacity:1 }
        </style><div id=panel>
          <div id=shown class=item style="display:none"></div><div id=hidden class=item></div>
        </div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm.publish_layout_for_test().unwrap();
    let result = vm
        .eval(
            r#"JSON.stringify((() => {
            shown.style.display = '';
            hidden.style.display = 'none';
            const measured = panel.offsetWidth;

            const [sheet] = document.styleSheets;
            sheet.insertRule('.item { transition:opacity 1s linear }', 2);
            sheet.insertRule('@starting-style { .item { opacity:0 } }', 3);
            hidden.style.display = '';
            // The next layout is the first to read the new rules.
            void panel.offsetWidth;
            return [measured, ...[shown, hidden].map(e => e.getAnimations().length)];
        })())"#,
        )
        .unwrap();
    assert_eq!(result, "[20,0,1]");
}
