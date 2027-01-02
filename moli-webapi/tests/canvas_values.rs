mod support;
use moli_v8_test_util::ensure_v8;
use moli_webapi::{canvas_gradient, image_bitmap, interfaces, text_metrics, webgl};
use std::pin::pin;
use support::{eval, finish_template, illegal_constructor, install_errors, publish};
fn with_canvas_values(test: impl FnOnce(&mut v8::PinScope<'_, '_>)) {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    install_errors(scope);
    for interface in [
        interfaces::WebGLRenderingContext::DESCRIPTOR,
        interfaces::WebGL2RenderingContext::DESCRIPTOR,
        interfaces::WEBGLDebugRendererInfo::DESCRIPTOR,
        interfaces::WEBGLLoseContext::DESCRIPTOR,
        interfaces::WebGLShaderPrecisionFormat::DESCRIPTOR,
        interfaces::ImageBitmap::DESCRIPTOR,
        interfaces::TextMetrics::DESCRIPTOR,
        interfaces::CanvasGradient::DESCRIPTOR,
    ] {
        let template = v8::FunctionTemplate::new(scope, illegal_constructor);
        webgl::install_template_bindings(scope, template, interface.name());
        match interface.name() {
            "ImageBitmap" => image_bitmap::install_image_bitmap_template_bindings(scope, template),
            "TextMetrics" => text_metrics::install_text_metrics_template_bindings(scope, template),
            "CanvasGradient" => canvas_gradient::install(scope, template),
            _ => {}
        }
        finish_template(scope, interface, template);
    }
    test(scope);
}
#[test]
fn standalone_webgl_state_uses_supplied_dimensions_and_protected_native_factories() {
    with_canvas_values(|scope| {
        let gl = webgl::build_webgl_context_object(scope).unwrap();
        webgl::initialize_viewport(scope, Some((20000, 42)), gl);
        publish(scope, "gl", gl);
        eval(
            scope,
            r#"
        if([...gl.getParameter(0x0BA2)].join()!=='0,0,8192,42') throw 'initial viewport';
        gl.viewport(2,3,4,5); const viewport=gl.getParameter(0x0BA2);viewport[2]=99;
        if([...gl.getParameter(0x0BA2)].join()!=='2,3,4,5') throw 'snapshot';
        gl.viewport(0,0,-1,1);if(gl.getError()!==0x0501 || gl.getError()!==0) throw 'error state';
        const nativeExtension=WEBGL_debug_renderer_info;
        globalThis.WEBGL_debug_renderer_info=function(){throw 'author extension'};
        const extension=gl.getExtension('WEBGL_debug_renderer_info');
        for (const key of ['UNMASKED_VENDOR_WEBGL','UNMASKED_RENDERER_WEBGL']) {
            const d = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(extension), key);
            if (Object.hasOwn(extension,key) || !d.enumerable || d.writable || d.configurable) throw key;
        }
        if(!(extension instanceof nativeExtension) || extension.UNMASKED_VENDOR_WEBGL!==0x9245) throw 'extension';
        const precision=gl.getShaderPrecisionFormat(0,0);if(precision.precision!==23 || precision.rangeMin!==127) throw 'precision';
        const buffer=gl.createBuffer();if(Object.prototype.toString.call(buffer)!=='[object WebGLBuffer]') throw 'resource brand';
        "#,
        );
        let gl2 = webgl::build_webgl2_context_object(scope).unwrap();
        publish(scope, "gl2", gl2);
        eval(
            scope,
            "if(gl2.drawingBufferColorSpace!=='srgb') throw 'default color'; gl2.drawingBufferColorSpace='display-p3';if(gl2.drawingBufferColorSpace!=='display-p3') throw 'color state';",
        );
    });
}
#[test]
fn standalone_bitmap_metrics_and_gradient_bindings_need_no_pixel_host() {
    with_canvas_values(|scope| {
        let bitmap = image_bitmap::build_image_bitmap_object(scope, 3, 4).unwrap();
        publish(scope, "bitmap", bitmap);
        let metrics = text_metrics::CanvasTextMetricsDeclaration {
            width: 12.5,
            actual_bounding_box_ascent: 8.0,
            actual_bounding_box_descent: 2.0,
        }
        .bind(scope)
        .unwrap();
        publish(scope, "metrics", metrics);
        let gradient = canvas_gradient::build(scope);
        publish(scope, "gradient", gradient);
        eval(
            scope,
            "if(bitmap.width!==3 || bitmap.height!==4 || metrics.width!==12.5 || metrics.actualBoundingBoxAscent!==8 || metrics.actualBoundingBoxDescent!==2) throw 'value'; bitmap.close();bitmap.close();if(bitmap.width!==0 || bitmap.height!==0) throw 'close'; gradient.addColorStop(0.5,'red'); try{gradient.addColorStop(2,'red');throw 'offset accepted'}catch(e){if(e.name!=='IndexSizeError')throw e;}",
        );
    });
}

#[test]
fn native_text_metrics_use_all_three_fields_for_measurements() {
    ensure_v8();
    for signed in [false, true] {
        let mut isolate = v8::Isolate::new(Default::default());
        v8::scope!(let scope, &mut isolate);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        interfaces::CATALOG.install(scope, []).unwrap();
        let interface = interfaces::TextMetrics::DESCRIPTOR;
        let owner = interface.illegal_constructor_template(scope);
        moli_webapi_declare::register_web_api_constructor(
            scope,
            interface,
            moli_webapi_declare::WebApiConstructor::Canonical(owner),
        )
        .unwrap();
        if signed {
            moli_webapi_declare::enable_web_api_signatures(scope);
        }
        text_metrics::install_text_metrics_template_bindings(scope, owner);
        finish_template(scope, interface, owner);
        let template = owner.instance_template(scope);
        assert_eq!(template.internal_field_count(), 3);
        let snapshot = template.new_instance(scope).unwrap();
        for (index, value) in [0.0, -0.0, 1.5].into_iter().enumerate() {
            assert!(snapshot.set_internal_field(index, v8::Number::new(scope, value).into()));
        }
        interface.initialize(scope, snapshot).unwrap();
        let private = template.new_instance(scope).unwrap();
        text_metrics::CanvasTextMetricsDeclaration {
            width: 4.5,
            actual_bounding_box_ascent: 2.5,
            actual_bounding_box_descent: 1.0,
        }
        .initialize(scope, private)
        .unwrap();
        publish(scope, "metrics", snapshot);
        publish(scope, "fallback", private);
        eval(
            scope,
            r#"
            const proto = TextMetrics.prototype;
            Object.setPrototypeOf(metrics, null);
            for (const [key, expected, stored] of [
                ['width', 0, 4.5],
                ['actualBoundingBoxAscent', -0, 2.5],
                ['actualBoundingBoxDescent', 1.5, 1],
            ]) {
                const get = Object.getOwnPropertyDescriptor(proto, key).get;
                if (!Object.is(get.call(metrics), expected) || get.call(fallback) !== stored)
                    throw 'measurement ' + key;
                for (const bad of [Object.create(proto), new Proxy(metrics, {})]) {
                    try { get.call(bad); throw 'accepted ' + key; }
                    catch (e) { if (!(e instanceof TypeError)) throw e; }
                }
            }
        "#,
        );
    }
}

#[test]
fn text_metrics_snapshot_getters_preserve_receiver_checks_and_slots() {
    ensure_v8();
    for signed in [false, true] {
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);

        let interface = interfaces::TextMetrics::DESCRIPTOR;
        let owner = interface.illegal_constructor_template(scope);
        moli_webapi_declare::register_web_api_constructor(scope, interface, owner).unwrap();
        if signed {
            moli_webapi_declare::enable_web_api_signatures(scope);
        }
        text_metrics::install_text_metrics_template_bindings(scope, owner);
        finish_template(scope, interface, owner);
        let template = owner.instance_template(scope);
        let snapshot = template.new_instance(scope).unwrap();
        let pending = template.new_instance(scope).unwrap();
        let legacy = template.new_instance(scope).unwrap();
        for object in [snapshot, pending] {
            for (index, number) in [7.5, 3.0, -0.0].into_iter().enumerate() {
                assert!(
                    object.set_internal_field(index + 1, v8::Number::new(scope, number).into())
                );
            }
        }
        interface.initialize(scope, snapshot).unwrap();
        text_metrics::CanvasTextMetricsDeclaration {
            width: 11.5,
            actual_bounding_box_ascent: 5.0,
            actual_bounding_box_descent: 1.0,
        }
        .initialize(scope, legacy)
        .unwrap();
        publish(scope, "snapshot", snapshot);
        publish(scope, "pending", pending);
        publish(scope, "legacy", legacy);
        let handler = v8::Object::new(scope);
        let proxy = v8::Proxy::new(scope, snapshot, handler).unwrap();
        publish(scope, "hostProxy", proxy.into());
        eval(
            scope,
            r#"
            const proto = TextMetrics.prototype;
            Object.setPrototypeOf(snapshot, null);
            for (const [key, direct, fallback] of [
                ['width', 7.5, 11.5],
                ['actualBoundingBoxAscent', 3, 5],
                ['actualBoundingBoxDescent', -0, 1],
            ]) {
                const d = Object.getOwnPropertyDescriptor(proto, key);
                const get = d.get;
                if (!d.configurable || !d.enumerable || d.set || get.name !== 'get ' + key || get.length)
                    throw 'descriptor ' + key;
                if (!Object.is(get.call(snapshot), direct) || get.call(legacy) !== fallback)
                    throw 'value ' + key;
                for (const bad of [pending, Object.create(proto), hostProxy, new Proxy(snapshot, {})]) {
                    try { get.call(bad); throw 'accepted ' + key; }
                    catch (e) { if (!(e instanceof TypeError)) throw e; }
                }
            }
        "#,
        );
        moli_v8_util::js::install_termination_check(context, |_| true);
        eval(
            scope,
            "if (proto.__lookupGetter__('width').call(snapshot) !== undefined) throw 'stopped';",
        );
        moli_v8_util::js::install_termination_check(context, |_| false);
        eval(
            scope,
            "if (proto.__lookupGetter__('width').call(snapshot) !== 7.5) throw 'resumed';",
        );
    }
}
