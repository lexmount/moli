use std::{cell::Cell, pin::pin};

use moli_v8_test_util::ensure_v8;
use moli_v8_util::v8str;

use crate::{
    WebApiFunctionTemplate, WebApiFunctionTemplateDeclaration, register_web_api_constructor,
};

thread_local! {
    pub(super) static RESOLVED: Cell<usize> = const { Cell::new(0) };
    pub(super) static SIGNED: Cell<usize> = const { Cell::new(0) };
    pub(super) static OWNERSHIP_CHECKS: Cell<usize> = const { Cell::new(0) };
}

mod interfaces {
    crate::declare_web_api_catalog! {
        Base;
        Sample: Base;
        Sibling: Base;
    }
}

#[test]
fn shared_signature_requires_two_registered_leaf_types_and_a_matching_field() {
    mod pair {
        crate::declare_web_api_catalog! {
            First;
            Second;
        }
    }
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let pair = [pair::First::DESCRIPTOR, pair::Second::DESCRIPTOR];
    let [first, second] = pair.map(|interface| {
        let template = interface.illegal_constructor_template(scope);
        register_web_api_constructor(scope, interface, template).unwrap();
        template
    });
    let prototype = first.prototype_template(scope);
    super::register_shared_receiver(scope, first, pair);
    assert!(super::shared_prototype_signature(scope, pair, prototype).is_none());
    crate::enable_web_api_signatures(scope);
    super::register_shared_receiver(scope, first, pair);
    assert!(super::shared_prototype_signature(scope, pair, prototype).is_some());
    assert!(
        super::shared_prototype_signature(scope, pair, second.prototype_template(scope)).is_none()
    );
    super::register_shared_receiver(scope, second, pair);
    let a = first.instance_template(scope).new_instance(scope).unwrap();
    let b = second.instance_template(scope).new_instance(scope).unwrap();
    assert!(super::signed_shared_instance(scope, a, pair).is_none());
    pair[0].initialize(scope, a).unwrap();
    pair[1].initialize(scope, b).unwrap();
    for (object, interface) in [(a, pair[0]), (b, pair[1])] {
        let instance = super::signed_shared_instance(scope, object, pair).unwrap();
        assert_eq!(instance.ty().name(), interface.name());
    }
    assert!(a.set_internal_field(0, b.get_internal_field(scope, 0).unwrap()));
    assert!(super::signed_shared_instance(scope, a, pair).is_none());
}

fn read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if args.length() > 0 {
        let _ = args.get(0).to_string(scope);
    }
    if args.data().is_undefined() {
        rv.set(target.into());
    } else {
        rv.set(args.data());
    }
}

fn echo<'s>(
    _: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    rv.set(args.data());
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = interfaces::Sample, enumerable)]
struct Properties {
    #[webapi(accessor_property, signature_getter = read)]
    value: (),
    #[webapi(accessor_property, getter = echo)]
    ordinary: (),
    #[webapi(accessor_property, signature_getter = read, data = 7, setter = echo, setter_data = 8)]
    other: (),
    #[webapi(accessor_property, signature_getter = read, symbol = "iterator")]
    symbol: (),
}

fn eval<'s>(scope: &mut v8::PinScope<'s, '_>, js: &'static str) -> bool {
    let source = v8str(scope, js);
    let script = v8::Script::compile(scope, source, None).unwrap();
    moli_v8_util::js::pending::run(scope, script)
        .unwrap()
        .is_true()
}

#[test]
fn signed_and_checked_getters_validate_the_same_objects_before_conversion() {
    ensure_v8();
    for (registered, dynamic) in [(false, false), (true, false), (true, true)] {
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        if dynamic {
            crate::register_web_api_interfaces(scope, [("Earlier", None)]).unwrap();
        }
        let interface = interfaces::Sample::DESCRIPTOR;
        let owner = interface.illegal_constructor_template(scope);
        register_web_api_constructor(scope, interface, owner).unwrap();
        if registered {
            Properties::initialize_registered_prototype(scope, owner);
        } else {
            let prototype = owner.prototype_template(scope);
            Properties::initialize_prototype_template(scope, prototype);
        }
        let object = owner.instance_template(scope).new_instance(scope).unwrap();
        let global = context.global(scope);
        global
            .set(scope, v8str(scope, "obj").into(), object.into())
            .unwrap();
        let raw = Properties::accessor_getter_callback("value").unwrap();
        let raw = v8::Function::builder_raw(raw).build(scope).unwrap();
        global
            .set(scope, v8str(scope, "raw").into(), raw.into())
            .unwrap();
        assert!(eval(
            scope,
            r#"
            const proto = Object.getPrototypeOf(obj);
            const desc = key => Object.getOwnPropertyDescriptor(proto, key);
            const {get, set, enumerable, configurable} = desc('value');
            let conversions = 0, traps = 0;
            const effect = { toString() { ++conversions; return 'effect'; } };
            function rejects(fn, value) {
                try { fn.call(value, effect); return false; }
                catch (e) { return e instanceof TypeError && e.message === 'Illegal invocation'; }
            }
            get.name === 'get value' && get.length === 0 && !set && enumerable && configurable &&
            !('prototype' in get) && rejects(get, obj) && rejects(raw, obj)
        "#
        ));
        interface.initialize(scope, object).unwrap();
        SIGNED.set(0);
        RESOLVED.set(0);
        assert!(eval(
            scope,
            r#"
            obj.value === obj && get.call(obj) === obj && Reflect.get(proto, 'value', obj) === obj &&
            obj.other === 7 && obj[Symbol.iterator] === obj
        "#
        ));
        let signed = registered && !dynamic;
        assert_eq!(
            (SIGNED.take(), RESOLVED.take()),
            if signed { (5, 0) } else { (0, 5) }
        );
        assert!(eval(
            scope,
            r#"
            raw.call(obj) === obj && obj.ordinary === undefined && desc('other').set.call(obj, 1) === 8
        "#
        ));
        assert_eq!((SIGNED.take(), RESOLVED.take()), (0, 3));
        assert!(eval(
            scope,
            r#"
            const revoked = Proxy.revocable(obj, {});
            revoked.revoke();
            const proxy = new Proxy(obj, {getPrototypeOf() { ++traps; }, get() { ++traps; }});
            [null, undefined, {}, proto, Object.create(obj), proxy, revoked.proxy].every(o => rejects(get, o)) &&
            traps === 0 && conversions === 0
        "#
        ));
        assert_eq!(SIGNED.take(), 0);
        if signed {
            assert_eq!(RESOLVED.take(), 0);
        }
        let field = object.get_internal_field(scope, 0).unwrap();
        let sibling = crate::web_api_object(scope);
        interfaces::Sibling::DESCRIPTOR
            .initialize(scope, sibling)
            .unwrap();
        for wrong in [
            v8::undefined(scope).into(),
            v8str(scope, "1").into(),
            sibling.get_internal_field(scope, 0).unwrap(),
        ] {
            assert!(object.set_internal_field(0, wrong));
            assert!(eval(scope, "rejects(get, obj) && conversions === 0"));
        }
        assert!(object.set_internal_field(0, field));
        let handler = v8::Object::new(scope);
        let native = v8::Proxy::new(scope, object, handler).unwrap();
        crate::register_web_api_proxy(scope, native).unwrap();
        global
            .set(scope, v8str(scope, "native").into(), native.into())
            .unwrap();
        assert!(eval(
            scope,
            "raw.call(native) === obj && get.call(obj, effect) === obj && conversions === 1"
        ));
        if !signed {
            assert!(eval(scope, "get.call(native) === obj"));
        }
    }
}

#[test]
fn a_signature_requires_a_unique_registered_leaf_in_the_installed_catalog() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let base = interfaces::Base::DESCRIPTOR;
    let sample = interfaces::Sample::DESCRIPTOR;
    let owner = sample.illegal_constructor_template(scope);
    let other = base.illegal_constructor_template(scope);
    assert!(super::receiver_signature(scope, sample, owner).is_none());
    register_web_api_constructor(scope, base, other).unwrap();
    register_web_api_constructor(scope, sample, owner).unwrap();
    assert!(super::receiver_signature(scope, base, other).is_none());
    assert!(super::receiver_signature(scope, sample, other).is_none());
    assert!(super::receiver_signature(scope, sample, owner).is_some());

    let second = sample.illegal_constructor_template(scope);
    register_web_api_constructor(scope, sample, second).unwrap();
    assert!(super::receiver_signature(scope, sample, owner).is_none());

    let sibling = interfaces::Sibling::DESCRIPTOR;
    let third = sibling.illegal_constructor_template(scope);
    register_web_api_constructor(scope, sibling, third).unwrap();
    crate::register_web_api_interfaces(scope, [("Extension", Some("Sibling"))]).unwrap();
    assert!(super::receiver_signature(scope, sibling, third).is_none());
}

fn concrete_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: crate::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    assert!(instance.implements(scope, interfaces::Base::DESCRIPTOR));
    if args.length() > 0 && args.get(0).to_string(scope).is_none() {
        return;
    }
    rv.set(v8str(scope, instance.ty().name()).into());
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = interfaces::Base, signature)]
struct Batch {
    #[webapi(method, resolved_callback = concrete_type, length = 1)]
    identify: (),
    #[webapi(method, callback = echo)]
    regular: (),
    #[webapi(accessor_property, resolved_getter = concrete_type, resolved_setter = concrete_type)]
    kind: (),
    #[webapi(accessor_property, getter = echo, setter = echo, receiver_access_check = "getter")]
    guarded: (),
    #[webapi(method, callback = echo, signature = false)]
    excluded: (),
    #[webapi(accessor_property, signature_getter = read)]
    target: (),
    #[webapi(accessor_property, signature_getter = read, signature = false)]
    checked_target: (),
    #[webapi(accessor_property, getter = echo, setter = echo, returns_promise)]
    ready: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = interfaces::Base, signature)]
struct Aliases {
    #[webapi(method, callback = echo, length = 1, data = 11)]
    original: (),
    #[webapi(alias = "original", symbol = "iterator")]
    alias: (),
    #[webapi(accessor_property, getter = echo, setter = echo, data = 12, setter_data = 13)]
    item: (),
    #[webapi(method, callback = echo, receiver = [interfaces::Sample])]
    restricted: (),
}

#[derive(Default, crate::WebApiObject)]
#[webapi(fragment, receiver = [interfaces::Base], signature)]
struct LateMembers {
    #[webapi(method, resolved_callback = concrete_type)]
    identify_late: (),
    #[webapi(accessor_property, resolved_getter = concrete_type)]
    kind_late: (),
    #[webapi(method, callback = echo, returns_promise)]
    async_late: (),
}

#[test]
fn managed_members_preserve_concrete_types_and_check_each_callback_independently() {
    ensure_v8();
    for enabled in [false, true] {
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let base = interfaces::Base::DESCRIPTOR;
        let child = interfaces::Sample::DESCRIPTOR;
        base.register(scope).unwrap();
        if enabled {
            crate::enable_web_api_signatures(scope);
        }
        let owner = Batch::build(scope);
        let prototype = owner.prototype_template(scope);
        Aliases::initialize_prototype_template(scope, prototype);
        let private = v8::ObjectTemplate::new(scope);
        assert!(super::prototype_signature(scope, base, private).is_none());

        let derived = child.illegal_constructor_template(scope);
        register_web_api_constructor(scope, child, derived).unwrap();
        derived.inherit(owner);
        let object = owner.instance_template(scope).new_instance(scope).unwrap();
        let sample = derived
            .instance_template(scope)
            .new_instance(scope)
            .unwrap();
        let proto = object
            .get_prototype(scope)
            .unwrap()
            .to_object(scope)
            .unwrap();
        LateMembers::default().initialize(scope, proto).unwrap();
        let global = context.global(scope);
        let raw = Batch::accessor_setter_callback("kind").unwrap();
        let raw = v8::Function::builder_raw(raw).build(scope).unwrap();
        for (name, value) in [("obj", object), ("child", sample), ("raw", raw.into())] {
            assert_eq!(
                global.set(scope, v8str(scope, name).into(), value.into()),
                Some(true)
            );
        }
        assert!(eval(
            scope,
            r#"
            const proto = Object.getPrototypeOf(obj);
            const desc = key => Object.getOwnPropertyDescriptor(proto, key);
            let conversions = 0;
            const effect = {toString() { conversions++; return 'input'; }};
            function rejects(fn, receiver) {
                try { fn.call(receiver, effect); return false; }
                catch (e) { return e instanceof TypeError; }
            }
            const calls = [proto.identify, desc('kind').get, desc('kind').set,
                desc('target').get, raw, proto.identifyLate, desc('kindLate').get];
            calls.every(fn => rejects(fn, obj) && rejects(fn, child)) && conversions === 0
        "#
        ));
        base.initialize(scope, object).unwrap();
        child.initialize(scope, sample).unwrap();
        SIGNED.set(0);
        RESOLVED.set(0);
        assert!(eval(
            scope,
            r#"
            obj.kindLate === 'Base' && child.identifyLate() === 'Sample' &&
            proto.asyncLate.call({}).catch(() => {}) instanceof Promise
        "#
        ));
        assert_eq!(
            (SIGNED.take(), RESOLVED.take()),
            if enabled { (2, 1) } else { (0, 3) }
        );
        assert!(eval(
            scope,
            r#"
            obj.identify(effect) === 'Base' && obj.regular() === undefined &&
            obj.kind === 'Base' && desc('kind').set.call(obj, effect) === 'Base' &&
            proto.original === proto[Symbol.iterator] && obj.original('x') === 11 &&
            obj.item === 12 && desc('item').set.call(obj, true) === 13 &&
            desc('guarded').set.call(obj, 1) === undefined &&
            desc('ready').set.call(obj, true) === undefined && conversions === 2
        "#
        ));
        assert_eq!(
            (SIGNED.take(), RESOLVED.take()),
            if enabled { (9, 0) } else { (0, 9) }
        );
        assert!(eval(
            scope,
            r#"
            child.kind === 'Sample' && proto.identify.call(child) === 'Sample' &&
            raw.call(child, effect) === 'Sample' && conversions === 3 &&
            child.guarded === undefined && child.excluded() === undefined &&
            child.target === child && child.checkedTarget === child &&
            child.restricted() === undefined && rejects(proto.restricted, obj) &&
            desc('ready').get.call({}).catch(() => {}) instanceof Promise
        "#
        ));
        assert_eq!(
            (SIGNED.take(), RESOLVED.take()),
            if enabled { (3, 7) } else { (0, 10) }
        );
        assert!(eval(
            scope,
            r#"
            [Object.create(obj), new Proxy(obj, {}), {}, null].every(
                o => calls.every(fn => rejects(fn, o))) && conversions === 3
        "#
        ));
        OWNERSHIP_CHECKS.set(0);
        assert!(eval(scope, "child.kind === 'Sample'"));
        assert_eq!(OWNERSHIP_CHECKS.take(), usize::from(!enabled));

        let sample_id = sample.get_internal_field(scope, 0).unwrap();
        let id = v8::Local::<v8::Uint32>::try_from(sample_id)
            .unwrap()
            .value();
        let string = v8::String::new(scope, &id.to_string()).unwrap();
        let fraction = v8::Number::new(scope, f64::from(id) + 0.5);
        for invalid in [string.into(), fraction.into()] {
            assert!(sample.set_internal_field(0, invalid));
            assert!(eval(
                scope,
                "calls.every(fn => rejects(fn, child)) && conversions === 3"
            ));
        }

        // A single registered child cannot claim an unregistered sibling's ID.
        let sibling = crate::web_api_object(scope);
        interfaces::Sibling::DESCRIPTOR
            .initialize(scope, sibling)
            .unwrap();
        assert!(sample.set_internal_field(0, sibling.get_internal_field(scope, 0).unwrap()));
        assert!(eval(
            scope,
            "calls.every(fn => rejects(fn, child)) && conversions === 3"
        ));

        // The signed base callback already ran on Sample. Register a second
        // constructor and check that it cannot claim Sample's ID either.
        let other = interfaces::Sibling::DESCRIPTOR;
        let template = other.illegal_constructor_template(scope);
        register_web_api_constructor(scope, other, template).unwrap();
        template.inherit(owner);
        let late = template
            .instance_template(scope)
            .new_instance(scope)
            .unwrap();
        other.initialize(scope, late).unwrap();
        assert_eq!(
            global.set(scope, v8str(scope, "late").into(), late.into()),
            Some(true)
        );
        OWNERSHIP_CHECKS.set(0);
        assert!(eval(scope, "late.kind === 'Sibling'"));
        assert_eq!(OWNERSHIP_CHECKS.take(), 1);
        assert!(late.set_internal_field(0, sample_id));
        assert!(eval(
            scope,
            "calls.every(fn => rejects(fn, late)) && conversions === 3"
        ));
    }
}
