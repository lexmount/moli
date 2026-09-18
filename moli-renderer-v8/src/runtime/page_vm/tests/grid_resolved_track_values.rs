use super::*;

#[tokio::test(flavor = "current_thread")]
async fn grid_pseudos_use_css_tracks_and_tables_use_their_row_and_column_structure() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/grid-track-sources.html")?,
        );
        page.vm_mut().eval(
            r#"
document.head.innerHTML = `<style>
  #generated::before {
    content: 'A'; display:grid; line-height:8px;
    grid-template-rows:[first] 12px [second] 24px;
  }
  table { width:160px; table-layout:fixed; border-spacing:5px; }
  #styled {
    grid-template-columns:[start] 100px [end] 100px;
    grid-template-areas: 'a a a a a' 'a a a a a' 'a a a a a';
    grid-auto-columns:50px; grid-auto-rows:50px;
  }
</style>`;
document.body.innerHTML = `<div id="generated"></div>
  <table id="plain"><tr><td>A</td><td>B</td></tr></table>
  <table id="styled"><tr><td>A</td><td>B</td></tr></table>`;
"#,
        )?;
        page.vm_mut().sync_live_document_style_sources();
        page.vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(400, 300, 1.0))?
            .expect("Grid pseudo and table layout");
        let values: serde_json::Value = serde_json::from_str(&page.vm_mut().eval(
            r#"
const tableGeometry = id => {
  const table = document.getElementById(id);
  const rect = table.getBoundingClientRect();
  return [rect.width, rect.height, ...Array.from(table.querySelectorAll('td'), cell => {
    const box = cell.getBoundingClientRect();
    return [box.x - rect.x, box.y - rect.y, box.width, box.height];
  })];
};
JSON.stringify([document.getElementById('generated').offsetHeight,
                tableGeometry('plain'), tableGeometry('styled')]);
"#,
        )?)?;
        assert_eq!(values[0], 36);
        assert_eq!(values[1], values[2]);
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("Grid pseudo and table fixture should run");
}

#[tokio::test(flavor = "current_thread")]
async fn grid_item_keeps_placement_and_uses_authored_tracks_when_it_becomes_a_grid() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/grid-display-transition.html")?,
        );
        page.vm_mut().eval(
            r#"
document.head.innerHTML = `<style>
  #parent { display:grid; grid-template-columns:40px 80px; width:120px }
  #item { display:block; grid-column:2; grid-template-columns:[first] 20px [second] repeat(2,30px) [last] }
  #child { grid-column:second; height:11px }
</style>`;
document.body.innerHTML = '<div id=parent><div id=item><div id=child></div></div></div>';
globalThis.observeGridTransition = () => {
  const parent = document.getElementById('parent');
  const item = document.getElementById('item');
  const child = document.getElementById('child');
  const itemRect = item.getBoundingClientRect();
  const childRect = child.getBoundingClientRect();
  return JSON.stringify([
    itemRect.x - parent.getBoundingClientRect().x,
    childRect.x - itemRect.x,
    childRect.width,
    getComputedStyle(item).gridTemplateColumns,
  ]);
};
"#,
        )?;
        let authored = "[first] 20px [second] repeat(2, 30px) [last]";
        let used = "[first] 20px [second] 30px 30px [last]";
        for (display, expected) in [
            ("block", serde_json::json!([40, 0, 80, authored])),
            ("grid", serde_json::json!([40, 20, 30, used])),
            ("block", serde_json::json!([40, 0, 80, authored])),
        ] {
            page.vm_mut().eval(&format!(
                "document.getElementById('item').style.display='{display}'"
            ))?;
            page.vm_mut().sync_live_document_style_sources();
            page.vm_mut()
                .screenshot_layout_snapshot(moli_layout::PaintViewport::new(400, 300, 1.0))?
                .expect("Grid display transition screenshot layout");
            let observation: serde_json::Value =
                serde_json::from_str(&page.vm_mut().eval("observeGridTransition()")?)?;
            assert_eq!(observation, expected, "display: {display}");
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("Grid display transition fixture should run");
}

#[tokio::test(flavor = "current_thread")]
async fn computed_style_serializes_used_grid_tracks_from_the_frozen_layout_tree() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/grid-used-track-cssom.html")?,
        );
        // Keep CSSOM and screenshot viewports equal so pass counts isolate style invalidation.
        page_vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 400,
            inner_height: 300,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))?;
        page_vm.vm_mut().eval(
            r#"
document.head.innerHTML = `<style>
html,body{margin:0}
.grid{display:grid;width:300px}
#intrinsic{grid-template-columns:fit-content(75%)}
#intrinsic>div{width:75px}
#rows{height:100px;grid-template-rows:30px 1fr}
#named{grid-template-columns:[a] 21px [b] repeat(2,[c] 22px [d] 23px [e]) [f] 1fr [g]}
#automatic{grid-template-columns:[a] 21px [b] repeat(auto-fill,[c] 22px [d] 23px [e]) [f] 24px [g]}
#auto-fit{width:44px;grid-template-columns:1px [a] repeat(auto-fit,[b] 20px [c]) [d] 3px}
#implicit{grid-template-columns:none;grid-auto-columns:35px}
#implicit>div{grid-column:1}
#leading{grid-template-columns:[a] 40px [b];grid-auto-columns:15px}
#leading>div{grid-column:-3}
#areas{width:100px;grid-template-areas:'a a';grid-template-columns:none}
#area-repeat{width:100px;grid-template-areas:'a a a a a a a a';grid-template-columns:repeat(auto-fill,20px)}
#fractional{width:100px;grid-template-columns:repeat(3,1fr)}
#zoomed{zoom:2;width:100px;grid-template-columns:1fr 3fr}
#vertical{writing-mode:vertical-rl;width:100px;height:300px;grid-template-columns:1fr 3fr}
#vertical>div{margin:12% 16% 20% 8%;padding:4% 8% 12% 16%}
</style>`;
document.body.innerHTML = `
  <div class=grid id=intrinsic><div></div></div>
  <div class=grid id=rows></div>
  <div class=grid id=named></div>
  <div class=grid id=automatic></div>
  <div class=grid id=auto-fit></div>
  <div class=grid id=implicit><div></div></div>
  <div class=grid id=leading><div></div></div>
  <div class=grid id=areas></div>
  <div class=grid id=area-repeat></div>
  <div class=grid id=fractional></div>
  <div class=grid id=zoomed></div>
  <div class=grid id=vertical><div></div></div>`;
'installed'
"#,
        )?;
        page_vm.vm_mut().sync_live_document_style_sources();
        page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(400, 300, 1.0))?
            .expect("used Grid track CSSOM screenshot layout");

        let values = page_vm.vm_mut().eval(
            r#"JSON.stringify({
intrinsic:getComputedStyle(document.getElementById('intrinsic')).gridTemplateColumns,
rows:getComputedStyle(document.getElementById('rows')).gridTemplateRows,
named:getComputedStyle(document.getElementById('named')).gridTemplateColumns,
automatic:getComputedStyle(document.getElementById('automatic')).gridTemplateColumns,
autoFit:getComputedStyle(document.getElementById('auto-fit')).gridTemplateColumns,
implicit:getComputedStyle(document.getElementById('implicit')).gridTemplateColumns,
leading:getComputedStyle(document.getElementById('leading')).gridTemplateColumns,
areas:getComputedStyle(document.getElementById('areas')).gridTemplateColumns,
areaRepeat:getComputedStyle(document.getElementById('area-repeat')).gridTemplateColumns,
fractional:getComputedStyle(document.getElementById('fractional')).gridTemplateColumns,
zoomed:getComputedStyle(document.getElementById('zoomed')).gridTemplateColumns,
vertical:getComputedStyle(document.getElementById('vertical')).gridTemplateColumns,
edges:['Top','Right','Bottom','Left'].map(side => {
    const item = getComputedStyle(document.querySelector('#vertical > div'));
    return [item['margin' + side], item['padding' + side]];
})
})"#,
        )?;
        let values: serde_json::Value = serde_json::from_str(&values)?;
        assert_eq!(
            values,
            serde_json::json!({
                "intrinsic": "75px",
                "rows": "30px 70px",
                "named": "[a] 21px [b c] 22px [d] 23px [e c] 22px [d] 23px [e f] 189px [g]",
                "automatic": "[a] 21px [b c] 22px [d] 23px [e c] 22px [d] 23px [e c] 22px [d] 23px [e c] 22px [d] 23px [e c] 22px [d] 23px [e f] 24px [g]",
                "autoFit": "1px [a b] 0px [c b] 0px [c d] 3px",
                "implicit": "35px",
                "leading": "15px [a] 40px [b]",
                "areas": "50px 50px",
                "areaRepeat": "20px 20px 20px 20px 20px 0px 0px 0px",
                "fractional": "33.3281px 33.3281px 33.3281px",
                "zoomed": "25px 75px",
                "vertical": "75px 225px",
                // The grid area is 75px wide along the inline axis, irrespective of the physical side.
                "edges": [["9px", "3px"], ["12px", "6px"], ["15px", "9px"], ["6px", "12px"]],
            }),
            "resolved Grid longhands must expose used tracks in the grid's writing mode and preserve expanded line names",
        );

        page_vm
            .vm_mut()
            .eval("document.getElementById('named').style.cssText='width:400px;grid-template-columns:[new] 1fr 1fr';'mutated'")?;
        assert_eq!(
            page_vm.vm_mut().eval(
                "getComputedStyle(document.getElementById('named')).gridTemplateColumns",
            )?,
            "[a] 21px [b c] 22px [d] 23px [e c] 22px [d] 23px [e f] 189px [g]",
            "a synchronous style read must stay on the last published layout epoch",
        );
        page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(400, 300, 1.0))?
            .expect("updated used Grid track CSSOM screenshot layout");
        assert_eq!(
            page_vm.vm_mut().eval(
                "getComputedStyle(document.getElementById('named')).gridTemplateColumns",
            )?,
            "[new] 200px 200px",
            "a screenshot must publish the new Grid track sizes",
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("used Grid track CSSOM fixture should run");
}
