use super::*;

#[test]
fn subgrid_shares_content_rows_and_the_remaining_space_across_columns() {
    let mut vm = realtime_vm(
        r#"<!doctype html>
        <style>
            body { margin: 0 }
            main { display: grid; width: 360px; height: 240px; row-gap: 5px;
                   grid-template: auto auto minmax(0, 1fr) / repeat(3, 1fr) }
            section { display: grid; grid-row: 1 / 4; grid-template-rows: subgrid }
            b { align-self: end; height: 40px }
        </style>
        <main>
          <section><i style="height:12px"></i><b></b><div style="min-height:60px"></div></section>
          <section><i style="height:20px"></i><b style="height:50px"></b><div></div></section>
          <section><i></i><b></b><div style="min-height:90px"></div></section>
        </main>"#,
    );
    let measure = r#"JSON.stringify([
        getComputedStyle(document.querySelector('main')).gridTemplateRows,
        ...Array.from(document.querySelectorAll('section'), column => {
            const value = column.children[1].getBoundingClientRect();
            const chart = column.children[2].getBoundingClientRect();
            return [value.top, value.bottom, chart.top, chart.height];
        })
    ])"#;
    assert_eq!(
        vm.eval(measure).unwrap(),
        r#"["20px 50px 160px",[35,75,80,160],[25,75,80,160],[35,75,80,160]]"#
    );
    // The total height is unchanged, but every column needs the new row boundaries.
    vm.eval("document.querySelector('i').style.height = '30px'")
        .unwrap();
    assert_eq!(
        vm.eval(measure).unwrap(),
        r#"["30px 50px 150px",[45,85,90,150],[35,85,90,150],[45,85,90,150]]"#
    );
    vm.eval("document.querySelector('main').style.height = '300px'")
        .unwrap();
    assert_eq!(
        vm.eval(measure).unwrap(),
        r#"["30px 50px 210px",[45,85,90,210],[35,85,90,210],[45,85,90,210]]"#
    );
}

#[test]
fn subgrid_keeps_implicit_row_sizes_and_local_column_edges() {
    let mut vm = realtime_vm(
        r#"<!doctype html>
        <style>
            body { margin: 0 }
            main { display: grid; width: 300px; grid-template-columns: repeat(3, 1fr);
                   gap: 5px 12px }
            section { display: grid; grid-row: span 2; grid-template-rows: subgrid }
            aside { display: grid; grid-column: 1 / -1; grid-template-columns: subgrid }
        </style>
        <main>
          <section><i style="height:35px"></i><b></b></section>
          <section><i></i><b style="height:25px"></b></section>
          <aside style="column-gap:0"><i></i><i></i><i></i></aside>
          <aside style="padding:6px;border:2px solid"><i></i><i></i><i></i></aside>
        </main>"#,
    );
    assert_eq!(
        vm.eval(
            r#"(() => {
            const grid = getComputedStyle(document.querySelector('main'));
            return JSON.stringify([grid.gridTemplateColumns, grid.gridTemplateRows,
                ...Array.from(document.querySelectorAll('aside > i'), item => {
                    const rect = item.getBoundingClientRect();
                    return [rect.left, rect.width];
                })]);
        })()"#
        )
        .unwrap(),
        r#"["92px 92px 92px","35px 25px 0px 16px",[0,98],[98,104],[202,98],[8,84],[104,92],[208,84]]"#
    );
}

#[test]
fn subgrid_auto_rows_include_edges_and_gutter_differences_at_each_level() {
    let mut vm = realtime_vm(
        r#"<!doctype html>
        <style>
          body { margin: 0 }
          main { display: grid; width: 200px; grid-template-rows: auto auto; row-gap: 6px }
          section, aside { display: grid; grid-row: 1/3; grid-template-rows: subgrid }
          section { padding: 10px; height: 2px; max-height: 5px; align-self: end }
          i { height: 20px }
        </style>
        <main><section><aside><i></i><i></i></aside></section></main>"#,
    );
    let measure = r#"JSON.stringify([
        getComputedStyle(document.querySelector('main')).gridTemplateRows,
        ...Array.from(document.querySelectorAll('section, i'), el => {
            const rect = el.getBoundingClientRect();
            return [rect.top, rect.height];
        })
    ])"#;
    assert_eq!(
        vm.eval(measure).unwrap(),
        r#"["30px 30px",[0,66],[10,20],[36,20]]"#
    );
    vm.eval("document.querySelector('aside').style.cssText = 'row-gap:20px; margin:3px; border:2px solid; padding:4px 0 8px'").unwrap();
    assert_eq!(
        vm.eval(measure).unwrap(),
        r#"["46px 50px",[0,102],[19,20],[59,20]]"#
    );
    vm.eval("document.querySelector('aside').style.rowGap = '0px'")
        .unwrap();
    assert_eq!(
        vm.eval(measure).unwrap(),
        r#"["36px 40px",[0,82],[19,20],[39,20]]"#
    );
    vm.eval("document.querySelector('main').style.rowGap = '0px'; document.querySelector('aside').style.cssText = 'padding-block:4px'").unwrap();
    assert_eq!(
        vm.eval(measure).unwrap(),
        r#"["34px 34px",[0,68],[14,20],[34,20]]"#
    );
}

#[test]
fn subgrid_sizes_rows_at_the_local_column_width_and_reflows_auto_fill() {
    let mut vm = realtime_vm(
        r#"<!doctype html>
        <style>
          body { margin: 0 }
          main { display: grid; width: 300px; grid-template: auto auto / 100% }
          section { display: grid; grid-row: 1/3; grid-template-rows: subgrid;
                    grid-template-columns: repeat(auto-fill, 100px) }
          i { font: 10px/20px serif }
          span { display: inline-block; width: 90px; height: 10px }
        </style>
        <main><section>
          <i style="height:10px"></i><i style="height:20px"></i>
          <i style="height:30px"></i><i style="height:40px"></i>
        </section></main>"#,
    );
    let measure = r#"JSON.stringify([
        getComputedStyle(document.querySelector('main')).gridTemplateRows,
        ...Array.from(document.querySelectorAll('i'), el => el.getBoundingClientRect().top)
    ])"#;
    assert_eq!(vm.eval(measure).unwrap(), r#"["30px 40px",0,0,0,30]"#);
    vm.eval("document.querySelector('main').style.width = '200px'")
        .unwrap();
    assert_eq!(vm.eval(measure).unwrap(), r#"["20px 40px",0,0,20,20]"#);
    vm.eval("document.querySelector('i').outerHTML = '<i><span></span><span></span></i>'")
        .unwrap();
    assert_eq!(vm.eval(measure).unwrap(), r#"["40px 40px",0,0,40,40]"#);
}

#[test]
fn subgrid_occupies_auto_fit_tracks_and_clamps_final_placement() {
    let mut vm = realtime_vm(
        r#"<!doctype html>
        <style>
          body { margin: 0 }
          main { display: grid; width: 300px; grid-template: 50px 50px / repeat(auto-fit, 100px) }
          section { display: grid; grid-column: 1/-1; grid-row: 1/-1; grid-template: subgrid / subgrid;
                    width: 10px; max-width: 20px; justify-self: end }
          i { grid-column: 1; grid-row: 3; height: 20px }
        </style>
        <main><section><i></i></section></main>"#,
    );
    let measure = r#"JSON.stringify([
        getComputedStyle(document.querySelector('main')).gridTemplateColumns,
        ...Array.from(document.querySelectorAll('section, i'), el => {
            const rect = el.getBoundingClientRect();
            return [rect.left, rect.top, rect.width, rect.height];
        })
    ])"#;
    assert_eq!(
        vm.eval(measure).unwrap(),
        r#"["100px 100px 100px",[0,0,300,100],[0,50,100,20]]"#
    );
    vm.eval("document.querySelector('i').style.cssText = 'grid-row:-5;grid-column:4'")
        .unwrap();
    assert_eq!(
        vm.eval(measure).unwrap(),
        r#"["100px 100px 100px",[0,0,300,100],[200,0,100,20]]"#
    );
}

#[test]
fn subgrid_overlapping_gutters_preserve_later_grid_lines() {
    let mut vm = realtime_vm(
        r#"<!doctype html>
        <style>
          body { margin: 0 }
          main { display: grid; width: 300px; grid-template-columns: repeat(3, 100px) }
          section { display: grid; grid-column: 1/-1; grid-template-columns: subgrid; gap: 150px }
          i { width: 50%; grid-column: 2 }
          b { grid-column: 3 }
        </style>
        <main><section><i></i><b></b></section></main>"#,
    );
    let measure = r#"JSON.stringify(Array.from(document.querySelectorAll('i, b'), el => {
        const rect = el.getBoundingClientRect();
        return [rect.left, rect.width];
    }))"#;
    assert_eq!(vm.eval(measure).unwrap(), "[[175,0],[275,25]]");
    vm.eval("document.querySelector('section').style.gap = '250px'")
        .unwrap();
    assert_eq!(vm.eval(measure).unwrap(), "[[225,0],[325,0]]");
}

#[test]
fn subgrid_auto_placement_accounts_for_clamped_line_collisions() {
    let mut vm = realtime_vm(
        r#"<!doctype html>
        <style>
          body { margin: 0 }
          main { display: grid; grid-auto-columns: 15px }
          section { display: grid; grid-column: 3 / span 4; grid-template-columns: subgrid;
                    grid-auto-rows: 8px }
        </style>
        <main><section>
          <i style="grid-column:5"></i><i style="grid-column:missing"></i>
          <i style="grid-column:5"></i><i></i><i style="grid-column:5"></i>
        </section></main>"#,
    );
    let measure = r#"JSON.stringify(Array.from(document.querySelectorAll('i'), el => {
        const rect = el.getBoundingClientRect();
        return [rect.left, rect.top];
    }))"#;
    assert_eq!(
        vm.eval(measure).unwrap(),
        "[[75,0],[75,8],[75,16],[30,24],[75,24]]"
    );
}

#[test]
fn subgrid_area_names_cannot_extend_the_shared_axis() {
    let mut vm = realtime_vm(
        r#"<!doctype html>
        <style>
          body { margin: 0 }
          main { display: grid; width: 300px; grid-template-columns: 100px 200px }
          section { display: grid; grid-column: 1/-1; grid-template-columns: subgrid;
                    grid-template-areas: "a b c"; height: 120px; aspect-ratio: 1 }
          i { grid-column: c; height: 10px }
        </style>
        <main><section><i></i></section></main>"#,
    );
    let measure = r#"JSON.stringify(Array.from(document.querySelectorAll('section, i'), el => {
        const rect = el.getBoundingClientRect();
        return [rect.left, rect.width, rect.height];
    }))"#;
    assert_eq!(vm.eval(measure).unwrap(), "[[0,300,120],[100,200,10]]");
    vm.eval("document.querySelector('section').style.direction = 'rtl'")
        .unwrap();
    assert_eq!(vm.eval(measure).unwrap(), "[[0,300,120],[0,100,10]]");
}

#[test]
fn subgrid_maps_track_sizes_contributions_and_line_names_in_local_direction() {
    let mut vm = realtime_vm(
        r#"<!doctype html>
        <style>
          body { margin: 0 }
          main { display: grid; width: max-content; grid-template-columns: [a] auto [b] auto [c] }
          section { display: grid; grid-column: 1/-1; direction: rtl;
                    grid-template-columns: subgrid repeat(2, [local]) [last] }
          i { width: 100px }
          b { width: 200px }
          small { grid-column: local 2 / a; grid-row: 2 }
        </style>
        <main><section><i></i><b></b><small></small></section></main>"#,
    );
    let measure = r#"JSON.stringify([
        getComputedStyle(document.querySelector('main')).gridTemplateColumns,
        ...Array.from(document.querySelectorAll('i,b,small'), el => {
            const rect = el.getBoundingClientRect();
            return [rect.left, rect.width];
        })
    ])"#;
    assert_eq!(
        vm.eval(measure).unwrap(),
        r#"["[a] 200px [b] 100px [c]",[200,100],[0,200],[0,200]]"#
    );
    vm.eval("document.querySelector('section').style.direction = 'ltr'; document.querySelector('small').style.gridColumn = 'b / last'").unwrap();
    assert_eq!(
        vm.eval(measure).unwrap(),
        r#"["[a] 100px [b] 200px [c]",[0,100],[100,200],[100,200]]"#
    );
}

#[test]
fn subgrid_nested_grid_can_share_an_additional_axis() {
    let mut vm = realtime_vm(
        r#"<!doctype html>
        <style>
          body { margin: 0 }
          main { display: grid; width: 300px; grid-template: auto auto / 300px }
          section { display: grid; grid-row: span 2; grid-template: subgrid / 100px 200px }
          aside { display: grid; grid-area: 1 / 1 / -1 / -1; grid-template: subgrid / subgrid }
          i { min-height: 20px; font: 10px/20px serif }
          span { display: inline-block; width: 45px; height: 10px }
        </style>
        <main><section><aside><i></i><i></i><i></i><i></i></aside></section></main>"#,
    );
    let measure = r#"JSON.stringify([
        getComputedStyle(document.querySelector('main')).gridTemplateRows,
        ...Array.from(document.querySelectorAll('i'), el => {
            const rect = el.getBoundingClientRect();
            return [rect.left, rect.top, rect.width];
        })
    ])"#;
    assert_eq!(
        vm.eval(measure).unwrap(),
        r#"["20px 20px",[0,0,100],[100,0,200],[0,20,100],[100,20,200]]"#
    );
    vm.eval("document.querySelector('section').style.gridTemplateColumns = '130px 170px'")
        .unwrap();
    assert_eq!(
        vm.eval(measure).unwrap(),
        r#"["20px 20px",[0,0,130],[130,0,170],[0,20,130],[130,20,170]]"#
    );
    vm.eval("document.querySelector('aside').style.columnGap = '100px'; document.querySelector('i').innerHTML = '<span></span><span></span>'").unwrap();
    assert_eq!(
        vm.eval(measure).unwrap(),
        r#"["40px 20px",[0,0,80],[180,0,120],[0,40,80],[180,40,120]]"#
    );
}

#[test]
fn subgrid_padding_contributes_even_with_an_empty_edge_track() {
    let mut vm = realtime_vm(
        r#"<!doctype html>
        <style>
          main { display: grid; grid-template-rows: auto auto }
          section { display: grid; grid-row: span 2; grid-template-rows: subgrid; padding: 10px }
          i { height: 20px; grid-row: 2 }
        </style>
        <main><section><i></i></section></main>"#,
    );
    let measure = r#"getComputedStyle(document.querySelector('main')).gridTemplateRows"#;
    assert_eq!(vm.eval(measure).unwrap(), "10px 30px");
    vm.eval("document.querySelector('i').remove()").unwrap();
    assert_eq!(vm.eval(measure).unwrap(), "10px 10px");
}
