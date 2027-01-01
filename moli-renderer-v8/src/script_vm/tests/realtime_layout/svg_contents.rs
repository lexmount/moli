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

#[test]
fn local_resize_updates_published_svg_geometry_and_preserves_the_child_document() {
    let mut vm = realtime_vm(
        r#"<!doctype html>
        <style>body{margin:0}section{display:flow-root;overflow:hidden;width:200px;height:60px}
        svg,iframe{display:block;width:100px;height:20px;border:0}</style>
        <section><svg id="plot"><rect id="bar" width="50%" height="20"/></svg>
        <iframe id="child"></iframe></section>
        <svg><rect id="other" width="60%" height="20"/></svg>"#,
    );
    vm.eval(
        r#"
        const doc = child.contentDocument;
        doc.body.style.margin = '0';
        doc.body.innerHTML = '<div id="tile" style="width:50%;height:10px"></div>';
        const tile = doc.getElementById('tile');
        const read = () => [plot.getBoundingClientRect().width, bar.getBoundingClientRect().width,
            document.elementFromPoint(65, 5).id, Math.round(other.getBoundingClientRect().width),
            child.getBoundingClientRect().top, tile.offsetWidth].join(',');
    "#,
    )
    .unwrap();
    assert_eq!(vm.eval("read()").unwrap(), "100,50,plot,60,20,50");
    // Geometry-only readers acquire the fragment index on their first
    // scoped edit. Exercise a second update against that publication.
    assert_eq!(
        vm.eval("plot.style.width='110px';read()").unwrap(),
        "110,55,plot,60,20,50"
    );
    #[cfg(feature = "devtools")]
    let patches = {
        let host = vm.context_host_weak_for_test().upgrade().unwrap();
        move || host.borrow().fragment_updates_for_test()
    };
    #[cfg(feature = "devtools")]
    let before = patches();
    assert_eq!(
        vm.eval("plot.style.width='160px';plot.style.height='25px';tile.style.width='75%';read()")
            .unwrap(),
        "160,80,bar,60,25,75",
    );
    #[cfg(feature = "devtools")]
    assert_eq!(patches(), before + 1);
    assert_eq!(
        vm.eval("plot.style.width='100px';read()").unwrap(),
        "100,50,plot,60,25,75"
    );
    assert_eq!(
        vm.eval("child.style.width='120px';read()").unwrap(),
        "100,50,plot,60,25,90"
    );
}
