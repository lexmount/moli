use super::*;

#[test]
fn canvas_factories_keep_the_canvas_realm_across_borrowed_calls_and_adoption() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-factory-realms.test/",
        "<!doctype html><body></body>",
    );
    assert_eq!(vm.eval(r#"(() => {
        const assert = (ok,label) => {if (!ok) throw Error(label)};
        const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
        for (const [owner,caller] of [[window,child],[child,window]]) {
            const canvas = owner.document.createElement('canvas');
            caller.document.body.appendChild(canvas);
            const context = caller.HTMLCanvasElement.prototype.getContext.call(canvas,'2d');
            assert(Object.getPrototypeOf(context) === owner.CanvasRenderingContext2D.prototype,'context realm');
            assert(owner.HTMLCanvasElement.prototype.getContext.call(canvas,'2d') === context,'context identity');
            const created = caller.CanvasRenderingContext2D.prototype.createImageData.call(context,1,1);
            const read = caller.CanvasRenderingContext2D.prototype.getImageData.call(context,0,0,1,1);
            for (const data of [created,read]) {
                assert(Object.getPrototypeOf(data) === owner.ImageData.prototype,'ImageData realm');
                assert(Object.getPrototypeOf(data.data) === owner.Uint8ClampedArray.prototype,'pixel array realm');
                assert(data.width === 1 && data.height === 1 && data.data.length === 4,'pixel dimensions');
            }
            const metrics = caller.CanvasRenderingContext2D.prototype.measureText.call(context,'test');
            assert(Object.getPrototypeOf(metrics) === owner.TextMetrics.prototype,'TextMetrics realm');
        }
        return true;
    })()"#).unwrap(),"true");
}

#[test]
fn canvas_2d_creation_uses_native_dimensions_without_author_getters() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-factory-realms.test/",
        "<!doctype html><body></body>",
    );
    assert_eq!(
        vm.eval(
            r#"(() => {
        const canvas=document.createElement('canvas');
        canvas.setAttribute('width','4');
        canvas.setAttribute('height','3');
        const reads=[];
        for(const name of ['width','height'])Object.defineProperty(canvas,name,{get(){
            reads.push(name);
            throw Error('author '+name+' getter');
        }});
        const context=canvas.getContext('2d');
        if(!(context instanceof CanvasRenderingContext2D))throw Error('context');
        if(context.canvas!==canvas || canvas.getContext('2d')!==context)throw Error('context identity');
        context.fillStyle='red';
        context.fillRect(3,2,1,1);
        if(String(context.getImageData(3,2,1,1).data)!=='255,0,0,255')throw Error('native bitmap dimensions');
        if(String(context.getImageData(4,3,1,1).data)!=='0,0,0,0')throw Error('outside native bitmap');
        return JSON.stringify(reads);
    })()"#
        )
        .unwrap(),
        "[]"
    );
}

#[test]
fn canvas_native_dimensions_reflection() {
    let mut vm = new_storage_test_vm("https://reflected-canvas-native-dimensions-reflection.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const namespace = 'urn:custom';
  for (const [tag, attribute, property, foreignValue, nativeValue, initial, expected] of [["canvas", "width", "width", "12", "424", 300, 424], ["canvas", "height", "height", "69", "198", 150, 198]]) {
    const element = document.createElement(tag);
    if (element[property] !== initial) return false;
    element.setAttributeNS(namespace, attribute, foreignValue);
    if (element[property] !== initial || element.getAttribute(attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' observed the foreign attribute');
    }
    element.setAttributeNS(null, attribute, nativeValue);
    if (element[property] !== expected || element.getAttributeNS(namespace, attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' did not reflect the native attribute');
    }
  }
  return true;
})()
"#,
        )
        .expect("attribute reflection should evaluate");
    assert_eq!(result, "true");
}

#[test]
fn canvas_gradient_factories_use_the_context_realm_after_adoption() {
    let mut vm = new_storage_html_test_vm("https://canvas-gradient-realm.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            const frame = document.createElement('iframe');
            document.body.append(frame);
            const child = frame.contentWindow;
            for (const [owner, caller] of [[window, child], [child, window]]) {
                const canvas = owner.document.createElement('canvas');
                const ctx = canvas.getContext('2d');
                caller.document.body.append(canvas);
                const methods = caller.CanvasRenderingContext2D.prototype;
                const linear = methods.createLinearGradient.call(ctx, 0, 0, 10, 10);
                const radial = methods.createRadialGradient.call(ctx, 0, 0, 1, 0, 0, 5);
                for (const gradient of [linear, radial]) {
                    if (Object.getPrototypeOf(gradient) !== owner.CanvasGradient.prototype) {
                        return 'wrong gradient prototype';
                    }
                    gradient.addColorStop(0.5, 'red');
                }
            }
            return 'ok';
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}
