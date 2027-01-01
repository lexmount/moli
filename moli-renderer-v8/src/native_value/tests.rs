use super::*;
use moli_v8_util::{WebApiIntrinsicKind, WebApiIntrinsicLookup};

// Supply real API wrappers without installing a document or full renderer.
fn new_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _: &str,
    kind: WebApiIntrinsicKind,
) -> WebApiIntrinsicLookup<'s> {
    assert!(matches!(kind, WebApiIntrinsicKind::Instance));
    let template = moli_webapi_declare::web_api_object_template(scope, 2);
    WebApiIntrinsicLookup::Managed(template.new_instance(scope))
}

#[test]
fn native_values_follow_their_exact_wrappers_through_gc_and_teardown() {
    fn assert_thread_safe<T: Send + Sync>() {}
    assert_thread_safe::<NativeValue>();
    assert_thread_safe::<BoundStyle>();
    moli_v8_test_util::ensure_v8();
    for collect in [true, false] {
        let color = Arc::new(OpaqueValue::text("red".into()));
        let image = Arc::new(style::typed_om::ImageValue::Specified(
            style::values::specified::Image::None,
        ));
        let parsed;
        let materialized;
        let expression = {
            let mut isolate = v8::Isolate::new(Default::default());
            let (roots, expression) = {
                v8::scope!(let scope, &mut isolate);
                let context = v8::Context::new(scope, Default::default());
                let scope = &mut v8::ContextScope::new(scope, context);
                moli_v8_util::install_web_api_intrinsic_resolver(scope, new_wrapper);
                let style = StyleSnapshot::Opaque {
                    property: "color".into(),
                    value: color.clone(),
                }
                .bind(scope)
                .unwrap();
                let layer = StyleSnapshot::Image(image.clone()).bind(scope).unwrap();
                let base = WebApiInstance::from_object(scope, style).unwrap();
                let derived = WebApiInstance::from_object(scope, layer).unwrap();
                assert!(derived.implements(scope, api::CSSStyleValue::DESCRIPTOR));
                StyleSnapshot::with(scope, base, |v| {
                    let StyleSnapshot::Opaque { property, value } = v else {
                        panic!("expected a property value")
                    };
                    assert_eq!(&**property, "color");
                    assert!(Arc::ptr_eq(value, &color));
                })
                .unwrap();
                StyleSnapshot::with(scope, derived, |v| {
                    let StyleSnapshot::Image(value) = v else {
                        panic!("expected an image")
                    };
                    assert!(Arc::ptr_eq(value, &image));
                })
                .unwrap();
                for _ in 0..2 {
                    StyleSnapshot::with_text(scope, base, |text| assert_eq!(text, Some("red")))
                        .unwrap();
                }
                // Rust can refine a base brand. That cannot change its payload.
                api::CSSImageValue::DESCRIPTOR
                    .initialize(scope, style)
                    .unwrap();
                let refined = WebApiInstance::from_object(scope, style).unwrap();
                assert!(StyleSnapshot::with(scope, refined, |_| ()).is_none());
                assert!(StyleSnapshot::with(scope, base, |_| ()).is_none());
                assert!(StyleSnapshot::with_text(scope, refined, |_| ()).is_none());
                assert!(StyleSnapshot::with_text(scope, base, |_| ()).is_none());

                let source = || {
                    TypedColor::Rgb(std::array::from_fn(|_| {
                        style::moli_declaration_block::ColorChannel::None
                    }))
                };
                let rgb = new_parsed_color(scope, &api::CSSRGB::DESCRIPTOR, source()).unwrap();
                let rgb_instance = WebApiInstance::from_object(scope, rgb).unwrap();
                parsed = parsed_color(scope, rgb_instance).unwrap();
                assert!(StyleSnapshot::with(scope, rgb_instance, |_| ()).is_none());
                assert!(parsed_color(scope, derived).is_none());

                let observed = new_parsed_color(scope, &api::CSSRGB::DESCRIPTOR, source()).unwrap();
                let live = WebApiInstance::from_object(scope, observed).unwrap();
                materialized = parsed_color(scope, live).unwrap();
                assert_eq!(
                    materialize_parsed_color(scope, live, |_, _| None::<((), bool)>),
                    None
                );
                materialize_parsed_color(scope, live, |_, _| Some(((), false))).unwrap();
                assert!(parsed_color(scope, live).is_some());
                materialize_parsed_color(scope, live, |_, value| {
                    assert!(
                        std::ptr::eq(value, &*materialized),
                        "retry sees the same source"
                    );
                    Some(((), true))
                })
                .unwrap();
                assert!(parsed_color(scope, live).is_none());
                assert!(parsed_color(scope, rgb_instance).is_some());

                let compiled = new_xpath_expression(scope, Expression::ContextItem).unwrap();
                let instance = WebApiInstance::from_object(scope, compiled).unwrap();
                assert!(StyleSnapshot::with(scope, instance, |_| ()).is_none());
                assert!(xpath_expression(scope, derived).is_none());
                let expression = xpath_expression(scope, instance).unwrap();
                (
                    [style, layer, rgb, observed, compiled]
                        .map(|object| v8::Global::new(scope, object)),
                    sync::Arc::downgrade(&expression),
                )
            };
            isolate.low_memory_notification();
            assert!(!color.is_unique() && !image.is_unique() && !parsed.is_unique());
            assert!(
                materialized.is_unique(),
                "a live JS wrapper released its native color"
            );
            assert!(matches!(&*materialized, TypedColor::Rgb(_)));
            assert!(expression.upgrade().is_some(), "live wrapper retains AST");
            drop(roots);
            if collect {
                isolate.low_memory_notification();
                assert!(
                    color.is_unique() && image.is_unique() && parsed.is_unique(),
                    "GC releases the values"
                );
                assert!(expression.upgrade().is_none(), "GC releases AST");
            }
            expression
        };
        assert!(
            expression.upgrade().is_none(),
            "isolate teardown releases AST"
        );
        assert!(
            color.is_unique() && image.is_unique() && parsed.is_unique(),
            "isolate teardown releases the values"
        );
    }
}
