use super::*;

pub(super) fn field<'s>(
    scope: &mut Scope<'s, '_>,
    obj: Obj<'s>,
    name: &'static str,
) -> Option<Val<'s>> {
    obj.get(scope, v8str(scope, name).into())
}
const CONTEXT: webidl::Context = webidl::Context::member("WebGPU", "value");

fn converted<T>(scope: &mut Scope<'_, '_>, result: Result<T, webidl::WebIdlError>) -> Option<T> {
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

pub(super) fn float<'s>(scope: &mut Scope<'s, '_>, v: Val<'s>, default: f32) -> Option<f32> {
    if v.is_undefined() {
        return Some(default);
    }
    Some(convert::<webidl::Float>(scope, v)?.0)
}

pub(super) fn signed<'s>(scope: &mut Scope<'s, '_>, v: Val<'s>) -> Option<i32> {
    if v.is_undefined() {
        return Some(0);
    }
    Some(convert::<webidl::EnforceRangeLong>(scope, v)?.0)
}

pub(super) fn integer<'s, T: TryFrom<u64>>(
    scope: &mut Scope<'s, '_>,
    v: Val<'s>,
    default: T,
) -> Option<T> {
    if v.is_undefined() {
        return Some(default);
    }
    let n = convert::<webidl::EnforceRangeUnsignedLongLong>(scope, v)?.0;
    T::try_from(n)
        .ok()
        .or_else(|| invalid(scope, "WebGPU integer is out of range"))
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
pub(super) fn items<'s>(
    scope: &mut Scope<'s, '_>,
    obj: Obj<'s>,
    name: &'static str,
) -> Option<Vec<Val<'s>>> {
    let v = field(scope, obj, name)?;
    Some(convert::<webidl::Sequence<_>>(scope, v)?.0)
}

pub(super) fn optional_items<'s, T: webidl::WebIdlConverter<'s>>(
    scope: &mut Scope<'s, '_>,
    obj: Obj<'s>,
    name: &'static str,
) -> Option<Vec<T>> {
    let result = webidl::optional_member::<webidl::Sequence<T>>(
        scope,
        obj,
        name,
        webidl::Context::member("WebGPU", name),
    );
    Some(converted(scope, result)?.map(|s| s.0).unwrap_or_default())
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
// The sequence/dictionary unions in WebGPU discriminate on @@iterator,
// including iterables other than Arrays. GetMethod must run exactly once.
fn sequence_or_dictionary<'s, T: webidl::WebIdlConverter<'s>>(
    scope: &mut Scope<'s, '_>,
    v: Val<'s>,
) -> Option<Option<Vec<T>>> {
    let result = webidl::convert_optional_sequence::<T>(scope, v, CONTEXT, &Default::default());
    Some(converted(scope, result)?.map(|s| s.0))
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "GPUExtent3DDict")]
struct Extent {
    #[webidl(required, converter = "enforce_range_unsigned_long")]
    width: u32,
    #[webidl(default = 1, converter = "enforce_range_unsigned_long")]
    height: u32,
    #[webidl(default = 1, converter = "enforce_range_unsigned_long")]
    depth_or_array_layers: u32,
}

pub(super) fn extent<'s>(scope: &mut Scope<'s, '_>, v: Val<'s>) -> Option<t::Extent3d> {
    if let Some(seq) = sequence_or_dictionary::<webidl::EnforceRangeUnsignedLong>(scope, v)? {
        if !(1..=3).contains(&seq.len()) {
            return invalid(scope, "GPUExtent3D requires one to three coordinates");
        }
        return Some(t::Extent3d {
            width: seq[0].0,
            height: seq.get(1).map_or(1, |v| v.0),
            depth_or_array_layers: seq.get(2).map_or(1, |v| v.0),
        });
    }
    let extent = convert::<webidl::Dictionary<Extent>>(scope, v)?.0;
    Some(t::Extent3d {
        width: extent.width,
        height: extent.height,
        depth_or_array_layers: extent.depth_or_array_layers,
    })
}

pub(super) fn origin<'s, const N: usize>(
    scope: &mut Scope<'s, '_>,
    desc: Obj<'s>,
) -> Option<[u32; N]> {
    let v = field(scope, desc, "origin")?;
    let mut result = [0; N];
    if v.is_undefined() {
        return Some(result);
    }
    if let Some(seq) = sequence_or_dictionary::<webidl::EnforceRangeUnsignedLong>(scope, v)? {
        if seq.len() > N {
            return invalid(scope, "Too many origin coordinates");
        }
        for (out, v) in result.iter_mut().zip(seq) {
            *out = v.0
        }
    } else {
        let obj = dict(scope, v)?;
        for (out, name) in result.iter_mut().zip(["x", "y", "z"]) {
            *out = uint(scope, obj, name, 0)?;
        }
    }
    Some(result)
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "GPUColorDict")]
struct Color {
    #[webidl(required, converter = "double")]
    r: f64,
    #[webidl(required, converter = "double")]
    g: f64,
    #[webidl(required, converter = "double")]
    b: f64,
    #[webidl(required, converter = "double")]
    a: f64,
}

pub(super) fn color<'s>(scope: &mut Scope<'s, '_>, v: Val<'s>) -> Option<t::Color> {
    if let Some(seq) = sequence_or_dictionary::<webidl::Double>(scope, v)? {
        let [r, g, b, a] = seq.as_slice() else {
            return invalid(scope, "GPUColor requires four components");
        };
        return Some(t::Color {
            r: r.0,
            g: g.0,
            b: b.0,
            a: a.0,
        });
    }
    let Color { r, g, b, a } = convert::<webidl::Dictionary<Color>>(scope, v)?.0;
    Some(t::Color { r, g, b, a })
}
