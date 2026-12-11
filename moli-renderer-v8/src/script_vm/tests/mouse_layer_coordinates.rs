use super::*;

const LAYER_PAGE: &str = r#"<html><body style="margin:0">
<div id=plain style="position:absolute;left:100px;top:100px;width:200px;height:100px">
  <div id=child style="position:absolute;left:20px;top:30px;width:60px;height:40px"></div>
</div>
<div id=static style="margin-left:300px;margin-top:10px;width:100px;height:50px"></div>
</body></html>"#;

#[cfg(feature = "devtools")]
fn layer_read(vm: &mut StandaloneScriptVmHarness) -> String {
    vm.eval(
        r#"
        JSON.stringify(window.__layers.splice(0).map(entry => entry.join(':')))
    "#,
    )
    .unwrap()
}

#[cfg(feature = "devtools")]
#[test]
fn mouse_layer_coordinates_follow_the_nearest_positioned_ancestor_like_blink() {
    let mut vm = new_rendered_test_vm("https://mouse-layer-coordinates.test/", LAYER_PAGE);
    vm.eval(
        r#"
        window.__layers = [];
        for (const type of ["mousedown", "mouseup", "click"]) {
            document.addEventListener(type, event => window.__layers.push([
                event.type, event.target.id, event.layerX, event.layerY,
            ]), true);
        }
        "#,
    )
    .unwrap();
    publish_layout_for_test(&mut vm);

    for (x, y) in [(250.6, 120.4), (160.0, 165.0), (330.0, 30.0)] {
        vm.dispatch_mouse_event_at_point(x, y, "mousedown", 0, Some(1), 0.0, 0.0)
            .expect("trusted mouse press");
        vm.dispatch_mouse_event_at_point(x, y, "mouseup", 0, Some(0), 0.0, 0.0)
            .expect("trusted mouse release");
    }
    assert_eq!(
        layer_read(&mut vm),
        r#"["mousedown:plain:150:20","mouseup:plain:150:20","click:plain:150:20","mousedown:child:40:35","mouseup:child:40:35","click:child:40:35","mousedown:static:330:30","mouseup:static:330:30","click:static:330:30"]"#,
        "a positioned ancestor is the layer origin, its static descendant stays root-relative"
    );

    let surface = vm
        .eval(
            r#"
            (() => {
              const descriptor = Object.getOwnPropertyDescriptor(MouseEvent.prototype, "layerX");
              const plain = document.getElementById("plain");
              const dispatched = [];
              plain.addEventListener("mousedown", event => dispatched.push([event.layerX, event.layerY]));
              plain.dispatchEvent(new MouseEvent("mousedown", { clientX: 150.7, clientY: 150.2 }));
              const illegal = receiver => {
                try {
                  descriptor.get.call(receiver);
                  return "none";
                } catch (error) {
                  return error.name;
                }
              };
              return JSON.stringify([
                [descriptor.enumerable, descriptor.configurable, descriptor.set],
                descriptor.get.name,
                Object.hasOwn(new MouseEvent("mousedown"), "layerX"),
                Object.getOwnPropertyNames(PointerEvent.prototype).includes("layerX"),
                new WheelEvent("wheel").layerX,
                new MouseEvent("mousedown", { clientX: -0.5, clientY: 70.9 }).layerX,
                new MouseEvent("mousedown", { clientX: -0.5, clientY: 70.9 }).layerY,
                new MouseEvent("mousedown", { clientX: 1e30 }).layerX,
                dispatched,
                illegal({}),
                illegal(new Event("mousedown")),
              ]);
            })()
            "#,
        )
        .unwrap();
    assert_eq!(
        surface,
        r#"[[true,true,null],"get layerX",false,false,0,-1,70,2147483647,[[50,50]],"TypeError","TypeError"]"#,
    );
}
