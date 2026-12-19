use std::pin::pin;
use std::rc::Rc;

use super::super::materialize::{
    ensure_intrinsic_interface_constructor, ensure_intrinsic_interface_prototype,
    materialize_interface,
};
use super::super::metadata::{InterfaceId, RealmKind, TemplateBuildProfile};
use super::super::realm_registry::{IntrinsicInterfaceRegistry, RealmInterfaceEntry};
use super::super::template_registry::ExposedInterfaceTemplateRegistry;
use super::{counting_lazy_getter, lazy_getter_calls, reset_lazy_getter_calls};
use crate::util::{
    constructor_prototype_object, get_private_value, registered_ecmascript_constructor,
    registered_ecmascript_prototype, v8str,
};

struct UnpublishedInterface<'s> {
    registry: Rc<ExposedInterfaceTemplateRegistry>,
    realm: Rc<IntrinsicInterfaceRegistry>,
    id: InterfaceId,
    name: &'static str,
    constructor: v8::Local<'s, v8::Function>,
    prototype: v8::Local<'s, v8::Object>,
}

impl UnpublishedInterface<'_> {
    fn assert_failed(&self, scope: &mut v8::PinScope<'_, '_>, cause: &str) {
        let error = materialize_interface(scope, self.id)
            .expect_err("failed materialization must return an error without panicking");
        assert!(format!("{error:#}").contains(cause), "{error:#}");
        assert!(matches!(
            &*self.realm.entry(self.id).unwrap(),
            RealmInterfaceEntry::Failed
        ));
        assert!(self.realm.constructor(scope, self.id).is_none());
        assert!(self.realm.prototype(scope, self.id).is_none());
        assert!(self.realm.public_interface(scope, self.id).is_none());
        assert!(ensure_intrinsic_interface_constructor(scope, self.name).is_err());
        assert!(ensure_intrinsic_interface_prototype(scope, self.name).is_err());
        assert_eq!(self.registry.materialization_count(self.id), 0);
        assert_eq!(lazy_getter_calls(), 0);

        assert!(crate::util::global_constructor_object(scope, self.name).is_none());
        assert!(crate::util::global_constructor_prototype(scope, self.name).is_none());
        // No intrinsic identity survives in a second registry or public lookup.
        let global = scope.get_current_context().global(scope);
        assert!(registered_ecmascript_constructor(scope, global, self.name).is_none());
        assert!(registered_ecmascript_prototype(scope, global, self.name).is_none());
        assert_eq!(
            lazy_getter_calls(),
            0,
            "failed lookups must not read public bindings"
        );
        super::super::install::capture_eager_intrinsic_interfaces(scope, global, RealmKind::Window)
            .expect_err("eager capture cannot revive a failed interface");
        assert!(matches!(
            &*self.realm.entry(self.id).unwrap(),
            RealmInterfaceEntry::Failed
        ));
    }
}

fn with_unpublished_interface(
    name: &'static str,
    test: impl for<'s, 'i> FnOnce(&mut v8::PinScope<'s, 'i>, UnpublishedInterface<'s>),
) {
    crate::ensure_v8_for_test();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let registry = ExposedInterfaceTemplateRegistry::install(
        scope,
        crate::context_bootstrap::specs::constructor_specs(),
        TemplateBuildProfile::Window,
    )
    .expect("template registry");
    let realm = IntrinsicInterfaceRegistry::initialize_for_current_context(
        scope,
        registry.len(),
        RealmKind::Window,
    )
    .expect("realm registry");
    let id = registry.id_by_name(name).expect("interface metadata");
    let constructor = registry
        .get_or_build_template(scope, id)
        .expect("interface template")
        .get_function(scope)
        .expect("interface constructor");
    let prototype =
        constructor_prototype_object(scope, constructor.into()).expect("interface prototype");
    let global = context.global(scope);
    moli_v8_util::install_web_api_intrinsic_resolver(
        scope,
        super::super::materialize::resolve_web_api_intrinsic,
    );
    assert_eq!(
        global.set_lazy_data_property(scope, v8str(scope, name).into(), counting_lazy_getter),
        Some(true)
    );
    reset_lazy_getter_calls();
    test(
        scope,
        UnpublishedInterface {
            registry,
            realm,
            id,
            name,
            constructor,
            prototype,
        },
    );
}

#[test]
fn failed_unscopables_finalization_is_terminal() {
    with_unpublished_interface("Document", |scope, interface| {
        let unscopables = interface
            .prototype
            .get(scope, v8::Symbol::get_unscopables(scope).into())
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
            .expect("template-defined unscopables object");
        assert!(!unscopables.get_prototype(scope).unwrap().is_null());
        assert_eq!(
            unscopables.set_integrity_level(scope, v8::IntegrityLevel::Frozen),
            Some(true)
        );
        interface.assert_failed(scope, "@@unscopables null prototype");
    });
}

#[test]
fn missing_unscopables_finalization_is_terminal() {
    with_unpublished_interface("DocumentFragment", |scope, interface| {
        assert_eq!(
            interface
                .prototype
                .delete(scope, v8::Symbol::get_unscopables(scope).into()),
            Some(true)
        );
        interface.assert_failed(scope, "@@unscopables object is unavailable");
    });
}

#[test]
fn failed_notification_finalization_is_terminal() {
    with_unpublished_interface("Notification", |scope, interface| {
        // Freeze after constructor inheritance is linked so the failure still
        // exercises the permission finalizer, rather than an earlier step.
        let parent = ensure_intrinsic_interface_constructor(scope, "EventTarget")
            .expect("Notification parent constructor");
        assert_eq!(
            interface.constructor.set_prototype(scope, parent.into()),
            Some(true)
        );
        assert_eq!(
            interface
                .constructor
                .set_integrity_level(scope, v8::IntegrityLevel::Frozen),
            Some(true)
        );
        interface.assert_failed(scope, "failed to define `permission` accessor");
    });
}

#[test]
fn failed_performance_observer_finalization_is_terminal() {
    with_unpublished_interface("PerformanceObserver", |scope, interface| {
        assert_eq!(
            interface
                .constructor
                .set_integrity_level(scope, v8::IntegrityLevel::Frozen),
            Some(true)
        );
        interface.assert_failed(scope, "failed to define `supportedEntryTypes` accessor");
    });
}

#[test]
fn failed_html_constructor_link_is_terminal() {
    with_unpublished_interface("HTMLDivElement", |scope, interface| {
        assert_eq!(
            interface
                .prototype
                .set_integrity_level(scope, v8::IntegrityLevel::Frozen),
            Some(true)
        );
        interface.assert_failed(scope, "intrinsic prototype constructor");
    });
}

#[test]
fn shared_binding_helpers_preserve_intrinsics_after_author_overrides() {
    with_unpublished_interface("DOMStringMap", |scope, interface| {
        let public = materialize_interface(scope, interface.id).expect("completed materialization");
        let global = scope.get_current_context().global(scope);
        let replacement = v8::Object::new(scope);
        let replacement_prototype = v8::Object::new(scope);
        assert_eq!(
            replacement.set(
                scope,
                v8str(scope, "prototype").into(),
                replacement_prototype.into(),
            ),
            Some(true)
        );
        assert_eq!(
            global.set(
                scope,
                v8str(scope, interface.name).into(),
                replacement.into()
            ),
            Some(true)
        );

        assert!(
            crate::util::global_constructor_object(scope, interface.name)
                .unwrap()
                .strict_equals(interface.constructor.into())
        );
        assert!(
            crate::util::global_constructor_prototype(scope, interface.name)
                .unwrap()
                .strict_equals(interface.prototype.into())
        );
        let instance = v8::Object::new(scope);
        moli_webapi_declare::set_required_interface_prototype(scope, instance, interface.name)
            .expect("shared declarations must use the realm intrinsic");
        assert!(
            instance
                .get_prototype(scope)
                .unwrap()
                .strict_equals(interface.prototype.into())
        );
        assert!(
            materialize_interface(scope, interface.id)
                .unwrap()
                .strict_equals(public)
        );
        assert_eq!(interface.registry.materialization_count(interface.id), 1);
        assert_eq!(
            global.delete(scope, v8str(scope, interface.name).into()),
            Some(true)
        );
        scope.get_current_context().detach_global();
        assert!(
            crate::util::global_constructor_object(scope, interface.name)
                .unwrap()
                .strict_equals(interface.constructor.into())
        );
        assert!(
            crate::util::global_constructor_prototype(scope, interface.name)
                .unwrap()
                .strict_equals(interface.prototype.into())
        );
    });
}

#[test]
fn canvas_factories_preserve_v8_template_and_native_identity_without_public_lookup() {
    use moli_webapi::{canvas_context_values as canvas, interfaces, webgl};

    macro_rules! check {
        ($name:ident, $factory:path) => {
            with_unpublished_interface(interfaces::$name::NAME, |scope, interface| {
                let object = $factory(scope).expect(interface.name);
                let template = interface
                    .registry
                    .ready_template(scope, interface.id)
                    .unwrap();
                assert!(template.has_instance(object.into()), "{}", interface.name);
                assert!(interfaces::$name::is_instance(scope, object));
                assert!(
                    object
                        .get_prototype(scope)
                        .unwrap()
                        .strict_equals(interface.prototype.into())
                );
                assert_eq!(lazy_getter_calls(), 0);
            });
        };
    }

    check!(
        CanvasRenderingContext2D,
        canvas::build_canvas_rendering_context_2d_object
    );
    check!(
        OffscreenCanvasRenderingContext2D,
        canvas::build_offscreen_canvas_rendering_context_2d_object
    );
    check!(WebGLRenderingContext, webgl::build_webgl_context_object);
    check!(WebGL2RenderingContext, webgl::build_webgl2_context_object);
    check!(
        WEBGLDebugRendererInfo,
        webgl::build_webgl_debug_renderer_info_object
    );
    check!(WEBGLLoseContext, webgl::build_webgl_lose_context_object);
    with_unpublished_interface("TextMetrics", |scope, interface| {
        let metrics = moli_webapi::text_metrics::CanvasTextMetricsDeclaration {
            width: 12.5,
            actual_bounding_box_left: -1.25,
            actual_bounding_box_right: 11.5,
            actual_bounding_box_ascent: 8.0,
            actual_bounding_box_descent: 2.0,
            font_bounding_box_ascent: 10.5,
            font_bounding_box_descent: 3.5,
            em_height_ascent: 9.0,
            em_height_descent: 3.0,
            hanging_baseline: 6.5,
            alphabetic_baseline: -1.5,
            ideographic_baseline: -4.5,
        }
        .bind(scope)
        .unwrap();
        let template = interface
            .registry
            .ready_template(scope, interface.id)
            .unwrap();
        assert!(template.has_instance(metrics.into()));
        assert!(interfaces::TextMetrics::is_instance(scope, metrics));
        let width = metrics.get(scope, v8str(scope, "width").into()).unwrap();
        assert_eq!(width.number_value(scope), Some(12.5));
        assert_eq!(interface.registry.build_count(interface.id), 1);
        assert_eq!(lazy_getter_calls(), 0);
    });
}

#[test]
fn materialized_xhr_initializes_separate_listener_registries_on_its_instances() {
    with_unpublished_interface("XMLHttpRequest", |scope, interface| {
        assert!(
            ensure_intrinsic_interface_prototype(scope, interface.name)
                .expect("event target materialization")
                .strict_equals(interface.prototype.into())
        );
        let mut registries: Vec<v8::Local<v8::Object>> = Vec::new();
        for _ in 0..2 {
            let xhr = moli_v8_util::js::pending::construct(scope, interface.constructor, &[])
                .expect("XHR instance");
            let upload = xhr
                .get(scope, v8str(scope, "upload").into())
                .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
                .expect("XHR upload");
            for target in [xhr, upload] {
                let registry = get_private_value(
                    scope,
                    target,
                    crate::context_bootstrap::SIMPLE_EVENT_TARGET_LISTENERS_SLOT,
                )
                .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
                .expect("instance listener registry");
                assert!(registry.get_prototype(scope).unwrap().is_null());
                assert!(
                    registries
                        .iter()
                        .all(|other| !registry.strict_equals((*other).into()))
                );
                registries.push(registry);
            }
        }
        for name in [
            "XMLHttpRequest",
            "XMLHttpRequestUpload",
            "XMLHttpRequestEventTarget",
        ] {
            let prototype = ensure_intrinsic_interface_prototype(scope, name).unwrap();
            assert!(
                get_private_value(
                    scope,
                    prototype,
                    crate::context_bootstrap::SIMPLE_EVENT_TARGET_LISTENERS_SLOT,
                )
                .is_none()
            );
        }
        assert!(matches!(
            &*interface.realm.entry(interface.id).unwrap(),
            RealmInterfaceEntry::Ready
        ));
        assert_eq!(lazy_getter_calls(), 0);
    });
}

#[test]
fn crypto_finalizes_its_secure_surface_before_publication() {
    assert_crypto_materialization(false);
}

#[test]
fn crypto_finalization_preserves_existing_secure_surface() {
    assert_crypto_materialization(true);
}

fn assert_crypto_materialization(already_finalized: bool) {
    with_unpublished_interface("Crypto", |scope, interface| {
        let UnpublishedInterface {
            registry,
            realm,
            id,
            constructor,
            prototype,
            ..
        } = interface;
        let global = scope.get_current_context().global(scope);
        for name in ["subtle", "randomUUID"] {
            assert!(
                prototype
                    .get_own_property_descriptor(scope, v8str(scope, name).into())
                    .expect("the raw template has no secure-context surface")
                    .is_undefined()
            );
        }
        crate::context_bootstrap::crypto::install_window_crypto_runtime_state(scope, global, true)
            .expect("secure-context Crypto state");
        if already_finalized {
            crate::context_bootstrap::crypto::finalize_crypto_realm_bindings(scope, prototype)
                .expect("the trusted pair already has a finalized secure surface");
        }
        let get_random_values = prototype
            .get(scope, v8str(scope, "getRandomValues").into())
            .expect("template-defined getRandomValues method");
        assert!(matches!(
            &*realm.entry(id).unwrap(),
            RealmInterfaceEntry::Uninitialized
        ));

        let intrinsic = ensure_intrinsic_interface_prototype(scope, "Crypto")
            .expect("materialization must finalize the secure surface");
        assert!(intrinsic.strict_equals(prototype.into()));
        assert!(matches!(
            &*realm.entry(id).unwrap(),
            RealmInterfaceEntry::Ready
        ));
        assert!(
            ensure_intrinsic_interface_constructor(scope, "Crypto")
                .expect("trusted Crypto constructor")
                .strict_equals(constructor.into())
        );
        assert!(
            prototype
                .get(scope, v8str(scope, "getRandomValues").into())
                .expect("retained template method")
                .strict_equals(get_random_values)
        );
        let subtle_descriptor = prototype
            .get_own_property_descriptor(scope, v8str(scope, "subtle").into())
            .expect("secure-context subtle descriptor")
            .to_object(scope)
            .expect("subtle descriptor object");
        let subtle_getter = subtle_descriptor
            .get(scope, v8str(scope, "get").into())
            .expect("subtle getter");
        assert!(subtle_getter.is_function());
        assert!(
            subtle_descriptor
                .get(scope, v8str(scope, "set").into())
                .expect("subtle setter field")
                .is_undefined()
        );
        let uuid_descriptor = prototype
            .get_own_property_descriptor(scope, v8str(scope, "randomUUID").into())
            .expect("secure-context randomUUID descriptor")
            .to_object(scope)
            .expect("randomUUID descriptor object");
        let random_uuid = uuid_descriptor
            .get(scope, v8str(scope, "value").into())
            .expect("randomUUID method");
        assert!(random_uuid.is_function());
        for descriptor in [subtle_descriptor, uuid_descriptor] {
            for name in ["enumerable", "configurable"] {
                assert!(
                    descriptor
                        .get(scope, v8str(scope, name).into())
                        .expect("Crypto descriptor attribute")
                        .is_true()
                );
            }
        }
        assert!(
            uuid_descriptor
                .get(scope, v8str(scope, "writable").into())
                .expect("randomUUID writable attribute")
                .is_true()
        );

        assert!(
            materialize_interface(scope, id)
                .expect("repeated Crypto materialization")
                .strict_equals(constructor.into())
        );
        assert!(
            ensure_intrinsic_interface_prototype(scope, "Crypto")
                .expect("repeated Crypto prototype lookup")
                .strict_equals(prototype.into())
        );
        let repeated_subtle_descriptor = prototype
            .get_own_property_descriptor(scope, v8str(scope, "subtle").into())
            .expect("retained subtle descriptor")
            .to_object(scope)
            .expect("subtle descriptor object");
        assert!(
            repeated_subtle_descriptor
                .get(scope, v8str(scope, "get").into())
                .expect("retained subtle getter")
                .strict_equals(subtle_getter)
        );
        assert!(
            prototype
                .get(scope, v8str(scope, "randomUUID").into())
                .expect("retained randomUUID method")
                .strict_equals(random_uuid)
        );
        assert_eq!(registry.build_count(id), 1);
        assert_eq!(registry.materialization_count(id), 1);
        assert_eq!(lazy_getter_calls(), 0);
    });
}

#[test]
fn native_exception_uses_the_realm_registry_before_eager_capture() {
    crate::ensure_v8_for_test();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let registry = ExposedInterfaceTemplateRegistry::install(
        scope,
        crate::context_bootstrap::specs::constructor_specs(),
        TemplateBuildProfile::Window,
    )
    .expect("template registry");
    super::super::install::initialize_realm_interface_registry(scope, RealmKind::Window)
        .expect("realm registry");
    let global = context.global(scope);
    assert_eq!(
        global.set_lazy_data_property(
            scope,
            v8str(scope, "DOMException").into(),
            counting_lazy_getter
        ),
        Some(true)
    );
    reset_lazy_getter_calls();
    let error =
        crate::context_bootstrap::build_dom_exception_object(scope, "native", "SyntaxError");
    let prototype = ensure_intrinsic_interface_prototype(scope, "DOMException").unwrap();
    assert!(
        error
            .get_prototype(scope)
            .unwrap()
            .strict_equals(prototype.into())
    );
    assert!(crate::web_api_interfaces::DOMException::is_instance(
        scope, error
    ));
    assert_eq!(
        lazy_getter_calls(),
        0,
        "native exceptions must not read the public binding during bootstrap"
    );
    let id = registry.id_by_name("DOMException").unwrap();
    assert_eq!(registry.materialization_count(id), 1);
}

#[test]
fn response_declarations_and_descriptor_use_the_same_unpublished_template() {
    use moli_webapi::fetch_response::{FetchResponseHeadDeclaration, RESPONSE_STATUS_SLOT};
    use moli_webapi::interfaces::Response;

    with_unpublished_interface(Response::NAME, |scope, interface| {
        let response = FetchResponseHeadDeclaration::new(204.0, true)
            .bind(scope)
            .unwrap();
        let shell = Response::DESCRIPTOR.new_instance(scope).unwrap();
        assert_ne!(response, shell);
        let template = interface
            .registry
            .ready_template(scope, interface.id)
            .unwrap();
        for object in [response, shell] {
            assert!(template.has_instance(object.into()));
            assert!(Response::is_instance(scope, object));
            assert!(
                object
                    .get_prototype(scope)
                    .unwrap()
                    .strict_equals(interface.prototype.into())
            );
        }
        assert_eq!(
            get_private_value(scope, response, RESPONSE_STATUS_SLOT)
                .unwrap()
                .number_value(scope),
            Some(204.0)
        );
        assert_eq!(lazy_getter_calls(), 0);
    });
}

#[test]
fn shared_performance_fields_use_the_concrete_entry_template() {
    use moli_webapi::interfaces::{PerformanceEntry, PerformanceMark};
    use moli_webapi::performance::{PerformanceEntryName, entries};

    with_unpublished_interface(PerformanceMark::NAME, |scope, interface| {
        let owner = v8::Object::new(scope);
        let mark = entries::create_performance_entry(
            scope,
            owner,
            "mark",
            PerformanceEntryName::from("ready"),
            7.0,
            0.0,
            None,
        );
        let template = interface
            .registry
            .ready_template(scope, interface.id)
            .unwrap();
        assert!(template.has_instance(mark.into()));
        assert!(PerformanceMark::is_instance(scope, mark));
        assert!(PerformanceEntry::is_instance(scope, mark));
        assert_eq!(lazy_getter_calls(), 0);
    });
}
