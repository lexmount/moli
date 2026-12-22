use super::*;

pub(super) fn field<'s>(
    scope: &mut Scope<'s, '_>,
    obj: Obj<'s>,
    name: &'static str,
) -> Option<Val<'s>> {
    obj.get(scope, v8str(scope, name).into())
}
pub(super) const CONTEXT: webidl::Context = webidl::Context::member("WebGPU", "value");

pub(super) fn converted<T>(
    scope: &mut Scope<'_, '_>,
    result: Result<T, webidl::WebIdlError>,
) -> Option<T> {
    result.map_err(|e| webidl::throw_error(scope, &e)).ok()
}

pub(super) fn convert<'s, T: webidl::WebIdlConverter<'s>>(
    scope: &mut Scope<'s, '_>,
    v: Val<'s>,
) -> Option<T> {
    let result = webidl::convert(scope, v, CONTEXT);
    converted(scope, result)
}

pub(super) fn dict<'s>(scope: &mut Scope<'s, '_>, v: Val<'s>) -> Option<Obj<'s>> {
    let obj = converted(scope, webidl::dictionary_value(v, CONTEXT))?;
    Some(obj.unwrap_or_else(|| moli_v8_util::new_null_prototype_object(scope)))
}

pub(super) fn string<'s>(scope: &mut Scope<'s, '_>, v: Val<'s>) -> Option<String> {
    Some(convert::<webidl::DomString>(scope, v)?.0)
}
pub(super) fn text<'s>(
    scope: &mut Scope<'s, '_>,
    obj: Obj<'s>,
    name: &'static str,
    default: &str,
) -> Option<String> {
    let v = field(scope, obj, name)?;
    if v.is_undefined() {
        return Some(default.into());
    }
    string(scope, v)
}
pub(super) fn flag<'s>(
    scope: &mut Scope<'s, '_>,
    obj: Obj<'s>,
    name: &'static str,
) -> Option<bool> {
    Some(field(scope, obj, name)?.boolean_value(scope))
}

pub(super) fn attr(scope: &mut Scope<'_, '_>, obj: Obj<'_>, name: &str, v: Val<'_>) {
    set_private_value(scope, obj, name, v);
}
pub(super) fn attr_str(scope: &mut Scope<'_, '_>, obj: Obj<'_>, name: &str, s: &str) {
    if let Some(v) = v8_string(scope, s) {
        attr(scope, obj, name, v.into());
    }
}
pub(super) fn attr_num(scope: &mut Scope<'_, '_>, obj: Obj<'_>, name: &str, n: impl Into<f64>) {
    attr(scope, obj, name, v8::Number::new(scope, n.into()).into());
}
pub(super) fn invalid<T>(scope: &mut Scope<'_, '_>, message: &str) -> Option<T> {
    throw_type_error(scope, message);
    None
}
