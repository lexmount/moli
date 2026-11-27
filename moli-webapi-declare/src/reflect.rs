use moli_v8_util::{get_private_value, private_key, v8str};

const REFLECT_SET: &str = "moli.webidl.reflectSet";
const REFLECT_GET: &str = "moli.webidl.reflectGet";
const REFLECT_DEFINE_PROPERTY: &str = "moli.webidl.reflectDefineProperty";

/// Capture Reflect.set before author script runs to preserve receiver semantics.
pub fn capture_web_api_reflect_set(scope: &mut v8::PinScope<'_, '_>) -> Option<()> {
    capture_methods(scope, &[("set", REFLECT_SET)])
}

/// Capture the Reflect operations used to forward ordinary exotic-object access.
pub fn capture_web_api_reflect_methods(scope: &mut v8::PinScope<'_, '_>) -> Option<()> {
    capture_methods(
        scope,
        &[
            ("get", REFLECT_GET),
            ("set", REFLECT_SET),
            ("defineProperty", REFLECT_DEFINE_PROPERTY),
        ],
    )
}

fn capture_methods(
    scope: &mut v8::PinScope<'_, '_>,
    methods: &[(&'static str, &str)],
) -> Option<()> {
    let global = scope.get_current_context().global(scope);
    if methods
        .iter()
        .all(|(_, slot)| get_private_value(scope, global, slot).is_some())
    {
        return Some(());
    }
    let reflect = global.get(scope, v8str(scope, "Reflect").into())?;
    let reflect = v8::Local::<v8::Object>::try_from(reflect).ok()?;
    for &(name, slot) in methods {
        if get_private_value(scope, global, slot).is_some() {
            continue;
        }
        let function = reflect.get(scope, v8str(scope, name).into())?;
        let function = v8::Local::<v8::Function>::try_from(function).ok()?;
        let key = private_key(scope, slot)?;
        global
            .set_private(scope, key, function.into())?
            .then_some(())?;
    }
    Some(())
}

/// The realm's captured Reflect.set, unaffected by author replacements.
pub fn web_api_reflect_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Function>> {
    reflect_method(scope, REFLECT_SET)
}

pub fn web_api_reflect_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Function>> {
    reflect_method(scope, REFLECT_GET)
}

pub fn web_api_reflect_define_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Function>> {
    reflect_method(scope, REFLECT_DEFINE_PROPERTY)
}

fn reflect_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    slot: &str,
) -> Option<v8::Local<'s, v8::Function>> {
    let global = scope.get_current_context().global(scope);
    v8::Local::<v8::Function>::try_from(get_private_value(scope, global, slot)?).ok()
}
