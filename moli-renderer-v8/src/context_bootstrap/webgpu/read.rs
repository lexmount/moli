use super::*;

pub(super) fn field<'s>(
    scope: &mut Scope<'s, '_>,
    obj: Obj<'s>,
    name: &'static str,
) -> Option<Val<'s>> {
    obj.get(scope, v8str(scope, name).into())
}
pub(super) fn dict<'s>(scope: &mut Scope<'s, '_>, v: Val<'s>) -> Option<Obj<'s>> {
    if v.is_null_or_undefined() {
        return Some(v8::Object::new(scope));
    }
    let obj = Obj::try_from(v).ok();
    if obj.is_none() {
        throw_type_error(scope, "Expected a WebGPU dictionary");
    }
    obj
}
pub(super) fn string(scope: &mut Scope<'_, '_>, v: Val<'_>) -> Option<String> {
    v.to_string(scope).map(|s| s.to_rust_string_lossy(scope))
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

pub(super) fn number(scope: &mut Scope<'_, '_>, v: Val<'_>, default: f64) -> Option<f64> {
    if v.is_undefined() {
        return Some(default);
    }
    let n = v.number_value(scope)?;
    if !n.is_finite() {
        throw_type_error(scope, "Expected a finite number");
        return None;
    }
    Some(n)
}
pub(super) fn integer<T: TryFrom<u64> + Copy>(
    scope: &mut Scope<'_, '_>,
    v: Val<'_>,
    default: T,
) -> Option<T> {
    if v.is_undefined() {
        return Some(default);
    }
    let n = number(scope, v, 0.)?.trunc();
    if (0.0..=9007199254740991.).contains(&n)
        && let Ok(n) = T::try_from(n as u64)
    {
        return Some(n);
    }
    throw_type_error(scope, "WebGPU integer is out of range");
    None
}
pub(super) fn uint<'s, T: TryFrom<u64> + Copy>(
    scope: &mut Scope<'s, '_>,
    obj: Obj<'s>,
    name: &'static str,
    default: T,
) -> Option<T> {
    let v = field(scope, obj, name)?;
    integer(scope, v, default)
}
pub(super) fn list<'s>(scope: &mut Scope<'s, '_>, v: Val<'s>) -> Option<Vec<Val<'s>>> {
    if v.is_undefined() {
        return Some(vec![]);
    }
    let array = dict(scope, v)?;
    let len = uint(scope, array, "length", 0u32)?;
    if len > 65536 {
        throw_type_error(scope, "WebGPU sequence is too long");
        return None;
    }
    (0..len).map(|i| array.get_index(scope, i)).collect()
}
pub(super) fn items<'s>(
    scope: &mut Scope<'s, '_>,
    obj: Obj<'s>,
    name: &'static str,
) -> Option<Vec<Val<'s>>> {
    let v = field(scope, obj, name)?;
    list(scope, v)
}
pub(super) fn member<'s>(
    scope: &mut Scope<'s, '_>,
    obj: Obj<'s>,
    name: &'static str,
) -> Option<Obj<'s>> {
    let v = field(scope, obj, name)?;
    dict(scope, v)
}
pub(super) fn resource<'s>(
    scope: &mut Scope<'s, '_>,
    obj: Obj<'s>,
    name: &'static str,
) -> Option<Key> {
    let v = field(scope, obj, name)?;
    key(scope, v)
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

pub(super) fn choice<T: serde::de::DeserializeOwned>(
    scope: &mut Scope<'_, '_>,
    name: &str,
) -> Option<T> {
    use serde::de::value::{Error, StrDeserializer};
    T::deserialize(StrDeserializer::<Error>::new(name))
        .ok()
        .or_else(|| invalid(scope, "Unknown WebGPU enum value"))
}
pub(super) fn option<'s, T: serde::de::DeserializeOwned>(
    scope: &mut Scope<'s, '_>,
    obj: Obj<'s>,
    name: &'static str,
    default: &str,
) -> Option<T> {
    let s = text(scope, obj, name, default)?;
    choice(scope, &s)
}
pub(super) fn optional<'s, T: serde::de::DeserializeOwned>(
    scope: &mut Scope<'s, '_>,
    obj: Obj<'s>,
    name: &'static str,
) -> Option<Option<T>> {
    let v = field(scope, obj, name)?;
    if v.is_undefined() {
        return Some(None);
    }
    let s = string(scope, v)?;
    choice(scope, &s).map(Some)
}
pub(super) fn maybe_num<'s, T: TryFrom<u64> + Copy + Default>(
    scope: &mut Scope<'s, '_>,
    v: Val<'s>,
) -> Option<Option<T>> {
    if v.is_undefined() {
        Some(None)
    } else {
        integer(scope, v, T::default()).map(Some)
    }
}
pub(super) fn optional_num<'s, T: TryFrom<u64> + Copy + Default>(
    scope: &mut Scope<'s, '_>,
    obj: Obj<'s>,
    name: &'static str,
) -> Option<Option<T>> {
    let v = field(scope, obj, name)?;
    maybe_num(scope, v)
}
pub(super) fn coordinate<'s>(
    scope: &mut Scope<'s, '_>,
    obj: Obj<'s>,
    i: u32,
    name: &'static str,
    default: f64,
) -> Option<f64> {
    let v = if obj.is_array() || obj.is_typed_array() {
        obj.get_index(scope, i)?
    } else {
        field(scope, obj, name)?
    };
    number(scope, v, default)
}
pub(super) fn extent<'s>(scope: &mut Scope<'s, '_>, v: Val<'s>) -> Option<t::Extent3d> {
    let obj = dict(scope, v)?;
    Some(t::Extent3d {
        width: coordinate(scope, obj, 0, "width", 0.)? as u32,
        height: coordinate(scope, obj, 1, "height", 1.)? as u32,
        depth_or_array_layers: coordinate(scope, obj, 2, "depthOrArrayLayers", 1.)? as u32,
    })
}
