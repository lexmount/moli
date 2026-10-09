use crate::callbacks::invoke_synchronous_webidl_callback_function;
use crate::interfaces as web_api_interfaces;
use anyhow::{Result, anyhow};
use moli_v8_util::js::{self, JsFailure};
use moli_v8_util::{
    CachedPrivateSlot, get_private_value, materialize_hidden_function_template_prototype,
    set_private_value, throw_type_error, v8str,
};
use moli_webapi_declare::{
    WebApiFunctionTemplate, WebApiFunctionTemplateDeclaration, WebApiObject, v8,
};
use moli_webidl as webidl;
use std::{marker::PhantomData, rc::Rc};

const NATIVE_SET_ENTRIES_INTRINSIC_SLOT: &str = "__moliSetEntriesIntrinsic";
const NATIVE_SET_KEYS_INTRINSIC_SLOT: &str = "__moliSetKeysIntrinsic";
const NATIVE_SET_VALUES_INTRINSIC_SLOT: &str = "__moliSetValuesIntrinsic";
const NATIVE_SET_ITERATOR_NEXT_INTRINSIC_SLOT: &str = "__moliSetIteratorNextIntrinsic";
const NATIVE_REFLECT_APPLY_INTRINSIC_SLOT: &str = "__moliReflectApplyIntrinsic";
const NATIVE_REFLECT_CONSTRUCT_INTRINSIC_SLOT: &str = "__moliReflectConstructIntrinsic";
const NATIVE_MAP_ENTRIES_INTRINSIC_SLOT: &str = "__moliMapEntriesIntrinsic";
const NATIVE_MAP_KEYS_INTRINSIC_SLOT: &str = "__moliMapKeysIntrinsic";
const NATIVE_MAP_VALUES_INTRINSIC_SLOT: &str = "__moliMapValuesIntrinsic";
const NATIVE_MAP_ITERATOR_NEXT_INTRINSIC_SLOT: &str = "__moliMapIteratorNextIntrinsic";

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct PairIteratorResultDeclaration<'s> {
    done: bool,
    value: v8::Local<'s, v8::Value>,
}

pub(crate) fn pair_iterator_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    done: bool,
) -> v8::Local<'s, v8::Object> {
    PairIteratorResultDeclaration::new(done, value)
        .bind(scope)
        .expect("pair iterator result should bind")
}

// Iterators have no public constructor. Share the native owner across realms
// for borrowed next(), and hide the constructor once on each realm's prototype.
pub(crate) fn new_iterator<'s, T: WebApiFunctionTemplateDeclaration + 'static>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    struct Owner<T>(v8::Global<v8::FunctionTemplate>, PhantomData<T>);
    struct Instances<T>(v8::Global<v8::ObjectTemplate>, PhantomData<T>);

    let context = scope.get_current_context();
    let template = if let Some(cached) = context.get_slot::<Instances<T>>() {
        v8::Local::new(scope, &cached.0)
    } else {
        let owner = if let Some(cached) = scope.get_slot::<Owner<T>>() {
            v8::Local::new(scope, &cached.0)
        } else {
            let owner = T::build(scope);
            let cached = Owner::<T>(v8::Global::new(scope, owner), PhantomData);
            scope.set_slot(cached);
            owner
        };
        materialize_hidden_function_template_prototype(scope, owner)?;
        let template = owner.instance_template(scope);
        context.set_slot(Rc::new(Instances::<T>(
            v8::Global::new(scope, template),
            PhantomData,
        )));
        template
    };
    let iterator = template.new_instance(scope)?;
    web_api_interfaces::initialize(scope, iterator, T::NAME).ok()?;
    Some(iterator)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotWebIdlIteratorKind {
    StylePropertyMapReadOnly,
    EventCounts,
    FontFaceSet,
    CssFontFeatureValuesMap,
}

impl SnapshotWebIdlIteratorKind {
    fn new_instance<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        match self {
            Self::StylePropertyMapReadOnly => {
                new_iterator::<StylePropertyMapReadOnlyIteratorPrototypeDeclaration>(scope)
            }
            Self::EventCounts => new_iterator::<EventCountsIteratorPrototypeDeclaration>(scope),
            Self::FontFaceSet => new_iterator::<FontFaceSetIteratorPrototypeDeclaration>(scope),
            Self::CssFontFeatureValuesMap => {
                new_iterator::<CssFontFeatureValuesMapIteratorPrototypeDeclaration>(scope)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SetlikeWebIdlIteratorKind {
    ViewTransitionTypeSet,
    CustomStateSet,
    WgslLanguageFeatures,
    GpuSupportedFeatures,
}

impl SetlikeWebIdlIteratorKind {
    fn new_instance<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        match self {
            Self::ViewTransitionTypeSet => {
                new_iterator::<ViewTransitionTypeSetIteratorPrototypeDeclaration>(scope)
            }
            Self::CustomStateSet => {
                new_iterator::<CustomStateSetIteratorPrototypeDeclaration>(scope)
            }
            Self::WgslLanguageFeatures => new_iterator::<WgslLanguageFeaturesIterator>(scope),
            Self::GpuSupportedFeatures => new_iterator::<GpuSupportedFeaturesIterator>(scope),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SetlikeWebIdlIteratorMethod {
    Entries,
    Keys,
    Values,
}

impl SetlikeWebIdlIteratorMethod {
    const fn intrinsic_slot(self) -> &'static str {
        match self {
            Self::Entries => NATIVE_SET_ENTRIES_INTRINSIC_SLOT,
            Self::Keys => NATIVE_SET_KEYS_INTRINSIC_SLOT,
            Self::Values => NATIVE_SET_VALUES_INTRINSIC_SLOT,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaplikeWebIdlIteratorMethod {
    Entries,
    Keys,
    Values,
}

// A live pair iterator holds the original collection, a snapshot holds
// its array, and a setlike iterator holds the native Set iterator. Only
// cache the private keys. The backing object and position are per cursor.
struct IteratorTarget;
impl CachedPrivateSlot for IteratorTarget {
    const NAME: &'static str = "__moliWebIdlIteratorTarget";
}

struct IteratorIndex;
impl CachedPrivateSlot for IteratorIndex {
    const NAME: &'static str = "__moliWebIdlIteratorIndex";
}

struct PairMethod;
impl CachedPrivateSlot for PairMethod {
    const NAME: &'static str = "__moliWebIdlIteratorMethod";
}

struct NativeNext;
impl CachedPrivateSlot for NativeNext {
    const NAME: &'static str = "__moliWebIdlNativeCollectionIteratorNext";
}

pub(crate) fn new_pair_iterator<'s, T: WebApiFunctionTemplateDeclaration + 'static>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    method: MaplikeWebIdlIteratorMethod,
) -> Option<v8::Local<'s, v8::Value>> {
    let context = target.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let iterator = new_iterator::<T>(scope)?;
    IteratorTarget::set(scope, iterator, target.into());
    set_iterator_index(scope, iterator, 0);
    let kind = match method {
        MaplikeWebIdlIteratorMethod::Entries => 0,
        MaplikeWebIdlIteratorMethod::Keys => 1,
        MaplikeWebIdlIteratorMethod::Values => 2,
    };
    let kind = v8::Integer::new(scope, kind);
    PairMethod::set(scope, iterator, kind.into());
    Some(iterator.into())
}

pub(crate) fn pair_iterator_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iterator: v8::Local<'s, v8::Object>,
) -> Option<(
    v8::Local<'s, v8::Object>,
    usize,
    MaplikeWebIdlIteratorMethod,
)> {
    let target = IteratorTarget::get_object(scope, iterator)?;
    let index = IteratorIndex::get(scope, iterator)?.integer_value(scope)?;
    let method = match PairMethod::get(scope, iterator)?.integer_value(scope)? {
        0 => MaplikeWebIdlIteratorMethod::Entries,
        1 => MaplikeWebIdlIteratorMethod::Keys,
        2 => MaplikeWebIdlIteratorMethod::Values,
        _ => return None,
    };
    Some((target, usize::try_from(index).ok()?, method))
}

pub(crate) fn set_iterator_index(
    scope: &mut v8::PinScope<'_, '_>,
    iterator: v8::Local<'_, v8::Object>,
    index: u32,
) {
    IteratorIndex::set(
        scope,
        iterator,
        v8::Integer::new_from_unsigned(scope, index).into(),
    );
}

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct SnapshotWebIdlIteratorResultDeclaration<'s> {
    value: v8::Local<'s, v8::Value>,
    done: bool,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = web_api_interfaces::StylePropertyMapReadOnlyIterator,
    signature,
    intrinsic_prototype_parent = v8::Intrinsic::IteratorPrototype,
    prototype_to_string_tag = "StylePropertyMapReadOnly Iterator",
    readonly_prototype,
    enumerable
)]
struct StylePropertyMapReadOnlyIteratorPrototypeDeclaration {
    #[webapi(method, length = 0, resolved_callback = snapshot_webidl_iterator_next_callback)]
    next: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = web_api_interfaces::EventCountsIterator,
    signature,
    intrinsic_prototype_parent = v8::Intrinsic::MapIteratorPrototype,
    prototype_to_string_tag = "EventCounts Iterator",
    readonly_prototype,
    enumerable
)]
struct EventCountsIteratorPrototypeDeclaration {
    #[webapi(method, length = 0, resolved_callback = snapshot_webidl_iterator_next_callback)]
    next: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = web_api_interfaces::FontFaceSetIterator,
    signature,
    intrinsic_prototype_parent = v8::Intrinsic::SetIteratorPrototype,
    prototype_to_string_tag = "FontFaceSet Iterator",
    readonly_prototype,
    enumerable
)]
struct FontFaceSetIteratorPrototypeDeclaration {
    #[webapi(method, length = 0, resolved_callback = snapshot_webidl_iterator_next_callback)]
    next: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = web_api_interfaces::ViewTransitionTypeSetIterator,
    signature,
    intrinsic_prototype_parent = v8::Intrinsic::SetIteratorPrototype,
    prototype_to_string_tag = "ViewTransitionTypeSet Iterator",
    readonly_prototype,
    enumerable
)]
struct ViewTransitionTypeSetIteratorPrototypeDeclaration {
    #[webapi(
        method,
        length = 0,
        resolved_callback = native_collection_webidl_iterator_next_callback
    )]
    next: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = web_api_interfaces::CustomStateSetIterator,
    signature,
    intrinsic_prototype_parent = v8::Intrinsic::SetIteratorPrototype,
    prototype_to_string_tag = "CustomStateSet Iterator",
    readonly_prototype,
    enumerable
)]
struct CustomStateSetIteratorPrototypeDeclaration {
    #[webapi(
        method,
        length = 0,
        resolved_callback = native_collection_webidl_iterator_next_callback
    )]
    next: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = crate::webgpu::WGSLLanguageFeaturesIterator,
    signature,
    intrinsic_prototype_parent = v8::Intrinsic::SetIteratorPrototype,
    prototype_to_string_tag = "WGSLLanguageFeatures Iterator",
    readonly_prototype,
    enumerable
)]
struct WgslLanguageFeaturesIterator {
    #[webapi(method, length = 0, resolved_callback = native_collection_webidl_iterator_next_callback)]
    next: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = crate::webgpu::GPUSupportedFeaturesIterator,
    signature,
    intrinsic_prototype_parent = v8::Intrinsic::SetIteratorPrototype,
    prototype_to_string_tag = "GPUSupportedFeatures Iterator",
    readonly_prototype,
    enumerable
)]
struct GpuSupportedFeaturesIterator {
    #[webapi(method, length = 0, resolved_callback = native_collection_webidl_iterator_next_callback)]
    next: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = web_api_interfaces::CSSFontFeatureValuesMapIterator,
    signature,
    intrinsic_prototype_parent = v8::Intrinsic::MapIteratorPrototype,
    prototype_to_string_tag = "CSSFontFeatureValuesMap Iterator",
    readonly_prototype,
    enumerable
)]
struct CssFontFeatureValuesMapIteratorPrototypeDeclaration {
    #[webapi(method, length = 0, resolved_callback = snapshot_webidl_iterator_next_callback)]
    next: (),
}

pub fn install_webidl_collection_iterator_intrinsics<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> Result<()> {
    let set = v8::Set::new(scope);
    let prototype = set
        .get_prototype(scope)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .ok_or_else(|| anyhow!("missing intrinsic Set prototype"))?;

    for (name, slot) in [
        ("entries", NATIVE_SET_ENTRIES_INTRINSIC_SLOT),
        ("keys", NATIVE_SET_KEYS_INTRINSIC_SLOT),
        ("values", NATIVE_SET_VALUES_INTRINSIC_SLOT),
    ] {
        let function = prototype
            .get(scope, v8str(scope, name).into())
            .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
            .ok_or_else(|| anyhow!("missing intrinsic Set.prototype.{name}"))?;
        set_private_value(scope, global, slot, function.into());
    }

    let values = native_collection_intrinsic(scope, NATIVE_SET_VALUES_INTRINSIC_SLOT)
        .ok_or_else(|| anyhow!("missing captured intrinsic Set.prototype.values"))?;
    let iterator = js::pending::call(scope, values, set.into(), &[])
        .map_err(|_| anyhow!("failed to create intrinsic Set iterator"))?;
    let iterator = v8::Local::<v8::Object>::try_from(iterator)
        .map_err(|_| anyhow!("intrinsic Set iterator must be an object"))?;
    let iterator_prototype = iterator
        .get_prototype(scope)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .ok_or_else(|| anyhow!("missing intrinsic Set iterator prototype"))?;
    let next = iterator_prototype
        .get(scope, v8str(scope, "next").into())
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
        .ok_or_else(|| anyhow!("missing intrinsic Set iterator next"))?;
    set_private_value(
        scope,
        global,
        NATIVE_SET_ITERATOR_NEXT_INTRINSIC_SLOT,
        next.into(),
    );

    let reflect = global
        .get(scope, v8str(scope, "Reflect").into())
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .ok_or_else(|| anyhow!("missing intrinsic Reflect object"))?;
    for (name, slot) in [
        ("apply", NATIVE_REFLECT_APPLY_INTRINSIC_SLOT),
        ("construct", NATIVE_REFLECT_CONSTRUCT_INTRINSIC_SLOT),
    ] {
        let function = reflect
            .get(scope, v8str(scope, name).into())
            .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
            .ok_or_else(|| anyhow!("missing intrinsic Reflect.{name}"))?;
        set_private_value(scope, global, slot, function.into());
    }

    let map = v8::Map::new(scope);
    let prototype = map
        .get_prototype(scope)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .ok_or_else(|| anyhow!("missing intrinsic Map prototype"))?;
    for (name, slot) in [
        ("entries", NATIVE_MAP_ENTRIES_INTRINSIC_SLOT),
        ("keys", NATIVE_MAP_KEYS_INTRINSIC_SLOT),
        ("values", NATIVE_MAP_VALUES_INTRINSIC_SLOT),
    ] {
        let function = prototype
            .get(scope, v8str(scope, name).into())
            .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
            .ok_or_else(|| anyhow!("missing intrinsic Map.prototype.{name}"))?;
        set_private_value(scope, global, slot, function.into());
    }
    let entries = native_collection_intrinsic(scope, NATIVE_MAP_ENTRIES_INTRINSIC_SLOT)
        .ok_or_else(|| anyhow!("missing captured Map.prototype.entries"))?;
    let iterator = js::pending::call(scope, entries, map.into(), &[])
        .ok()
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .ok_or_else(|| anyhow!("failed to create intrinsic Map iterator"))?;
    let next = iterator
        .get(scope, v8str(scope, "next").into())
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
        .ok_or_else(|| anyhow!("missing intrinsic Map iterator next"))?;
    set_private_value(
        scope,
        global,
        NATIVE_MAP_ITERATOR_NEXT_INTRINSIC_SLOT,
        next.into(),
    );

    Ok(())
}

pub fn webidl_collection_reflect_apply_intrinsic<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Function>> {
    native_collection_intrinsic(scope, NATIVE_REFLECT_APPLY_INTRINSIC_SLOT)
}

pub fn reflect_construct_intrinsic<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Function>> {
    native_collection_intrinsic(scope, NATIVE_REFLECT_CONSTRUCT_INTRINSIC_SLOT)
}

pub fn new_snapshot_webidl_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: v8::Local<'s, v8::Array>,
    kind: SnapshotWebIdlIteratorKind,
) -> Option<v8::Local<'s, v8::Object>> {
    let iterator = kind.new_instance(scope)?;
    IteratorTarget::set(scope, iterator, values.into());
    set_iterator_index(scope, iterator, 0);
    Some(iterator)
}

pub fn new_setlike_webidl_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    set: v8::Local<'s, v8::Set>,
    kind: SetlikeWebIdlIteratorKind,
    method: SetlikeWebIdlIteratorMethod,
) -> js::PendingResult<v8::Local<'s, v8::Object>> {
    let (native_iterator, next) = new_native_set_iterator(scope, set, method)?;
    let iterator = kind.new_instance(scope).ok_or(JsFailure::Exception(()))?;
    IteratorTarget::set(scope, iterator, native_iterator.into());
    NativeNext::set(scope, iterator, next.into());
    Ok(iterator)
}

pub fn call_setlike_webidl_for_each<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    set: v8::Local<'s, v8::Set>,
    owner: v8::Local<'s, v8::Object>,
    callback: v8::Local<'s, v8::Value>,
    this_arg: v8::Local<'s, v8::Value>,
    operation: &'static str,
) -> js::PendingResult<v8::Local<'s, v8::Value>> {
    let callback = prepare_webidl_collection_for_each_callback(scope, callback, operation)
        .ok_or(JsFailure::Exception(()))?;
    // A captured intrinsic Set iterator has the same live backing-list
    // behavior as Set.prototype.forEach without manufacturing a second
    // JavaScript callback to forward into the page callback.
    let (iterator, next) =
        new_native_set_iterator(scope, set, SetlikeWebIdlIteratorMethod::Values)?;
    loop {
        let value = match advance_native_collection_iterator(scope, iterator, next)? {
            NativeCollectionIteratorStep::Done => break,
            NativeCollectionIteratorStep::Value(value) => value,
        };
        invoke_webidl_collection_for_each_callback(
            scope, &callback, this_arg, value, value, owner,
        )?;
    }
    Ok(v8::undefined(scope).into())
}

pub fn new_maplike_webidl_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: v8::Local<'s, v8::Map>,
    method: MaplikeWebIdlIteratorMethod,
) -> Option<v8::Local<'s, v8::Object>> {
    let entries = map.as_array(scope);
    let mut values = Vec::with_capacity(map.size());
    for index in 0..map.size().min(u32::MAX as usize) as u32 {
        let key = entries.get_index(scope, index.saturating_mul(2))?;
        let value = entries.get_index(scope, index.saturating_mul(2).saturating_add(1))?;
        values.push(match method {
            MaplikeWebIdlIteratorMethod::Entries => {
                v8::Array::new_with_elements(scope, &[key, value]).into()
            }
            MaplikeWebIdlIteratorMethod::Keys => key,
            MaplikeWebIdlIteratorMethod::Values => value,
        });
    }
    let values = v8::Array::new_with_elements(scope, &values);
    new_snapshot_webidl_iterator(
        scope,
        values,
        SnapshotWebIdlIteratorKind::CssFontFeatureValuesMap,
    )
}

/// Live maplike iteration for device collections. CSS's existing snapshot
/// iterator has a separate residence policy and is deliberately unchanged.
pub fn new_live_maplike_webidl_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: v8::Local<'s, v8::Map>,
    method: MaplikeWebIdlIteratorMethod,
) -> js::PendingResult<v8::Local<'s, v8::Object>> {
    // WebIDL maplike declarations use %MapIteratorPrototype% directly.
    // Captured intrinsic methods create the correct live iterator in the
    // callee realm without consulting the author's Map prototype methods.
    new_native_map_iterator(scope, map, method).map(|(iterator, _)| iterator)
}

pub fn call_live_maplike_webidl_for_each<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: v8::Local<'s, v8::Map>,
    owner: v8::Local<'s, v8::Object>,
    callback: v8::Local<'s, v8::Value>,
    this_arg: v8::Local<'s, v8::Value>,
    operation: &'static str,
) -> js::PendingResult<v8::Local<'s, v8::Value>> {
    let callback = prepare_webidl_collection_for_each_callback(scope, callback, operation)
        .ok_or(JsFailure::Exception(()))?;
    let (iterator, next) =
        new_native_map_iterator(scope, map, MaplikeWebIdlIteratorMethod::Entries)?;
    loop {
        let entry = match advance_native_collection_iterator(scope, iterator, next)? {
            NativeCollectionIteratorStep::Done => break,
            NativeCollectionIteratorStep::Value(value) => {
                v8::Local::<v8::Array>::try_from(value).map_err(|_| JsFailure::Exception(()))?
            }
        };
        let key = entry.get_index(scope, 0).ok_or(JsFailure::Exception(()))?;
        let value = entry.get_index(scope, 1).ok_or(JsFailure::Exception(()))?;
        invoke_webidl_collection_for_each_callback(scope, &callback, this_arg, value, key, owner)?;
    }
    Ok(v8::undefined(scope).into())
}

fn new_native_map_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: v8::Local<'s, v8::Map>,
    method: MaplikeWebIdlIteratorMethod,
) -> js::PendingResult<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Function>)> {
    let slot = match method {
        MaplikeWebIdlIteratorMethod::Entries => NATIVE_MAP_ENTRIES_INTRINSIC_SLOT,
        MaplikeWebIdlIteratorMethod::Keys => NATIVE_MAP_KEYS_INTRINSIC_SLOT,
        MaplikeWebIdlIteratorMethod::Values => NATIVE_MAP_VALUES_INTRINSIC_SLOT,
    };
    let intrinsic = native_collection_intrinsic(scope, slot).ok_or(JsFailure::Exception(()))?;
    let value = js::pending::call(scope, intrinsic, map.into(), &[])?;
    let iterator =
        v8::Local::<v8::Object>::try_from(value).map_err(|_| JsFailure::Exception(()))?;
    let next = native_collection_intrinsic(scope, NATIVE_MAP_ITERATOR_NEXT_INTRINSIC_SLOT)
        .ok_or(JsFailure::Exception(()))?;
    Ok((iterator, next))
}

pub fn call_maplike_webidl_for_each<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: v8::Local<'s, v8::Map>,
    owner: v8::Local<'s, v8::Object>,
    callback: v8::Local<'s, v8::Value>,
    this_arg: v8::Local<'s, v8::Value>,
    operation: &'static str,
) -> js::PendingResult<v8::Local<'s, v8::Value>> {
    let callback = prepare_webidl_collection_for_each_callback(scope, callback, operation)
        .ok_or(JsFailure::Exception(()))?;
    // CSSFontFeatureValuesMap currently defines its iteration residence as
    // this surface-owned snapshot. Callback migration must not silently turn
    // that separate collection policy into a live iterator.
    let entries = map.as_array(scope);
    for index in 0..map.size().min(u32::MAX as usize) as u32 {
        let key = entries
            .get_index(scope, index.saturating_mul(2))
            .ok_or(JsFailure::Exception(()))?;
        let value = entries
            .get_index(scope, index.saturating_mul(2).saturating_add(1))
            .ok_or(JsFailure::Exception(()))?;
        invoke_webidl_collection_for_each_callback(scope, &callback, this_arg, value, key, owner)?;
    }
    Ok(v8::undefined(scope).into())
}

pub fn prepare_webidl_collection_for_each_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback: v8::Local<'s, v8::Value>,
    operation: &'static str,
) -> Option<webidl::PreparedWebIdlCallbackFunction> {
    // Generated maplike/setlike forEach is normatively IsCallable + Call,
    // rather than an IDL Function argument. The strong callback-function
    // value is an equivalent V8 ownership representation: it preserves
    // callable proxies and context anchors, but owns no collection policy.
    match webidl::convert::<webidl::WebIdlCallbackFunction>(
        scope,
        callback,
        webidl::Context::argument(operation, 1),
    ) {
        Ok(callback) => Some(callback.prepare(scope)),
        Err(error) => {
            webidl::throw_error(scope, &error);
            None
        }
    }
}

pub fn invoke_webidl_collection_for_each_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback: &webidl::PreparedWebIdlCallbackFunction,
    this_arg: v8::Local<'s, v8::Value>,
    value: v8::Local<'s, v8::Value>,
    key: v8::Local<'s, v8::Value>,
    owner: v8::Local<'s, v8::Object>,
) -> js::PendingResult<()> {
    let _ = invoke_synchronous_webidl_callback_function(
        scope,
        callback,
        this_arg,
        &[value, key, owner.into()],
    )?;
    Ok(())
}

fn new_native_set_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    set: v8::Local<'s, v8::Set>,
    method: SetlikeWebIdlIteratorMethod,
) -> js::PendingResult<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Function>)> {
    let intrinsic = native_collection_intrinsic(scope, method.intrinsic_slot())
        .ok_or(JsFailure::Exception(()))?;
    let value = js::pending::call(scope, intrinsic, set.into(), &[])?;
    let iterator =
        v8::Local::<v8::Object>::try_from(value).map_err(|_| JsFailure::Exception(()))?;
    let next = native_collection_intrinsic(scope, NATIVE_SET_ITERATOR_NEXT_INTRINSIC_SLOT)
        .ok_or(JsFailure::Exception(()))?;
    Ok((iterator, next))
}

enum NativeCollectionIteratorStep<'s> {
    Value(v8::Local<'s, v8::Value>),
    Done,
}

fn advance_native_collection_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iterator: v8::Local<'s, v8::Object>,
    next: v8::Local<'s, v8::Function>,
) -> js::PendingResult<NativeCollectionIteratorStep<'s>> {
    let value = js::pending::call(scope, next, iterator.into(), &[])?;
    let result = v8::Local::<v8::Object>::try_from(value).map_err(|_| JsFailure::Exception(()))?;
    let done = js::pending::get(scope, result, v8str(scope, "done").into())?;
    if done.boolean_value(scope) {
        return Ok(NativeCollectionIteratorStep::Done);
    }
    js::pending::get(scope, result, v8str(scope, "value").into())
        .map(NativeCollectionIteratorStep::Value)
}

fn snapshot_webidl_iterator_next_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let iterator = instance.target();
    let Some(values) = IteratorTarget::get_object(scope, iterator)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    else {
        throw_type_error(
            scope,
            "WebIDL iterator next called on an incompatible receiver.",
        );
        return;
    };
    let Some(index) = IteratorIndex::get(scope, iterator)
        .and_then(|value| value.integer_value(scope))
        .and_then(|value| u32::try_from(value).ok())
    else {
        throw_type_error(scope, "WebIDL iterator state is unavailable.");
        return;
    };
    if index >= values.length() {
        let result =
            SnapshotWebIdlIteratorResultDeclaration::new(v8::undefined(scope).into(), true)
                .bind(scope)
                .expect("WebIDL iterator result declaration should bind");
        rv.set(result.into());
        return;
    }
    let value = values
        .get_index(scope, index)
        .unwrap_or_else(|| v8::undefined(scope).into());
    set_iterator_index(scope, iterator, index.saturating_add(1));
    let result = SnapshotWebIdlIteratorResultDeclaration::new(value, false)
        .bind(scope)
        .expect("WebIDL iterator result declaration should bind");
    rv.set(result.into());
}

fn native_collection_webidl_iterator_next_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(iterator) = IteratorTarget::get_object(scope, instance.target()) else {
        throw_type_error(
            scope,
            "WebIDL collection iterator next called on an incompatible receiver.",
        );
        return;
    };
    let Some(next) = NativeNext::get(scope, instance.target())
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
    else {
        throw_type_error(scope, "WebIDL collection iterator state is unavailable.");
        return;
    };
    if let Ok(result) = moli_v8_util::js::pending::call(scope, next, iterator.into(), &[]) {
        rv.set(result);
    }
}

fn native_collection_intrinsic<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    slot: &'static str,
) -> Option<v8::Local<'s, v8::Function>> {
    let global = scope.get_current_context().global(scope);
    get_private_value(scope, global, slot)
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
}
