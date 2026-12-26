use super::*;
use moli_v8_util::{WebApiIntrinsicKind, WebApiIntrinsicLookup};

// Supply real API wrappers without installing a document or full renderer.
fn new_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _: &str,
    kind: WebApiIntrinsicKind,
) -> WebApiIntrinsicLookup<'s> {
    assert!(matches!(kind, WebApiIntrinsicKind::Instance));
    let template = v8::ObjectTemplate::new(scope);
    template.set_internal_field_count(2);
    WebApiIntrinsicLookup::Managed(template.new_instance(scope))
}

#[test]
fn native_values_follow_their_exact_wrappers_through_gc_and_teardown() {
    moli_v8_test_util::ensure_v8();
    for collect in [true, false] {
        let color = Arc::new(OpaqueValue::text("red".into()));
        let image = Arc::new(style::typed_om::ImageValue::Specified(
            style::values::specified::Image::None,
        ));
        {
            let mut isolate = v8::Isolate::new(Default::default());
            let roots = {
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
                [v8::Global::new(scope, style), v8::Global::new(scope, layer)]
            };
            isolate.low_memory_notification();
            assert!(!color.is_unique() && !image.is_unique());
            drop(roots);
            if collect {
                isolate.low_memory_notification();
                assert!(
                    color.is_unique() && image.is_unique(),
                    "GC releases the values"
                );
            }
        }
        assert!(
            color.is_unique() && image.is_unique(),
            "isolate teardown releases the values"
        );
    }
}
