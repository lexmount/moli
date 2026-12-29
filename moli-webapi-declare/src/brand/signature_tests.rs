use std::{cell::Cell, pin::pin};

use moli_v8_test_util::ensure_v8;
use moli_v8_util::v8str;

use crate::{
    WebApiFunctionTemplate, WebApiFunctionTemplateDeclaration, register_web_api_constructor,
};

thread_local! {
    pub(super) static RESOLVED: Cell<usize> = const { Cell::new(0) };
    pub(super) static SIGNED: Cell<usize> = const { Cell::new(0) };
}

mod interfaces {
    crate::declare_web_api_catalog! {
        Base;
        Sample: Base;
        Sibling: Base;
    }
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
    v8::Script::compile(scope, source, None)
        .unwrap()
        .run(scope)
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
    assert!(super::getter_signature(scope, sample, owner).is_none());
    register_web_api_constructor(scope, base, other).unwrap();
    register_web_api_constructor(scope, sample, owner).unwrap();
    assert!(super::getter_signature(scope, base, other).is_none());
    assert!(super::getter_signature(scope, sample, other).is_none());
    assert!(super::getter_signature(scope, sample, owner).is_some());

    let second = sample.illegal_constructor_template(scope);
    register_web_api_constructor(scope, sample, second).unwrap();
    assert!(super::getter_signature(scope, sample, owner).is_none());

    let sibling = interfaces::Sibling::DESCRIPTOR;
    let third = sibling.illegal_constructor_template(scope);
    register_web_api_constructor(scope, sibling, third).unwrap();
    crate::register_web_api_interfaces(scope, [("Extension", Some("Sibling"))]).unwrap();
    assert!(super::getter_signature(scope, sibling, third).is_none());
}
