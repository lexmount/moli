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
