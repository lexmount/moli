use super::realtime_vm;

#[test]
fn repeated_svg_label_measurements_preserve_the_outer_css_layout() {
    let mut vm = realtime_vm(
        r#"<!doctype html>
        <style>body{margin:0}main:has(> .active) p{color:red}</style>
        <main><svg width="300" height="100" style="display:block">
          <g id="labels"><text id="caption">A</text></g>
        </svg><p id="after">unrelated paragraph</p></main>"#,
    );
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    let solves = || host.borrow().realtime_main_numeric_solves_for_test();
    vm.eval(
        r#"
        const group = document.getElementById('labels');
        const caption = document.getElementById('caption');
        const addLabel = width => {
            const box = document.createElementNS(group.namespaceURI, 'foreignObject');
            group.appendChild(box);
            const label = document.createElement('div');
            box.appendChild(label);
            label.style.width = width + 'px';
            label.textContent = 'label';
            box.setAttribute('width', 100);
            box.setAttribute('height', 30);
            getComputedStyle(label).color;
            const measured = label.offsetWidth;
            label.style.width = width + 5 + 'px';
            return [measured, label.getBoundingClientRect().width].join(',');
        };
        const initial = caption.getBBox().width;
        "#,
    )
    .unwrap();
    let before = solves();
    for width in [30, 40, 50] {
        assert_eq!(
            vm.eval(&format!("addLabel({width})")).unwrap(),
            format!("{width},{}", width + 5)
        );
        assert_eq!(solves(), before, "measuring an embedded HTML label");
    }
    assert_eq!(
        vm.eval("caption.textContent='longer label'; caption.getBBox().width > initial")
            .unwrap(),
        "true"
    );
    assert_eq!(solves(), before, "replacing text under a relative selector");
}

#[test]
fn svg_measurements_recheck_outer_boxes_for_mixed_changes_and_empty_selectors() {
    let mut vm = realtime_vm(
        r#"<!doctype html>
        <style>body{margin:0}svg{display:block}#outside{width:31px}
        main:has(text:empty) #outside{width:62px}</style>
        <main><svg id="plot" width="100" height="40">
          <text id="caption">a</text><rect id="bar" width="10" height="10"/>
        </svg><div id="outside"></div></main>"#,
    );
    vm.eval(
        r#"
        const plot = document.getElementById('plot');
        const caption = document.getElementById('caption');
        const bar = document.getElementById('bar');
        const outside = document.getElementById('outside');
        const measure = () => [bar.getBBox().width, outside.offsetWidth, outside.offsetTop].join(',');
        "#,
    ).unwrap();
    for (edit, expected) in [
        ("", "10,31,40"),
        ("caption.textContent=''", "10,62,40"),
        ("caption.textContent='new'", "10,31,40"),
        (
            "bar.setAttribute('width',20);outside.style.width='75px'",
            "20,75,40",
        ),
        (
            "bar.setAttribute('width',30);plot.setAttribute('height',60)",
            "30,75,60",
        ),
    ] {
        assert_eq!(
            vm.eval(&format!("{edit};measure()")).unwrap(),
            expected,
            "{edit}"
        );
    }
}
