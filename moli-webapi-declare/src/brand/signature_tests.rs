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
    const FLAG: crate::WebApiSnapshot = crate::WebApiSnapshot::Boolean(false);
    #[derive(WebApiFunctionTemplate)]
    #[webapi(interface = pair::First, receiver = [pair::First, pair::Second], signature)]
    struct PairMethods {
        #[webapi(method, snapshot = FLAG)]
        flag: (),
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
    assert!(!super::has_shared_receiver_parent(scope, first));
    assert!(super::shared_prototype_signature(scope, pair, prototype).is_none());
    crate::enable_web_api_signatures(scope);
    super::register_shared_receiver(scope, first, pair);
    assert!(super::shared_prototype_signature(scope, pair, prototype).is_some());
    assert!(
        super::shared_prototype_signature(scope, pair, second.prototype_template(scope)).is_none()
    );
    assert!(super::has_shared_receiver_parent(scope, first));
    assert!(!super::has_shared_receiver_parent(scope, second));
    PairMethods::initialize_prototype_template(scope, prototype);
    // An extension between the two installs disables *new* signatures.
    // The second template must still inherit the root of the first one.
    crate::register_web_api_interfaces(scope, [("Late", Some("Second"))]).unwrap();
    super::register_shared_receiver(scope, second, pair);
    assert!(super::has_shared_receiver_parent(scope, second));
    for template in [first, second] {
        assert!(
            super::shared_prototype_signature(scope, pair, template.prototype_template(scope))
                .is_none()
        );
    }
    let a = first.instance_template(scope).new_instance(scope).unwrap();
    let b = second.instance_template(scope).new_instance(scope).unwrap();
    {
        let registry = super::registry(scope);
        let registry = registry.borrow();
        let root = v8::Local::new(scope, registry.shared_parents.values().next().unwrap());
        assert!(root.has_instance(a.into()) && root.has_instance(b.into()));
    }
    let global = context.global(scope);
    for (key, object) in [("a", a), ("b", b)] {
        global
            .set(scope, v8str(scope, key).into(), object.into())
            .unwrap();
    }
    assert!(eval(
        scope,
        r#"
        const flag = a.flag;
        function rejected(object) {
            try { flag.call(object); return false; }
            catch (error) { return error instanceof TypeError; }
        }
        rejected(a) && rejected(b) && rejected({});
    "#
    ));
    assert!(super::signed_shared_instance(scope, a, pair).is_none());
    pair[0].initialize(scope, a).unwrap();
    pair[1].initialize(scope, b).unwrap();
    for (object, interface) in [(a, pair[0]), (b, pair[1])] {
        let instance = super::signed_shared_instance(scope, object, pair).unwrap();
        assert_eq!(instance.ty().name(), interface.name());
    }
    assert!(eval(
        scope,
        r#"
        Object.setPrototypeOf(a, null);
        flag.length === 0 && flag.name === 'flag' &&
        flag.call(a) === false && flag.call(b) === false &&
        rejected(new Proxy(a, {}));
    "#
    ));
    assert!(a.set_internal_field(0, b.get_internal_field(scope, 0).unwrap()));
    assert!(super::signed_shared_instance(scope, a, pair).is_none());
    assert!(eval(scope, "rejected(a) && flag.call(b) === false"));
}

fn read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: crate::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if args.length() > 0 {
        let _ = args.get(0).to_string(scope);
    }
    if args.data().is_undefined() {
        rv.set(instance.target().into());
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
#[webapi(interface = interfaces::Sample, enumerable, signature)]
struct Properties {
    #[webapi(accessor_property, resolved_getter = read)]
    value: (),
    #[webapi(accessor_property, getter = echo, signature = false)]
    ordinary: (),
    #[webapi(accessor_property, resolved_getter = read, data = 7, setter = echo, setter_data = 8)]
    other: (),
    #[webapi(accessor_property, resolved_getter = read, symbol = "iterator")]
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
    for (enabled, dynamic) in [(false, false), (true, false), (true, true)] {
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
        if enabled {
            crate::enable_web_api_signatures(scope);
        }
        let prototype = owner.prototype_template(scope);
        Properties::initialize_prototype_template(scope, prototype);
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
        let signed = enabled && !dynamic;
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
        assert_eq!(
            (SIGNED.take(), RESOLVED.take()),
            if signed { (1, 2) } else { (0, 3) }
        );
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
fn a_signature_requires_a_unique_registered_template_in_the_installed_catalog() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let base = interfaces::Base::DESCRIPTOR;
    let sample = interfaces::Sample::DESCRIPTOR;
    let owner = sample.illegal_constructor_template(scope);
    let other = base.illegal_constructor_template(scope);
    assert!(super::prototype_signature(scope, sample, owner.prototype_template(scope)).is_none());
    register_web_api_constructor(scope, base, other).unwrap();
    register_web_api_constructor(scope, sample, owner).unwrap();
    assert!(super::prototype_signature(scope, base, other.prototype_template(scope)).is_none());
    crate::enable_web_api_signatures(scope);
    assert!(super::prototype_signature(scope, base, other.prototype_template(scope)).is_some());
    assert!(super::prototype_signature(scope, sample, other.prototype_template(scope)).is_none());
    assert!(super::prototype_signature(scope, sample, owner.prototype_template(scope)).is_some());

    let second = sample.illegal_constructor_template(scope);
    register_web_api_constructor(scope, sample, second).unwrap();
    assert!(super::prototype_signature(scope, sample, owner.prototype_template(scope)).is_none());

    let sibling = interfaces::Sibling::DESCRIPTOR;
    let third = sibling.illegal_constructor_template(scope);
    register_web_api_constructor(scope, sibling, third).unwrap();
    crate::register_web_api_interfaces(scope, [("Extension", Some("Sibling"))]).unwrap();
    assert!(super::prototype_signature(scope, sibling, third.prototype_template(scope)).is_none());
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
    #[webapi(accessor_property, resolved_getter = read)]
    target: (),
    #[webapi(accessor_property, resolved_getter = read, signature = false)]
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

#[test]
fn plain_receivers_follow_the_installed_base_callbacks() {
    #[derive(crate::WebApiObject)]
    #[webapi(interface = interfaces::Base, prototype = "Object")]
    struct PlainBase {}

    ensure_v8();
    for (enabled, dynamic_ids) in [(true, true), (false, false), (true, false)] {
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        if dynamic_ids {
            crate::register_web_api_interfaces(scope, [("Earlier", None)]).unwrap();
        }
        let base = interfaces::Base::DESCRIPTOR;
        base.register(scope).unwrap();
        if enabled {
            crate::enable_web_api_signatures(scope);
        }
        crate::register_plain_receiver(scope, base, None);
        let owner = Batch::build(scope);
        // A new dynamic child prevents signing new members, but cannot
        // undo a signature already installed on the base prototype.
        let child =
            crate::WebApiInterfaceDescriptor::new("Extension", Some(&interfaces::Base::DESCRIPTOR));
        child.register(scope).unwrap();
        let plain = PlainBase {}.bind(scope).unwrap();
        let extension = super::plain_instance(scope, child).unwrap();
        child.initialize(scope, extension).unwrap();
        let obj = owner.instance_template(scope).new_instance(scope).unwrap();
        let global = context.global(scope);
        for (name, value) in [("plain", plain), ("extension", extension), ("obj", obj)] {
            assert_eq!(
                global.set(scope, v8str(scope, name).into(), value.into()),
                Some(true)
            );
        }
        SIGNED.set(0);
        assert!(eval(
            scope,
            r#"
            const {identify} = Object.getPrototypeOf(obj);
            Object.getPrototypeOf(plain) === Object.prototype &&
            identify.call(plain) === 'Base' && identify.call(extension) === 'Extension'
        "#
        ));
        assert_eq!(SIGNED.take(), if enabled && !dynamic_ids { 2 } else { 0 });
    }
}

#[test]
fn dynamic_subtypes_preserve_their_identity_regardless_of_install_order() {
    let extension =
        crate::WebApiInterfaceDescriptor::new("Extension", Some(&interfaces::Base::DESCRIPTOR));
    ensure_v8();
    for late in [false, true] {
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let base = interfaces::Base::DESCRIPTOR;
        base.register(scope).unwrap();
        crate::enable_web_api_signatures(scope);
        if !late {
            extension.register(scope).unwrap();
        }
        let owner = Batch::build(scope);
        let child = extension.illegal_constructor_template(scope);
        child.inherit(owner);
        register_web_api_constructor(scope, extension, child).unwrap();
        let obj = child.instance_template(scope).new_instance(scope).unwrap();
        let global = context.global(scope);
        assert_eq!(
            global.set(scope, v8str(scope, "obj").into(), obj.into()),
            Some(true)
        );
        assert!(eval(
            scope,
            r#"
            function rejects() {
                try { obj.identify(); return false; }
                catch (e) { return e instanceof TypeError; }
            }
            rejects()
        "#
        ));
        extension.initialize(scope, obj).unwrap();
        assert!(base.is_instance(scope, obj));
        SIGNED.set(0);
        assert!(eval(
            scope,
            "obj.identify() === 'Extension' && obj.kind === 'Extension'"
        ));
        assert_eq!(SIGNED.take(), if late { 2 } else { 0 });

        let sibling =
            crate::WebApiInterfaceDescriptor::new("Other", Some(&interfaces::Base::DESCRIPTOR));
        let wrong = crate::web_api_object(scope);
        sibling.initialize(scope, wrong).unwrap();
        assert!(obj.set_internal_field(0, wrong.get_internal_field(scope, 0).unwrap()));
        assert!(!base.is_instance(scope, obj));
        assert!(eval(scope, "rejects()"));
    }
}

#[test]
fn late_shared_subtypes_must_inherit_the_declared_branch() {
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
    pair[0].register(scope).unwrap();
    crate::enable_web_api_signatures(scope);
    let [first, second] = pair.map(|interface| {
        let template = interface.illegal_constructor_template(scope);
        register_web_api_constructor(scope, interface, template).unwrap();
        super::register_shared_receiver(scope, template, pair);
        template
    });
    assert!(
        super::shared_prototype_signature(scope, pair, first.prototype_template(scope)).is_some()
    );
    let child = crate::WebApiInterfaceDescriptor::new("Child", Some(&pair::First::DESCRIPTOR));
    for parent in [first, second] {
        let template = child.illegal_constructor_template(scope);
        template.inherit(parent);
        register_web_api_constructor(scope, child, template).unwrap();
        let obj = template
            .instance_template(scope)
            .new_instance(scope)
            .unwrap();
        child.initialize(scope, obj).unwrap();
        let instance = super::signed_shared_instance(scope, obj, pair);
        assert_eq!(
            instance.map(|x| x.ty().name()),
            (parent == first).then_some("Child")
        );
    }
}
