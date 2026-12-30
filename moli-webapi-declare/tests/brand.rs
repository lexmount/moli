use std::pin::pin;

use moli_v8_test_util::ensure_v8;
use moli_webapi_declare::{
    WebApiObject, implements_interface, initialize_web_api_object, register_web_api_interfaces,
    web_api_object_target, web_api_object_type,
};

#[derive(WebApiObject)]
#[webapi(interface = interfaces::TestBase)]
struct Base {}

#[derive(WebApiObject)]
#[webapi(interface = interfaces::TestDerived)]
struct Derived {}

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct PlainObject {
    value: u32,
}

#[derive(WebApiObject)]
#[webapi(fragment, prototype = <interfaces::TestBase>::DESCRIPTOR.name())]
struct PrototypeMembers {}

fn eval<'s>(scope: &mut v8::PinScope<'s, '_>, source: &str) -> v8::Local<'s, v8::Value> {
    let source = v8::String::new(scope, source).unwrap();
    v8::Script::compile(scope, source, None)
        .unwrap()
        .run(scope)
        .unwrap()
}

#[test]
fn declarations_brand_instances_and_preserve_derived_identity_across_realms() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    register_web_api_interfaces(
        scope,
        [("TestBase", None), ("TestDerived", Some("TestBase"))],
    )
    .unwrap();
    let first = v8::Context::new(scope, Default::default());
    let second = v8::Context::new(scope, Default::default());
    let object = {
        let scope = &mut v8::ContextScope::new(scope, first);
        let object = Base::new().bind(scope).unwrap();
        Derived::new().initialize(scope, object).unwrap();
        Base::new().initialize(scope, object).unwrap();
        PlainObject::new(7).initialize(scope, object).unwrap();
        assert_eq!(
            web_api_object_type(scope, object).unwrap().name(),
            "TestDerived"
        );
        assert!(implements_interface(scope, object, "TestBase"));
        assert!(implements_interface(scope, object, "TestDerived"));
        assert!(!implements_interface(scope, object, "Unrelated"));
        assert!(initialize_web_api_object(scope, object, "Unrelated").is_err());
        object
    };
    let scope = &mut v8::ContextScope::new(scope, second);
    assert!(implements_interface(scope, object, "TestBase"));
    let key = v8::String::new(scope, "real").unwrap();
    second
        .global(scope)
        .set(scope, key.into(), object.into())
        .unwrap();
    eval(
        scope,
        "Object.setPrototypeOf(real, null); real.__moliWebApiType = 'Unrelated'",
    );
    assert_eq!(
        web_api_object_type(scope, object).unwrap().name(),
        "TestDerived"
    );
    assert!(implements_interface(scope, object, "TestBase"));
    assert_eq!(web_api_object_target(scope, object), Some(object));
    let instance = interfaces::TestBase::DESCRIPTOR
        .resolve_instance(scope, object)
        .unwrap();
    assert_eq!(instance.target(), object);
    assert_eq!(instance.ty().name(), interfaces::TestDerived::NAME);
}

#[test]
fn interface_checks_match_names_across_multiple_ancestors() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    register_web_api_interfaces(
        scope,
        [
            ("TestLeaf", Some("TestDerived")),
            ("TestDerived", Some("TestBase")),
            ("TestBase", None),
            ("TestPeer", Some("TestDerived")),
        ],
    )
    .unwrap();
    let object = Base::new().bind(scope).unwrap();
    initialize_web_api_object(scope, object, "TestLeaf").unwrap();
    Base::new().initialize(scope, object).unwrap();

    for name in "TestLeaf TestDerived TestBase".split_whitespace() {
        assert!(implements_interface(scope, object, name));
    }
    assert!(!implements_interface(scope, object, "TestPeer"));
    assert!(!implements_interface(scope, object, "testLeaf"));
    assert!(initialize_web_api_object(scope, object, "TestPeer").is_err());
}

#[test]
fn identity_is_own_private_and_never_invokes_author_code() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let real = Base::new().bind(scope).unwrap();
    let key = v8::String::new(scope, "real").unwrap();
    context
        .global(scope)
        .set(scope, key.into(), real.into())
        .unwrap();
    assert_eq!(
        eval(scope, "Reflect.ownKeys(real).length").uint32_value(scope),
        Some(0)
    );
    assert_eq!(web_api_object_target(scope, real), Some(real));
    for source in [
        "({__moliWebApiType: 0})",
        "({[Symbol('__moliWebApiType')]: 0})",
        "Object.create(real)",
        "new Proxy(real, {get() { throw Error('trap'); }, getPrototypeOf() { throw Error('trap'); }})",
        "(() => { const {proxy, revoke} = Proxy.revocable(real, {}); revoke(); return proxy; })()",
    ] {
        let object = v8::Local::<v8::Object>::try_from(eval(scope, source)).unwrap();
        assert_eq!(web_api_object_type(scope, object), None, "{source}");
        assert!(!implements_interface(scope, object, "TestBase"), "{source}");
        assert_eq!(web_api_object_target(scope, object), None, "{source}");
    }
    let plain = PlainObject::new(7).bind(scope).unwrap();
    let prototype = v8::Object::new(scope);
    PrototypeMembers::new().bind_into(scope, prototype).unwrap();
    assert_eq!(web_api_object_type(scope, plain), None);
    assert_eq!(web_api_object_type(scope, prototype), None);
    assert_eq!(web_api_object_target(scope, plain), None);
    assert_eq!(web_api_object_target(scope, prototype), None);
}

#[test]
fn inheritance_registration_is_atomic_and_rejects_conflicts_and_cycles() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let object = Derived::new().bind(scope).unwrap();
    register_web_api_interfaces(
        scope,
        [("TestDerived", Some("TestBase")), ("TestBase", None)],
    )
    .unwrap();
    register_web_api_interfaces(scope, [("TestDerived", Some("TestBase"))]).unwrap();
    assert!(register_web_api_interfaces(scope, [("TestDerived", None)]).is_err());
    assert!(register_web_api_interfaces(scope, [("A", Some("B")), ("B", Some("A"))]).is_err());
    assert!(implements_interface(scope, object, "TestBase"));
    // A rejected batch has not left conflicting declarations behind.
    register_web_api_interfaces(scope, [("A", None), ("B", Some("A"))]).unwrap();
}

#[derive(moli_webapi_declare::WebApiFunctionTemplate)]
#[webapi(interface = interfaces::NativeConstructor, constructor_callback = native_constructor)]
struct NativeConstructor {}

fn native_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let key = v8::String::new(scope, "capturedReceiver").unwrap();
    scope
        .get_current_context()
        .global(scope)
        .set(scope, key.into(), args.this().into());
    if args.get(0).is_true() {
        let message = v8::String::new(scope, "construction failed").unwrap();
        let exception = v8::Exception::type_error(scope, message);
        scope.throw_exception(exception);
    } else if args.get(0).is_object() {
        rv.set(args.get(0));
    }
}

#[test]
fn native_constructors_brand_successful_receivers_and_replacement_objects() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let template = NativeConstructor::build(scope);
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let constructor = template.get_function(scope).unwrap();
    let key = v8::String::new(scope, "NativeConstructor").unwrap();
    context
        .global(scope)
        .set(scope, key.into(), constructor.into());
    for source in [
        "new NativeConstructor()",
        "new (class Derived extends NativeConstructor {})()",
        "new NativeConstructor(new NativeConstructor())",
        "NativeConstructor(new NativeConstructor())",
    ] {
        let object = v8::Local::<v8::Object>::try_from(eval(scope, source)).unwrap();
        assert!(
            implements_interface(scope, object, "NativeConstructor"),
            "{source}"
        );
    }
    let rejected = eval(
        scope,
        r#"
        (() => {
            const replacement = {};
            for (const create of [() => new NativeConstructor(replacement), () => NativeConstructor(replacement)]) {
                try { create(); return false; } catch (error) {
                    if (!(error instanceof TypeError)) return false;
                }
            }
            return Reflect.ownKeys(replacement).length === 0;
        })()
    "#,
    );
    assert!(rejected.is_true());
    let failed = eval(
        scope,
        "try { new NativeConstructor(true); } catch (e) { if (e.message !== 'construction failed') throw e; } capturedReceiver",
    );
    let failed = v8::Local::<v8::Object>::try_from(failed).unwrap();
    assert_eq!(web_api_object_type(scope, failed), None);
}

#[test]
fn only_explicitly_registered_native_proxies_share_target_identity() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let target = Derived::new().bind(scope).unwrap();
    let handler = v8::Object::new(scope);
    let native = v8::Proxy::new(scope, target, handler).unwrap();
    let native_object = v8::Local::<v8::Object>::from(native);
    let base = interfaces::TestBase::DESCRIPTOR;
    assert!(base.resolve_instance(scope, native_object).is_none());
    assert_eq!(web_api_object_type(scope, native_object), None);
    assert_eq!(web_api_object_target(scope, native_object), None);
    moli_webapi_declare::register_web_api_proxy(scope, native).unwrap();
    assert!(implements_interface(scope, native_object, "TestBase"));
    assert_eq!(web_api_object_target(scope, native_object), Some(target));
    let instance = base.resolve_instance(scope, native_object).unwrap();
    assert_eq!(instance.target(), target);
    assert_eq!(instance.ty().name(), interfaces::TestDerived::NAME);
    assert!(
        interfaces::NativeConstructor::DESCRIPTOR
            .resolve_instance(scope, native_object)
            .is_none()
    );
    initialize_web_api_object(scope, native_object, "TestBase").unwrap();
    let impostor = v8::Proxy::new(scope, target, handler).unwrap();
    assert_eq!(web_api_object_type(scope, impostor.into()), None);
    assert_eq!(web_api_object_target(scope, impostor.into()), None);
    let outer_handler = v8::Object::new(scope);
    let outer = v8::Proxy::new(scope, native_object, outer_handler).unwrap();
    assert_eq!(web_api_object_type(scope, outer.into()), None);
    assert_eq!(web_api_object_target(scope, outer.into()), None);
    assert!(moli_webapi_declare::register_web_api_proxy(scope, outer).is_err());
    native.revoke();
    assert!(base.resolve_instance(scope, native_object).is_none());
    assert_eq!(web_api_object_type(scope, native_object), None);
    assert_eq!(web_api_object_target(scope, native_object), None);
}

#[derive(moli_webapi_declare::WebApiFunctionTemplate)]
#[webapi(interface = interfaces::TestBase)]
struct CheckedBaseTemplate {
    #[webapi(method, callback = convert_argument)]
    convert: (),
    #[webapi(method, resolved_callback = convert_resolved, returns_promise)]
    convert_async: (),
    #[webapi(accessor_property, resolved_getter = resolved_target, setter = convert_argument)]
    target: (),
    #[webapi(accessor_property, receiver = [interfaces::NativeConstructor, interfaces::TestBase], resolved_getter = resolved_target, setter = convert_argument)]
    shared_target: (),
    #[webapi(accessor_property, resolved_getter = missing_field, getter_field_offset = 1, data = 1)]
    stored: (),
    #[webapi(method, callback = convert_argument, receiver = false)]
    unchecked_convert: (),
}

fn missing_field<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _receiver: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    rv.set_null();
}

#[test]
fn indexed_getter_checks_the_brand_and_stop_before_reading_live_fields() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let template = CheckedBaseTemplate::build(scope);
    let layout = moli_webapi_declare::web_api_object_template(scope, 3);
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let global = context.global(scope);
    let constructor = template.get_function(scope).unwrap();
    let real = layout.new_instance(scope).unwrap();
    let other = layout.new_instance(scope).unwrap();
    initialize_web_api_object(scope, real, "TestBase").unwrap();
    initialize_web_api_object(scope, other, "Unrelated").unwrap();
    let small = Base::new().bind(scope).unwrap();
    for object in [real, other] {
        assert!(object.set_internal_field(2, v8::Integer::new(scope, 42).into()));
    }
    for (name, value) in [
        ("TestBase", constructor.into()),
        ("real", real),
        ("other", other),
        ("small", small),
    ] {
        let key = v8::String::new(scope, name).unwrap();
        global.set(scope, key.into(), value.into());
    }
    assert!(
        eval(
            scope,
            r#"
        const get = Object.getOwnPropertyDescriptor(TestBase.prototype, "stored").get;
        (() => {
            for (const fake of [other, Object.create(real), new Proxy(real, {})]) {
                try { get.call(fake); return false; }
                catch (e) { if (!(e instanceof TypeError)) return false; }
            }
            return get.call(real) === 42 && get.call(small) === null;
        })()
    "#
        )
        .is_true()
    );
    assert!(real.set_internal_field(2, v8::Integer::new(scope, 17).into()));
    assert!(eval(scope, "get.call(real) === 17").is_true());
    moli_v8_util::js::install_termination_check(context, |_| true);
    assert!(eval(scope, "get.call(real) === undefined").is_true());
    moli_v8_util::js::install_termination_check(context, |_| false);
    assert!(eval(scope, "get.call(real) === 17").is_true());
}

fn resolved_target<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    receiver: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    assert_eq!(receiver.ty().name(), interfaces::TestDerived::NAME);
    assert!(args.this().is_proxy());
    rv.set(receiver.target().into());
}

fn convert_resolved<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    assert_eq!(receiver.ty().name(), interfaces::TestDerived::NAME);
    convert_argument(scope, args, rv);
}

fn convert_argument<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if let Some(value) = args.get(0).to_string(scope) {
        rv.set(value.into());
    }
}

#[test]
fn generated_interface_receivers_accept_subtypes_and_reject_forgery_before_conversion() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let template = CheckedBaseTemplate::build(scope);
    let context = v8::Context::new(scope, Default::default());
    let other = v8::Context::new(scope, Default::default());
    let object = {
        let scope = &mut v8::ContextScope::new(scope, other);
        register_web_api_interfaces(scope, [("TestDerived", Some("TestBase"))]).unwrap();
        Derived::new().bind(scope).unwrap()
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let constructor = template.get_function(scope).unwrap();
    let global = context.global(scope);
    let constructor_key = v8::String::new(scope, "TestBase").unwrap();
    let object_key = v8::String::new(scope, "real").unwrap();
    global.set(scope, constructor_key.into(), constructor.into());
    global.set(scope, object_key.into(), object.into());
    let handler = v8::Object::new(scope);
    let native = v8::Proxy::new(scope, object, handler).unwrap();
    moli_webapi_declare::register_web_api_proxy(scope, native).unwrap();
    let key = v8::String::new(scope, "native").unwrap();
    global.set(scope, key.into(), native.into());
    assert!(eval(scope, r#"
        (() => {
          let conversions = 0;
          const input = {toString() { conversions++; return 'converted'; }};
          const method = TestBase.prototype.convert;
          Object.setPrototypeOf(real, null);
          const {get, set} = Object.getOwnPropertyDescriptor(TestBase.prototype, 'target');
          const shared = Object.getOwnPropertyDescriptor(TestBase.prototype, 'sharedTarget');
          if (get.call(native) !== real || shared.get.call(native) !== real) return false;
          set.call(native, input);
          if (method.call(real, input) !== 'converted') return false;
          for (const fake of [{}, Object.create(TestBase.prototype), Object.create(real), new Proxy(real, {})]) {
            try { get.call(fake); return false; }
            catch (error) { if (!(error instanceof TypeError)) return false; }
            try { shared.set.call(fake, input); return false; }
            catch (error) { if (!(error instanceof TypeError)) return false; }
            try { method.call(fake, input); return false; }
            catch (error) { if (!(error instanceof TypeError)) return false; }
          }
          return conversions === 2
            && TestBase.prototype.uncheckedConvert.call({}, input) === 'converted'
            && conversions === 3;
        })()
    "#).is_true());
    native.revoke();
    assert!(
        eval(
            scope,
            r#"
        (() => {
          const {get} = Object.getOwnPropertyDescriptor(TestBase.prototype, 'sharedTarget');
          try { get.call(native); } catch (error) { return error instanceof TypeError; }
          return false;
        })()
    "#
        )
        .is_true()
    );
    let promise = eval(
        scope,
        "TestBase.prototype.convertAsync.call({}, {toString() { throw Error('must not convert'); }})",
    );
    let promise = v8::Local::<v8::Promise>::try_from(promise).unwrap();
    assert_eq!(promise.state(), v8::PromiseState::Rejected);
    let reason = promise.result(scope);
    let reason = v8::Local::<v8::Object>::try_from(reason).unwrap();
    let name = v8::String::new(scope, "name").unwrap();
    assert_eq!(
        reason
            .get(scope, name.into())
            .unwrap()
            .to_string(scope)
            .unwrap()
            .to_rust_string_lossy(scope),
        "TypeError"
    );
}

mod interfaces {
    moli_webapi_declare::declare_web_api_interfaces! {
        pub(super) NativeConstructor;
        pub(super) TestBase;
        pub(super) TestDerived: TestBase;
    }
}

#[test]
fn descriptor_registers_unexposed_ancestry_and_rejects_forged_receivers() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let real = moli_webapi_declare::web_api_object(scope);
    interfaces::TestDerived::DESCRIPTOR
        .initialize(scope, real)
        .unwrap();
    assert!(interfaces::TestBase::is_instance(scope, real));
    assert!(interfaces::TestDerived::is_instance(scope, real));
    let forged = v8::Object::new(scope);
    assert_eq!(forged.set_prototype(scope, real.into()), Some(true));
    assert!(!interfaces::TestBase::is_instance(scope, forged));
    assert!(!interfaces::TestDerived::is_instance(scope, forged));
    assert_eq!(
        real.set_prototype(scope, v8::null(scope).into()),
        Some(true)
    );
    assert!(interfaces::TestBase::is_instance(scope, real));
}

#[test]
fn repeated_descriptor_registration_checks_ancestors_beyond_the_leaf() {
    use moli_webapi_declare::WebApiInterfaceDescriptor as Descriptor;
    static ROOT: Descriptor = Descriptor::new("Root", None);
    static PARENT: Descriptor = Descriptor::new("Parent", Some(&ROOT));
    static LEAF: Descriptor = Descriptor::new("Leaf", Some(&PARENT));
    static SHORT_PARENT: Descriptor = Descriptor::new("Parent", None);
    static OTHER_ROOT: Descriptor = Descriptor::new("OtherRoot", None);
    static OTHER_PARENT: Descriptor = Descriptor::new("Parent", Some(&OTHER_ROOT));

    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();

    // Parent is interned but its declaration has not arrived yet.
    register_web_api_interfaces(scope, [("Leaf", Some("Parent"))]).unwrap();
    LEAF.register(scope).unwrap();
    LEAF.register(scope).unwrap();
    for parent in [&SHORT_PARENT, &OTHER_PARENT] {
        let error = Descriptor::new("Leaf", Some(parent))
            .register(scope)
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("conflicting parents for `Parent`")
        );
    }
    LEAF.register(scope).unwrap();
}

#[test]
fn cyclic_native_descriptors_fail_during_registration() {
    use moli_webapi_declare::WebApiInterfaceDescriptor;
    static FIRST: WebApiInterfaceDescriptor =
        WebApiInterfaceDescriptor::new("CycleFirst", Some(&SECOND));
    static SECOND: WebApiInterfaceDescriptor =
        WebApiInterfaceDescriptor::new("CycleSecond", Some(&FIRST));
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    assert!(
        FIRST
            .register(scope)
            .unwrap_err()
            .to_string()
            .contains("cycle")
    );
}

#[derive(WebApiObject)]
#[webapi(fragment)]
struct SharedState {
    #[webapi(slot = "__sharedState")]
    value: u32,
}

#[test]
fn shared_fragments_preserve_target_identity_and_prototype() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let real = Derived::new().bind(scope).unwrap();
    let prototype = v8::Object::new(scope);
    assert_eq!(real.set_prototype(scope, prototype.into()), Some(true));
    SharedState::new(7).bind_into(scope, real).unwrap();
    assert!(
        real.get_prototype(scope)
            .unwrap()
            .strict_equals(prototype.into())
    );
    assert!(interfaces::TestDerived::is_instance(scope, real));
    assert!(interfaces::TestBase::is_instance(scope, real));
    assert_eq!(
        moli_v8_util::get_private_value(scope, real, "__sharedState")
            .unwrap()
            .uint32_value(scope),
        Some(7)
    );
}

#[test]
fn managed_failures_are_terminal_but_do_not_affect_explicit_receivers_or_shells() {
    use moli_v8_util::{
        WebApiIntrinsicKind, WebApiIntrinsicLookup, install_web_api_intrinsic_resolver,
    };
    use moli_webapi_declare::WebApiObjectDeclaration;

    #[derive(WebApiObject)]
    #[webapi(interface = interfaces::TestBase, prototype = "Object")]
    struct CustomShell {}

    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    eval(
        scope,
        "let reads = 0; Object.defineProperty(globalThis, 'TestBase', { get() { ++reads; return Object; } })",
    );
    install_web_api_intrinsic_resolver(scope, |_, name, kind| {
        assert_eq!(name, "TestBase");
        assert!(matches!(kind, WebApiIntrinsicKind::Instance));
        WebApiIntrinsicLookup::Managed(None)
    });
    assert!(Base::new().bind(scope).is_err());
    assert!(
        interfaces::TestBase::DESCRIPTOR
            .new_instance(scope)
            .is_err()
    );
    let plain = PlainObject::new(1).bind(scope).unwrap();
    assert!(web_api_object_type(scope, plain).is_none());
    let custom = CustomShell::new().bind(scope).unwrap();
    assert!(interfaces::TestBase::is_instance(scope, custom));
    let receiver = v8::Local::<v8::Object>::try_from(eval(scope, "Object.create(null)")).unwrap();
    assert!(
        Base::new()
            .bind_or_initialize(scope, Some(receiver))
            .is_err()
    );
    assert!(web_api_object_type(scope, receiver).is_none());
    let null = v8::null(scope);
    let receiver = moli_webapi_declare::web_api_object_with_prototype(scope, null.into());
    let bound = Base::new()
        .bind_or_initialize(scope, Some(receiver))
        .unwrap();
    assert_eq!(bound, receiver);
    assert!(bound.get_prototype(scope).unwrap().is_null());
    assert!(interfaces::TestBase::is_instance(scope, bound));
    assert_eq!(eval(scope, "reads").uint32_value(scope), Some(0));
}

#[test]
fn failed_declaration_fields_leave_a_template_instance_unbranded() {
    use moli_v8_util::{WebApiIntrinsicLookup, install_web_api_intrinsic_resolver};

    #[derive(WebApiObject)]
    #[webapi(interface = interfaces::TestBase)]
    struct InvalidPrototype {
        #[webapi(prototype)]
        prototype: i32,
    }

    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    install_web_api_intrinsic_resolver(scope, |scope, _, _| {
        let instance = moli_webapi_declare::web_api_object(scope);
        let global = scope.get_current_context().global(scope);
        moli_v8_util::set_private_value(scope, global, "allocated", instance.into());
        WebApiIntrinsicLookup::Managed(Some(instance))
    });
    assert!(InvalidPrototype::new(1).bind(scope).is_err());
    let global = context.global(scope);
    let instance = moli_v8_util::get_private_object(scope, global, "allocated").unwrap();
    assert!(web_api_object_type(scope, instance).is_none());
}

#[test]
fn unmanaged_factories_share_the_registered_prototype_even_when_the_global_changes() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let global = context.global(scope);
    moli_v8_util::initialize_ecmascript_intrinsic_registry(scope, global);
    let constructor = v8::Object::new(scope);
    let prototype = v8::Object::new(scope);
    assert!(moli_v8_util::register_ecmascript_intrinsic(
        scope,
        global,
        "TestBase",
        constructor,
        prototype
    ));
    eval(scope, "globalThis.TestBase = class {}");
    for instance in [
        Base::new().bind(scope).unwrap(),
        interfaces::TestBase::DESCRIPTOR
            .new_instance(scope)
            .unwrap(),
    ] {
        assert!(
            instance
                .get_prototype(scope)
                .unwrap()
                .strict_equals(prototype.into())
        );
        assert!(interfaces::TestBase::is_instance(scope, instance));
    }
}

mod catalog {
    moli_webapi_declare::declare_web_api_catalog! {
        Leaf = "Leaf Alias": Parent;
        Sibling: Parent;
        Parent: Root;
        Root;
        Other;
    }
}

#[test]
fn catalog_subclasses_share_native_checks_with_dynamic_extensions() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    catalog::CATALOG.install(scope, []).unwrap();
    let leaf = moli_webapi_declare::web_api_object(scope);
    catalog::Leaf::DESCRIPTOR.initialize(scope, leaf).unwrap();
    assert!(catalog::Parent::is_instance(scope, leaf));
    assert!(!catalog::Sibling::is_instance(scope, leaf));
    assert!(!catalog::Other::is_instance(scope, leaf));
    assert!(catalog::Root::DESCRIPTOR.initialize(scope, leaf).is_ok());
    assert_eq!(
        web_api_object_type(scope, leaf).unwrap().name(),
        "Leaf Alias"
    );

    register_web_api_interfaces(
        scope,
        [
            ("FutureLeaf", Some("AliasChild")),
            ("AliasChild", Some("Leaf Alias")),
        ],
    )
    .unwrap();
    let child = moli_webapi_declare::web_api_object(scope);
    initialize_web_api_object(scope, child, "FutureLeaf").unwrap();
    assert!(catalog::Root::is_instance(scope, child));
    assert!(catalog::Leaf::is_instance(scope, child));
    assert!(!catalog::Sibling::is_instance(scope, child));
    assert!(
        register_web_api_interfaces(
            scope,
            [
                ("Unpublished", Some("Parent")),
                ("Leaf Alias", Some("Other")),
            ]
        )
        .is_err()
    );
    let unpublished = moli_webapi_declare::web_api_object(scope);
    initialize_web_api_object(scope, unpublished, "Unpublished").unwrap();
    assert!(!catalog::Root::is_instance(scope, unpublished));
    assert!(catalog::Other::DESCRIPTOR.initialize(scope, leaf).is_err());
}

#[test]
fn installing_a_catalog_after_dynamic_brands_preserves_existing_ids() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let first = moli_webapi_declare::web_api_object(scope);
    initialize_web_api_object(scope, first, "AlreadyRegistered").unwrap();
    catalog::CATALOG.install(scope, []).unwrap();
    let second = moli_webapi_declare::web_api_object(scope);
    catalog::Leaf::DESCRIPTOR.initialize(scope, second).unwrap();
    assert_eq!(
        web_api_object_type(scope, first).unwrap().name(),
        "AlreadyRegistered"
    );
    assert!(!catalog::Root::is_instance(scope, first));
    assert!(catalog::Root::is_instance(scope, second));
}

#[test]
fn the_type_field_belongs_only_to_the_registered_native_template_family() {
    use moli_webapi_declare::{WebApiObjectTemplate, register_web_api_type_field};

    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    catalog::CATALOG.install(scope, []).unwrap();
    let root = catalog::Root::DESCRIPTOR.illegal_constructor_template(scope);
    assert!(root.instance_template(scope).set_internal_field_count(2));
    register_web_api_type_field(scope, root).unwrap();
    let child = catalog::Leaf::DESCRIPTOR.illegal_constructor_template(scope);
    child.inherit(root);
    let template = child.instance_template(scope);
    assert!(template.set_internal_field_count(2));
    let uninitialized = template.new_instance(scope).unwrap();
    assert!(web_api_object_type(scope, uninitialized).is_none());
    catalog::Root::DESCRIPTOR
        .initialize(scope, uninitialized)
        .unwrap();
    catalog::Leaf::DESCRIPTOR
        .initialize(scope, uninitialized)
        .unwrap();
    assert!(catalog::Leaf::is_instance(scope, uninitialized));

    let factory =
        WebApiObjectTemplate::new(v8::Global::new(scope, template), catalog::Leaf::DESCRIPTOR);
    let leaf = factory.new_instance(scope).unwrap();
    let id = v8::Local::<v8::Uint32>::try_from(leaf.get_internal_field(scope, 0).unwrap()).unwrap();
    assert!(leaf.set_prototype(scope, v8::null(scope).into()).unwrap());
    assert!(catalog::Root::is_instance(scope, leaf));
    assert!(catalog::Leaf::is_instance(scope, leaf));
    assert!(catalog::Other::DESCRIPTOR.initialize(scope, leaf).is_err());

    // A separate embedder can use the same field count and integer values.
    let foreign = v8::ObjectTemplate::new(scope);
    assert!(foreign.set_internal_field_count(2));
    let other = foreign.new_instance(scope).unwrap();
    assert!(other.set_internal_field(0, id.into()));
    assert!(other.set_prototype(scope, leaf.into()).unwrap());
    assert!(web_api_object_type(scope, other).is_none());
    assert!(catalog::Other::DESCRIPTOR.initialize(scope, other).is_err());
    assert!(web_api_object_type(scope, other).is_none());
    let unchanged =
        v8::Local::<v8::Uint32>::try_from(other.get_internal_field(scope, 0).unwrap()).unwrap();
    assert_eq!(id.value(), unchanged.value());
}

#[test]
fn a_factory_proves_only_its_own_fresh_layout_across_realms_and_late_registration() {
    use moli_webapi_declare::{WebApiObjectTemplate, register_web_api_type_field};

    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let first = v8::Context::new(scope, Default::default());
    let second = v8::Context::new(scope, Default::default());
    catalog::CATALOG.install(scope, []).unwrap();
    let root = catalog::Root::DESCRIPTOR.illegal_constructor_template(scope);
    assert!(root.instance_template(scope).set_internal_field_count(2));
    let child = catalog::Leaf::DESCRIPTOR.illegal_constructor_template(scope);
    child.inherit(root);
    let template = child.instance_template(scope);
    assert!(template.set_internal_field_count(2));
    let factory =
        WebApiObjectTemplate::new(v8::Global::new(scope, template), catalog::Leaf::DESCRIPTOR);
    {
        let scope = &mut v8::ContextScope::new(scope, first);
        assert!(factory.new_instance(scope).is_err());
    }

    register_web_api_type_field(scope, root).unwrap();
    let original = {
        let scope = &mut v8::ContextScope::new(scope, first);
        let original = factory.new_instance(scope).unwrap();
        assert!(
            v8::Local::<v8::Uint32>::try_from(original.get_internal_field(scope, 0).unwrap())
                .is_ok()
        );
        assert!(catalog::Root::is_instance(scope, original));
        assert!(
            original
                .set_prototype(scope, v8::null(scope).into())
                .unwrap()
        );
        register_web_api_interfaces(scope, [("Extension", Some("Leaf Alias"))]).unwrap();
        initialize_web_api_object(scope, original, "Extension").unwrap();
        original
    };
    for context in [second, first] {
        let scope = &mut v8::ContextScope::new(scope, context);
        let constructor = child.get_function(scope).unwrap();
        let prototype = v8::String::new(scope, "prototype").unwrap();
        let fake = v8::Object::new(scope);
        assert!(
            constructor
                .set(scope, prototype.into(), fake.into())
                .unwrap()
        );
        let next = factory.new_instance(scope).unwrap();
        assert_eq!(
            web_api_object_type(scope, next).unwrap().name(),
            "Leaf Alias"
        );
        assert!(catalog::Root::is_instance(scope, next));
        assert!(!implements_interface(scope, next, "Extension"));
        assert!(implements_interface(scope, original, "Extension"));
        assert!(catalog::Leaf::is_instance(scope, original));

        let raw = template.new_instance(scope).unwrap();
        assert!(raw.set_prototype(scope, original.into()).unwrap());
        assert!(web_api_object_type(scope, raw).is_none());
        assert!(web_api_object_type(scope, fake).is_none());
    }
}

#[test]
fn field_receivers_validate_arity_values_and_the_exact_proxy_on_every_use() {
    use moli_webapi_declare::{
        WebApiInstance, register_web_api_proxy, register_web_api_type_field,
    };

    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    catalog::CATALOG.install(scope, []).unwrap();
    let root = catalog::Root::DESCRIPTOR.illegal_constructor_template(scope);
    let template = root.instance_template(scope);
    assert!(template.set_internal_field_count(2));
    register_web_api_type_field(scope, root).unwrap();
    let target = template.new_instance(scope).unwrap();
    catalog::Leaf::DESCRIPTOR.initialize(scope, target).unwrap();
    let id = target.get_internal_field(scope, 0).unwrap();
    for count in [1, 3] {
        let derived = catalog::Leaf::DESCRIPTOR.illegal_constructor_template(scope);
        derived.inherit(root);
        let template = derived.instance_template(scope);
        assert!(template.set_internal_field_count(count));
        let object = template.new_instance(scope).unwrap();
        assert!(object.set_internal_field(0, id));
        assert!(web_api_object_type(scope, object).is_none());
        assert!(
            catalog::Other::DESCRIPTOR
                .initialize(scope, object)
                .is_err()
        );
        assert!(web_api_object_type(scope, object).is_none());
        let unchanged =
            v8::Local::<v8::Uint32>::try_from(object.get_internal_field(scope, 0).unwrap())
                .unwrap();
        assert_eq!(
            unchanged.value(),
            v8::Local::<v8::Uint32>::try_from(id).unwrap().value()
        );
    }

    let handler =
        v8::Local::<v8::Object>::try_from(eval(scope, "({ get() { throw Error('trap') } })"))
            .unwrap();
    let proxy = v8::Proxy::new(scope, target, handler).unwrap();
    register_web_api_proxy(scope, proxy).unwrap();
    let fake = v8::Proxy::new(scope, target, handler).unwrap();
    let bases = [catalog::Other::DESCRIPTOR, catalog::Parent::DESCRIPTOR];
    assert!(WebApiInstance::resolve_any(scope, fake.into(), &bases).is_none());
    assert_eq!(
        WebApiInstance::resolve_any(scope, proxy.into(), &bases)
            .unwrap()
            .target(),
        target
    );
    for source in [
        "null",
        "'0'",
        "-0",
        "-1",
        "0.5",
        "NaN",
        "Infinity",
        "4294967295",
        "4294967296",
        "({valueOf() {throw Error('coerced')}})",
    ] {
        let value = eval(scope, source);
        assert!(target.set_internal_field(0, value.into()));
        assert!(web_api_object_type(scope, target).is_none(), "{source}");
        assert!(
            web_api_object_type(scope, proxy.into()).is_none(),
            "{source}"
        );
    }
    assert!(target.set_internal_field(0, id));
    assert!(catalog::Root::is_instance(scope, proxy.into()));
    proxy.revoke();
    assert!(web_api_object_type(scope, proxy.into()).is_none());
    assert!(catalog::Leaf::is_instance(scope, target));
}

#[test]
fn native_templates_of_different_widths_reserve_field_zero() {
    use moli_webapi_declare::{WebApiObjectTemplate, register_web_api_type_field};
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    catalog::CATALOG.install(scope, []).unwrap();
    let root = catalog::Root::DESCRIPTOR.illegal_constructor_template(scope);
    let other = catalog::Other::DESCRIPTOR.illegal_constructor_template(scope);
    assert!(root.instance_template(scope).set_internal_field_count(2));
    let layout = other.instance_template(scope);
    assert!(layout.set_internal_field_count(5));
    register_web_api_type_field(scope, root).unwrap();
    register_web_api_type_field(scope, other).unwrap();
    assert!(register_web_api_type_field(scope, root).is_err());

    let item = layout.new_instance(scope).unwrap();
    let payload = v8::Object::new(scope);
    assert!(item.set_internal_field(4, payload.into()));
    catalog::Other::DESCRIPTOR.initialize(scope, item).unwrap();
    assert!(catalog::Other::is_instance(scope, item));
    assert!(!catalog::Root::is_instance(scope, item));
    let actual = item.get_internal_field(scope, 4).unwrap();
    assert_eq!(actual, payload);
    let id = v8::Local::<v8::Uint32>::try_from(item.get_internal_field(scope, 0).unwrap()).unwrap();
    let factory =
        WebApiObjectTemplate::new(v8::Global::new(scope, layout), catalog::Other::DESCRIPTOR);
    for _ in 0..2 {
        let fresh = factory.new_instance(scope).unwrap();
        assert_eq!(
            id.value(),
            v8::Local::<v8::Uint32>::try_from(fresh.get_internal_field(scope, 0).unwrap())
                .unwrap()
                .value()
        );
        assert!(catalog::Other::is_instance(scope, fresh));
    }
    let unrelated = v8::ObjectTemplate::new(scope);
    assert!(unrelated.set_internal_field_count(5));
    let forged = unrelated.new_instance(scope).unwrap();
    assert!(forged.set_internal_field(0, id.into()));
    assert!(forged.set_prototype(scope, item.into()).unwrap());
    assert!(web_api_object_type(scope, forged).is_none());
    assert!(catalog::Root::DESCRIPTOR.initialize(scope, forged).is_err());
    assert!(web_api_object_type(scope, forged).is_none());
    assert_eq!(
        id.value(),
        v8::Local::<v8::Uint32>::try_from(forged.get_internal_field(scope, 0).unwrap())
            .unwrap()
            .value()
    );
    let first = root.instance_template(scope).new_instance(scope).unwrap();
    catalog::Root::DESCRIPTOR.initialize(scope, first).unwrap();
    assert!(catalog::Root::is_instance(scope, first));
}

#[test]
fn independent_native_families_share_a_type_slot_without_sharing_brands() {
    use moli_webapi_declare::{WebApiObjectTemplate, register_web_api_type_field};

    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    catalog::CATALOG.install(scope, []).unwrap();

    let root = catalog::Root::DESCRIPTOR.illegal_constructor_template(scope);
    let other = catalog::Other::DESCRIPTOR.illegal_constructor_template(scope);
    let same_name = catalog::Other::DESCRIPTOR.illegal_constructor_template(scope);
    for constructor in [root, other, same_name] {
        assert!(
            constructor
                .instance_template(scope)
                .set_internal_field_count(2)
        );
    }
    register_web_api_type_field(scope, root).unwrap();
    let original = root.instance_template(scope).new_instance(scope).unwrap();
    catalog::Root::DESCRIPTOR
        .initialize(scope, original)
        .unwrap();
    let marker = v8::Symbol::new(scope, None);
    assert!(original.set_internal_field(1, marker.into()));

    register_web_api_type_field(scope, other).unwrap();
    assert!(register_web_api_type_field(scope, root).is_err());
    assert!(register_web_api_type_field(scope, other).is_err());
    let template = other.instance_template(scope);
    let factory =
        WebApiObjectTemplate::new(v8::Global::new(scope, template), catalog::Other::DESCRIPTOR);
    for _ in 0..2 {
        let member = factory.new_instance(scope).unwrap();
        let id = member.get_internal_field(scope, 0).unwrap();
        assert!(v8::Local::<v8::Uint32>::try_from(id).is_ok());
        assert!(member.set_prototype(scope, original.into()).unwrap());
        assert!(catalog::Other::is_instance(scope, member));
        assert!(!catalog::Root::is_instance(scope, member));
        let decoy = same_name
            .instance_template(scope)
            .new_instance(scope)
            .unwrap();
        assert!(decoy.set_internal_field(0, id));
        assert!(decoy.set_prototype(scope, member.into()).unwrap());
        assert!(web_api_object_type(scope, decoy).is_none());
    }
    assert_eq!(
        v8::Local::<v8::Symbol>::try_from(original.get_internal_field(scope, 1).unwrap()).unwrap(),
        marker
    );
    assert!(catalog::Root::is_instance(scope, original));
    assert!(!catalog::Other::is_instance(scope, original));
}

#[test]
fn constructor_and_private_shells_share_field_zero_without_sharing_a_prototype() {
    use moli_webapi_declare::{
        register_web_api_constructor, web_api_object, web_api_object_template,
    };
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    catalog::CATALOG.install(scope, []).unwrap();
    let descriptor = catalog::Leaf::DESCRIPTOR;
    let constructor = descriptor.illegal_constructor_template(scope);
    register_web_api_constructor(scope, descriptor, constructor).unwrap();
    let instance = constructor
        .instance_template(scope)
        .new_instance(scope)
        .unwrap();
    let shell = web_api_object(scope);
    let other = web_api_object_template(scope, 5)
        .new_instance(scope)
        .unwrap();
    for object in [instance, shell, other] {
        assert!(web_api_object_type(scope, object).is_none());
        descriptor.initialize(scope, object).unwrap();
        let id = object.get_internal_field(scope, 0).unwrap();
        assert!(v8::Local::<v8::Uint32>::try_from(id).is_ok());
        assert!(catalog::Leaf::is_instance(scope, object));
        assert!(object.set_internal_field(0, v8::undefined(scope).into()));
        assert!(web_api_object_type(scope, object).is_none());
    }
}

#[test]
fn constructor_refinement_does_not_cross_sibling_templates() {
    use moli_webapi_declare::register_web_api_constructor;

    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    catalog::CATALOG.install(scope, []).unwrap();
    let leaf = catalog::Leaf::DESCRIPTOR;
    let parent = catalog::Parent::DESCRIPTOR;
    let sibling = catalog::Sibling::DESCRIPTOR;
    let constructor = leaf.illegal_constructor_template(scope);
    register_web_api_constructor(scope, leaf, constructor).unwrap();
    let instance = constructor
        .instance_template(scope)
        .new_instance(scope)
        .unwrap();
    assert!(sibling.initialize(scope, instance).is_err());
    assert!(web_api_object_type(scope, instance).is_none());

    parent.initialize(scope, instance).unwrap();
    assert!(catalog::Parent::is_instance(scope, instance));
    assert!(sibling.initialize(scope, instance).is_err());
    assert_eq!(
        web_api_object_type(scope, instance).unwrap().name(),
        parent.name()
    );
    leaf.initialize(scope, instance).unwrap();
    assert!(catalog::Leaf::is_instance(scope, instance));
    assert!(!catalog::Sibling::is_instance(scope, instance));
}

#[test]
fn native_inheritance_preserves_the_concrete_constructor_during_base_initialization() {
    use moli_webapi_declare::register_web_api_constructor;

    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    v8::scope!(let scope, &mut isolate);
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let parent = catalog::Parent::DESCRIPTOR;
    let leaf = catalog::Leaf::DESCRIPTOR;
    let sibling = catalog::Sibling::DESCRIPTOR;
    let base = parent.illegal_constructor_template(scope);
    register_web_api_constructor(scope, parent, base).unwrap();
    let derived = leaf.illegal_constructor_template(scope);
    derived.inherit(base);
    register_web_api_constructor(scope, leaf, derived).unwrap();

    let first = derived
        .instance_template(scope)
        .new_instance(scope)
        .unwrap();
    parent.initialize(scope, first).unwrap();
    assert!(sibling.initialize(scope, first).is_err());
    leaf.initialize(scope, first).unwrap();
    let original = first.get_internal_field(scope, 0).unwrap();

    let second = base.instance_template(scope).new_instance(scope).unwrap();
    parent.initialize(scope, second).unwrap();
    sibling.initialize(scope, second).unwrap();
    assert!(catalog::Sibling::is_instance(scope, second));
    let borrowed = second.get_internal_field(scope, 0).unwrap();
    assert!(first.set_internal_field(0, borrowed));
    assert!(web_api_object_type(scope, first).is_none());
    assert!(first.set_internal_field(0, original));
    assert!(catalog::Leaf::is_instance(scope, first));
}

#[test]
fn ordinary_holders_use_the_creation_realms_intrinsic_prototype() {
    use moli_webapi_declare::{
        web_api_object, web_api_object_template, web_api_object_with_prototype,
    };

    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    v8::scope!(let scope, &mut isolate);
    let first = v8::Context::new(scope, Default::default());
    let second = v8::Context::new(scope, Default::default());
    for context in [first, second, first] {
        let scope = &mut v8::ContextScope::new(scope, context);
        // A custom holder can be the first user of this native family.
        let other = web_api_object_template(scope, 2)
            .new_instance(scope)
            .unwrap();
        let ordinary = v8::Object::new(scope);
        let intrinsic = ordinary.get_prototype(scope).unwrap();
        let global = context.global(scope);
        let key = v8::String::new(scope, "Object").unwrap();
        assert_eq!(
            global.set(scope, key.into(), v8::null(scope).into()),
            Some(true)
        );

        let holder = web_api_object(scope);
        assert!(
            holder
                .get_prototype(scope)
                .unwrap()
                .strict_equals(intrinsic)
        );
        assert_eq!(holder.get_creation_context(scope).unwrap(), context);
        assert!(web_api_object_type(scope, holder).is_none());
        catalog::Leaf::DESCRIPTOR.initialize(scope, holder).unwrap();
        assert!(catalog::Leaf::is_instance(scope, holder));
        assert!(web_api_object_type(scope, ordinary).is_none());

        let custom = web_api_object_with_prototype(scope, other.into());
        assert!(
            custom
                .get_prototype(scope)
                .unwrap()
                .strict_equals(other.into())
        );
        let fresh = web_api_object(scope);
        assert!(fresh.get_prototype(scope).unwrap().strict_equals(intrinsic));
        assert!(web_api_object_type(scope, fresh).is_none());
    }
}
