use super::*;

#[test]
fn svg_anchor_components_read_live_href_and_update_xlink_when_present() {
    let mut vm = new_storage_html_test_vm("https://svg-anchor-components.test/");
    let result = vm.eval(r##"
        (() => {
            const xlink = 'http://www.w3.org/1999/xlink';
            const anchor = document.createElementNS('http://www.w3.org/2000/svg','a');
            const animated = anchor.href;
            anchor.setAttributeNS(xlink, 'xlink:href','https://one.test:81/sub?a=1#h');
            if (anchor.host !== 'one.test:81' || anchor.pathname !== '/sub') return 'XLink';
            anchor.search = '?two=2';
            if (anchor.hasAttribute('href') || anchor.getAttributeNS(xlink,'href') !== 'https://one.test:81/sub?two=2#h') return 'write';
            anchor.setAttribute('href','https://two.test/new');
            anchor.hash = '#changed';
            if (anchor.hostname !== 'two.test' || anchor.hash !== '') return 'precedence';
            if (anchor.getAttributeNS(xlink,'href') !== 'https://two.test/new#changed') return 'both';
            anchor.removeAttributeNS(xlink,'href');
            anchor.pathname = {toString() { anchor.setAttribute('href','https://three.test/old'); return '/a b'; }};
            return anchor.href === animated && anchor.getAttribute('href') === 'https://three.test/a%20b' ? 'ok' : 'conversion';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn svg_root_factories_validate_native_receivers_in_main_and_child_realms() {
    let mut vm = new_parsed_test_vm(
        "https://svg-root-receivers.test/",
        "<!doctype html><html><body><iframe></iframe></body></html>",
    );
    assert_eq!(vm.eval(r#"(() => {
      const ns = 'http://www.w3.org/2000/svg';
      const child = document.querySelector('iframe').contentWindow;
      const check = (ok, label) => { if (!ok) throw Error(label); };
      const error = f => { try { f(); } catch (e) { return e; } };
      for (const realm of [window, child]) {
        for (const doc of [realm.document, realm.document.implementation.createHTMLDocument('')]) {
          const svg = doc.createElementNS(ns, 'svg');
          const matrix = svg.createSVGMatrix();
          check(matrix instanceof realm.SVGMatrix && matrix.a === 1 && matrix.d === 1, 'genuine matrix factory');
          const transform = svg.createSVGTransform();
          check(transform instanceof realm.SVGTransform && transform.matrix.a === 1, 'genuine transform factory');
          matrix.a = 2;
          matrix.e = 5;
          const fromMatrix = svg.createSVGTransformFromMatrix(matrix);
          check(fromMatrix instanceof realm.SVGTransform && fromMatrix.matrix.a === 2 && fromMatrix.matrix.e === 5, 'matrix conversion');
          matrix.a = 4;
          check(fromMatrix.matrix.a === 2, 'matrix conversion returns independent state');
          let traps = 0;
          const handler = {get() { traps++; throw Error('receiver trap'); }, getPrototypeOf() { traps++; throw Error('prototype trap'); }};
          const revoked = realm.Proxy.revocable(svg, handler);
          revoked.revoke();
          const receivers = [{}, Object.create(svg), new realm.Proxy(svg, handler), revoked.proxy, doc, doc.createElementNS(ns, 'rect')];
          for (const method of ['createSVGMatrix', 'createSVGTransform', 'createSVGTransformFromMatrix', 'createSVGRect', 'deselectAll']) {
            const fn = realm.SVGSVGElement.prototype[method];
            for (const receiver of receivers) {
              check(error(() => fn.call(receiver, matrix)) instanceof realm.TypeError, method + ' invalid receiver');
            }
          }
          check(traps === 0, 'receiver branding does not invoke author Proxy traps');
        }
      }
      const otherSvg = child.document.createElementNS(ns, 'svg');
      check(SVGSVGElement.prototype.createSVGMatrix.call(otherSvg) instanceof SVGMatrix, 'cross-realm genuine root');
      check(SVGSVGElement.prototype.createSVGTransform.call(otherSvg) instanceof SVGTransform, 'callee-realm transform');
      return true;
    })()"#).unwrap(), "true");
}

#[test]
fn svg_get_element_by_id_excludes_the_receiver_and_follows_tree_order() {
    let mut vm = new_storage_html_test_vm("https://svg-descendant-id.test/");
    let result = vm.eval(r##"
        (() => {
            const svg = tag => document.createElementNS('http://www.w3.org/2000/svg', tag);
            const root = svg('svg');
            const outside = document.body.appendChild(svg('svg'));
            const group = root.appendChild(svg('g'));
            const a = group.appendChild(svg('rect'));
            const b = root.appendChild(svg('circle'));
            root.id = outside.id = a.id = b.id = 'shared';
            if (root.getElementById('shared') !== a) return 'detached';
            document.body.append(root);
            if (root.getElementById('shared') !== a) return 'outside or self';
            if (root.getElementById({toString() {root.prepend(b);return 'shared';}}) !== b) return 'order';
            root.replaceChildren();
            if (root.getElementById('shared') !== null) return 'receiver';
            root.append(a);
            a.id = '';
            if (root.getElementById('') !== null) return 'empty';
            try {root.getElementById();return 'missing';}catch (e) {if (!(e instanceof TypeError)) return e.name;}
            try {root.getElementById.call(group,'a');return 'receiver';}catch(e){if (!(e instanceof TypeError)) return e.name;}
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}
