use crate::web_api_interfaces;
use std::cell::Cell;
use std::pin::pin;

use crate::context_bootstrap::specs::{ConstructorKind, ConstructorSpec};
use crate::util::v8str;
use moli_v8_util::{WebApiIntrinsicKind, WebApiIntrinsicLookup};

mod finalization;
mod url_exposure;

thread_local! {
    static LAZY_GETTER_CALLS: Cell<u32> = const { Cell::new(0) };
}

fn reset_lazy_getter_calls() {
    LAZY_GETTER_CALLS.set(0);
}

fn lazy_getter_calls() -> u32 {
    LAZY_GETTER_CALLS.get()
}

fn counting_lazy_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _name: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let count = LAZY_GETTER_CALLS.get().saturating_add(1);
    LAZY_GETTER_CALLS.set(count);
    let data = args.data();
    if data.is_undefined() {
        rv.set(v8::Integer::new_from_unsigned(scope, count).into());
    } else {
        rv.set(data);
    }
}

#[test]
fn object_lazy_data_property_materializes_once_into_a_data_descriptor() {
    crate::ensure_v8_for_test();
    reset_lazy_getter_calls();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let object = v8::Object::new(scope);
    let sentinel = v8::Object::new(scope);
    let name = v8str(scope, "lazy");

    assert_eq!(
        object.set_lazy_data_property_with_configuration(
            scope,
            name.into(),
            v8::LazyDataPropertyConfiguration::new(counting_lazy_getter)
                .data(sentinel.into())
                .property_attribute(v8::PropertyAttribute::DONT_ENUM),
        ),
        Some(true)
    );
    assert_eq!(lazy_getter_calls(), 0);

    let first = object.get(scope, name.into()).expect("first lazy read");
    let second = object.get(scope, name.into()).expect("second lazy read");
    assert!(first.strict_equals(sentinel.into()));
    assert!(second.strict_equals(sentinel.into()));
    assert_eq!(lazy_getter_calls(), 1);

    let descriptor = object
        .get_own_property_descriptor(scope, name.into())
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .expect("materialized data descriptor");
    assert!(
        descriptor
            .get(scope, v8str(scope, "value").into())
            .is_some_and(|value| value.strict_equals(sentinel.into()))
    );
    assert!(
        descriptor
            .get(scope, v8str(scope, "get").into())
            .expect("descriptor getter field")
            .is_undefined()
    );
    assert!(
        descriptor
            .get(scope, v8str(scope, "writable").into())
            .expect("descriptor writable field")
            .boolean_value(scope)
    );
    assert!(
        !descriptor
            .get(scope, v8str(scope, "enumerable").into())
            .expect("descriptor enumerable field")
            .boolean_value(scope)
    );
    assert!(
        descriptor
            .get(scope, v8str(scope, "configurable").into())
            .expect("descriptor configurable field")
            .boolean_value(scope)
    );
}

#[test]
fn object_lazy_data_property_assignment_before_read_skips_the_getter() {
    crate::ensure_v8_for_test();
    reset_lazy_getter_calls();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let object = v8::Object::new(scope);
    let name = v8str(scope, "lazy");

    assert_eq!(
        object.set_lazy_data_property(scope, name.into(), counting_lazy_getter),
        Some(true)
    );
    let replacement = v8::Integer::new(scope, -17);
    assert_eq!(
        object.set(scope, name.into(), replacement.into()),
        Some(true)
    );
    assert_eq!(
        object
            .get(scope, name.into())
            .and_then(|value| value.int32_value(scope)),
        Some(-17)
    );
    assert_eq!(lazy_getter_calls(), 0);
}

#[test]
fn object_lazy_data_property_deletion_before_read_skips_the_getter() {
    crate::ensure_v8_for_test();
    reset_lazy_getter_calls();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let object = v8::Object::new(scope);
    let name = v8str(scope, "lazy");

    assert_eq!(
        object.set_lazy_data_property(scope, name.into(), counting_lazy_getter),
        Some(true)
    );
    assert_eq!(object.delete(scope, name.into()), Some(true));
    assert_eq!(object.has_own_property(scope, name.into()), Some(false));
    assert_eq!(lazy_getter_calls(), 0);
}

#[test]
fn insecure_window_filter_rejects_a_failed_member_deletion() {
    crate::ensure_v8_for_test();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let specs = &[ConstructorSpec {
        interface: web_api_interfaces::StorageManager::DESCRIPTOR,
        kind: ConstructorKind::StorageManager,
    }];
    super::template_registry::ExposedInterfaceTemplateRegistry::install(
        scope,
        specs,
        super::metadata::TemplateBuildProfile::Window,
    )
    .expect("interface registry should install");
    for (property, message) in [
        (
            "StorageManager",
            "failed to remove unexposed window interface `StorageManager`",
        ),
        (
            "ondevicemotion",
            "failed to remove secure Window event handler `ondevicemotion`",
        ),
        (
            "onpointerrawupdate",
            "failed to remove secure Window event handler `onpointerrawupdate`",
        ),
    ] {
        let global = v8::Object::new(scope);
        let name = v8str(scope, property);
        assert_eq!(
            global.define_own_property(
                scope,
                name.into(),
                v8::Integer::new(scope, 1).into(),
                v8::PropertyAttribute::DONT_DELETE,
            ),
            Some(true)
        );

        let error = super::install::filter_window_exposed_interfaces(scope, global, false)
            .expect_err("failed secure-context filtering must abort bootstrap");

        assert_eq!(error.to_string(), message);
        assert_eq!(global.has_own_property(scope, name.into()), Some(true));
    }
}

#[test]
fn object_template_lazy_property_materializes_once_per_instance() {
    crate::ensure_v8_for_test();
    reset_lazy_getter_calls();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let template = v8::ObjectTemplate::new(scope);
    let name = v8str(scope, "lazy");
    template.set_lazy_data_property(
        name.into(),
        counting_lazy_getter,
        None,
        v8::PropertyAttribute::NONE,
    );

    let first = template.new_instance(scope).expect("first instance");
    assert_eq!(
        first
            .get(scope, name.into())
            .and_then(|value| value.uint32_value(scope)),
        Some(1)
    );
    assert_eq!(
        first
            .get(scope, name.into())
            .and_then(|value| value.uint32_value(scope)),
        Some(1)
    );

    let second = template.new_instance(scope).expect("second instance");
    assert_eq!(
        second
            .get(scope, name.into())
            .and_then(|value| value.uint32_value(scope)),
        Some(2)
    );
    assert_eq!(
        second
            .get(scope, name.into())
            .and_then(|value| value.uint32_value(scope)),
        Some(2)
    );

    let overwritten = template.new_instance(scope).expect("overwritten instance");
    let replacement = v8::Integer::new(scope, -23);
    assert_eq!(
        overwritten.set(scope, name.into(), replacement.into()),
        Some(true)
    );
    assert_eq!(
        overwritten
            .get(scope, name.into())
            .and_then(|value| value.int32_value(scope)),
        Some(-23)
    );
    assert_eq!(lazy_getter_calls(), 2);
}

#[test]
fn window_signatures_require_the_registered_interface_template() {
    use moli_webapi_declare::__private::prototype_signature;

    crate::ensure_v8_for_test();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let _assets = crate::context_bootstrap::ContextBootstrapAssets::build(scope).unwrap();
    let registry = super::ExposedInterfaceTemplateRegistry::current(scope).unwrap();
    let unrelated = v8::ObjectTemplate::new(scope);
    // Test eligibility on the actual Window templates. Only declarations
    // marked with `signature` request a signature for their members.
    for spec in crate::context_bootstrap::specs::constructor_specs() {
        let owner = spec.interface;
        let name = owner.name();
        let id = registry.id_by_name(name).unwrap();
        if !registry.supports_interface(id) {
            assert!(registry.get_or_build_template(scope, id).is_err(), "{name}");
            continue;
        }
        let template = registry.get_or_build_template(scope, id).unwrap();
        let prototype = template.prototype_template(scope);
        assert!(
            prototype_signature(scope, owner, prototype).is_some(),
            "{name}"
        );
        assert!(
            prototype_signature(scope, owner, unrelated).is_none(),
            "{name}"
        );
    }
}

#[test]
fn receiver_adapters_follow_the_constructor_graph_without_building_descendants() {
    use super::metadata::TemplateBuildProfile;
    use moli_webapi_declare::__private::prototype_member_signature;
    crate::ensure_v8_for_test();
    for (profile, owner, child) in [
        (TemplateBuildProfile::Window, "EventTarget", "AbortSignal"),
        (
            TemplateBuildProfile::DedicatedWorker,
            "EventTarget",
            "AbortSignal",
        ),
        (TemplateBuildProfile::Window, "Node", "HTMLDivElement"),
        (TemplateBuildProfile::Window, "Event", "MessageEvent"),
        (TemplateBuildProfile::Window, "AbstractRange", "Range"),
        (
            TemplateBuildProfile::Window,
            "BaseAudioContext",
            "AudioContext",
        ),
        (
            TemplateBuildProfile::DedicatedWorker,
            "Event",
            "MessageEvent",
        ),
    ] {
        let mut isolate = v8::Isolate::new(Default::default());
        v8::scope!(let scope, &mut isolate);
        let specs = crate::context_bootstrap::specs::constructor_specs();
        let registry =
            super::ExposedInterfaceTemplateRegistry::install(scope, specs, profile).unwrap();
        moli_webapi_declare::enable_web_api_signatures(scope);
        let parent = registry.id_by_name(owner).unwrap();
        let child = registry.id_by_name(child).unwrap();
        let template = registry.get_or_build_template(scope, parent).unwrap();
        let prototype = template.prototype_template(scope);
        let descriptor = crate::web_api_interfaces::descriptor(owner).unwrap();
        let member = prototype_member_signature(scope, descriptor, prototype).unwrap();
        assert!(member.is_direct(), "{profile:?} {owner}");
        assert_eq!(registry.build_count(child), 0);
        registry.get_or_build_template(scope, child).unwrap();
        assert!(
            prototype_member_signature(scope, descriptor, prototype)
                .unwrap()
                .is_direct()
        );
    }
}

#[test]
fn entered_context_template_build_is_isolate_cached_and_realm_neutral() {
    crate::ensure_v8_for_test();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let specs = crate::context_bootstrap::specs::constructor_specs();

    let first_context = v8::Context::new(scope, Default::default());
    let (registry, first_constructor) = {
        let scope = &mut v8::ContextScope::new(scope, first_context);
        let registry = super::template_registry::ExposedInterfaceTemplateRegistry::install(
            scope,
            specs,
            super::metadata::TemplateBuildProfile::Window,
        )
        .expect("template registry");
        let id = registry.id_by_name("HTMLAreaElement").expect("area id");
        let template = registry
            .get_or_build_template(scope, id)
            .expect("entered-context template build");
        let constructor = template
            .get_function(scope)
            .expect("first realm constructor");
        let instance = template
            .instance_template(scope)
            .new_instance(scope)
            .expect("first realm instance");
        assert!(template.has_instance(instance.into()));
        (registry, v8::Global::new(scope, constructor))
    };

    let second_context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, second_context);
    let id = registry.id_by_name("HTMLAreaElement").expect("area id");
    let template = registry
        .get_or_build_template(scope, id)
        .expect("second realm template lookup");
    let second_constructor = template
        .get_function(scope)
        .expect("second realm constructor");
    let first_constructor = v8::Local::new(scope, &first_constructor);
    assert!(!second_constructor.strict_equals(first_constructor.into()));
    let second_instance = template
        .instance_template(scope)
        .new_instance(scope)
        .expect("second realm instance");
    assert!(template.has_instance(second_instance.into()));
    assert_eq!(registry.build_count(id), 1);
}

#[test]
fn intrinsic_dom_string_map_materializes_without_reading_the_public_binding() {
    crate::ensure_v8_for_test();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let registry = super::template_registry::ExposedInterfaceTemplateRegistry::install(
        scope,
        crate::context_bootstrap::specs::constructor_specs(),
        super::metadata::TemplateBuildProfile::Window,
    )
    .expect("template registry");
    let realm = super::realm_registry::IntrinsicInterfaceRegistry::initialize_for_current_context(
        scope,
        registry.len(),
        super::RealmKind::Window,
    )
    .expect("realm registry");
    let id = registry
        .id_by_name("DOMStringMap")
        .expect("dataset interface");
    let constructor = registry
        .get_or_build_template(scope, id)
        .expect("dataset template")
        .get_function(scope)
        .expect("dataset constructor");
    let prototype = crate::util::constructor_prototype_object(scope, constructor.into())
        .expect("dataset prototype");
    let global = context.global(scope);
    moli_v8_util::install_web_api_intrinsic_resolver(
        scope,
        super::materialize::resolve_web_api_intrinsic,
    );
    assert_eq!(
        global.set_lazy_data_property(
            scope,
            v8str(scope, "DOMStringMap").into(),
            counting_lazy_getter,
        ),
        Some(true)
    );
    reset_lazy_getter_calls();

    for _ in 0..2 {
        let moli_v8_util::WebApiIntrinsicLookup::Managed(Some(instance)) =
            moli_v8_util::lookup_web_api_intrinsic(
                scope,
                "DOMStringMap",
                moli_v8_util::WebApiIntrinsicKind::Instance,
            )
        else {
            panic!("expected a native dataset instance");
        };
        assert!(
            instance
                .get_prototype(scope)
                .unwrap()
                .strict_equals(prototype.into())
        );
    }
    assert_eq!(registry.materialization_count(id), 1);

    let intrinsic = crate::util::global_constructor_prototype(scope, "DOMStringMap")
        .expect("the shared helper must materialize the trusted dataset prototype");

    assert!(intrinsic.strict_equals(prototype.into()));
    assert!(
        crate::util::global_constructor_object(scope, "DOMStringMap")
            .expect("the shared helper must return the trusted constructor")
            .strict_equals(constructor.into())
    );
    assert_eq!(registry.materialization_count(id), 1);
    assert!(matches!(
        &*realm.entry(id).unwrap(),
        super::realm_registry::RealmInterfaceEntry::Ready
    ));
    assert!(
        super::ensure_intrinsic_interface_constructor(scope, "DOMStringMap")
            .expect("trusted dataset constructor")
            .strict_equals(constructor.into())
    );
    assert!(
        super::materialize::materialize_interface(scope, id)
            .expect("repeated dataset materialization")
            .strict_equals(constructor.into())
    );
    assert_eq!(registry.build_count(id), 1);
    assert_eq!(
        lazy_getter_calls(),
        0,
        "materialization must not read the public binding"
    );
}

#[test]
fn materialization_cycle_keeps_intrinsic_objects_unpublished() {
    crate::ensure_v8_for_test();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let registry = super::template_registry::ExposedInterfaceTemplateRegistry::install(
        scope,
        crate::context_bootstrap::specs::constructor_specs(),
        super::metadata::TemplateBuildProfile::Window,
    )
    .expect("template registry");
    let realm = super::realm_registry::IntrinsicInterfaceRegistry::initialize_for_current_context(
        scope,
        registry.len(),
        super::RealmKind::Window,
    )
    .expect("realm registry");
    let id = registry.id_by_name("Crypto").expect("Crypto interface");
    realm
        .begin_materialization(id)
        .expect("start materialization");

    let error = super::materialize::materialize_interface(scope, id)
        .expect_err("a reentrant lookup must report a cycle");

    assert!(error.to_string().contains("materialization cycle"));
    assert!(matches!(
        super::materialize::resolve_web_api_intrinsic(
            scope,
            "Crypto",
            WebApiIntrinsicKind::Instance
        ),
        WebApiIntrinsicLookup::Managed(None)
    ));
    assert!(super::ensure_intrinsic_interface_prototype(scope, "Crypto").is_err());
    assert!(super::ensure_intrinsic_interface_constructor(scope, "Crypto").is_err());
    assert!(realm.constructor(scope, id).is_none());
    assert!(realm.prototype(scope, id).is_none());
    assert!(realm.public_interface(scope, id).is_none());
    assert_eq!(registry.materialization_count(id), 0);
}

#[test]
fn ecmascript_intrinsic_capture_rejects_partial_registration_on_retry() {
    crate::ensure_v8_for_test();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let global = context.global(scope);
    crate::util::initialize_ecmascript_intrinsic_registry(scope, global);
    let prototypes = crate::util::get_private_object(scope, global, "__moliEcmascriptPrototypes")
        .expect("private prototype registry");
    assert_eq!(
        prototypes.set_integrity_level(scope, v8::IntegrityLevel::Frozen),
        Some(true)
    );

    super::install::capture_ecmascript_intrinsic(scope, global, "Error")
        .expect_err("the first capture must report its failed prototype publication");
    assert!(crate::util::registered_ecmascript_constructor(scope, global, "Error").is_some());
    assert!(crate::util::registered_ecmascript_prototype(scope, global, "Error").is_none());
    let error = super::install::capture_ecmascript_intrinsic(scope, global, "Error")
        .expect_err("retrying a partial Error pair must not report success");
    assert!(error.to_string().contains("partial registry state"));
}

#[test]
fn canonical_layouts_do_not_force_lazy_descendant_construction() {
    crate::ensure_v8_for_test();
    let mut isolate = v8::Isolate::new(Default::default());
    v8::scope!(let scope, &mut isolate);
    let _assets = crate::context_bootstrap::ContextBootstrapAssets::build(scope).unwrap();
    let registry = super::ExposedInterfaceTemplateRegistry::current(scope).unwrap();
    for (name, width) in [
        ("DOMRect", 4),
        ("DOMRectReadOnly", 4),
        ("TextMetrics", 3),
        ("CSSOKLab", 4),
        ("Range", 2),
        ("StaticRange", 0),
        ("AbstractRange", 0),
        ("OpaqueRange", 0),
        ("CSSStyleProperties", 2),
        ("CSSPageDescriptors", 1),
        ("CSSFontFaceDescriptors", 1),
        ("Selection", 1),
        ("DOMStringMap", 1),
        ("DOMTokenList", 1),
        ("NamedNodeMap", 1),
        ("Storage", 2),
        ("XMLHttpRequest", 2),
        ("TreeWalker", 2),
        ("NodeIterator", 2),
        ("NodeList", 3),
        ("HTMLCollection", 3),
        ("HTMLOptionsCollection", 2),
        ("HTMLFormControlsCollection", 2),
        ("HTMLAllCollection", 2),
        ("RadioNodeList", 2),
    ] {
        let id = registry.id_by_name(name).unwrap();
        let template = registry.get_or_build_template(scope, id).unwrap();
        assert_eq!(
            template.instance_template(scope).internal_field_count(),
            width,
            "{name}"
        );
    }
    for (parent, child, count) in [
        ("IDBCursor", "IDBCursorWithValue", 0),
        ("XMLHttpRequestEventTarget", "XMLHttpRequestUpload", 0),
        ("IDBRequest", "IDBOpenDBRequest", 0),
        ("CSSRule", "CSSStyleRule", 0),
        ("WebGLObject", "WebGLBuffer", 0),
        ("CSSStyleValue", "CSSUnitValue", 0),
        ("CSSMathValue", "CSSMathProduct", 0),
        ("CSSColorValue", "CSSRGB", 0),
        ("CSSTransformComponent", "CSSScale", 0),
        ("PerformanceEntry", "PerformanceMark", 0),
    ] {
        let child = registry.id_by_name(child).unwrap();
        let builds = registry.build_count(child);
        let id = registry.id_by_name(parent).unwrap();
        let template = registry.get_or_build_template(scope, id).unwrap();
        assert_eq!(registry.build_count(child), builds, "{parent}");
        assert_eq!(
            template.instance_template(scope).internal_field_count(),
            count,
            "{parent}"
        );
    }
}

#[test]
fn exposed_interfaces_support_direct_signatures_after_all_descendants_are_registered() {
    fn check(scope: &mut v8::PinScope<'_, '_>, realm: super::RealmKind) {
        use moli_webapi_declare::__private::prototype_member_signature;

        let registry = super::ExposedInterfaceTemplateRegistry::current(scope).unwrap();
        let supported = registry
            .metadata_entries()
            .iter()
            .filter(|entry| registry.supports_interface(entry.id));
        // Finish the entire graph before asking for a signature. Checking
        // just the eager subset can miss a guarded descendant or an alias.
        for entry in supported.clone() {
            v8::scope!(let inner, scope);
            registry.get_or_build_template(inner, entry.id).unwrap();
        }
        for entry in supported {
            v8::scope!(let inner, scope);
            let template = registry.ready_template(inner, entry.id).unwrap();
            let descriptor = crate::web_api_interfaces::descriptor(entry.name).unwrap();
            let prototype = template.prototype_template(inner);
            assert!(
                prototype_member_signature(inner, descriptor, prototype)
                    .is_some_and(|member| member.is_direct()),
                "{realm:?} {}",
                entry.name,
            );
        }
    }
    in_each_worker(check);
    let mut isolate = v8::Isolate::new(Default::default());
    v8::scope!(let scope, &mut isolate);
    let _assets = crate::context_bootstrap::ContextBootstrapAssets::build(scope).unwrap();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    check(scope, super::RealmKind::Window);
}

#[test]
fn window_fieldless_templates_preserve_their_concrete_interface() {
    crate::ensure_v8_for_test();
    let mut isolate = v8::Isolate::new(Default::default());
    v8::scope!(let scope, &mut isolate);
    let _assets = crate::context_bootstrap::ContextBootstrapAssets::build(scope).unwrap();
    let registry = super::ExposedInterfaceTemplateRegistry::current(scope).unwrap();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    for spec in crate::context_bootstrap::specs::constructor_specs() {
        let interface = spec.interface;
        let id = registry.id_by_name(interface.name()).unwrap();
        if !registry.supports_interface(id) {
            continue;
        }
        v8::scope!(let scope, scope);
        let template = registry.get_or_build_template(scope, id).unwrap();
        let instance = template.instance_template(scope);
        if instance.internal_field_count() != 0 {
            continue;
        }
        let obj = instance.new_instance(scope).unwrap();
        let instance = moli_webapi_declare::WebApiInstance::from_object(scope, obj)
            .unwrap_or_else(|| panic!("missing native identity for {}", interface.name()));
        assert_eq!(instance.ty().name(), interface.name());
        assert!(interface.is_instance(scope, obj), "{}", interface.name());
    }
}

#[test]
fn ecmascript_intrinsic_capture_rejects_prototype_without_constructor() {
    crate::ensure_v8_for_test();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let global = context.global(scope);
    crate::util::initialize_ecmascript_intrinsic_registry(scope, global);
    let prototypes = crate::util::get_private_object(scope, global, "__moliEcmascriptPrototypes")
        .expect("private prototype registry");
    let constructor = crate::util::constructor_object(scope, global, "Error")
        .expect("ECMAScript Error constructor");
    let prototype = crate::util::constructor_prototype_object(scope, constructor)
        .expect("ECMAScript Error prototype");
    assert_eq!(
        prototypes.set(scope, v8str(scope, "Error").into(), prototype.into()),
        Some(true)
    );

    let error = super::install::capture_ecmascript_intrinsic(scope, global, "Error")
        .expect_err("a prototype-only Error registration must not be completed from the global");

    assert!(error.to_string().contains("partial registry state"));
    assert!(crate::util::registered_ecmascript_constructor(scope, global, "Error").is_none());
}

#[test]
fn repeated_eager_capture_preserves_intrinsics_and_lazy_public_proxies() {
    fn eager_constructor<'s>(
        _scope: &mut v8::PinScope<'s, '_>,
        _args: v8::FunctionCallbackArguments<'s>,
        _rv: v8::ReturnValue<'s>,
    ) {
    }

    crate::ensure_v8_for_test();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let registry = super::template_registry::ExposedInterfaceTemplateRegistry::install(
        scope,
        crate::context_bootstrap::specs::constructor_specs(),
        super::metadata::TemplateBuildProfile::Window,
    )
    .expect("template registry");
    let global = context.global(scope);
    let constructor = v8::Function::new(scope, eager_constructor).expect("eager constructor");
    let prototype = crate::util::constructor_prototype_object(scope, constructor.into())
        .expect("eager prototype");
    assert_eq!(
        global.set(scope, v8str(scope, "Window").into(), constructor.into()),
        Some(true)
    );
    super::capture_eager_intrinsic_interfaces(scope, global, super::RealmKind::Window)
        .expect("first eager capture");
    let id = registry
        .id_by_name("HTMLDivElement")
        .expect("HTML interface");
    let public = super::materialize::materialize_interface(scope, id)
        .expect("HTML interface materialization");
    assert!(public.is_proxy());
    assert_eq!(
        global.set(scope, v8str(scope, "Window").into(), v8::null(scope).into()),
        Some(true)
    );

    super::capture_eager_intrinsic_interfaces(scope, global, super::RealmKind::Window)
        .expect("repeat eager capture must preserve existing entries");

    assert!(
        crate::util::global_constructor_object(scope, "Window")
            .unwrap()
            .strict_equals(constructor.into())
    );
    assert!(
        crate::util::global_constructor_prototype(scope, "Window")
            .unwrap()
            .strict_equals(prototype.into())
    );
    assert!(
        super::materialize::materialize_interface(scope, id)
            .unwrap()
            .strict_equals(public)
    );
    assert_eq!(registry.materialization_count(id), 1);
}

#[test]
fn failed_intrinsic_finalization_does_not_expose_registered_objects() {
    crate::ensure_v8_for_test();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let registry = super::template_registry::ExposedInterfaceTemplateRegistry::install(
        scope,
        crate::context_bootstrap::specs::constructor_specs(),
        super::metadata::TemplateBuildProfile::Window,
    )
    .expect("template registry");
    let realm = super::realm_registry::IntrinsicInterfaceRegistry::initialize_for_current_context(
        scope,
        registry.len(),
        super::RealmKind::Window,
    )
    .expect("realm registry");
    let id = registry.id_by_name("Crypto").expect("Crypto interface");
    let constructor = registry
        .get_or_build_template(scope, id)
        .expect("Crypto template")
        .get_function(scope)
        .expect("Crypto constructor");
    let prototype = crate::util::constructor_prototype_object(scope, constructor.into())
        .expect("Crypto prototype");
    let global = context.global(scope);
    moli_v8_util::install_web_api_intrinsic_resolver(
        scope,
        super::materialize::resolve_web_api_intrinsic,
    );
    let subtle_crypto_available = v8::Boolean::new(scope, true);
    crate::util::set_private_value(
        scope,
        global,
        "__moliWindowCryptoSubtleAvailable",
        subtle_crypto_available.into(),
    );
    assert_eq!(
        prototype.set_integrity_level(scope, v8::IntegrityLevel::Frozen),
        Some(true)
    );

    super::ensure_intrinsic_interface_prototype(scope, "Crypto")
        .expect_err("a frozen prototype must reject secure-context finalization");

    assert!(matches!(
        &*realm.entry(id).unwrap(),
        super::realm_registry::RealmInterfaceEntry::Failed
    ));
    assert!(realm.constructor(scope, id).is_none());
    assert!(realm.prototype(scope, id).is_none());
    assert!(realm.public_interface(scope, id).is_none());
    assert!(super::ensure_intrinsic_interface_constructor(scope, "Crypto").is_err());
    assert!(matches!(
        super::materialize::resolve_web_api_intrinsic(
            scope,
            "Crypto",
            WebApiIntrinsicKind::Instance
        ),
        WebApiIntrinsicLookup::Managed(None)
    ));
    assert!(super::ensure_intrinsic_interface_prototype(scope, "Crypto").is_err());
    assert!(
        super::materialize::materialized_intrinsic_interface_prototype(scope, "Crypto").is_none()
    );
    assert_eq!(registry.materialization_count(id), 0);
    assert!(crate::util::global_constructor_object(scope, "Crypto").is_none());
    assert!(crate::util::global_constructor_prototype(scope, "Crypto").is_none());
    assert!(crate::util::registered_ecmascript_constructor(scope, global, "Crypto").is_none());
    assert!(crate::util::registered_ecmascript_prototype(scope, global, "Crypto").is_none());
}

#[test]
fn worker_realm_lazy_properties_follow_chromium_exposure_sets() {
    fn own_properties(realm: super::RealmKind, secure_context: bool) -> Vec<bool> {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let global = context.global(scope);
        crate::context_bootstrap::install_worker_lazy_exposed_interfaces(
            scope,
            global,
            realm,
            secure_context,
        )
        .expect("worker lazy interfaces should install");
        // This harness omits eager Worker globals and their final capture. Enter
        // the same native intrinsic registry before author code can replace URL.
        super::initialize_realm_interface_registry(scope, realm)
            .expect("worker intrinsic registry should initialize before script");
        let registry = super::template_registry::ExposedInterfaceTemplateRegistry::current(scope)
            .expect("worker template registry");
        assert_eq!(
            registry.ready_template_count(),
            0,
            "installing worker lazy properties must not build interface templates"
        );
        let url_id = registry.id_by_name("URL").expect("URL template id");
        assert_eq!(registry.build_count(url_id), 0);
        let first_url = global
            .get(scope, v8str(scope, "URL").into())
            .expect("first worker URL read");
        let second_url = global
            .get(scope, v8str(scope, "URL").into())
            .expect("second worker URL read");
        assert!(first_url.strict_equals(second_url));
        assert_eq!(registry.build_count(url_id), 1);

        let source = v8str(
            scope,
            r#"(() => {
              const Original = URL;
              const parse = Original.parse;
              globalThis.URL = null;
              try {
                const value = parse('https://example.test/?q=value');
                return value instanceof Original &&
                  Object.getPrototypeOf(value) === Original.prototype &&
                  value.searchParams.get('q') === 'value' && globalThis.URL === null;
              } finally {
                globalThis.URL = Original;
              }
            })()"#,
        );
        let script = v8::Script::compile(scope, source, None).expect("worker URL factory script");
        assert!(
            crate::script_execution::execute_compiled_script(scope, script)
                .expect("worker URL factory evaluation")
                .is_true(),
            "worker URL factories must not follow the public constructor binding"
        );
        assert_eq!(registry.build_count(url_id), 1);

        if secure_context {
            let event_target = super::ensure_intrinsic_interface_prototype(scope, "EventTarget")
                .expect("worker EventTarget prototype");
            let key = v8str(scope, "addEventListener");
            let canonical_add = event_target.get(scope, key.into()).unwrap();
            for name in ["ServiceWorkerContainer", "ServiceWorker"] {
                let prototype = super::ensure_intrinsic_interface_prototype(scope, name)
                    .expect("native Service Worker objects need their prototype independently of global exposure");
                let key = v8str(scope, "addEventListener");
                assert!(
                    prototype
                        .get(scope, key.into())
                        .unwrap()
                        .strict_equals(canonical_add)
                );
            }
        }

        [
            "Worker",
            "XMLHttpRequest",
            "FileReaderSync",
            "CSSStyleRule",
            "FileSystemSyncAccessHandle",
            "URL",
            "WorkerLocation",
            "webkitURL",
            "BatteryManager",
            "NetworkInformation",
            "ServiceWorkerContainer",
            "ServiceWorkerRegistration",
            "ServiceWorker",
        ]
        .iter()
        .map(|name| {
            global
                .has_own_property(scope, v8str(scope, name).into())
                .unwrap_or(false)
        })
        .collect()
    }

    assert_eq!(
        own_properties(super::RealmKind::DedicatedWorker, true),
        vec![
            true, true, true, false, true, true, false, false, false, true, false, true, false
        ]
    );
    assert_eq!(
        own_properties(super::RealmKind::SharedWorker, true),
        vec![
            true, true, true, false, false, true, false, false, false, true, false, true, false
        ]
    );
    assert_eq!(
        own_properties(super::RealmKind::ServiceWorker, true),
        vec![
            false, false, false, false, false, true, false, false, false, true, false, true, true
        ]
    );
    for realm in [
        super::RealmKind::DedicatedWorker,
        super::RealmKind::SharedWorker,
        super::RealmKind::ServiceWorker,
    ] {
        assert_eq!(
            &own_properties(realm, false)[8..],
            &[false, true, false, false, false]
        );
    }
}

fn in_each_worker(check: impl Fn(&mut v8::PinScope<'_, '_>, super::RealmKind)) {
    crate::ensure_v8_for_test();
    for (realm, secure) in [
        (super::RealmKind::DedicatedWorker, false),
        (super::RealmKind::SharedWorker, true),
        (super::RealmKind::ServiceWorker, true),
    ] {
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let global = context.global(scope);
        crate::context_bootstrap::install_worker_lazy_exposed_interfaces(
            scope, global, realm, secure,
        )
        .expect("worker interfaces");
        super::initialize_realm_interface_registry(scope, realm).expect("worker intrinsics");
        check(scope, realm);
    }
}

#[test]
fn worker_overrides_use_canonical_templates_without_a_provisional_controller() {
    in_each_worker(|scope, realm| {
        let registry = super::ExposedInterfaceTemplateRegistry::current(scope).unwrap();
        for name in [
            "EventTarget",
            "AbortSignal",
            "AbortController",
            "DOMMatrixReadOnly",
            "DOMMatrix",
            "EventSource",
            "StorageManager",
        ] {
            let id = registry.id_by_name(name).unwrap();
            let template = registry.get_or_build_template(scope, id).unwrap();
            assert_eq!(
                template.instance_template(scope).internal_field_count(),
                0,
                "{realm:?} {name}"
            );
        }
        // This scaffold installs the realm but has no running worker or
        // signal store. A failed initialization must not return `this`.
        let source = v8str(
            scope,
            r#"(() => {
            try { new AbortController(); } catch (error) {
                return error instanceof TypeError && error.message.includes("active worker");
            }
            return false;
        })()"#,
        );
        let script = v8::Script::compile(scope, source, None).unwrap();
        assert!(
            crate::script_execution::execute_compiled_script(scope, script)
                .unwrap()
                .is_true(),
            "{realm:?}"
        );
    });
}

#[test]
fn worker_factories_preserve_indexed_lists_and_plain_file_reader_events() {
    in_each_worker(|scope, realm| {
        let value = v8str(scope, "records");
        let values = v8::Array::new_with_elements(scope, &[value.into()]);
        let list = moli_webapi::dom_string_list::new_dom_string_list(scope, values);
        assert!(
            list.get_index(scope, 0)
                .unwrap()
                .strict_equals(value.into())
        );
        let reader = v8::Object::new(scope);
        let event = moli_webapi::events::progress::file_reader_event_fallback(
            scope,
            reader,
            "progress",
            2.0,
            Some(3.0),
        )
        .unwrap();
        let registry =
            super::template_registry::ExposedInterfaceTemplateRegistry::current(scope).unwrap();
        let id = registry.id_by_name("DOMStringList").unwrap();
        assert!(
            registry
                .ready_template(scope, id)
                .unwrap()
                .has_instance(list.into()),
            "{realm:?}"
        );

        let global = scope.get_current_context().global(scope);
        global
            .set(scope, v8str(scope, "fallback").into(), event.into())
            .unwrap();
        let source = v8str(
            scope,
            r#"(() => {
            if (Object.getPrototypeOf(fallback) !== Object.prototype ||
                Object.prototype.toString.call(fallback) !== '[object Object]' ||
                !Object.hasOwn(fallback, 'loaded') || fallback.loaded !== 2) return false;
            Event.prototype.preventDefault.call(fallback);
            if (Event.prototype.composedPath.call(fallback).length !== 0) return false;
            if (typeof ProgressEvent === 'undefined') return true;
            const {get} = Object.getOwnPropertyDescriptor(ProgressEvent.prototype, 'loaded');
            if (get.call(new ProgressEvent('progress', {loaded: 4})) !== 4) return false;
            try { get.call(fallback); } catch (e) { return e instanceof TypeError; }
            return false;
        })()"#,
        );
        let script = v8::Script::compile(scope, source, None).unwrap();
        assert!(
            crate::script_execution::execute_compiled_script(scope, script)
                .unwrap()
                .is_true(),
            "{realm:?}"
        );
    });
}

#[test]
fn worker_webgl_members_check_their_own_interface() {
    if crate::context_bootstrap::canvas::native_webgl_enabled() {
        return;
    }
    in_each_worker(|scope, realm| {
        use moli_webapi::webgl::{build_webgl_context_object, build_webgl2_context_object};
        let (first, second) = if realm == super::RealmKind::SharedWorker {
            let second = build_webgl2_context_object(scope).unwrap();
            (build_webgl_context_object(scope).unwrap(), second)
        } else {
            (
                build_webgl_context_object(scope).unwrap(),
                build_webgl2_context_object(scope).unwrap(),
            )
        };
        let registry =
            super::template_registry::ExposedInterfaceTemplateRegistry::current(scope).unwrap();
        let contexts = [
            web_api_interfaces::WebGLRenderingContext::DESCRIPTOR,
            web_api_interfaces::WebGL2RenderingContext::DESCRIPTOR,
        ];
        for context in contexts {
            let id = registry.id_by_name(context.name()).unwrap();
            let template = registry.ready_template(scope, id).unwrap();
            assert!(
                moli_webapi_declare::__private::prototype_signature(
                    scope,
                    context,
                    template.prototype_template(scope)
                )
                .is_some(),
                "{realm:?} {}",
                context.name()
            );
        }
        let global = scope.get_current_context().global(scope);
        for (name, object) in [("gl", first), ("gl2", second)] {
            global
                .set(scope, v8str(scope, name).into(), object.into())
                .unwrap();
        }
        let script = v8str(
            scope,
            include_str!("../../../tests/fixtures/webgl-receivers.js"),
        );
        let script = v8::Script::compile(scope, script, None).unwrap();
        let result = crate::script_execution::execute_compiled_script(scope, script).unwrap();
        assert_eq!(result.to_rust_string_lossy(scope), "ok", "{realm:?}");
    });
}

#[test]
fn worker_css_namespace_exposes_only_typed_om_factories() {
    in_each_worker(|scope, realm| {
        let source = v8str(
            scope,
            r#"(() => {
              const desc = Object.getOwnPropertyDescriptor(globalThis, 'CSS');
              if (!desc || desc.enumerable || !desc.writable || !desc.configurable ||
                  desc.value !== CSS || Object.prototype.toString.call(CSS) !== '[object CSS]')
                return 'namespace';
              for (const name of ['escape', 'supports', 'registerProperty', 'highlights'])
                if (name in CSS) return name;
              if ('parse' in CSSNumericValue || 'parseAll' in CSSStyleValue)
                return 'Window parsing';
              if (typeof StylePropertyMapReadOnly !== 'function' ||
                  typeof StylePropertyMapReadOnly.prototype.getAll !== 'function' ||
                  'StylePropertyMap' in globalThis)
                return 'property maps';
              const {px, kHz} = CSS;
              if (!(px(3) instanceof CSSUnitValue) || px(3) === px(3) ||
                  px(3).add(px(4)).value !== 7 || kHz(2).to('Hz').value !== 2000)
                return 'numeric factories';
              class Unit extends CSSUnitValue {}
              const unit = new Unit(3, 'px');
              const {get, set} = Object.getOwnPropertyDescriptor(CSSUnitValue.prototype, 'value');
              Object.setPrototypeOf(unit, null);
              set.call(unit, 4);
              if (get.call(unit) !== 4 || CSSNumericValue.prototype.add.call(unit, px(2)).value !== 6 ||
                  CSSStyleValue.prototype.toString.call(unit) !== '4px')
                return 'borrowed numeric members';
              let converted = false;
              for (const fake of [Object.create(CSSUnitValue.prototype), new Proxy(unit, {})]) {
                try {
                  set.call(fake, {valueOf() { converted = true; return 0; }});
                  return 'accepted invalid unit';
                } catch (error) {
                  if (!(error instanceof TypeError) || converted) return 'receiver check order';
                }
              }
              const sum = new CSSMathSum(px(2), CSS.percent(4));
              const move = new CSSTranslate(px(1), px(2));
              move.x = px(3);
              const transforms = new CSSTransformValue([move]);
              const tokens = new CSSUnparsedValue(['a']);
              if (sum.operator !== 'sum' || sum.values.length !== 2 || sum.values[0].value !== 2 ||
                  transforms.length !== 1 || transforms[0].x.value !== 3 ||
                  tokens.length !== 1 || tokens[0] !== 'a')
                return 'indexed values';
              return 'ok';
            })()"#,
        );
        let script = v8::Script::compile(scope, source, None).expect("worker CSS script");
        let result = crate::script_execution::execute_compiled_script(scope, script)
            .expect("worker CSS evaluation");
        assert_eq!(result.to_rust_string_lossy(scope), "ok", "{realm:?}");
    });
}

#[test]
fn worker_rectangle_interfaces_share_native_state_and_inheritance() {
    crate::ensure_v8_for_test();
    for realm in [
        super::RealmKind::DedicatedWorker,
        super::RealmKind::SharedWorker,
        super::RealmKind::ServiceWorker,
    ] {
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let global = context.global(scope);
        crate::context_bootstrap::install_worker_lazy_exposed_interfaces(
            scope, global, realm, true,
        )
        .expect("worker rectangle interfaces should install");
        let source = v8::String::new(
            scope,
            r#"
          (() => {
            const readonly = new DOMRectReadOnly(12, 34, -30, -40);
            const mutable = DOMRect.fromRect(readonly);
            mutable.x = 55;
            mutable.width = 9;
            const copy = DOMRectReadOnly.fromRect(mutable);
            return JSON.stringify([
              typeof DOMRect, typeof DOMRectReadOnly,
              DOMRect.length, DOMRectReadOnly.length,
              Object.getPrototypeOf(DOMRect.prototype) === DOMRectReadOnly.prototype,
              mutable instanceof DOMRectReadOnly,
              [readonly.x, readonly.y, readonly.width, readonly.height,
               readonly.top, readonly.right, readonly.bottom, readonly.left],
              [mutable.x, mutable.y, mutable.width, mutable.height],
              [copy.x, copy.y, copy.width, copy.height],
              Object.getOwnPropertyDescriptor(DOMRectReadOnly.prototype, "x").set === undefined,
              String(readonly), String(mutable), String(copy)
            ]);
          })()
        "#,
        )
        .expect("worker rectangle test source");
        let script =
            v8::Script::compile(scope, source, None).expect("worker rectangle test compile");
        let result = crate::script_execution::execute_compiled_script(scope, script)
            .expect("worker rectangle test evaluation")
            .to_rust_string_lossy(scope);
        assert_eq!(
            result,
            r#"["function","function",0,0,true,true,[12,34,-30,-40,-6,12,34,-18],[55,34,9,-40],[55,34,9,-40],true,"[object DOMRectReadOnly]","[object DOMRect]","[object DOMRectReadOnly]"]"#,
            "realm {realm:?}"
        );
    }
}

#[test]
fn source_buffer_interfaces_are_exposed_only_to_window_and_dedicated_workers() {
    crate::ensure_v8_for_test();
    for (realm, expected) in [
        (super::RealmKind::DedicatedWorker, true),
        (super::RealmKind::SharedWorker, false),
        (super::RealmKind::ServiceWorker, false),
    ] {
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let global = context.global(scope);
        crate::context_bootstrap::install_worker_lazy_exposed_interfaces(
            scope, global, realm, true,
        )
        .expect("worker interfaces");
        for name in ["MediaSourceHandle", "SourceBuffer", "SourceBufferList"] {
            assert_eq!(
                global.has_own_property(scope, v8str(scope, name).into()),
                Some(expected),
                "{realm:?}/{name}"
            );
            if expected {
                assert!(
                    global
                        .get(scope, v8str(scope, name).into())
                        .unwrap()
                        .is_function(),
                    "{name} materialization"
                );
            }
        }
    }
}

#[test]
fn worker_geometry_interfaces_use_worker_specific_matrix_surface() {
    crate::ensure_v8_for_test();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let global = context.global(scope);
    crate::context_bootstrap::install_worker_lazy_exposed_interfaces(
        scope,
        global,
        super::RealmKind::DedicatedWorker,
        true,
    )
    .expect("worker geometry interfaces should install");

    let source = v8::String::new(
        scope,
        r#"
        (() => {
          const names = [
            "DOMPointReadOnly", "DOMPoint", "DOMRectReadOnly", "DOMRect",
            "DOMQuad", "DOMMatrixReadOnly", "DOMMatrix"
          ];
          const errorName = callback => {
            try {
              callback();
              return "missing";
            } catch (error) {
              return error.name;
            }
          };
          const operationSets = [
            [DOMPointReadOnly, ["fromPoint"]],
            [DOMPointReadOnly.prototype, ["matrixTransform"]],
            [DOMPoint, ["fromPoint"]],
            [DOMRectReadOnly, ["fromRect"]],
            [DOMRect, ["fromRect"]],
            [DOMQuad, ["fromRect", "fromQuad"]],
            [DOMMatrixReadOnly, [
              "fromMatrix", "fromFloat32Array", "fromFloat64Array"
            ]],
            [DOMMatrixReadOnly.prototype, [
              "translate", "scale", "scaleNonUniform", "scale3d", "rotate",
              "rotateFromVector", "rotateAxisAngle", "skewX", "skewY",
              "multiply", "flipX", "flipY", "inverse", "transformPoint",
              "toFloat32Array", "toFloat64Array"
            ]],
            [DOMMatrix, [
              "fromMatrix", "fromFloat32Array", "fromFloat64Array"
            ]],
            [DOMMatrix.prototype, [
              "multiplySelf", "preMultiplySelf", "translateSelf", "scaleSelf",
              "scale3dSelf", "rotateSelf", "rotateFromVectorSelf",
              "rotateAxisAngleSelf", "skewXSelf", "skewYSelf", "invertSelf"
            ]]
          ];
          const hasWebIdlOperationDescriptor = (owner, name) => {
            const descriptor = Object.getOwnPropertyDescriptor(owner, name);
            return descriptor !== undefined &&
              typeof descriptor.value === "function" &&
              descriptor.enumerable && descriptor.writable && descriptor.configurable;
          };
          return JSON.stringify({
            constructors: names.map(name => typeof globalThis[name]).join(","),
            strings: [
              errorName(() => new DOMMatrix("matrix(1,0,0,1,0,0)")),
              errorName(() => new DOMMatrixReadOnly(""))
            ].join(","),
            tags: [
              String(new DOMMatrix()),
              String(DOMMatrixReadOnly.fromMatrix({is2D: false})),
              String(new DOMMatrix([1, 0, 0, NaN, Infinity, -Infinity]))
            ].join(","),
            windowOnly: [
              Object.hasOwn(DOMMatrixReadOnly.prototype, "toString"),
              "setMatrixValue" in DOMMatrix.prototype,
              "WebKitCSSMatrix" in globalThis,
              "SVGPoint" in globalThis,
              "SVGRect" in globalThis,
              "SVGMatrix" in globalThis
            ].join(","),
            operations: operationSets.every(([owner, operationNames]) =>
              operationNames.every(name => hasWebIdlOperationDescriptor(owner, name))
            ),
            lengths: [DOMMatrix.length, DOMMatrixReadOnly.length].join(",")
          });
        })()
        "#,
    )
    .expect("worker geometry test source");
    let script = v8::Script::compile(scope, source, None).expect("worker geometry test compile");
    let result = crate::script_execution::execute_compiled_script(scope, script)
        .expect("worker geometry test evaluation")
        .to_rust_string_lossy(scope);

    assert_eq!(
        result,
        r#"{"constructors":"function,function,function,function,function,function,function","strings":"TypeError,TypeError","tags":"[object DOMMatrix],[object DOMMatrixReadOnly],[object DOMMatrix]","windowOnly":"false,false,false,false,false,false","operations":true,"lengths":"0,0"}"#
    );
}

#[test]
fn window_proxy_follows_its_attached_context_without_a_type_slot() {
    crate::ensure_v8_for_test();
    let mut isolate = v8::Isolate::new(Default::default());
    v8::scope!(let scope, &mut isolate);
    let assets = crate::context_bootstrap::ContextBootstrapAssets::build(scope).unwrap();
    let facade = assets.cross_origin_window_global_template(scope);
    let page = assets.global_template(scope);
    let observer = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, observer);
    let mut previous: Option<v8::Local<v8::Object>> = None;
    for template in [facade, page, facade, page] {
        let context = v8::Context::new(
            scope,
            v8::ContextOptions {
                global_template: Some(template),
                global_object: previous.map(Into::into),
                ..Default::default()
            },
        );
        let proxy = context.global(scope);
        if let Some(previous) = previous {
            assert_eq!(proxy, previous);
        }
        assert_eq!(proxy.internal_field_count(), 0);
        assert!(web_api_interfaces::Window::is_instance(scope, proxy));
        assert!(web_api_interfaces::EventTarget::is_instance(scope, proxy));
        assert_eq!(
            moli_webapi_declare::web_api_object_type(scope, proxy)
                .unwrap()
                .name(),
            "Window"
        );
        context.detach_global();
        assert!(!web_api_interfaces::Window::is_instance(scope, proxy));
        assert!(!web_api_interfaces::EventTarget::is_instance(scope, proxy));
        assert!(moli_webapi_declare::web_api_object_type(scope, proxy).is_none());
        previous = Some(proxy);
    }
}
