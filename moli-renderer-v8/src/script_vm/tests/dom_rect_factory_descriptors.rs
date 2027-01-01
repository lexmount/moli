use super::*;

#[test]
fn client_rect_snapshots_keep_independent_coordinates_and_native_prototypes() {
    let mut vm = new_rendered_test_vm(
        "https://rect-snapshot.test/",
        "<!doctype html><body><div style='width:41px;height:17px'></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector('div');
  const Original = DOMRect;
  class Derived extends Original {}
  const derived = new Derived(4, 3, -2, -1);
  window.DOMRect = class { constructor() { throw Error('public constructor'); } };
  const first = box.getBoundingClientRect();
  const fragment = box.getClientRects()[0];
  Object.freeze(first);
  first.x = -0;
  first.width = -5;
  const copy = structuredClone(first);
  const next = box.getBoundingClientRect();
  return [
    derived instanceof Derived, derived.left, derived.top,
    first !== next, Object.getPrototypeOf(first) === Original.prototype,
    Object.is(copy.x, -0), copy.left, copy.width, copy.height,
    fragment.width, next.width, next.height,
    document.createElement('div').getBoundingClientRect().width
  ].join('|');
})()
"#,
        )
        .expect("read and mutate independent geometry snapshots");
    assert_eq!(result, "true|2|2|true|true|true|-5|-5|17|41|41|17|0");
}

#[test]
fn rectangle_edges_reflect_reentrant_dictionary_edits_and_signed_extent_changes() {
    let mut vm = new_parsed_test_vm(
        "https://rect-reentrant-derived-edges.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const options = {
    width: 1,
    y: 10,
    get height() {
      return { valueOf() { options.width = -3; return -2; } };
    },
    get x() { this.y = 4; return 8; },
  };
  const rect = DOMRect.fromRect(options);
  const copy = DOMRectReadOnly.fromRect(rect);
  const edges = r => [r.left, r.top, r.right, r.bottom].join();
  rect.width = 3;
  rect.height = 2;
  return [edges(copy), edges(rect)].join('|');
})()
"#,
        )
        .expect("derive rectangle edges from converted and subsequently edited extents");
    assert_eq!(result, "5,2,8,4|8,4,11,6");
}

#[test]
fn dom_rect_static_factories_use_webidl_descriptors_and_dictionary_order() {
    let mut vm = new_storage_test_vm("https://rect-factory.test/");
    assert_eq!(vm.eval(r#"
(() => {
  const check = (ok, message) => { if (!ok) throw Error(message); };
  if (!document.documentElement) document.appendChild(document.createElement('html'));
  if (!document.body) document.documentElement.appendChild(document.createElement('body'));
  const iframe = document.createElement('iframe');
  document.body.appendChild(iframe);
  for (const realm of [window, iframe.contentWindow]) {
    for (const name of ['DOMRect', 'DOMRectReadOnly']) {
      const Constructor = realm[name];
      const descriptor = Object.getOwnPropertyDescriptor(Constructor, 'fromRect');
      check(descriptor.enumerable && descriptor.writable && descriptor.configurable, name + ' descriptor');
      check(descriptor.value.name === 'fromRect' && descriptor.value.length === 0, name + ' method signature');
      check(Object.keys(Constructor).includes('fromRect'), name + ' own enumerable factory');
      const order = [];
      const value = descriptor.value.call(null, {
        get y() { order.push('y'); return NaN; },
        get x() { order.push('x'); return -0; },
        get width() { order.push('width'); return -3; },
        get height() {
          order.push('height');
          return { valueOf() { order.push('height:valueOf'); return -4; } };
        }
      });
      check(order.join(',') === 'height,height:valueOf,width,x,y', name + ' dictionary conversion');
      check(Object.getPrototypeOf(value) === Constructor.prototype, name + ' factory realm');
      check(Object.is(value.x, -0) && Number.isNaN(value.y) && value.width === -3 && value.height === -4, name + ' values');
      const reads = [];
      const sentinel = {};
      let error;
      try {
        descriptor.value.call(null, {
          get y() { reads.push('y'); return 0; },
          get x() { reads.push('x'); return 0; },
          get width() { reads.push('width'); return 0; },
          get height() { reads.push('height'); throw sentinel; }
        });
      } catch (caught) { error = caught; }
      check(error === sentinel && reads.join(',') === 'height', name + ' getter failure stops conversion');
    }
  }
  return 'passed';
})()
"#).unwrap(), "passed");
}

#[test]
fn window_rect_lists_preserve_snapshot_indices_and_item_identity() {
    super::declarative_receivers::check_window_members(
        r#"
        const box = other.document.body.appendChild(other.document.createElement("div"));
        box.style.cssText = "width: 18px; height: 22px";
        const rects = other.document.body.getClientRects();
        const boxRects = box.getClientRects();
        const count = boxRects.length;
        const range = other.document.createRange();
        range.selectNode(box);
        const rangeRects = range.getClientRects();
        const proto = realm.DOMRectList.prototype;
        const length = Object.getOwnPropertyDescriptor(proto, 'length').get;
        for (const list of [rects, boxRects, rangeRects, other.document.createElement("p").getClientRects()]) {
            check(realm, list, length);
            check(realm, list, proto.item);
            const size = list.length;
            if (list === rects) assert(size === 1, "visible rect");
            const first = list[0];
            Object.setPrototypeOf(list, null);
            assert(length.call(list) === size && proto.item.call(list, size) === null, "bounds");
            if (size) {
                assert(Object.hasOwn(list, "0") && proto.item.call(list, 0) === first, "index");
                assert(!Reflect.deleteProperty(list, "0"), "deletion");
            }
        }
        box.remove();
        assert(length.call(boxRects) === count && box.getClientRects().length === 0, "snapshot");
        "#,
    );
}
