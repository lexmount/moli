//! Both capability sets use WebIDL readonly setlike semantics. Keep the Set
//! private so content cannot mutate the capabilities reported by a device.
use super::*;
use crate::webidl_iterator::{
    SetlikeWebIdlIteratorKind as Kind, SetlikeWebIdlIteratorMethod as Method,
    call_setlike_webidl_for_each, new_setlike_webidl_iterator,
};

#[cfg(feature = "webgpu")]
pub(super) use moli_webgpu::wgsl_language_features as language_features;

// The no-adapter profile exposes the browser's WGSL vocabulary. There is no
// shader compiler or device on this path.
#[cfg(not(feature = "webgpu"))]
pub(super) fn language_features() -> [&'static str; 7] {
    [
        "packed_4x8_integer_dot_product",
        "unrestricted_pointer_parameters",
        "subgroup_uniformity",
        "subgroup_id",
        "pointer_composite_access",
        "readonly_and_readwrite_storage_textures",
        "uniform_buffer_standard_layout",
    ]
}

const BACKING: &str = "moli.webgpu.featureSet";

pub(super) fn create<'s>(
    scope: &mut Scope<'s, '_>,
    interface: &str,
    names: impl IntoIterator<Item = &'static str>,
) -> Option<Obj<'s>> {
    let wrapper = new(scope, interface)?;
    let set = v8::Set::new(scope);
    for name in names {
        set.add(scope, v8str(scope, name).into())?;
    }
    attr_num(scope, wrapper, "size", set.size() as u32);
    attr(scope, wrapper, BACKING, set.into());
    Some(wrapper)
}

pub(super) fn call<'s>(
    scope: &mut Scope<'s, '_>,
    interface: &str,
    method: &str,
    args: &Args<'s>,
) -> Option<Val<'s>> {
    let set =
        v8::Local::<v8::Set>::try_from(get_private_value(scope, args.this(), BACKING)?).ok()?;
    let kind = match interface {
        "WGSLLanguageFeatures" => Kind::WgslLanguageFeatures,
        "GPUSupportedFeatures" => Kind::GpuSupportedFeatures,
        _ => return None,
    };
    let iter = match method {
        "has" => {
            let name = string(scope, args.get(0))?;
            let found = set.has(scope, v8_string(scope, &name)?.into())?;
            return Some(v8::Boolean::new(scope, found).into());
        }
        "forEach" => {
            return call_setlike_webidl_for_each(
                scope,
                set,
                args.this(),
                args.get(0),
                args.get(1),
                "WebGPU features forEach",
            )
            .ok();
        }
        "entries" => Method::Entries,
        "keys" => Method::Keys,
        "values" => Method::Values,
        _ => return None,
    };
    new_setlike_webidl_iterator(scope, set, kind, iter)
        .ok()
        .map(Into::into)
}
