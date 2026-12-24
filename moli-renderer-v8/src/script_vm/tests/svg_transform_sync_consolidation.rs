use super::*;

#[test]
fn matrix_edits_replace_centered_rotation_semantics_without_replacing_the_wrapper() {
    let mut vm = new_parsed_test_vm(
        "https://svg-rotation-matrix-edit.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  const group = svg.appendChild(document.createElementNS(svg.namespaceURI, 'g'));
  const item = svg.createSVGTransform();
  item.setRotate(90, 3, 4);
  group.transform.baseVal.appendItem(item);
  const matrix = item.matrix;
  const before = [
    item.type === item.SVG_TRANSFORM_ROTATE, item.angle,
    Math.round(matrix.e), Math.round(matrix.f),
  ];
  matrix.e = 10;
  return [
    ...before, item.type === item.SVG_TRANSFORM_MATRIX, item.angle,
    item.matrix === matrix, group.getAttribute('transform').startsWith('matrix('),
  ].join('|');
})()
"#,
        )
        .expect("convert a centered rotation to a matrix on direct component edits");
    assert_eq!(result, "true|90|7|1|true|0|true|true");
}

#[test]
fn svg_transform_consolidation_releases_the_previous_items() {
    let mut vm = new_parsed_test_vm(
        "https://svg-transform-consolidation-releases-the.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const group = document.createElementNS('http://www.w3.org/2000/svg', 'g');
  group.setAttribute('transform', 'translate(2 3) scale(4 5)');
  const list = group.transform.baseVal;
  const original = list.getItem(0);
  const merged = list.consolidate();
  original.setTranslate(30, 40);
  const {a, b, c, d, e, f} = merged.matrix;
  const values = [list.length, merged === list.getItem(0), merged.type, a, b, c, d, e, f];
  list.clear();
  return [...values, list.consolidate() === null].join('|');
})()
"#,
        )
        .expect("isolate replaced items after transform consolidation");
    assert_eq!(result, "1|true|1|4|0|0|5|2|3|true");
}

#[test]
fn transform_factory_copies_a_matrix_and_detaches_writeback_after_clear() {
    let mut vm = new_parsed_test_vm(
        "https://svg-matrix-factory-writeback.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  const group = document.createElementNS(svg.namespaceURI, 'g');
  const list = group.transform.baseVal;
  const source = svg.createSVGMatrix();
  source.e = 3;
  const item = list.createSVGTransformFromMatrix(source);
  const matrix = item.matrix;
  source.e = 12;
  list.appendItem(item);
  const result = [matrix.e, item.matrix === matrix, group.getAttribute('transform')];
  matrix.f = 7;
  result.push(item.matrix.f, group.getAttribute('transform'));
  list.clear();
  const cleared = group.getAttribute('transform');
  matrix.f = 10;
  result.push(group.getAttribute('transform') === cleared, list.numberOfItems, item.matrix.f);
  return result.join('|');
})()
"#,
        )
        .expect("track matrix writeback from transform creation through list clearing");
    assert_eq!(
        result,
        "3|true|matrix(1 0 0 1 3 0)|7|matrix(1 0 0 1 3 7)|true|0|10"
    );
}

#[test]
fn svg_transform_sync_retains_members_and_reflects_windowless_mutations() {
    let mut vm = new_parsed_test_vm(
        "https://svg_transform_sync_consolidation.test/",
        "<!doctype html><body></body>",
    );
    assert_eq!(vm.eval(r#"(() => {
 const docs=[document,document.implementation.createHTMLDocument('detached')];
 for(const doc of docs){
  const group=doc.createElementNS('http://www.w3.org/2000/svg','g');group.setAttribute('transform','translate(1 2)');
  const animated=group.transform,base=animated.baseVal,anim=animated.animVal;
  const baseItem=base.getItem(0),animItem=anim.getItem(0);
  if(group.transform!==animated||group.transform.baseVal!==base||group.transform.animVal!==anim)throw Error('SameObject');
  if(base.getItem(0)!==baseItem||anim.getItem(0)!==animItem)throw Error('unchanged tear-off identity');
  group.setAttribute('transform','translate(3 4)');
  const refreshed=group.transform;
  if(refreshed.baseVal!==base||refreshed.animVal!==anim||base.getItem(0).matrix.e!==3||anim.getItem(0).matrix.f!==4)throw Error('attribute synchronization');
  const item=base.getItem(0);item.setTranslate(5,6);
  if(!group.getAttribute('transform').includes('5'))throw Error('windowless reflection');
  group.transform;
  if(anim.getItem(0).matrix.e!==5||anim.getItem(0).matrix.f!==6)throw Error('animated list synchronization');
  const retained=anim.getItem(0);group.transform;if(anim.getItem(0)!==retained)throw Error('animated tear-off identity');
 }
 return 'ok';
})()"#).expect("native binding regression"), "ok");
}

#[test]
fn svg_clip_path_transform_reflects_the_attribute_and_rejects_graphics_receivers() {
    let mut vm = new_storage_html_test_vm("https://svg-clip-path-transform.test/");
    let result = vm.eval(r#"
        (() => {
            const svg = name => document.createElementNS('http://www.w3.org/2000/svg', name);
            const clip = svg('clipPath');
            clip.setAttribute('transform', 'translate(3 5) scale(2)');
            const transform = clip.transform;
            if (!(transform instanceof SVGAnimatedTransformList)) return 'missing transform';
            if (transform !== clip.transform || transform.baseVal.numberOfItems !== 2) return 'identity';
            if (transform.animVal.getItem(0).matrix.f !== 5) return 'translation';
            transform.baseVal.clear();
            if (clip.getAttribute('transform')) return 'clear';
            const get = Object.getOwnPropertyDescriptor(SVGClipPathElement.prototype, 'transform').get;
            try {
                get.call(svg('g'));
                return 'accepted a graphics element';
            } catch (error) {
                if (!(error instanceof TypeError)) throw error;
            }
            return 'ok';
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}
