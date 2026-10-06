use super::*;

#[test]
fn svg_cors_attributes_reflect_native_utf16_and_validate_receivers() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-cors-attributes.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_cors_attributes.js")).unwrap();
    assert_eq!(vm.eval("__svgCorsResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__svgCorsResults.total").unwrap(), "1824");
    assert_eq!(
        vm.eval("JSON.stringify(__svgCorsResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]",
    );
}

#[test]
fn svg_cors_attributes_preserve_owner_realms_for_borrowed_accessors() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-cors-proxies.test/");
    vm.eval(
        r#"
        document.body.innerHTML = '<iframe></iframe>';
        globalThis.child = document.querySelector('iframe').contentWindow;
        const doc = child.document.implementation.createHTMLDocument('');
        for (const tag of ['image','script','feImage']) {
            globalThis[tag] = doc.createElementNS('http://www.w3.org/2000/svg',tag);
        }
    "#,
    )
    .unwrap();
    assert_eq!(vm.eval(r#"(() => {
        const first = Object.getOwnPropertyDescriptor(SVGFEImageElement.prototype,'crossOrigin').get.call(feImage);
        if (Object.getPrototypeOf(first) !== child.SVGAnimatedString.prototype || first !== feImage.crossOrigin) throw Error('first access owner realm');
        first.baseVal='USE-CREDENTIALS';
        if (feImage.getAttribute('crossorigin') !== 'USE-CREDENTIALS' || first.baseVal !== 'use-credentials') throw Error('animated writeback');
        for (const realm of [window,child]) {
            for (const [tag,iface] of [['image','SVGImageElement'],['script','SVGScriptElement']]) {
                const descriptor=Object.getOwnPropertyDescriptor(realm[iface].prototype,'crossOrigin');
                let conversions=0;
                descriptor.set.call(globalThis[tag],{toString(){conversions++;return '\ud800';}});
                if (conversions!==1 || globalThis[tag].getAttribute('crossorigin')!=='\ud800' || descriptor.get.call(globalThis[tag])!=='anonymous') throw Error('native UTF16 writeback');
                const author=new Proxy(globalThis[tag],{get(){throw 42;},getPrototypeOf(){throw 42;}});
                let error;
                try {descriptor.set.call(author,{toString(){conversions++;return 'anonymous';}});} catch(caught) {error=caught;}
                if (!error || Object.getPrototypeOf(error)!==realm.TypeError.prototype || conversions!==1) throw Error('author proxy brand');
            }
            const get=Object.getOwnPropertyDescriptor(realm.SVGFEImageElement.prototype,'crossOrigin').get;
            if (get.call(feImage)!==first) throw Error('native animated identity');
        }
        return true;
    })()"#).unwrap(), "true");
}
