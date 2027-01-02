use std::{cell::Cell, pin::pin};

use moli_v8_test_util::ensure_v8;
use moli_v8_util::v8str;

use crate::{
    WebApiFunctionTemplate, WebApiFunctionTemplateDeclaration, register_web_api_constructor,
};

thread_local! {
    pub(super) static COMMITS: Cell<usize> = const { Cell::new(0) };
    pub(super) static READ_IDS: Cell<usize> = const { Cell::new(0) };
    pub(super) static RESOLVED: Cell<usize> = const { Cell::new(0) };
    pub(super) static SIGNED: Cell<usize> = const { Cell::new(0) };
    pub(super) static OWNERSHIP_CHECKS: Cell<usize> = const { Cell::new(0) };
    pub(super) static SINGLE_READS: Cell<usize> = const { Cell::new(0) };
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
            !('prototype' in get) && rejects(get, obj) && rejects(raw, obj) &&
            rejects(desc('other').set, obj)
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
            if signed { (0, 2) } else { (0, 3) }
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
            assert!(eval(
                scope,
                "rejects(get, obj) && rejects(desc('other').set, obj) && conversions === 0"
            ));
        }
        assert!(object.set_internal_field(0, field));
        assert!(eval(
            scope,
            "rejects(raw, proxy) && rejects(get, proxy) && traps === 0 && conversions === 0 &&
             get.call(obj, effect) === obj && conversions === 1"
        ));
    }
}

fn constructing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue<'s>,
) {
    let inspect = v8::Local::<v8::Function>::try_from(args.get(0)).unwrap();
    let _ = moli_v8_util::js::pending::call(scope, inspect, args.this().into(), &[]);
}

fn convert<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if args.get(0).to_string(scope).is_some() {
        rv.set(args.this().into());
    }
}

const READY: crate::WebApiSnapshot = crate::WebApiSnapshot::Boolean(true);

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = interfaces::Base, constructor_callback = constructing, signature)]
struct Reentrant {
    #[webapi(method, callback = convert)]
    inspect: (),
    #[webapi(accessor_property, snapshot = READY)]
    ready: (),
}

#[test]
fn signed_members_wait_for_a_successful_constructor_commit() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    v8::scope!(let scope, &mut isolate);
    interfaces::Base::DESCRIPTOR.register(scope).unwrap();
    crate::enable_web_api_signatures(scope);
    let template = Reentrant::build(scope);
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let ctor = template.get_function(scope).unwrap();
    let global = context.global(scope);
    assert_eq!(
        global.set(scope, v8str(scope, "Base").into(), ctor.into()),
        Some(true)
    );
    assert!(eval(
        scope,
        r#"
        let conversions = 0, rejections = 0, failed;
        const effect = {toString() { ++conversions; return 'ok'; }};
        function inspect() {
            for (const fn of [() => this.inspect(effect), () => this.ready]) {
                try { fn(); } catch (e) {
                    if (!(e instanceof TypeError)) throw e;
                    ++rejections;
                }
            }
        }
        const ok = new (class extends Base {})(inspect);
        try { new Base(function() { failed = this; inspect.call(this); throw 42; }); }
        catch (e) { if (e !== 42) throw e; }
        inspect.call(failed);
        conversions === 0 && rejections === 6
    "#
    ));
    SIGNED.set(0);
    RESOLVED.set(0);
    OWNERSHIP_CHECKS.set(0);
    assert!(eval(
        scope,
        "ok.ready && ok.inspect(effect) === ok && conversions === 1"
    ));
    assert_eq!(
        (SIGNED.take(), RESOLVED.take(), OWNERSHIP_CHECKS.take()),
        (0, 0, 0)
    );
}

#[test]
fn enabling_signatures_is_local_to_the_catalog_isolate() {
    ensure_v8();
    for enabled in [true, false] {
        let mut isolate = v8::Isolate::new(Default::default());
        v8::scope!(let scope, &mut isolate);
        interfaces::CATALOG.install(scope, []).unwrap();
        if enabled {
            crate::enable_web_api_signatures(scope);
        }
        for owner in [
            interfaces::Sample::DESCRIPTOR,
            interfaces::Sibling::DESCRIPTOR,
        ] {
            let constructor = owner.illegal_constructor_template(scope);
            register_web_api_constructor(scope, owner, constructor).unwrap();
            let prototype = constructor.prototype_template(scope);
            assert_eq!(
                super::prototype_signature(scope, owner, prototype).is_some(),
                enabled
            );
        }
    }
}

#[test]
fn a_signature_requires_a_unique_registered_template_in_the_installed_catalog() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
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

    let prototype = owner.prototype_template(scope);
    Properties::initialize_prototype_template(scope, prototype);
    let second = sample.illegal_constructor_template(scope);
    register_web_api_constructor(scope, sample, second).unwrap();
    assert!(super::prototype_signature(scope, sample, owner.prototype_template(scope)).is_none());

    // Registering a second template disables new signatures. V8 still binds
    // an existing signed getter to the original template.
    let prototype = second.prototype_template(scope);
    Properties::initialize_prototype_template(scope, prototype);
    for (key, template) in [("first", owner), ("second", second)] {
        let object = template
            .instance_template(scope)
            .new_instance(scope)
            .unwrap();
        sample.initialize(scope, object).unwrap();
        context
            .global(scope)
            .set(scope, v8str(scope, key).into(), object.into())
            .unwrap();
    }
    assert!(eval(
        scope,
        r#"
        (() => {
            const get = obj => Object.getOwnPropertyDescriptor(Object.getPrototypeOf(obj), "value").get;
            if (get(first).call(first) !== first || get(second).call(second) !== second ||
                get(second).call(first) !== first) return false;
            try { get(first).call(second); return false; }
            catch (e) { return e instanceof TypeError; }
        })()
    "#
    ));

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
    #[webapi(accessor_property, snapshot = READY)]
    snapshot_value: (),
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
    #[webapi(method, callback = echo)]
    regular_late: (),
    #[webapi(method, resolved_callback = concrete_type)]
    identify_late: (),
    #[webapi(accessor_property, resolved_getter = concrete_type)]
    kind_late: (),
    #[webapi(method, callback = echo, returns_promise)]
    async_late: (),
}

#[derive(Default, crate::WebApiObject)]
#[webapi(interface = interfaces::Sample, signature)]
struct OwnMembers {
    #[webapi(method, callback = convert)]
    inspect: (),
    #[webapi(accessor_property, resolved_getter = concrete_type)]
    kind: (),
    #[webapi(method, callback = echo, signature = false, data = 7)]
    checked: (),
}

#[test]
fn instance_template_accessors_are_own_properties_on_initialized_receivers() {
    ensure_v8();
    for enabled in [false, true] {
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let interface = interfaces::Sample::DESCRIPTOR;
        let owner = interface.illegal_constructor_template(scope);
        register_web_api_constructor(scope, interface, owner).unwrap();
        if enabled {
            crate::enable_web_api_signatures(scope);
        }
        let other = interface.illegal_constructor_template(scope);
        assert!(crate::__private::instance_signature(scope, interface, other).is_none());
        Properties::initialize_instance_template(scope, owner);
        let template = owner.instance_template(scope);
        let native = template.new_instance(scope).unwrap();
        let pending = template.new_instance(scope).unwrap();
        interface.initialize(scope, native).unwrap();
        for (name, object) in [("native", native), ("pending", pending)] {
            context
                .global(scope)
                .set(scope, v8str(scope, name).into(), object.into())
                .unwrap();
        }

        SIGNED.set(0);
        RESOLVED.set(0);
        assert!(eval(
            scope,
            r#"
            const read = Object.getOwnPropertyDescriptor(native, 'value').get;
            Object.setPrototypeOf(native, null);
            read.call(native) === native && native.other === 7 && native.ordinary === undefined
        "#
        ));
        assert_eq!(
            (SIGNED.take(), RESOLVED.take()),
            if enabled { (2, 1) } else { (0, 3) }
        );
        assert!(eval(
            scope,
            r#"
            for (const target of [pending, {}, new Proxy(native, {})]) {
                try { read.call(target); throw 1; }
                catch (e) { if (!(e instanceof TypeError)) throw e; }
            }
            true
        "#
        ));
    }
}

#[test]
fn instance_members_only_use_a_signature_on_their_registered_template() {
    ensure_v8();
    for enabled in [false, true] {
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let interface = interfaces::Sample::DESCRIPTOR;
        let owner = interface.illegal_constructor_template(scope);
        register_web_api_constructor(scope, interface, owner).unwrap();
        if enabled {
            crate::enable_web_api_signatures(scope);
        }
        let native = owner.instance_template(scope).new_instance(scope).unwrap();
        let shell = crate::web_api_object(scope);
        for (name, target) in [("native", native), ("shell", shell)] {
            OwnMembers::default().initialize(scope, target).unwrap();
            let global = context.global(scope);
            global
                .set(scope, v8str(scope, name).into(), target.into())
                .unwrap();
        }

        SIGNED.set(0);
        RESOLVED.set(0);
        OWNERSHIP_CHECKS.set(0);
        assert!(eval(
            scope,
            r#"
            let conversions = 0;
            const input = {toString() { conversions++; return 'x'; }};
            Object.setPrototypeOf(native, null);
            native.inspect(input) === native && conversions === 1 && native.kind === 'Sample'
            "#
        ));
        assert_eq!(
            (SIGNED.take(), RESOLVED.take(), OWNERSHIP_CHECKS.take()),
            if enabled { (1, 0, 0) } else { (0, 2, 2) }
        );
        assert!(eval(
            scope,
            r#"
            for (const receiver of [native, shell]) {
                for (const fake of [{}, Object.create(receiver), new Proxy(receiver, {})]) {
                    try { receiver.inspect.call(fake, input); throw 1; }
                    catch (e) { if (!(e instanceof TypeError)) throw e; }
                }
            }
            conversions === 1
            "#
        ));
        SIGNED.set(0);
        RESOLVED.set(0);
        assert!(eval(
            scope,
            "native.checked() === 7 && shell.inspect(input) === shell && shell.kind === 'Sample'"
        ));
        assert_eq!((SIGNED.take(), RESOLVED.take()), (0, 3));
    }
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
            const plain = [proto.regular, proto.original, desc('item').get, desc('item').set,
                proto.regularLate, desc('snapshotValue').get];
            [...calls, ...plain].every(fn => rejects(fn, obj) && rejects(fn, child)) && conversions === 0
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
            if enabled { (3, 0) } else { (0, 9) }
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
                o => [...calls, ...plain].every(fn => rejects(fn, o))) && conversions === 3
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
                "[...calls, ...plain].every(fn => rejects(fn, child)) && conversions === 3"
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
        // A base method with no concrete instance has nothing to prove about
        // the leaf. Even a second registered constructor needs no lookup.
        SIGNED.set(0);
        RESOLVED.set(0);
        assert!(eval(
            scope,
            "late.regular() === undefined && late.original() === 11 && late.item === 12 &&
             desc('item').set.call(late, 0) === 13 && late.regularLate() === undefined &&
             late.snapshotValue === true"
        ));
        assert_eq!(
            (SIGNED.take(), RESOLVED.take(), OWNERSHIP_CHECKS.take()),
            if enabled { (0, 0, 0) } else { (0, 6, 6) }
        );
        assert!(late.set_internal_field(0, sample_id));
        assert!(eval(
            scope,
            "calls.every(fn => rejects(fn, late)) && conversions === 3"
        ));
    }
}

#[test]
fn plain_receivers_use_the_closest_registered_template_in_either_order() {
    ensure_v8();
    let base = interfaces::Base::DESCRIPTOR;
    let sample = interfaces::Sample::DESCRIPTOR;
    for order in [[base, sample], [sample, base]] {
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        sample.register(scope).unwrap();
        crate::enable_web_api_signatures(scope);
        let parent = Batch::build(scope);
        let child = Properties::build(scope);
        child.inherit(parent);
        for interface in order {
            crate::register_plain_receiver(scope, interface, None);
        }
        let obj = child.instance_template(scope).new_instance(scope).unwrap();
        let plain = super::plain_instance(scope, sample).unwrap();
        sample.initialize(scope, plain).unwrap();
        let global = context.global(scope);
        for (name, value) in [("obj", obj), ("plain", plain)] {
            global
                .set(scope, v8str(scope, name).into(), value.into())
                .unwrap();
        }
        assert!(eval(
            scope,
            r#"
            const proto = Object.getPrototypeOf(obj);
            const {get} = Object.getOwnPropertyDescriptor(proto, 'value');
            Object.getPrototypeOf(plain) === Object.prototype &&
            get.call(plain) === plain && proto.identify.call(plain) === 'Sample'
        "#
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
            function rejects(key) {
                try { obj[key](); return false; }
                catch (e) { return e instanceof TypeError; }
            }
            rejects('identify') && rejects('regular')
        "#
        ));
        extension.initialize(scope, obj).unwrap();
        assert!(base.is_instance(scope, obj));
        SIGNED.set(0);
        assert!(eval(
            scope,
            "obj.identify() === 'Extension' && obj.kind === 'Extension' && obj.regular() === undefined"
        ));
        assert_eq!(SIGNED.take(), if late { 2 } else { 0 });

        let sibling =
            crate::WebApiInterfaceDescriptor::new("Other", Some(&interfaces::Base::DESCRIPTOR));
        let wrong = crate::web_api_object(scope);
        sibling.initialize(scope, wrong).unwrap();
        assert!(obj.set_internal_field(0, wrong.get_internal_field(scope, 0).unwrap()));
        assert!(!base.is_instance(scope, obj));
        assert!(eval(scope, "rejects('identify') && rejects('regular')"));
    }
}

#[test]
fn native_layouts_skip_field_reads_only_for_ordinary_signed_callbacks() {
    ensure_v8();
    for (enabled, canonical) in [(false, true), (true, false), (true, true)] {
        let mut isolate = v8::Isolate::new(Default::default());
        v8::scope!(let scope, &mut isolate);
        let base = interfaces::Base::DESCRIPTOR;
        let child = interfaces::Sample::DESCRIPTOR;
        interfaces::CATALOG.install(scope, []).unwrap();
        if enabled {
            crate::enable_web_api_signatures(scope);
        }
        let owner = base.illegal_constructor_template(scope);
        let derived = child.illegal_constructor_template(scope);
        derived.inherit(owner);
        let constructor = if canonical {
            crate::WebApiConstructor::Canonical
        } else {
            crate::WebApiConstructor::Callback
        };
        register_web_api_constructor(scope, base, constructor(owner)).unwrap();
        register_web_api_constructor(scope, child, constructor(derived)).unwrap();
        let prototype = owner.prototype_template(scope);
        Batch::initialize_prototype_template(scope, prototype);
        Aliases::initialize_prototype_template(scope, prototype);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let obj = derived
            .instance_template(scope)
            .new_instance(scope)
            .unwrap();
        child.initialize(scope, obj).unwrap();
        let proto = owner
            .get_function(scope)
            .unwrap()
            .get(scope, v8str(scope, "prototype").into())
            .unwrap()
            .to_object(scope)
            .unwrap();
        LateMembers::default().initialize(scope, proto).unwrap();
        let global = context.global(scope);
        global
            .set(scope, v8str(scope, "obj").into(), obj.into())
            .unwrap();
        READ_IDS.set(0);
        assert!(eval(
            scope,
            r#"
          const regular = obj.regular;
          const invalid = [Object.create(obj), new Proxy(obj, {}), {}];
          obj.item = 0;
          obj.snapshotValue === true && regular.call(obj) === undefined && obj.regularLate() === undefined &&
          obj.item === 12 && obj.original() === 11 && obj[Symbol.iterator]() === 11 &&
          invalid.every(o => {
            try { regular.call(o); } catch (e) { return e instanceof TypeError; }
            return false;
          })
        "#
        ));
        assert_eq!(READ_IDS.get() == 0, enabled && canonical);
        for call in [
            "obj.identify() === 'Sample'",
            "obj.excluded() === undefined",
        ] {
            READ_IDS.set(0);
            assert!(eval(scope, call));
            assert_eq!(READ_IDS.get(), 1, "{call}");
        }
    }
}

#[test]
fn only_a_matching_native_signature_closes_its_static_subtree() {
    ensure_v8();
    for (canonical, install) in [(false, true), (true, false), (true, true)] {
        let mut isolate = v8::Isolate::new(Default::default());
        v8::scope!(let scope, &mut isolate);
        interfaces::CATALOG.install(scope, []).unwrap();
        crate::enable_web_api_signatures(scope);
        let base = interfaces::Base::DESCRIPTOR;
        let owner = base.illegal_constructor_template(scope);
        let constructor = if canonical {
            crate::WebApiConstructor::Canonical
        } else {
            crate::WebApiConstructor::Callback
        };
        register_web_api_constructor(scope, base, constructor(owner)).unwrap();
        let unrelated = v8::ObjectTemplate::new(scope);
        assert!(super::prototype_member_signature(scope, base, unrelated).is_none());
        let prototype = owner.prototype_template(scope);
        if install {
            Batch::initialize_prototype_template(scope, prototype);
        }
        // Sample is a static child whose template has not been built yet.
        let result = crate::register_web_api_interfaces(
            scope,
            [("NewRoot", None), ("Extension", Some("Sample"))],
        );
        if canonical && install {
            assert!(result.is_err());
            // No partial declarations from the rejected batch.
            crate::register_web_api_interfaces(scope, [("NewRoot", Some("Other"))]).unwrap();
        } else {
            result.unwrap();
            assert!(super::prototype_member_signature(scope, base, prototype).is_none());
        }
    }
}

#[test]
fn a_reserved_type_field_keeps_the_initialization_check() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    v8::scope!(let scope, &mut isolate);
    interfaces::CATALOG.install(scope, []).unwrap();
    crate::enable_web_api_signatures(scope);
    let sample = interfaces::Sample::DESCRIPTOR;
    let owner = sample.illegal_constructor_template(scope);
    // A template which already reserves a field cannot use canonical
    // identity. The installed adapter must follow the actual layout.
    assert!(owner.instance_template(scope).set_internal_field_count(1));
    register_web_api_constructor(scope, sample, crate::WebApiConstructor::Canonical(owner))
        .unwrap();
    let prototype = owner.prototype_template(scope);
    let signature = super::prototype_member_signature(scope, sample, prototype).unwrap();
    assert!(!signature.is_direct());
    assert!(!signature.is_exact_factory());
}

#[test]
fn a_direct_parent_rejects_a_late_child_with_a_reserved_type_field() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    v8::scope!(let scope, &mut isolate);
    interfaces::CATALOG.install(scope, []).unwrap();
    crate::enable_web_api_signatures(scope);
    let base = interfaces::Base::DESCRIPTOR;
    let sample = interfaces::Sample::DESCRIPTOR;
    let owner = base.illegal_constructor_template(scope);
    register_web_api_constructor(scope, base, crate::WebApiConstructor::Canonical(owner)).unwrap();
    let prototype = owner.prototype_template(scope);
    assert!(
        super::prototype_member_signature(scope, base, prototype)
            .unwrap()
            .is_direct()
    );

    let reserved = sample.illegal_constructor_template(scope);
    reserved.inherit(owner);
    let layout = reserved.instance_template(scope);
    assert!(layout.set_internal_field_count(1));
    // An explicit field prevents the binding from installing native identity.
    // A direct signature on the parent cannot be replaced retrospectively.
    assert!(
        register_web_api_constructor(scope, sample, crate::WebApiConstructor::Canonical(reserved))
            .is_err()
    );
    assert_eq!(layout.internal_field_count(), 1);

    let replacement = sample.illegal_constructor_template(scope);
    replacement.inherit(owner);
    register_web_api_constructor(
        scope,
        sample,
        crate::WebApiConstructor::Canonical(replacement),
    )
    .unwrap();
    let child_prototype = replacement.prototype_template(scope);
    assert!(
        super::prototype_member_signature(scope, sample, child_prototype)
            .unwrap()
            .is_direct()
    );
}

#[test]
fn provisional_descendants_cannot_invalidate_a_direct_signature() {
    ensure_v8();
    for child_first in [true, false] {
        let mut isolate = v8::Isolate::new(Default::default());
        v8::scope!(let scope, &mut isolate);
        interfaces::CATALOG.install(scope, []).unwrap();
        crate::enable_web_api_signatures(scope);
        let base = interfaces::Base::DESCRIPTOR;
        let child = interfaces::Sample::DESCRIPTOR;
        let owner = base.illegal_constructor_template(scope);
        let derived = child.illegal_constructor_template(scope);
        derived.inherit(owner);
        if child_first {
            register_web_api_constructor(scope, child, derived).unwrap();
        }
        register_web_api_constructor(scope, base, crate::WebApiConstructor::Canonical(owner))
            .unwrap();
        let prototype = owner.prototype_template(scope);
        let signature = super::prototype_member_signature(scope, base, prototype).unwrap();
        assert_eq!(signature.is_direct(), !child_first);
        if child_first {
            // A second installer must not promote an existing callback.
            register_web_api_constructor(
                scope,
                child,
                crate::WebApiConstructor::Canonical(derived),
            )
            .unwrap();
            assert!(
                !super::prototype_member_signature(scope, base, prototype)
                    .unwrap()
                    .is_direct()
            );
        } else {
            let layout = derived.instance_template(scope);
            let fields = layout.internal_field_count();
            assert!(register_web_api_constructor(scope, child, derived).is_err());
            assert_eq!(layout.internal_field_count(), fields);
            register_web_api_constructor(
                scope,
                child,
                crate::WebApiConstructor::Canonical(derived),
            )
            .unwrap();
        }
    }
}

#[test]
fn factory_identity_survives_borrowing_and_has_no_writable_type_slot() {
    ensure_v8();
    for enabled in [false, true] {
        let mut isolate = v8::Isolate::new(Default::default());
        v8::scope!(let scope, &mut isolate);
        interfaces::CATALOG.install(scope, []).unwrap();
        if enabled {
            crate::enable_web_api_signatures(scope);
        }
        let base = interfaces::Base::DESCRIPTOR;
        let sample = interfaces::Sample::DESCRIPTOR;
        let sibling = interfaces::Sibling::DESCRIPTOR;
        let parent = base.illegal_constructor_template(scope);
        let child = sample.illegal_constructor_template(scope);
        let other = sibling.illegal_constructor_template(scope);
        child.inherit(parent);
        other.inherit(parent);
        register_web_api_constructor(scope, base, parent).unwrap();
        for (interface, template) in [(sample, child), (sibling, other)] {
            register_web_api_constructor(
                scope,
                interface,
                crate::WebApiConstructor::Canonical(template),
            )
            .unwrap();
        }
        let prototype = parent.prototype_template(scope);
        Batch::initialize_prototype_template(scope, prototype);
        let prototype = child.prototype_template(scope);
        Properties::initialize_prototype_template(scope, prototype);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let raw = parent.instance_template(scope).new_instance(scope).unwrap();
        assert_eq!(raw.internal_field_count(), 1);
        assert!(base.resolve_instance(scope, raw).is_none());
        let template = child.instance_template(scope);
        let factory = crate::WebApiObjectTemplate::new(v8::Global::new(scope, template), sample);
        let wrong = crate::WebApiObjectTemplate::new(v8::Global::new(scope, template), sibling);
        assert!(wrong.new_instance(scope).is_err());
        for _ in 0..2 {
            let obj = factory.new_instance(scope).unwrap();
            assert_eq!(obj.internal_field_count(), 0);
            sample.initialize(scope, obj).unwrap();
            base.initialize(scope, obj).unwrap();
            assert!(sibling.initialize(scope, obj).is_err());
            assert!(sibling.resolve_instance(scope, obj).is_none());
            let resolved =
                crate::WebApiInstance::resolve_any(scope, obj, &[sibling, base]).unwrap();
            assert_eq!(resolved.ty().name(), "Sample");
            context
                .global(scope)
                .set(scope, v8str(scope, "obj").into(), obj.into())
                .unwrap();
            READ_IDS.set(0);
            SIGNED.set(0);
            assert!(eval(
                scope,
                "obj.value === obj && obj.other === 7 && obj[Symbol.iterator] === obj"
            ));
            if enabled {
                assert_eq!(READ_IDS.get(), 0);
                assert_eq!(SIGNED.get(), 0);
            }
            assert!(eval(
                scope,
                r#"(() => {
                const proto = Object.getPrototypeOf(obj);
                const {get} = Object.getOwnPropertyDescriptor(proto, "value");
                const {identify, regular, excluded} = obj;
                const bad = [Object.create(obj), new Proxy(obj, {}), {}];
                Object.defineProperty(proto.constructor, "name", {value: "Sibling", configurable: true});
                Object.setPrototypeOf(obj, null);
                return get.call(obj) === obj && identify.call(obj) === "Sample" &&
                    regular.call(obj) === undefined && excluded.call(obj) === undefined &&
                    bad.every(x => [get, identify, regular, excluded].every(f => {
                        try { f.call(x); } catch (e) { return e instanceof TypeError; }
                        return false;
                    }));
            })()"#
            ));
            assert_eq!(
                crate::web_api_object_type(scope, obj).unwrap().name(),
                "Sample"
            );
        }
    }
}

#[test]
fn native_handles_are_never_type_numbers_and_require_the_registered_template() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    v8::scope!(let scope, &mut isolate);
    interfaces::CATALOG.install(scope, []).unwrap();
    crate::enable_web_api_signatures(scope);
    let base = interfaces::Base::DESCRIPTOR;
    let sample = interfaces::Sample::DESCRIPTOR;
    let sibling = interfaces::Sibling::DESCRIPTOR;
    let parent = base.illegal_constructor_template(scope);
    let child = sample.illegal_constructor_template(scope);
    let other = sibling.illegal_constructor_template(scope);
    child.inherit(parent);
    other.inherit(parent);
    for (interface, template) in [(sibling, other), (sample, child), (base, parent)] {
        crate::register_web_api_constructor(
            scope,
            interface,
            crate::WebApiConstructor::Handle(template),
        )
        .unwrap();
    }
    let prototype = parent.prototype_template(scope);
    Batch::initialize_prototype_template(scope, prototype);
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let template = child.instance_template(scope);
    let raw = template.new_instance(scope).unwrap();
    assert!(crate::web_api_object_type(scope, raw).is_none());
    assert!(sample.initialize(scope, raw).is_err());
    for descriptor in [base, sample, sibling] {
        let id = descriptor.static_identity().unwrap().1;
        let value = v8::Integer::new_from_unsigned(scope, id as u32);
        assert!(raw.set_internal_field(0, value.into()));
        assert!(!base.is_instance(scope, raw));
        assert!(sample.resolve_instance(scope, raw).is_none());
        assert!(crate::web_api_object_type(scope, raw).is_none());
        assert!(super::signed_instance(scope, raw, base).is_none());
        assert!(super::signed_instance(scope, raw, sample).is_none());
        assert!(base.initialize(scope, raw).is_err());
        assert!(sample.initialize(scope, raw).is_err());
    }
    let make = |scope: &mut v8::PinScope<'_, '_>, interface| {
        crate::WebApiObjectTemplate::new(v8::Global::new(scope, template), interface)
    };
    let factory = make(scope, sample);
    assert!(
        make(scope, sibling)
            .new_instance_with_handle(scope, Some(1))
            .is_err()
    );
    for value in [
        -0.0,
        -0.25,
        -1.5,
        -(super::MAX_HANDLE as f64 + 1.0),
        f64::NEG_INFINITY,
        f64::NAN,
    ] {
        let field = v8::Number::new(scope, value);
        assert!(raw.set_internal_field(0, field.into()));
        assert!(crate::web_api_object_handle(scope, raw).is_none());
        assert!(!base.is_instance(scope, raw));
        assert!(sample.resolve_instance(scope, raw).is_none());
        assert!(crate::web_api_object_type(scope, raw).is_none());
    }
    for id in [0, super::MAX_HANDLE + 1, u64::MAX] {
        assert!(factory.new_instance_with_handle(scope, Some(id)).is_err());
    }
    for id in [None, Some(1), Some(2), Some(super::MAX_HANDLE)] {
        let obj = factory.new_instance_with_handle(scope, id).unwrap();
        assert_eq!(obj.internal_field_count(), 1);
        assert_eq!(crate::web_api_object_handle(scope, obj), id);
        assert_eq!(
            crate::web_api_object_type(scope, obj).unwrap().name(),
            "Sample"
        );
        base.initialize(scope, obj).unwrap();
        sample.initialize(scope, obj).unwrap();
        assert!(sibling.initialize(scope, obj).is_err());
        assert!(sibling.resolve_instance(scope, obj).is_none());
        SINGLE_READS.set(0);
        let resolved = crate::WebApiInstance::resolve_any(scope, obj, &[sibling, base]).unwrap();
        assert_eq!(resolved.ty().name(), "Sample");
        assert_eq!(SINGLE_READS.get(), 1);
        SINGLE_READS.set(0);
        assert!(crate::WebApiInstance::resolve_any(scope, obj, &[sibling]).is_none());
        assert_eq!(SINGLE_READS.get(), 1);
        let unrelated = crate::web_api_object(scope);
        let field = obj.get_internal_field(scope, 0).unwrap();
        assert!(unrelated.set_internal_field(0, field));
        assert!(crate::WebApiInstance::resolve_any(scope, unrelated, &[sibling, base]).is_none());
        assert!(crate::web_api_object_type(scope, unrelated).is_none());
        assert!(sample.initialize(scope, unrelated).is_err());
        context
            .global(scope)
            .set(scope, v8str(scope, "obj").into(), obj.into())
            .unwrap();
        READ_IDS.set(0);
        assert!(eval(scope, "obj.regular() === undefined"));
        assert_eq!(READ_IDS.get(), 0);
        assert!(eval(
            scope,
            "obj.identify() === 'Sample' && obj.excluded() === undefined"
        ));
    }
}

#[test]
fn a_base_cannot_initialize_the_handle_slot_of_a_native_child() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    v8::scope!(let scope, &mut isolate);
    interfaces::CATALOG.install(scope, []).unwrap();
    let base = interfaces::Base::DESCRIPTOR;
    let sample = interfaces::Sample::DESCRIPTOR;
    let parent = base.illegal_constructor_template(scope);
    let child = sample.illegal_constructor_template(scope);
    child.inherit(parent);
    register_web_api_constructor(scope, base, parent).unwrap();
    crate::register_web_api_constructor(scope, sample, crate::WebApiConstructor::Handle(child))
        .unwrap();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let child_template = child.instance_template(scope);
    let object = child_template.new_instance(scope).unwrap();
    assert!(base.initialize(scope, object).is_err());
    assert!(
        crate::WebApiObjectTemplate::new(v8::Global::new(scope, child_template), base)
            .new_instance(scope)
            .is_err()
    );
    let value = v8::Integer::new_from_unsigned(scope, base.static_identity().unwrap().1 as u32);
    assert!(object.set_internal_field(0, value.into()));
    assert!(!base.is_instance(scope, object));
    assert!(super::signed_instance(scope, object, base).is_none());
    let parent = parent.instance_template(scope).new_instance(scope).unwrap();
    base.initialize(scope, parent).unwrap();
    assert!(base.is_instance(scope, parent));
}

#[test]
fn fieldless_families_resolve_the_most_derived_template_even_after_a_base_lookup() {
    ensure_v8();
    for enabled in [false, true] {
        let mut isolate = v8::Isolate::new(Default::default());
        v8::scope!(let scope, &mut isolate);
        interfaces::CATALOG.install(scope, []).unwrap();
        if enabled {
            crate::enable_web_api_signatures(scope);
        }
        let base = interfaces::Base::DESCRIPTOR;
        let sample = interfaces::Sample::DESCRIPTOR;
        let sibling = interfaces::Sibling::DESCRIPTOR;
        let parent = base.illegal_constructor_template(scope);
        let child = sample.illegal_constructor_template(scope);
        let other = sibling.illegal_constructor_template(scope);
        child.inherit(parent);
        other.inherit(parent);
        for (interface, template) in [(sample, child), (base, parent), (sibling, other)] {
            crate::register_web_api_constructor(
                scope,
                interface,
                crate::WebApiConstructor::Canonical(template),
            )
            .unwrap();
        }
        let prototype = parent.prototype_template(scope);
        Batch::initialize_prototype_template(scope, prototype);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        for (descriptor, template) in [
            (base, parent),
            (sibling, other),
            (sample, child),
            (base, parent),
        ] {
            let object = template
                .instance_template(scope)
                .new_instance(scope)
                .unwrap();
            assert_eq!(object.internal_field_count(), 0);
            base.initialize(scope, object).unwrap();
            assert!(base.is_instance(scope, object));
            assert_eq!(
                sample.is_instance(scope, object),
                descriptor.name() == "Sample"
            );
            assert_eq!(
                sibling.initialize(scope, object).is_ok(),
                descriptor.name() == "Sibling"
            );
            assert_eq!(
                base.resolve_instance(scope, object).unwrap().ty().name(),
                descriptor.name()
            );
            assert_eq!(
                crate::web_api_object_type(scope, object).unwrap().name(),
                descriptor.name()
            );
            let global = context.global(scope);
            global
                .set(scope, v8str(scope, "obj").into(), object.into())
                .unwrap();
            global
                .set(
                    scope,
                    v8str(scope, "expected").into(),
                    v8str(scope, descriptor.name()).into(),
                )
                .unwrap();
            assert!(eval(
                scope,
                r#"(() => {
                const {identify, regular, excluded} = obj;
                Object.setPrototypeOf(obj, null);
                return identify.call(obj) === expected && regular.call(obj) === undefined &&
                    excluded.call(obj) === undefined &&
                    [identify, regular, excluded].every(f => {
                        try { f.call(Object.create(obj)); } catch (e) { return e instanceof TypeError; }
                        return false;
                    });
            })()"#
            ));
        }
    }
}

#[test]
fn numeric_payloads_never_alias_an_interface_id_or_accept_rebranding() {
    ensure_v8();
    for (signed, width) in [(false, 1), (true, 1), (false, 2), (true, 2)] {
        let mut isolate = v8::Isolate::new(Default::default());
        v8::scope!(let scope, &mut isolate);
        interfaces::CATALOG.install(scope, []).unwrap();
        if signed {
            crate::enable_web_api_signatures(scope);
        }
        let base = interfaces::Base::DESCRIPTOR;
        let sample = interfaces::Sample::DESCRIPTOR;
        let sibling = interfaces::Sibling::DESCRIPTOR;
        let parent = base.illegal_constructor_template(scope);
        let child = sample.illegal_constructor_template(scope);
        let other = sibling.illegal_constructor_template(scope);
        child.inherit(parent);
        other.inherit(parent);
        register_web_api_constructor(scope, base, parent).unwrap();
        let layout = crate::WebApiPayload::new(width);
        for (interface, template) in [(sample, child), (sibling, other)] {
            crate::register_web_api_constructor(
                scope,
                interface,
                crate::WebApiConstructor::Canonical(template),
            )
            .unwrap();
            layout.install(scope, interface, template).unwrap();
        }
        layout.install(scope, sample, child).unwrap();
        assert!(layout.install(scope, sibling, child).is_err());
        assert!(layout.install(scope, sample, parent).is_err());
        assert!(
            crate::WebApiPayload::new(3)
                .install(scope, sample, child)
                .is_err()
        );
        let prototype = parent.prototype_template(scope);
        Batch::initialize_prototype_template(scope, prototype);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let template = child.instance_template(scope);
        let factory = crate::WebApiObjectTemplate::new(v8::Global::new(scope, template), sample);
        let wrong = crate::WebApiObjectTemplate::new(v8::Global::new(scope, template), sibling);
        assert!(wrong.new_instance(scope).is_err());
        let shell = crate::web_api_object(scope);
        if width > 1 {
            assert_eq!(layout.offset(shell), None);
        }
        sample.initialize(scope, shell).unwrap();
        assert!(sample.is_instance(scope, shell));
        assert!(!sibling.is_instance(scope, shell));
        assert!(sibling.initialize(scope, shell).is_err());
        for descriptor in [base, sibling, sample] {
            let object = factory.new_instance(scope).unwrap();
            assert_eq!(object.internal_field_count(), width);
            assert_eq!(layout.offset(object), Some(0));
            let field = descriptor.static_identity().unwrap().1 as u32;
            let numeric = v8::Integer::new_from_unsigned(scope, field);
            assert!(object.set_internal_field(0, numeric.into()));
            READ_IDS.set(0);
            assert!(base.is_instance(scope, object));
            assert!(sample.is_instance(scope, object));
            assert!(!sibling.is_instance(scope, object));
            assert_eq!(
                crate::web_api_object_type(scope, object).unwrap().name(),
                "Sample"
            );
            base.initialize(scope, object).unwrap();
            sample.initialize(scope, object).unwrap();
            assert!(sibling.initialize(scope, object).is_err());
            let global = context.global(scope);
            global
                .set(scope, v8str(scope, "obj").into(), object.into())
                .unwrap();
            assert!(eval(
                scope,
                "obj.identify() === 'Sample' && obj.regular() === undefined"
            ));
            assert_eq!(READ_IDS.get(), 0);
            let stored = object.get_internal_field(scope, 0).unwrap();
            assert_eq!(
                v8::Local::<v8::Uint32>::try_from(
                    v8::Local::<v8::Value>::try_from(stored).unwrap()
                )
                .unwrap()
                .value(),
                field
            );
        }
    }
}

#[test]
fn private_payloads_keep_the_public_identity_and_their_own_layout() {
    ensure_v8();
    for guarded in [false, true] {
        let mut isolate = v8::Isolate::new(Default::default());
        v8::scope!(let scope, &mut isolate);
        interfaces::CATALOG.install(scope, []).unwrap();
        let sample = interfaces::Sample::DESCRIPTOR;
        let other = interfaces::Sibling::DESCRIPTOR;
        let parent = sample.illegal_constructor_template(scope);
        let sibling = other.illegal_constructor_template(scope);
        if guarded {
            register_web_api_constructor(scope, sample, parent).unwrap();
        } else {
            crate::register_web_api_constructor(
                scope,
                sample,
                crate::WebApiConstructor::Canonical(parent),
            )
            .unwrap();
        }
        crate::register_web_api_constructor(
            scope,
            other,
            crate::WebApiConstructor::Canonical(sibling),
        )
        .unwrap();
        let public = crate::WebApiPayload::new(3);
        let live = crate::WebApiPayload::new(2);
        public.install(scope, sample, parent).unwrap();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        assert!(live.private_template(scope, sample, sibling).is_err());
        assert!(live.private_template(scope, other, parent).is_err());
        for layout in [live, public, live] {
            let template = layout.private_template(scope, sample, parent).unwrap();
            let factory =
                crate::WebApiObjectTemplate::new(v8::Global::new(scope, template), sample);
            let object = factory.new_instance(scope).unwrap();
            assert_eq!(layout.offset(object), Some(usize::from(guarded)));
            let id = other.static_identity().unwrap().1 as u32;
            let value = v8::Integer::new_from_unsigned(scope, id);
            assert!(object.set_internal_field(usize::from(guarded), value.into()));
            assert!(sample.is_instance(scope, object));
            assert!(!other.is_instance(scope, object));
            assert_eq!(
                crate::web_api_object_type(scope, object).unwrap().name(),
                "Sample"
            );
            assert!(other.initialize(scope, object).is_err());
        }
    }
}

#[test]
fn private_instances_keep_native_identity_and_each_realms_object_prototype() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    v8::scope!(let scope, &mut isolate);
    let sample = interfaces::Sample::DESCRIPTOR;
    let sibling = interfaces::Sibling::DESCRIPTOR;
    let base = interfaces::Base::DESCRIPTOR;
    sample.register(scope).unwrap();
    crate::enable_web_api_signatures(scope);
    let parent = Batch::build_with_constructor(scope, crate::WebApiConstructor::Canonical);
    let child = Properties::build_with_constructor(scope, crate::WebApiConstructor::Canonical);
    child.inherit(parent);
    for inherit in [false, true, false] {
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        if inherit {
            crate::register_plain_receiver(scope, base, None);
        }
        for _ in 0..2 {
            let plain = super::plain_instance(scope, sample).unwrap();
            assert_eq!(plain.internal_field_count(), 0);
            assert_eq!(parent.has_instance(plain.into()), inherit);
            assert!(!child.has_instance(plain.into()));
            let intrinsic = v8::Object::new(scope).get_prototype(scope).unwrap();
            assert!(plain.get_prototype(scope).unwrap().strict_equals(intrinsic));
            sample.initialize(scope, plain).unwrap();
            assert!(base.is_instance(scope, plain));
            assert!(!sibling.is_instance(scope, plain));
            assert!(sibling.initialize(scope, plain).is_err());
            let resolved = base.resolve_instance(scope, plain).unwrap();
            assert_eq!(resolved.ty().name(), "Sample");
            assert_eq!(
                crate::web_api_object_type(scope, plain).unwrap().name(),
                "Sample"
            );
            let public = child.instance_template(scope).new_instance(scope).unwrap();
            assert!(plain.set_prototype(scope, public.into()).unwrap());
            assert!(sample.is_instance(scope, plain));
            let fake = v8::Object::new(scope);
            assert!(fake.set_prototype(scope, plain.into()).unwrap());
            assert!(!sample.is_instance(scope, fake));
            let proxy = v8::Proxy::new(scope, plain, v8::Object::new(scope)).unwrap();
            assert!(!sample.is_instance(scope, proxy.into()));
        }
    }
}

#[test]
fn only_a_fresh_matching_factory_allocation_can_skip_the_identity_commit() {
    use moli_v8_util::{
        WebApiIntrinsicKind, WebApiIntrinsicLookup, install_web_api_intrinsic_resolver,
        lookup_web_api_intrinsic,
    };
    use std::rc::Rc;

    #[derive(crate::WebApiObject)]
    #[webapi(interface = interfaces::Sample)]
    struct SampleValue {
        #[webapi(data_property)]
        value: i32,
    }
    #[derive(crate::WebApiObject)]
    #[webapi(interface = interfaces::Sibling)]
    struct OtherValue {}

    struct Factory(v8::Global<v8::FunctionTemplate>);
    ensure_v8();
    for canonical in [true, false] {
        let mut isolate = v8::Isolate::new(Default::default());
        v8::scope!(let scope, &mut isolate);
        interfaces::CATALOG.install(scope, []).unwrap();
        crate::enable_web_api_signatures(scope);
        let sample = interfaces::Sample::DESCRIPTOR;
        let sibling = interfaces::Sibling::DESCRIPTOR;
        let owner = sample.illegal_constructor_template(scope);
        let other = sibling.illegal_constructor_template(scope);
        let contract = if canonical {
            crate::WebApiConstructor::Canonical
        } else {
            crate::WebApiConstructor::Callback
        };
        register_web_api_constructor(scope, sample, contract(owner)).unwrap();
        register_web_api_constructor(scope, sibling, contract(other)).unwrap();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        context.set_slot(Rc::new(Factory(v8::Global::new(scope, owner))));
        install_web_api_intrinsic_resolver(scope, |scope, _, kind| {
            assert!(matches!(kind, WebApiIntrinsicKind::Instance));
            let factory = scope.get_current_context().get_slot::<Factory>().unwrap();
            WebApiIntrinsicLookup::InstanceTemplate(v8::Local::new(scope, &factory.0))
        });

        COMMITS.set(0);
        let first = SampleValue::new(41).bind(scope).unwrap();
        let second = sample.new_instance(scope).unwrap();
        let indexed = sample
            .bind_indexed(scope, SampleValue::new(42), |_| unreachable!())
            .unwrap();
        assert_eq!(COMMITS.take(), if canonical { 0 } else { 3 });
        assert_ne!(first, second);
        assert_ne!(first, indexed);
        for (obj, expected) in [(first, 41), (indexed, 42)] {
            assert!(sample.is_instance(scope, obj));
            assert_eq!(
                obj.get(scope, v8str(scope, "value").into())
                    .unwrap()
                    .int32_value(scope),
                Some(expected)
            );
        }
        assert!(sample.is_instance(scope, second));
        // Neither requesting the wrong interface from a resolver nor
        // handing a different declaration to bind_indexed grants a brand.
        assert!(OtherValue::new().bind(scope).is_err());
        assert!(
            sample
                .bind_indexed(scope, OtherValue::new(), |_| unreachable!())
                .is_err()
        );
        assert_eq!(COMMITS.take(), 2);

        // Direct lookups still return a raw instance. An existing object
        // cannot reuse a previous allocation's successful check.
        let WebApiIntrinsicLookup::Managed(Some(raw)) =
            lookup_web_api_intrinsic(scope, "Sample", WebApiIntrinsicKind::Instance)
        else {
            panic!("expected a raw instance")
        };
        SampleValue::new(43).initialize(scope, raw).unwrap();
        assert_eq!(COMMITS.take(), 1);
        assert!(sample.is_instance(scope, raw));
    }
}
