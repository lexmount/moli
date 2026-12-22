use std::cell::RefCell;

use super::callbacks::*;
use super::*;
use crate::native_bridge::svg_smil::SvgAnimatableValue;
use crate::util::get_private_object;
use crate::web_api_interfaces;
use crate::{layout_renderer::PageSvgLayoutSource, native_bridge::element::StyleObservation};
use moli_layout::svg::solver::{SvgLayoutSource, SvgQueryViewport};
use moli_layout::svg::{SvgViewport, resolve_absolute_svg_length, resolve_svg_length};
use moli_svg::{
    SvgAlign, SvgAspectRatio, SvgAttributeSpec, SvgAttributeState, SvgElementKind,
    SvgPropertyId as SvgProperty, SvgValue, SvgViewBox,
};
pub(super) use moli_webapi::svg_values::{
    SvgAngleObjectDeclaration, SvgAnimatedAngleObjectDeclaration,
    SvgAnimatedBooleanObjectDeclaration, SvgAnimatedEnumerationObjectDeclaration,
    SvgAnimatedLengthListObjectDeclaration, SvgAnimatedLengthObjectDeclaration,
    SvgAnimatedNumberListObjectDeclaration, SvgAnimatedNumberObjectDeclaration,
    SvgAnimatedRectObjectDeclaration, SvgAnimatedStringObjectDeclaration,
    SvgAnimatedTransformListObjectDeclaration, SvgLengthObjectDeclaration,
    SvgStringListObjectDeclaration, build_svg_animated_integer, build_svg_number,
};
use moli_webapi_declare::WebApiObject;

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::SVGLengthList, own_to_string_tag = "SVGLengthList")]
struct SvgLengthListObjectDeclaration<'scope> {
    #[webapi(slot = SVG_LENGTH_LIST_ITEMS_SLOT)]
    items: Vec<v8::Local<'scope, v8::Value>>,
    #[webapi(slot = SVG_VALUE_LIST_READ_ONLY_SLOT)]
    read_only: bool,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::SVGNumberList, own_to_string_tag = "SVGNumberList")]
struct SvgNumberListObjectDeclaration<'scope> {
    #[webapi(slot = SVG_NUMBER_LIST_ITEMS_SLOT)]
    items: Vec<v8::Local<'scope, v8::Value>>,
    #[webapi(slot = SVG_VALUE_LIST_READ_ONLY_SLOT)]
    read_only: bool,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::SVGPointList, own_to_string_tag = "SVGPointList")]
struct SvgPointListObjectDeclaration<'scope> {
    #[webapi(slot = SVG_POINT_LIST_ITEMS_SLOT)]
    items: Vec<v8::Local<'scope, v8::Value>>,
    #[webapi(slot = SVG_VALUE_LIST_READ_ONLY_SLOT)]
    read_only: bool,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::SVGTransformList, own_to_string_tag = "SVGTransformList")]
struct SvgTransformListObjectDeclaration<'scope> {
    #[webapi(slot = SVG_TRANSFORM_LIST_ITEMS_SLOT)]
    items: Vec<v8::Local<'scope, v8::Value>>,
    #[webapi(slot = SVG_VALUE_LIST_READ_ONLY_SLOT)]
    read_only: bool,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::SVGTransform, own_to_string_tag = "SVGTransform")]
struct SvgTransformObjectDeclaration<'scope> {
    #[webapi(slot = SVG_TRANSFORM_TYPE_SLOT)]
    transform_type: u32,
    #[webapi(slot = SVG_TRANSFORM_ANGLE_SLOT)]
    angle: f64,
    #[webapi(slot = SVG_TRANSFORM_MATRIX_SLOT)]
    matrix: v8::Local<'scope, v8::Object>,
}

pub(super) fn build_svg_animated_string_for_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
) -> v8::Local<'s, v8::Object> {
    let value = svg_owner_string_attribute_value(scope, owner, attribute);
    let object = SvgAnimatedStringObjectDeclaration::new(value, value)
        .bind(scope)
        .expect("SVGAnimatedString declaration should bind");
    set_svg_animated_string_owner_attribute(scope, object, owner, attribute);
    object
}

pub(super) fn build_svg_animated_boolean_for_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
    initial_value: bool,
) -> v8::Local<'s, v8::Object> {
    let object = SvgAnimatedBooleanObjectDeclaration::new(initial_value, initial_value)
        .bind(scope)
        .expect("SVGAnimatedBoolean declaration should bind");
    set_private_value(
        scope,
        object,
        SVG_ANIMATED_BOOLEAN_OWNER_ELEMENT_SLOT,
        owner.into(),
    );
    set_private_value(
        scope,
        object,
        SVG_ANIMATED_BOOLEAN_OWNER_ATTRIBUTE_SLOT,
        v8_string(scope, attribute)
            .unwrap_or_else(|| v8str(scope, ""))
            .into(),
    );
    set_private_value(
        scope,
        object,
        SVG_ANIMATED_BOOLEAN_INITIAL_VALUE_SLOT,
        v8::Boolean::new(scope, initial_value).into(),
    );
    sync_svg_animated_boolean_from_owner_attribute(scope, object);
    object
}

pub(super) fn sync_svg_animated_boolean_from_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
) {
    let Some(owner) = get_private_value(scope, animated, SVG_ANIMATED_BOOLEAN_OWNER_ELEMENT_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let Some(attribute) =
        get_private_value(scope, animated, SVG_ANIMATED_BOOLEAN_OWNER_ATTRIBUTE_SLOT)
            .and_then(|value| value.to_string(scope))
            .map(|value| value.to_rust_string_lossy(scope))
            .filter(|value| !value.is_empty())
    else {
        return;
    };
    let initial_value = get_private_value(scope, animated, SVG_ANIMATED_BOOLEAN_INITIAL_VALUE_SLOT)
        .is_some_and(|value| value.is_true());
    let value = match svg_owner_attribute_value(scope, owner, &attribute).as_deref() {
        Some("true") => true,
        Some("false") => false,
        _ => initial_value,
    };
    set_svg_animated_boolean_values(scope, animated, value);
}

pub(super) fn set_svg_animated_boolean_values(
    scope: &mut v8::PinScope<'_, '_>,
    animated: v8::Local<'_, v8::Object>,
    value: bool,
) {
    let value = v8::Boolean::new(scope, value);
    set_private_value(
        scope,
        animated,
        SVG_ANIMATED_BOOLEAN_BASE_VAL_SLOT,
        value.into(),
    );
    set_private_value(
        scope,
        animated,
        SVG_ANIMATED_BOOLEAN_ANIM_VAL_SLOT,
        value.into(),
    );
}

pub(super) fn reflect_svg_animated_boolean_to_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
) {
    let Some(owner) = get_private_value(scope, animated, SVG_ANIMATED_BOOLEAN_OWNER_ELEMENT_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let Some(attribute) =
        get_private_value(scope, animated, SVG_ANIMATED_BOOLEAN_OWNER_ATTRIBUTE_SLOT)
            .and_then(|value| value.to_string(scope))
            .map(|value| value.to_rust_string_lossy(scope))
            .filter(|value| !value.is_empty())
    else {
        return;
    };
    let value = get_private_value(scope, animated, SVG_ANIMATED_BOOLEAN_BASE_VAL_SLOT)
        .is_some_and(|value| value.is_true());
    let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner)
    else {
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let _ = runtime.set_attribute(
        scope,
        runtime_ptr,
        handle,
        &attribute,
        if value { "true" } else { "false" },
    );
}

pub(super) fn build_svg_animated_length_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Object> {
    let base_val = build_svg_length_list(scope, false);
    let anim_val = build_svg_length_list(scope, true);
    SvgAnimatedLengthListObjectDeclaration::new(base_val, anim_val)
        .bind(scope)
        .expect("SVGAnimatedLengthList declaration should bind")
}

pub(super) fn build_svg_animated_number_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Object> {
    let base_val = build_svg_number_list(scope, false);
    let anim_val = build_svg_number_list(scope, true);
    SvgAnimatedNumberListObjectDeclaration::new(base_val, anim_val)
        .bind(scope)
        .expect("SVGAnimatedNumberList declaration should bind")
}

pub(super) fn build_svg_animated_value_list_for_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
    kind: SvgListKind,
) -> v8::Local<'s, v8::Value> {
    let object = match kind {
        SvgListKind::Length => build_svg_animated_length_list(scope),
        SvgListKind::Number => build_svg_animated_number_list(scope),
        SvgListKind::Transform => build_svg_animated_transform_list(scope),
        SvgListKind::Point => unreachable!("SVGPointList is not an animated wrapper"),
    };
    for member in ["baseVal", "animVal"] {
        if let Some(list) = svg_animated_value_list_member(scope, object, member, kind) {
            bind_svg_value_list(scope, list, owner, attribute, kind);
        }
    }
    object.into()
}

pub(super) fn build_svg_animated_transform_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Object> {
    let base_val = build_svg_transform_list(scope, false);
    let anim_val = build_svg_transform_list(scope, true);
    SvgAnimatedTransformListObjectDeclaration::new(base_val, anim_val)
        .bind(scope)
        .expect("SVGAnimatedTransformList declaration should bind")
}

pub(super) fn build_svg_animated_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    SvgAnimatedNumberObjectDeclaration::new(owner)
        .bind(scope)
        .expect("SVGAnimatedNumber declaration should bind")
}

pub(super) fn build_svg_animated_number_for_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    property: SvgAnimatedNumberProperty,
) -> v8::Local<'s, v8::Object> {
    let object = build_svg_animated_number(scope, owner);
    let index = u32::try_from(property.index).expect("SVG number property index exceeds u32");
    let index = v8::Integer::new_from_unsigned(scope, index);
    set_private_value(
        scope,
        object,
        SVG_ANIMATED_NUMBER_PROPERTY_INDEX_SLOT,
        index.into(),
    );
    object
}

fn svg_animated_number_property_for_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
) -> Option<SvgAnimatedNumberProperty> {
    let index = get_private_value(scope, animated, SVG_ANIMATED_NUMBER_PROPERTY_INDEX_SLOT)?
        .uint32_value(scope)?;
    SVG_ANIMATED_NUMBER_PROPERTIES.get(index as usize).copied()
}

pub(super) fn svg_animated_number_cache_slot(property: SvgAnimatedNumberProperty) -> String {
    format!("__moliSvgAnimatedNumberProperty{}", property.index)
}

pub(super) fn build_svg_animated_integer_for_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    property: SvgAnimatedIntegerProperty,
) -> v8::Local<'s, v8::Object> {
    let object = build_svg_animated_integer(scope, property.initial_value);
    set_private_value(
        scope,
        object,
        SVG_ANIMATED_INTEGER_OWNER_ELEMENT_SLOT,
        owner.into(),
    );
    let index = u32::try_from(property.index).expect("SVG integer property index exceeds u32");
    let index = v8::Integer::new_from_unsigned(scope, index);
    set_private_value(
        scope,
        object,
        SVG_ANIMATED_INTEGER_PROPERTY_INDEX_SLOT,
        index.into(),
    );
    sync_svg_animated_integer_from_owner_attribute(scope, object);
    object
}

pub(super) fn svg_animated_integer_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
) -> Option<SvgAnimatedIntegerProperty> {
    let index = get_private_value(scope, animated, SVG_ANIMATED_INTEGER_PROPERTY_INDEX_SLOT)?
        .uint32_value(scope)?;
    SVG_ANIMATED_INTEGER_PROPERTIES.get(index as usize).copied()
}

pub(super) fn sync_svg_animated_integer_from_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
) {
    let Some(property) = svg_animated_integer_property(scope, animated) else {
        return;
    };
    let Some(owner) = get_private_value(scope, animated, SVG_ANIMATED_INTEGER_OWNER_ELEMENT_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let value = svg_owner_attribute_value(scope, owner, property.attribute)
        .as_deref()
        .and_then(|raw| parse_svg_animated_integer(property, raw))
        .unwrap_or(property.initial_value);
    set_svg_animated_integer_values(scope, animated, value);
}

pub(super) fn sample_svg_animated_integer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
    base: i32,
) -> Option<i32> {
    let property = svg_animated_integer_property(scope, animated)?;
    let owner =
        crate::util::get_private_object(scope, animated, SVG_ANIMATED_INTEGER_OWNER_ELEMENT_SLOT)?;
    let (runtime_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner).ok()?;
    let runtime = unsafe { &*runtime_ptr };
    let normalize = |value: f64| {
        value
            .round()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX))
    };
    let parse_pair = |raw: &str| {
        let (first, second) = parse_svg_integer_pair(raw)?;
        Some([f64::from(first), f64::from(second)])
    };
    let value = match property.component {
        SvgAnimatedIntegerComponent::Scalar => {
            let [value] = runtime.sampled_svg_numbers(
                handle,
                property.attribute,
                || [f64::from(base)],
                |raw| parse_svg_integer(raw).map(|value| [f64::from(value)]),
                normalize,
            )?;
            value
        }
        SvgAnimatedIntegerComponent::PairFirst | SvgAnimatedIntegerComponent::PairSecondOrFirst => {
            let [first, second] = runtime.sampled_svg_numbers(
                handle,
                property.attribute,
                || {
                    runtime
                        .dom_host()
                        .get_attribute(handle, property.attribute)
                        .as_deref()
                        .and_then(parse_pair)
                        .unwrap_or([f64::from(property.initial_value); 2])
                },
                parse_pair,
                normalize,
            )?;
            match property.component {
                SvgAnimatedIntegerComponent::PairFirst => first,
                _ => second,
            }
        }
    };
    Some(value as i32)
}

pub(super) fn reflect_svg_animated_integer_to_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
) {
    let Some(property) = svg_animated_integer_property(scope, animated) else {
        return;
    };
    let Some(owner) = get_private_value(scope, animated, SVG_ANIMATED_INTEGER_OWNER_ELEMENT_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let value = get_private_value(scope, animated, SVG_ANIMATED_INTEGER_BASE_VAL_SLOT)
        .and_then(|value| value.int32_value(scope))
        .unwrap_or(property.initial_value);
    let serialized = match property.component {
        SvgAnimatedIntegerComponent::Scalar => value.to_string(),
        SvgAnimatedIntegerComponent::PairFirst | SvgAnimatedIntegerComponent::PairSecondOrFirst => {
            let (mut first, mut second) =
                svg_owner_attribute_value(scope, owner, property.attribute)
                    .as_deref()
                    .and_then(parse_svg_integer_pair)
                    .unwrap_or((property.initial_value, property.initial_value));
            match property.component {
                SvgAnimatedIntegerComponent::PairFirst => first = value,
                SvgAnimatedIntegerComponent::PairSecondOrFirst => second = value,
                SvgAnimatedIntegerComponent::Scalar => unreachable!(),
            }
            format!("{first} {second}")
        }
    };
    let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner)
    else {
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let _ = runtime.set_attribute(scope, runtime_ptr, handle, property.attribute, &serialized);
}

pub(super) fn set_svg_animated_integer_values(
    scope: &mut v8::PinScope<'_, '_>,
    animated: v8::Local<'_, v8::Object>,
    value: i32,
) {
    let value = v8::Integer::new(scope, value);
    set_private_value(
        scope,
        animated,
        SVG_ANIMATED_INTEGER_BASE_VAL_SLOT,
        value.into(),
    );
    set_private_value(
        scope,
        animated,
        SVG_ANIMATED_INTEGER_ANIM_VAL_SLOT,
        value.into(),
    );
}

pub(super) fn parse_svg_animated_integer(
    property: SvgAnimatedIntegerProperty,
    value: &str,
) -> Option<i32> {
    match property.component {
        SvgAnimatedIntegerComponent::Scalar => parse_svg_integer(value),
        SvgAnimatedIntegerComponent::PairFirst => {
            parse_svg_integer_pair(value).map(|(first, _)| first)
        }
        SvgAnimatedIntegerComponent::PairSecondOrFirst => {
            parse_svg_integer_pair(value).map(|(_, second)| second)
        }
    }
}

fn parse_svg_integer(value: &str) -> Option<i32> {
    value.trim().parse().ok()
}

fn parse_svg_integer_pair(value: &str) -> Option<(i32, i32)> {
    let value = value.trim();
    if let Some((first, second)) = value.split_once(',') {
        if second.contains(',') {
            return None;
        }
        return Some((parse_svg_integer(first)?, parse_svg_integer(second)?));
    }
    let mut values = value.split_ascii_whitespace();
    let first = parse_svg_integer(values.next()?)?;
    let second = match values.next() {
        Some(value) => parse_svg_integer(value)?,
        None => first,
    };
    values.next().is_none().then_some((first, second))
}

pub(super) fn build_svg_animated_enumeration_for_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    property: SvgAnimatedEnumerationProperty,
) -> v8::Local<'s, v8::Object> {
    let index = u32::try_from(property.index).expect("SVG enumeration property index exceeds u32");
    SvgAnimatedEnumerationObjectDeclaration::new(owner, index)
        .bind(scope)
        .expect("SVGAnimatedEnumeration declaration should bind")
}

pub(super) fn svg_animated_enumeration_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, SvgAnimatedEnumerationProperty)> {
    let owner = get_private_object(scope, animated, SVG_ANIMATED_ENUMERATION_OWNER_ELEMENT_SLOT)?;
    let index = get_private_value(
        scope,
        animated,
        SVG_ANIMATED_ENUMERATION_PROPERTY_INDEX_SLOT,
    )?
    .uint32_value(scope)?;
    Some((
        owner,
        *SVG_ANIMATED_ENUMERATION_PROPERTIES.get(index as usize)?,
    ))
}

pub(super) fn build_svg_length_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    read_only: bool,
) -> v8::Local<'s, v8::Object> {
    let template = v8::ObjectTemplate::new(scope);
    configure_svg_value_list_indexed_property_handler(template);
    let object = template
        .new_instance(scope)
        .expect("SVGLengthList object template should instantiate");
    SvgLengthListObjectDeclaration::new(Vec::new(), read_only)
        .bind_into(scope, object)
        .expect("SVGLengthList declaration should bind");
    object
}

pub(super) fn build_svg_number_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    read_only: bool,
) -> v8::Local<'s, v8::Object> {
    let template = v8::ObjectTemplate::new(scope);
    configure_svg_value_list_indexed_property_handler(template);
    let object = template
        .new_instance(scope)
        .expect("SVGNumberList object template should instantiate");
    SvgNumberListObjectDeclaration::new(Vec::new(), read_only)
        .bind_into(scope, object)
        .expect("SVGNumberList declaration should bind");
    object
}

pub(super) fn build_svg_point_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    read_only: bool,
) -> v8::Local<'s, v8::Object> {
    let template = v8::ObjectTemplate::new(scope);
    configure_svg_value_list_indexed_property_handler(template);
    let object = template
        .new_instance(scope)
        .expect("SVGPointList object template should instantiate");
    SvgPointListObjectDeclaration::new(Vec::new(), read_only)
        .bind_into(scope, object)
        .expect("SVGPointList declaration should bind");
    object
}

pub(super) fn build_svg_point_list_for_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    read_only: bool,
) -> v8::Local<'s, v8::Object> {
    let list = build_svg_point_list(scope, read_only);
    bind_svg_value_list(scope, list, owner, "points", SvgListKind::Point);
    list
}

pub(super) fn build_svg_string_list_for_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
) -> v8::Local<'s, v8::Object> {
    let template = v8::ObjectTemplate::new(scope);
    configure_svg_string_list_indexed_property_handler(template);
    let object = template
        .new_instance(scope)
        .expect("SVGStringList object template should instantiate");
    SvgStringListObjectDeclaration::new(Vec::new())
        .bind_into(scope, object)
        .expect("SVGStringList declaration should bind");
    set_private_value(
        scope,
        object,
        SVG_STRING_LIST_OWNER_ELEMENT_SLOT,
        owner.into(),
    );
    set_private_value(
        scope,
        object,
        SVG_STRING_LIST_OWNER_ATTRIBUTE_SLOT,
        v8_string(scope, attribute)
            .unwrap_or_else(|| v8str(scope, ""))
            .into(),
    );
    sync_svg_string_list_from_owner_attribute(scope, object);
    object
}

pub(super) fn svg_string_list_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    get_private_value(scope, list, SVG_STRING_LIST_ITEMS_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
}

pub(super) fn set_svg_string_list_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    items: v8::Local<'s, v8::Array>,
) {
    set_private_value(scope, list, SVG_STRING_LIST_ITEMS_SLOT, items.into());
}

pub(super) fn sync_svg_string_list_from_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
) {
    let Some((owner, attribute)) = svg_string_list_owner_attribute(scope, list) else {
        return;
    };
    let raw = svg_owner_attribute_value(scope, owner, &attribute);
    let synced_value = get_private_value(scope, list, SVG_STRING_LIST_SYNCED_ATTRIBUTE_VALUE_SLOT)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope));
    let synced_present =
        get_private_value(scope, list, SVG_STRING_LIST_SYNCED_ATTRIBUTE_PRESENT_SLOT)
            .map(|value| value.is_true());
    if synced_present == Some(raw.is_some())
        && synced_value.as_deref() == Some(raw.as_deref().unwrap_or_default())
    {
        return;
    }

    let values = parse_svg_string_list_attribute(&attribute, raw.as_deref());
    let length = i32::try_from(values.len()).unwrap_or(i32::MAX);
    let items = v8::Array::new(scope, length);
    for (index, value) in values.into_iter().enumerate() {
        let Ok(index) = u32::try_from(index) else {
            break;
        };
        if let Some(value) = v8_string(scope, &value) {
            let _ = items.set_index(scope, index, value.into());
        }
    }
    set_svg_string_list_items(scope, list, items);
    set_svg_string_list_synced_attribute(scope, list, raw.as_deref());
}

pub(super) fn reflect_svg_string_list_to_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
) {
    let Some((owner, attribute)) = svg_string_list_owner_attribute(scope, list) else {
        return;
    };
    let value = serialize_svg_string_list(scope, list, &attribute);
    let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner)
    else {
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let _ = runtime.set_attribute(scope, runtime_ptr, handle, &attribute, &value);
    set_svg_string_list_synced_attribute(scope, list, Some(&value));
}

fn svg_string_list_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, String)> {
    let owner = get_private_value(scope, list, SVG_STRING_LIST_OWNER_ELEMENT_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())?;
    let attribute = get_private_value(scope, list, SVG_STRING_LIST_OWNER_ATTRIBUTE_SLOT)?
        .to_string(scope)?
        .to_rust_string_lossy(scope);
    (!attribute.is_empty()).then_some((owner, attribute))
}

fn set_svg_string_list_synced_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    raw: Option<&str>,
) {
    set_private_value(
        scope,
        list,
        SVG_STRING_LIST_SYNCED_ATTRIBUTE_VALUE_SLOT,
        v8_string(scope, raw.unwrap_or_default())
            .unwrap_or_else(|| v8str(scope, ""))
            .into(),
    );
    set_private_value(
        scope,
        list,
        SVG_STRING_LIST_SYNCED_ATTRIBUTE_PRESENT_SLOT,
        v8::Boolean::new(scope, raw.is_some()).into(),
    );
}

fn parse_svg_string_list_attribute(attribute: &str, raw: Option<&str>) -> Vec<String> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    if attribute == "systemLanguage" {
        return moli_svg::system_language_tokens(raw)
            .map(str::to_owned)
            .collect();
    }
    moli_svg::required_extension_tokens(raw)
        .map(str::to_owned)
        .collect()
}

fn serialize_svg_string_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    attribute: &str,
) -> String {
    let Some(items) = svg_string_list_items(scope, list) else {
        return String::new();
    };
    let values = (0..items.length())
        .filter_map(|index| items.get_index(scope, index))
        .filter_map(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
        .collect::<Vec<_>>();
    values.join(if attribute == "systemLanguage" {
        ","
    } else {
        " "
    })
}

pub(super) fn build_svg_transform_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    read_only: bool,
) -> v8::Local<'s, v8::Object> {
    let template = v8::ObjectTemplate::new(scope);
    configure_svg_value_list_indexed_property_handler(template);
    let object = template
        .new_instance(scope)
        .expect("SVGTransformList object template should instantiate");
    SvgTransformListObjectDeclaration::new(Vec::new(), read_only)
        .bind_into(scope, object)
        .expect("SVGTransformList declaration should bind");
    object
}

pub(super) fn build_svg_transform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transform: SvgTransform,
) -> v8::Local<'s, v8::Object> {
    let matrix = build_svg_matrix(scope, transform.matrix);
    let object = SvgTransformObjectDeclaration::new(
        svg_transform_type_for_kind(transform.kind),
        transform.angle,
        matrix,
    )
    .bind(scope)
    .expect("SVGTransform declaration should bind");
    moli_webapi::svg_values::matrix::bind_svg_matrix_owner(
        scope,
        matrix,
        object,
        moli_webapi::svg_values::matrix::SvgMatrixOwnerHooks {
            synchronize: sync_svg_transform_from_owner_list,
            can_write: super::callbacks::require_svg_transform_writable,
            commit_write: commit_svg_transform_matrix,
        },
    );
    set_svg_transform_state(scope, object, transform);
    object
}

fn commit_svg_transform_matrix<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transform: v8::Local<'s, v8::Object>,
    components: SvgMatrixComponents,
) {
    set_svg_transform_state(scope, transform, SvgTransform::matrix(components));
    reflect_svg_value_list_item_to_owner_list(scope, transform, SvgListKind::Transform);
}

pub(super) fn build_svg_matrix<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    components: SvgMatrixComponents,
) -> v8::Local<'s, v8::Object> {
    super::super::ensure_intrinsic_interface_prototype(scope, "SVGMatrix")
        .expect("SVGMatrix compatibility prototype should materialize");
    moli_webapi::svg_values::matrix::build_svg_matrix(scope, components)
}

pub(super) fn build_svg_animated_length_for_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
) -> v8::Local<'s, v8::Object> {
    let (parsed, _) = svg_animated_length_attribute_value(scope, owner, attribute);
    let base_val = build_svg_length(scope, parsed);
    let anim_val = build_svg_length(scope, parsed);
    for (value, read_only) in [(base_val, false), (anim_val, true)] {
        set_svg_length_owner_attribute(scope, value, owner, attribute);
        set_private_value(
            scope,
            value,
            SVG_LENGTH_READ_ONLY_SLOT,
            v8::Boolean::new(scope, read_only).into(),
        );
    }
    SvgAnimatedLengthObjectDeclaration::new(base_val, anim_val)
        .bind(scope)
        .expect("SVGAnimatedLength declaration should bind")
}

pub(super) fn build_svg_animated_angle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let [base_val, anim_val] = [false, true].map(|read_only| {
        let angle = build_svg_angle(scope, read_only);
        set_private_value(scope, angle, SVG_ANGLE_OWNER_ELEMENT_SLOT, owner.into());
        angle
    });
    SvgAnimatedAngleObjectDeclaration::new(base_val, anim_val)
        .bind(scope)
        .expect("SVGAnimatedAngle declaration should bind")
}

pub(super) fn build_svg_animated_rect_for_view_box<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let values = svg_view_box_attribute_value(scope, owner);
    let base_val = super::rect::build_svg_view_box_rect(scope, owner, values, false);
    let anim_val = super::rect::build_svg_view_box_rect(scope, owner, values, true);
    SvgAnimatedRectObjectDeclaration::new(base_val, anim_val)
        .bind(scope)
        .expect("SVGAnimatedRect declaration should bind")
}

pub(super) fn build_svg_animated_preserve_aspect_ratio<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let [align, meet_or_slice] = svg_preserve_aspect_ratio_attribute_value(scope, owner);
    moli_webapi::svg_values::new_svg_animated_preserve_aspect_ratio(
        scope,
        owner,
        align,
        meet_or_slice,
    )
}

pub(super) fn build_svg_angle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    read_only: bool,
) -> v8::Local<'s, v8::Object> {
    SvgAngleObjectDeclaration::new(SVG_ANGLE_TYPE_UNSPECIFIED, 0.0, read_only)
        .bind(scope)
        .expect("SVGAngle declaration should bind")
}

pub(super) fn build_svg_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    length: SvgLength,
) -> v8::Local<'s, v8::Object> {
    let value =
        resolve_svg_length_without_context(length.value, length.unit).unwrap_or(length.value);
    SvgLengthObjectDeclaration::new(length.unit as u32, value, length.value, length.webidl_float)
        .bind(scope)
        .expect("SVGLength declaration should bind")
}

pub(super) fn build_dom_point_like<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    x: f64,
    y: f64,
) -> v8::Local<'s, v8::Object> {
    build_dom_point_object(scope, x, y, 0.0, 1.0)
}

pub(super) fn build_dom_rect_like<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> v8::Local<'s, v8::Object> {
    build_dom_rect_object(scope, x, y, width, height)
}

pub(super) fn build_zero_dom_rect_like<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Object> {
    build_dom_rect_like(scope, 0.0, 0.0, 0.0, 0.0)
}

pub(super) fn svg_geometry_segments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
) -> Vec<SvgGeometrySegment> {
    let Some(geometry) = svg_geometry_element(scope, element) else {
        return Vec::new();
    };
    svg_geometry::segments_for_element(geometry)
}

pub(super) fn svg_geometry_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
) -> Option<SvgGeometryElement> {
    let (runtime_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, element)
            .ok()?;
    svg_geometry_element_for_handle(unsafe { &*runtime_ptr }, handle)
}

pub(super) fn svg_geometry_stroke_contains<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    point: SvgGeometryPoint,
) -> bool {
    use style::values::computed::VectorEffect;
    let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, element)
    else {
        return false;
    };
    let runtime = unsafe { &*runtime_ptr };
    let reads = RefCell::new(StyleObservation::new(runtime));
    let source = PageSvgLayoutSource::for_geometry_query(runtime, &reads, handle);
    let Some(computed) = source.svg_computed_values(handle) else {
        return false;
    };
    let viewport = svg_geometry_viewport(runtime, &source, handle);
    let Some(geometry) = svg_geometry_for_viewport(&source, handle, Some(&computed), viewport)
    else {
        return false;
    };
    let path_length = runtime
        .dom_host()
        .svg_element(handle)
        .and_then(|element| element.as_geometry())
        .and_then(|geometry| geometry.path_length());
    let stroke = moli_layout::svg::resolve_svg_stroke(&computed, viewport, &geometry, path_length);
    let non_scaling_transform = if computed
        .clone_vector_effect()
        .contains(VectorEffect::NON_SCALING_STROKE)
    {
        let Some(transform) =
            super::coordinates::graphics_transform_to_root_viewport(runtime, &source, handle)
        else {
            return false;
        };
        Some(transform)
    } else {
        None
    };
    stroke.is_some_and(|stroke| {
        moli_layout::svg::svg_stroke_contains(&geometry, &stroke, point, non_scaling_transform)
    })
}

pub(super) fn svg_geometry_element_for_handle(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) -> Option<SvgGeometryElement> {
    let reads = RefCell::new(StyleObservation::new(runtime));
    let source = PageSvgLayoutSource::for_geometry_query(runtime, &reads, handle);
    let style = source.svg_computed_values(handle);
    svg_geometry_for_viewport(
        &source,
        handle,
        style.as_deref(),
        svg_geometry_viewport(runtime, &source, handle),
    )
}

fn svg_geometry_for_viewport(
    source: &PageSvgLayoutSource<'_, '_>,
    handle: crate::document_runtime::DomHandle,
    style: Option<&style::properties::ComputedValues>,
    viewport: SvgViewport,
) -> Option<SvgGeometryElement> {
    moli_layout::svg::solver::svg_geometry_for_viewport(source, handle, style, viewport)
}

pub(super) fn svg_graphics_bounding_box<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
) -> Option<SvgGeometryBox> {
    let (runtime, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, element)
            .ok()?;
    let runtime = unsafe { &*runtime };
    let reads = RefCell::new(StyleObservation::new(runtime));
    let source = PageSvgLayoutSource::for_geometry_query(runtime, &reads, handle);
    super::geometry::graphics_bounds(&source, handle, || {
        svg_geometry_viewport(runtime, &source, handle)
    })
}

pub(super) fn svg_geometry_contains_fill<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    point: SvgGeometryPoint,
) -> bool {
    use style::values::computed::FillRule;

    let Ok((runtime, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, element)
    else {
        return false;
    };
    let runtime = unsafe { &*runtime };
    let reads = RefCell::new(StyleObservation::new(runtime));
    let source = PageSvgLayoutSource::for_geometry_query(runtime, &reads, handle);
    let style = source.svg_computed_values(handle);
    let fill_rule = if style
        .as_ref()
        .is_some_and(|style| style.clone_fill_rule() == FillRule::Evenodd)
    {
        svg_geometry::SvgFillRule::EvenOdd
    } else {
        svg_geometry::SvgFillRule::NonZero
    };
    let viewport = svg_geometry_viewport(runtime, &source, handle);
    svg_geometry_for_viewport(&source, handle, style.as_deref(), viewport).is_some_and(|geometry| {
        svg_geometry::is_point_in_fill_with_rule(&geometry, point, fill_rule)
    })
}

pub(super) fn svg_list_item_or_throw<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: v8::Local<'s, v8::Array>,
    index: u32,
) -> Option<v8::Local<'s, v8::Value>> {
    if index >= items.length() {
        webidl::throw_index_size_error(scope);
        return None;
    }
    match items.get_index(scope, index) {
        Some(value) => Some(value),
        None => {
            webidl::throw_index_size_error(scope);
            None
        }
    }
}

pub(super) fn svg_value_list_item_is_read_only<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: v8::Local<'s, v8::Object>,
    kind: SvgListKind,
) -> bool {
    let slot = match kind {
        SvgListKind::Length => SVG_LENGTH_READ_ONLY_SLOT,
        SvgListKind::Transform => SVG_TRANSFORM_READ_ONLY_SLOT,
        SvgListKind::Number => SVG_NUMBER_READ_ONLY_SLOT,
        SvgListKind::Point => return moli_webapi::geometry::svg_point_is_read_only(scope, item),
    };
    get_private_value(scope, item, slot).is_some_and(|value| value.is_true())
}

pub(super) fn svg_value_list_item_or_throw<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    kind: SvgListKind,
) -> Option<v8::Local<'s, v8::Object>> {
    let object = v8::Local::<v8::Object>::try_from(value)
        .ok()
        .and_then(|object| moli_webapi_declare::web_api_object_target(scope, object));
    let valid = object.is_some_and(|object| match kind {
        SvgListKind::Transform => web_api_interfaces::SVGTransform::is_instance(scope, object),
        SvgListKind::Length => web_api_interfaces::SVGLength::is_instance(scope, object),
        SvgListKind::Number => web_api_interfaces::SVGNumber::is_instance(scope, object),
        SvgListKind::Point => web_api_interfaces::DOMPoint::is_instance(scope, object),
    });
    if valid {
        return object;
    }
    let interface = match kind {
        SvgListKind::Length => "SVGLength",
        SvgListKind::Number => "SVGNumber",
        SvgListKind::Point => "DOMPoint",
        SvgListKind::Transform => "SVGTransform",
    };
    webidl::throw_type_error(
        scope,
        &format!("Argument 1 can not be converted to {interface}"),
    );
    None
}

pub(super) fn sync_svg_number_from_owner_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    number: v8::Local<'s, v8::Object>,
) {
    sync_svg_value_list_item_from_owner_list(scope, number, SvgListKind::Number);
}

pub(super) fn sync_svg_value_list_item_from_owner_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: v8::Local<'s, v8::Object>,
    kind: SvgListKind,
) {
    if let Some(list) = get_private_value(scope, item, SVG_VALUE_LIST_ITEM_OWNER_LIST_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        sync_svg_value_list_from_owner_attribute(scope, list, kind);
    }
}

pub(super) fn svg_value_list_item_for_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: v8::Local<'s, v8::Object>,
    list: v8::Local<'s, v8::Object>,
    kind: SvgListKind,
) -> v8::Local<'s, v8::Object> {
    if matches!(kind, SvgListKind::Length) {
        sync_svg_length_from_owner_attribute(scope, item);
    } else {
        sync_svg_value_list_item_from_owner_list(scope, item, kind);
    }
    let attached = get_private_value(scope, item, SVG_VALUE_LIST_ITEM_OWNER_LIST_SLOT)
        .is_some_and(|value| value.is_object())
        || (matches!(kind, SvgListKind::Length)
            && get_private_value(scope, item, SVG_LENGTH_OWNER_ELEMENT_SLOT)
                .is_some_and(|value| value.is_object()));
    if !attached && !svg_value_list_item_is_read_only(scope, item, kind) {
        return item;
    }
    let context = list
        .get_creation_context(scope)
        .expect("native SVG list has an owner realm");
    let scope = &mut v8::ContextScope::new(scope, context);
    match kind {
        SvgListKind::Transform => {
            let state = svg_transform_state(scope, item);
            build_svg_transform(scope, state)
        }
        SvgListKind::Number => {
            let value = svg_number_slot(scope, item, SVG_NUMBER_VALUE_SLOT).unwrap_or_default();
            build_svg_number(scope, value)
        }
        SvgListKind::Length => {
            let length = svg_specified_length(scope, item);
            build_svg_length(scope, length)
        }
        SvgListKind::Point => {
            let point = dom_point_init_from_object(scope, item);
            let copy = build_svg_point_object_with_values(scope, point.x, point.y);
            set_dom_point_coordinates(scope, copy, [point.x, point.y, point.z, point.w]);
            copy
        }
    }
}

pub(super) fn svg_value_list_is_read_only<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> bool {
    get_private_value(scope, object, SVG_VALUE_LIST_READ_ONLY_SLOT)
        .is_some_and(|value| value.is_true())
}

pub(super) fn svg_value_list_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    kind: SvgListKind,
) -> v8::Local<'s, v8::Array> {
    let slot = match kind {
        SvgListKind::Length => SVG_LENGTH_LIST_ITEMS_SLOT,
        SvgListKind::Number => SVG_NUMBER_LIST_ITEMS_SLOT,
        SvgListKind::Point => SVG_POINT_LIST_ITEMS_SLOT,
        SvgListKind::Transform => SVG_TRANSFORM_LIST_ITEMS_SLOT,
    };
    get_private_value(scope, object, slot)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
        .unwrap_or_else(|| v8::Array::new(scope, 0))
}

pub(super) fn set_svg_value_list_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    items: v8::Local<'s, v8::Array>,
    kind: SvgListKind,
) {
    let slot = match kind {
        SvgListKind::Length => SVG_LENGTH_LIST_ITEMS_SLOT,
        SvgListKind::Number => SVG_NUMBER_LIST_ITEMS_SLOT,
        SvgListKind::Point => SVG_POINT_LIST_ITEMS_SLOT,
        SvgListKind::Transform => SVG_TRANSFORM_LIST_ITEMS_SLOT,
    };
    if let Some(current) = get_private_value(scope, object, slot)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    {
        detach_svg_value_list_items(scope, current, 0);
    }
    attach_svg_value_list_items(scope, object, items);
    set_private_value(scope, object, slot, items.into());
}

pub(super) fn attach_svg_value_list_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    items: v8::Local<'s, v8::Array>,
) {
    for index in 0..items.length() {
        if let Some(item) = items
            .get_index(scope, index)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        {
            set_svg_value_list_item_owner_list(scope, item, list);
        }
    }
}

fn detach_svg_value_list_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: v8::Local<'s, v8::Array>,
    start: u32,
) {
    for index in start..items.length() {
        if let Some(item) = items
            .get_index(scope, index)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        {
            clear_svg_value_list_item_owner_list(scope, item);
        }
    }
}

pub(super) fn set_svg_value_list_item_owner_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: v8::Local<'s, v8::Object>,
    list: v8::Local<'s, v8::Object>,
) {
    if web_api_interfaces::SVGLength::is_instance(scope, item) {
        let read_only = svg_value_list_is_read_only(scope, list);
        set_private_value(
            scope,
            item,
            SVG_LENGTH_READ_ONLY_SLOT,
            v8::Boolean::new(scope, read_only).into(),
        );
    }
    if web_api_interfaces::DOMPoint::is_instance(scope, item) {
        let read_only = svg_value_list_is_read_only(scope, list);
        set_svg_point_read_only(scope, item, read_only);
    }
    if web_api_interfaces::SVGNumber::is_instance(scope, item) {
        let read_only = svg_value_list_is_read_only(scope, list);
        set_private_value(
            scope,
            item,
            SVG_NUMBER_READ_ONLY_SLOT,
            v8::Boolean::new(scope, read_only).into(),
        );
    }
    if web_api_interfaces::SVGTransform::is_instance(scope, item) {
        let read_only = svg_value_list_is_read_only(scope, list);
        set_private_value(
            scope,
            item,
            SVG_TRANSFORM_READ_ONLY_SLOT,
            v8::Boolean::new(scope, read_only).into(),
        );
    }
    set_private_value(
        scope,
        item,
        SVG_VALUE_LIST_ITEM_OWNER_LIST_SLOT,
        list.into(),
    );
}

pub(super) fn clear_svg_value_list_item_owner_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: v8::Local<'s, v8::Object>,
) {
    if web_api_interfaces::SVGLength::is_instance(scope, item) {
        set_private_value(
            scope,
            item,
            SVG_LENGTH_READ_ONLY_SLOT,
            v8::Boolean::new(scope, false).into(),
        );
    }
    if web_api_interfaces::DOMPoint::is_instance(scope, item) {
        set_svg_point_read_only(scope, item, false);
    }
    if web_api_interfaces::SVGNumber::is_instance(scope, item) {
        set_private_value(
            scope,
            item,
            SVG_NUMBER_READ_ONLY_SLOT,
            v8::Boolean::new(scope, false).into(),
        );
    }
    if web_api_interfaces::SVGTransform::is_instance(scope, item) {
        set_private_value(
            scope,
            item,
            SVG_TRANSFORM_READ_ONLY_SLOT,
            v8::Boolean::new(scope, false).into(),
        );
    }
    set_private_value(
        scope,
        item,
        SVG_VALUE_LIST_ITEM_OWNER_LIST_SLOT,
        v8::undefined(scope).into(),
    );
}

fn bind_svg_value_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
    kind: SvgListKind,
) {
    set_private_value(scope, list, SVG_VALUE_LIST_OWNER_ELEMENT_SLOT, owner.into());
    set_private_value(
        scope,
        list,
        SVG_VALUE_LIST_OWNER_ATTRIBUTE_SLOT,
        v8_string(scope, attribute)
            .unwrap_or_else(|| v8str(scope, ""))
            .into(),
    );
    super::value_list_attributes::register(scope, owner, attribute, list, kind);
    sync_svg_value_list_from_owner_attribute(scope, list, kind);
}

pub(super) fn svg_animated_value_list_member<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
    name: &str,
    kind: SvgListKind,
) -> Option<v8::Local<'s, v8::Object>> {
    let slot = match (kind, name) {
        (SvgListKind::Length, "baseVal") => SVG_ANIMATED_LENGTH_LIST_BASE_VAL_SLOT,
        (SvgListKind::Length, "animVal") => SVG_ANIMATED_LENGTH_LIST_ANIM_VAL_SLOT,
        (SvgListKind::Number, "baseVal") => SVG_ANIMATED_NUMBER_LIST_BASE_VAL_SLOT,
        (SvgListKind::Number, "animVal") => SVG_ANIMATED_NUMBER_LIST_ANIM_VAL_SLOT,
        (SvgListKind::Transform, "baseVal") => SVG_ANIMATED_TRANSFORM_LIST_BASE_VAL_SLOT,
        (SvgListKind::Transform, "animVal") => SVG_ANIMATED_TRANSFORM_LIST_ANIM_VAL_SLOT,
        _ => return None,
    };
    get_private_value(scope, animated, slot)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

pub(super) fn sync_svg_value_list_from_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    kind: SvgListKind,
) {
    let Some((owner, attribute)) = svg_value_list_owner_attribute(scope, list) else {
        return;
    };
    let raw = svg_owner_attribute_value(scope, owner, &attribute);
    sync_svg_value_list_from_attribute_value(scope, list, raw.as_deref(), kind);
}

fn svg_value_list_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, String)> {
    let owner = crate::util::get_private_object(scope, list, SVG_VALUE_LIST_OWNER_ELEMENT_SLOT)?;
    let attribute = get_private_value(scope, list, SVG_VALUE_LIST_OWNER_ATTRIBUTE_SLOT)?
        .to_rust_string_lossy(scope);
    (!attribute.is_empty()).then_some((owner, attribute))
}

pub(super) fn sync_svg_value_list_from_attribute_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    raw: Option<&str>,
    kind: SvgListKind,
) {
    if svg_value_list_is_read_only(scope, list)
        && let Some(values) = sampled_svg_value_list(scope, list, raw, kind)
    {
        project_svg_value_list(scope, list, values, kind);
        // The next unsampled read must restore the base list, even if its attribute is identical.
        set_private_value(
            scope,
            list,
            SVG_VALUE_LIST_SYNCED_ATTRIBUTE_VALUE_SLOT,
            v8::undefined(scope).into(),
        );
        return;
    }
    // A Web IDL float and a parsed decimal can serialize identically but
    // convert to different user units. Read the typed list for the current
    // revision. Intermediate notifications still need their own text so a
    // shrink followed by a grow detaches the old tail.
    let raw_value = raw.unwrap_or_default();
    if matches!(kind, SvgListKind::Length)
        && let Some((owner, attribute)) = svg_value_list_owner_attribute(scope, list)
        && svg_owner_attribute_value(scope, owner, &attribute).as_deref() == raw
        && let Some((SvgAttributeState::Valid(SvgValue::LengthList(lengths)), _, revision)) =
            materialized_svg_base_value(scope, owner, &attribute)
    {
        if !get_private_value(scope, list, SVG_VALUE_LIST_REVISION_SLOT)
            .and_then(|value| v8::Local::<v8::BigInt>::try_from(value).ok())
            .is_some_and(|value| value.u64_value().0 == revision)
            || svg_value_list_synced_attribute_value(scope, list).as_deref() != Some(raw_value)
        {
            let values = lengths
                .iter()
                .copied()
                .map(SvgValueListItemValue::Length)
                .collect();
            project_svg_value_list(scope, list, values, kind);
            set_private_value(
                scope,
                list,
                SVG_VALUE_LIST_REVISION_SLOT,
                v8::BigInt::new_from_u64(scope, revision).into(),
            );
            set_svg_value_list_synced_attribute_value(scope, list, raw_value);
        }
        return;
    }
    if svg_value_list_synced_attribute_value(scope, list).as_deref() == Some(raw_value) {
        return;
    }
    project_svg_value_list(
        scope,
        list,
        svg_value_list_values_from_attribute(raw, kind),
        kind,
    );
    set_svg_value_list_synced_attribute_value(scope, list, raw_value);
}

fn project_svg_value_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    values: Vec<SvgValueListItemValue>,
    kind: SvgListKind,
) {
    let Some(context) = list.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    // SVG 2 list synchronization preserves each object at a surviving index,
    // including the matrix of a transform whose function changed.
    let items = svg_value_list_items(scope, list, kind);
    let old_len = items.length();
    let new_len = values.len() as u32;
    if new_len < old_len {
        detach_svg_value_list_items(scope, items, new_len);
        let length = v8::Integer::new_from_unsigned(scope, new_len);
        let _ = items.set(scope, v8str(scope, "length").into(), length.into());
    }
    for (index, value) in values.into_iter().enumerate() {
        let index = index as u32;
        if index < old_len {
            let item = items
                .get_index(scope, index)
                .and_then(|item| v8::Local::<v8::Object>::try_from(item).ok())
                .expect("SVG list stores an object at each index");
            value.set(scope, item);
        } else {
            let item = value.build(scope);
            set_svg_value_list_item_owner_list(scope, item, list);
            let key = v8::Integer::new_from_unsigned(scope, index)
                .to_string(scope)
                .expect("SVG list index is a string");
            let _ = items.create_data_property(scope, key.into(), item.into());
        }
    }
}

fn parse_svg_number_list(raw: &str) -> Option<Vec<f64>> {
    svg_geometry::parse_number_list(raw)?
        .into_iter()
        .map(rounded_svg_float_value)
        .collect()
}

fn sampled_svg_value_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    base: Option<&str>,
    kind: SvgListKind,
) -> Option<Vec<SvgValueListItemValue>> {
    let (owner, attribute) = svg_value_list_owner_attribute(scope, list)?;
    let (runtime_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner).ok()?;
    let runtime = unsafe { &*runtime_ptr };
    match kind {
        SvgListKind::Length => {
            let lengths = runtime.sampled_svg_length_list(
                handle,
                &attribute,
                || {
                    base.and_then(svg_geometry::parse_length_list)
                        .unwrap_or_default()
                },
                |length| {
                    resolve_svg_length_for_handle(
                        runtime,
                        handle,
                        &attribute,
                        length.value,
                        length.unit,
                    )
                },
            )?;
            Some(
                lengths
                    .into_iter()
                    .map(SvgValueListItemValue::Length)
                    .collect(),
            )
        }
        SvgListKind::Number => {
            let values = runtime.sampled_svg_value(
                handle,
                &attribute,
                || base.and_then(parse_svg_number_list).unwrap_or_default(),
                parse_svg_number_list,
                |values| values.into_iter().map(rounded_svg_float_value).collect(),
            )?;
            Some(
                values
                    .into_iter()
                    .map(SvgValueListItemValue::Number)
                    .collect(),
            )
        }
        SvgListKind::Point => {
            let values = runtime.sampled_svg_value(
                handle,
                &attribute,
                || {
                    base.and_then(svg_geometry::parse_point_list)
                        .unwrap_or_default()
                        .into_iter()
                        .flat_map(|(x, y)| [x, y])
                        .collect::<Vec<f64>>()
                },
                |raw| {
                    let values = svg_geometry::parse_number_list(raw)?;
                    (values.len().is_multiple_of(2) && values.iter().all(|value| value.is_finite()))
                        .then_some(values)
                },
                |values| {
                    values
                        .iter()
                        .all(|value| value.is_finite())
                        .then_some(values)
                },
            )?;
            Some(
                values
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&[x, y]| SvgValueListItemValue::Point([x, y, 0.0, 1.0]))
                    .collect(),
            )
        }
        SvgListKind::Transform => Some(
            runtime
                .sampled_svg_transform_list(handle, &attribute, base)?
                .into_iter()
                .map(SvgValueListItemValue::Transform)
                .collect(),
        ),
    }
}

#[derive(Clone, Copy)]
enum SvgValueListItemValue {
    Length(SvgLength),
    Number(f64),
    Point([f64; 4]),
    Transform(SvgTransform),
}

impl SvgValueListItemValue {
    fn build<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
        match self {
            Self::Length(value) => build_svg_length(scope, value),
            Self::Number(value) => build_svg_number(scope, value),
            Self::Point([x, y, _, _]) => build_svg_point_object_with_values(scope, x, y),
            Self::Transform(value) => build_svg_transform(scope, value),
        }
    }

    fn set<'s>(self, scope: &mut v8::PinScope<'s, '_>, item: v8::Local<'s, v8::Object>) {
        match self {
            Self::Length(value) => set_svg_length_from_specified_units(scope, item, value),
            Self::Number(value) => {
                set_private_value(
                    scope,
                    item,
                    SVG_NUMBER_VALUE_SLOT,
                    v8::Number::new(scope, value).into(),
                );
            }
            Self::Point(value) => set_dom_point_coordinates(scope, item, value),
            Self::Transform(value) => set_svg_transform_state(scope, item, value),
        }
    }
}

fn svg_value_list_values_from_attribute(
    raw: Option<&str>,
    kind: SvgListKind,
) -> Vec<SvgValueListItemValue> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    match kind {
        SvgListKind::Length => svg_geometry::parse_length_list(raw)
            .unwrap_or_default()
            .into_iter()
            .map(SvgValueListItemValue::Length)
            .collect(),
        SvgListKind::Number => parse_svg_number_list(raw)
            .unwrap_or_default()
            .into_iter()
            .map(SvgValueListItemValue::Number)
            .collect(),
        SvgListKind::Transform => svg_geometry::parse_transform_attribute(raw)
            .unwrap_or_default()
            .into_iter()
            .map(SvgValueListItemValue::Transform)
            .collect(),
        SvgListKind::Point => svg_geometry::parse_point_list(raw)
            .unwrap_or_default()
            .into_iter()
            .map(|(x, y)| SvgValueListItemValue::Point([x, y, 0.0, 1.0]))
            .collect(),
    }
}

pub(super) fn reflect_svg_value_list_to_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    kind: SvgListKind,
) {
    let Some((owner, attribute)) = svg_value_list_owner_attribute(scope, list) else {
        return;
    };
    let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner)
    else {
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    if matches!(kind, SvgListKind::Length)
        && let Some(spec) = runtime
            .dom_host()
            .svg_element(handle)
            .and_then(|element| element.descriptor().attribute_named("", &attribute))
    {
        let items = svg_value_list_items(scope, list, kind);
        let lengths = (0..items.length())
            .map(|index| {
                let item =
                    v8::Local::<v8::Object>::try_from(items.get_index(scope, index)?).ok()?;
                svg_length_expression(scope, item)
                    .is_none()
                    .then(|| svg_specified_length(scope, item))
            })
            .collect::<Option<Vec<_>>>();
        if let Some(lengths) = lengths {
            let value = SvgValue::LengthList(lengths.into());
            let _ = runtime.set_svg_base_value(scope, runtime_ptr, handle, spec.property, &value);
            return;
        }
    }
    let value = serialize_svg_value_list_items(scope, list, kind);
    // The synchronous attribute notification must update the other views, but
    // reparsing this list's own serialization would discard e.g. DOMPoint.z/w.
    set_svg_value_list_synced_attribute_value(scope, list, &value);
    let _ = runtime.set_attribute(scope, runtime_ptr, handle, &attribute, &value);
}

pub(super) fn reflect_svg_value_list_item_to_owner_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: v8::Local<'s, v8::Object>,
    kind: SvgListKind,
) {
    let Some(list) = get_private_value(scope, item, SVG_VALUE_LIST_ITEM_OWNER_LIST_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    reflect_svg_value_list_to_owner_attribute(scope, list, kind);
}

pub(super) fn svg_value_list_synced_attribute_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
) -> Option<String> {
    get_private_value(scope, list, SVG_VALUE_LIST_SYNCED_ATTRIBUTE_VALUE_SLOT)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
}

pub(super) fn set_svg_value_list_synced_attribute_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    value: &str,
) {
    set_private_value(
        scope,
        list,
        SVG_VALUE_LIST_SYNCED_ATTRIBUTE_VALUE_SLOT,
        v8_string(scope, value)
            .unwrap_or_else(|| v8str(scope, ""))
            .into(),
    );
}

pub(super) fn serialize_svg_value_list_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    kind: SvgListKind,
) -> String {
    let items = svg_value_list_items(scope, list, kind);
    let mut values = Vec::with_capacity(items.length() as usize);
    for index in 0..items.length() {
        if let Some(value) = items
            .get_index(scope, index)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
            .and_then(|item| serialize_svg_value_list_item(scope, item, kind))
        {
            values.push(value);
        }
    }
    values.join(" ")
}

pub(super) fn serialize_svg_value_list_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: v8::Local<'s, v8::Object>,
    kind: SvgListKind,
) -> Option<String> {
    match kind {
        SvgListKind::Transform => Some(svg_transform_state(scope, item).serialize()),
        SvgListKind::Length => Some(
            svg_length_expression(scope, item)
                .unwrap_or_else(|| svg_specified_length(scope, item).serialize()),
        ),
        SvgListKind::Number => {
            let value = svg_number_slot(scope, item, SVG_NUMBER_VALUE_SLOT)?;
            Some(svg_geometry::serialize_number(value))
        }
        SvgListKind::Point => {
            let point = dom_point_init_from_object(scope, item);
            Some(format!(
                "{} {}",
                svg_geometry::serialize_number(point.x),
                svg_geometry::serialize_number(point.y)
            ))
        }
    }
}

pub(super) fn svg_transform_type_for_kind(kind: SvgTransformKind) -> u32 {
    match kind {
        SvgTransformKind::Matrix => SVG_TRANSFORM_TYPE_MATRIX,
        SvgTransformKind::Translate => SVG_TRANSFORM_TYPE_TRANSLATE,
        SvgTransformKind::Scale => SVG_TRANSFORM_TYPE_SCALE,
        SvgTransformKind::Rotate => SVG_TRANSFORM_TYPE_ROTATE,
        SvgTransformKind::SkewX => SVG_TRANSFORM_TYPE_SKEWX,
        SvgTransformKind::SkewY => SVG_TRANSFORM_TYPE_SKEWY,
    }
}

pub(super) fn sync_svg_transform_from_owner_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: v8::Local<'s, v8::Object>,
) {
    if let Some(list) = get_private_value(scope, item, SVG_VALUE_LIST_ITEM_OWNER_LIST_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        sync_svg_value_list_from_owner_attribute(scope, list, SvgListKind::Transform);
    }
}

pub(super) fn svg_transform_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> SvgTransform {
    let kind = match svg_number_slot(scope, object, SVG_TRANSFORM_TYPE_SLOT).unwrap_or(1.0) as u32 {
        SVG_TRANSFORM_TYPE_TRANSLATE => SvgTransformKind::Translate,
        SVG_TRANSFORM_TYPE_SCALE => SvgTransformKind::Scale,
        SVG_TRANSFORM_TYPE_ROTATE => SvgTransformKind::Rotate,
        SVG_TRANSFORM_TYPE_SKEWX => SvgTransformKind::SkewX,
        SVG_TRANSFORM_TYPE_SKEWY => SvgTransformKind::SkewY,
        _ => SvgTransformKind::Matrix,
    };
    SvgTransform {
        kind,
        angle: svg_number_slot(scope, object, SVG_TRANSFORM_ANGLE_SLOT).unwrap_or_default(),
        matrix: svg_transform_matrix_components(scope, object),
        rotation_center: (
            svg_number_slot(scope, object, SVG_TRANSFORM_CENTER_X_SLOT).unwrap_or_default(),
            svg_number_slot(scope, object, SVG_TRANSFORM_CENTER_Y_SLOT).unwrap_or_default(),
        ),
    }
}

// Both the binding and the matrix owner hook supply the native transform.
// Reflect once after its matrix, type and angle agree.
pub(super) fn set_svg_transform_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    transform: SvgTransform,
) {
    let matrix = get_private_value(scope, object, SVG_TRANSFORM_MATRIX_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .expect("native SVGTransform has a matrix object");
    moli_webapi::svg_values::matrix::set_svg_matrix_components(scope, matrix, transform.matrix);
    set_private_value(
        scope,
        object,
        SVG_TRANSFORM_TYPE_SLOT,
        v8::Integer::new_from_unsigned(scope, svg_transform_type_for_kind(transform.kind)).into(),
    );
    for (slot, value) in [
        (SVG_TRANSFORM_ANGLE_SLOT, transform.angle),
        (SVG_TRANSFORM_CENTER_X_SLOT, transform.rotation_center.0),
        (SVG_TRANSFORM_CENTER_Y_SLOT, transform.rotation_center.1),
    ] {
        set_private_value(scope, object, slot, v8::Number::new(scope, value).into());
    }
}

pub(super) fn svg_number_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
) -> Option<f64> {
    get_private_value(scope, object, slot).and_then(|value| value.number_value(scope))
}

pub(super) fn svg_transform_matrix_components<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transform: v8::Local<'s, v8::Object>,
) -> SvgMatrixComponents {
    get_private_value(scope, transform, SVG_TRANSFORM_MATRIX_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .map(|matrix| svg_matrix_components(scope, matrix))
        .unwrap_or_else(SvgMatrixComponents::identity)
}

pub(super) fn svg_animated_length_attribute_slot(name: &str) -> &'static str {
    match name {
        "x" => "__moliSvgAnimatedX",
        "y" => "__moliSvgAnimatedY",
        "width" => "__moliSvgAnimatedWidth",
        "height" => "__moliSvgAnimatedHeight",
        "cx" => "__moliSvgAnimatedCx",
        "cy" => "__moliSvgAnimatedCy",
        "r" => "__moliSvgAnimatedR",
        "rx" => "__moliSvgAnimatedRx",
        "ry" => "__moliSvgAnimatedRy",
        "x1" => "__moliSvgAnimatedX1",
        "y1" => "__moliSvgAnimatedY1",
        "x2" => "__moliSvgAnimatedX2",
        "y2" => "__moliSvgAnimatedY2",
        "fx" => "__moliSvgAnimatedFx",
        "fy" => "__moliSvgAnimatedFy",
        "fr" => "__moliSvgAnimatedFr",
        "refX" => "__moliSvgAnimatedRefX",
        "refY" => "__moliSvgAnimatedRefY",
        "markerWidth" => "__moliSvgAnimatedMarkerWidth",
        "markerHeight" => "__moliSvgAnimatedMarkerHeight",
        "textLength" => SVG_TEXT_CONTENT_TEXT_LENGTH_SLOT,
        "startOffset" => "__moliSvgAnimatedStartOffset",
        _ => "__moliSvgAnimatedUnknown",
    }
}

pub(super) fn svg_angle_unit_type(unit: Option<SvgAngleUnit>) -> u32 {
    match unit {
        None => SVG_ANGLE_TYPE_UNSPECIFIED,
        Some(SvgAngleUnit::Degrees) => SVG_ANGLE_TYPE_DEG,
        Some(SvgAngleUnit::Radians) => SVG_ANGLE_TYPE_RAD,
        Some(SvgAngleUnit::Gradians) => SVG_ANGLE_TYPE_GRAD,
        Some(SvgAngleUnit::Turns) => SVG_ANGLE_TYPE_UNKNOWN,
    }
}

pub(super) fn svg_angle_unit(unit_type: u32) -> Option<SvgAngleUnit> {
    match unit_type {
        SVG_ANGLE_TYPE_DEG => Some(SvgAngleUnit::Degrees),
        SVG_ANGLE_TYPE_RAD => Some(SvgAngleUnit::Radians),
        SVG_ANGLE_TYPE_GRAD => Some(SvgAngleUnit::Gradians),
        _ => None,
    }
}

impl SvgAnimatableValue for SvgMarkerOrient {
    fn zero_like(&self) -> Self {
        Self::Angle(SvgAngleValue::default())
    }

    fn add(&self, other: &Self) -> Option<Self> {
        let (Self::Angle(from), Self::Angle(mut to)) = (*self, *other) else {
            return None;
        };
        to.specified += from.degrees() / to.degrees_per_unit();
        Some(Self::Angle(to))
    }

    fn scale(&self, factor: f64) -> Self {
        let Self::Angle(mut angle) = *self else {
            return *self;
        };
        angle.specified *= factor;
        Self::Angle(angle)
    }

    fn interpolate(&self, other: &Self, progress: f64) -> Option<Self> {
        let (Self::Angle(from), Self::Angle(to)) = (*self, *other) else {
            return None;
        };
        let degrees = from.degrees() * (1.0 - progress) + to.degrees() * progress;
        let mut result = if progress > 0.5 { to } else { from };
        result.specified = degrees / result.degrees_per_unit();
        Some(Self::Angle(result))
    }

    fn distance(&self, other: &Self) -> Option<f64> {
        let (Self::Angle(from), Self::Angle(to)) = (*self, *other) else {
            return None;
        };
        Some((to.degrees() - from.degrees()).abs())
    }
}

pub(super) fn sample_svg_marker_orient<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> Option<SvgMarkerOrient> {
    let (runtime_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner).ok()?;
    let runtime = unsafe { &*runtime_ptr };
    runtime.sampled_svg_value(
        handle,
        "orient",
        || {
            runtime
                .dom_host()
                .get_attribute(handle, "orient")
                .as_deref()
                .and_then(SvgMarkerOrient::parse)
                .unwrap_or_else(|| SvgMarkerOrient::Angle(SvgAngleValue::default()))
        },
        SvgMarkerOrient::parse,
        |value| value.angle().degrees().is_finite().then_some(value),
    )
}

pub(super) fn svg_angle_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> SvgAngleValue {
    if let Some(owner) = get_private_object(scope, object, SVG_ANGLE_OWNER_ELEMENT_SLOT) {
        if get_private_value(scope, object, SVG_ANGLE_READ_ONLY_SLOT).is_some_and(|v| v.is_true())
            && let Some(orient) = sample_svg_marker_orient(scope, owner)
        {
            return orient.angle();
        }
        return match materialized_svg_base_value(scope, owner, "orient") {
            Some((SvgAttributeState::Valid(SvgValue::Orient(orient)), ..)) => orient.angle(),
            _ => SvgAngleValue::default(),
        };
    }
    SvgAngleValue {
        unit: get_private_value(scope, object, SVG_ANGLE_UNIT_TYPE_SLOT)
            .and_then(|value| value.uint32_value(scope))
            .and_then(svg_angle_unit),
        specified: svg_number_slot(scope, object, SVG_ANGLE_VALUE_IN_SPECIFIED_UNITS_SLOT)
            .unwrap_or_default(),
    }
}

pub(super) fn svg_angle_float(value: f64) -> f64 {
    f64::from(value.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32)
}

pub(super) fn set_svg_angle_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    mut orient: SvgMarkerOrient,
) {
    if let SvgMarkerOrient::Angle(ref mut angle) = orient {
        angle.specified = svg_angle_float(angle.specified);
    }
    if let Some(owner) = get_private_object(scope, object, SVG_ANGLE_OWNER_ELEMENT_SLOT) {
        set_svg_owner_base_value(scope, owner, SvgProperty::Orient, SvgValue::Orient(orient));
        return;
    }
    let angle = orient.angle();
    let unit = v8::Integer::new_from_unsigned(scope, svg_angle_unit_type(angle.unit));
    set_private_value(scope, object, SVG_ANGLE_UNIT_TYPE_SLOT, unit.into());
    let specified = v8::Number::new(scope, angle.specified);
    set_private_value(
        scope,
        object,
        SVG_ANGLE_VALUE_IN_SPECIFIED_UNITS_SLOT,
        specified.into(),
    );
}

pub(super) fn svg_specified_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> SvgLength {
    let value = svg_number_slot(scope, object, SVG_LENGTH_VALUE_IN_SPECIFIED_UNITS_SLOT)
        .unwrap_or_default();
    SvgLength {
        value,
        unit: svg_length_unit_slot(scope, object),
        webidl_float: get_private_value(scope, object, SVG_LENGTH_WEBIDL_FLOAT_SLOT)
            .is_some_and(|v| v.is_true()),
    }
}

pub(super) fn set_svg_length_from_specified_units<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    specified: SvgLength,
) {
    let value =
        resolve_svg_length_user_value_for_unit(scope, object, specified.value, specified.unit)
            .or_else(|| resolve_svg_length_without_context(specified.value, specified.unit))
            .unwrap_or(specified.value);
    store_svg_length(scope, object, specified, value);
}

pub(super) fn set_svg_length_value_in_user_units<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    value: f32,
) {
    let value = f64::from(value);
    let unit = svg_length_unit_slot(scope, object);
    let specified_value = svg_length_unit_factor(scope, object, unit)
        .filter(|factor| *factor != 0.0)
        .map(|factor| value / factor)
        .unwrap_or(value);
    store_svg_length(
        scope,
        object,
        SvgLength::from_webidl(specified_value, unit),
        value,
    );
}

fn store_svg_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    specified: SvgLength,
    value: f64,
) {
    if get_private_value(scope, object, SVG_LENGTH_EXPRESSION_SLOT)
        .is_some_and(|value| value.is_string())
    {
        set_private_value(
            scope,
            object,
            SVG_LENGTH_EXPRESSION_SLOT,
            v8::undefined(scope).into(),
        );
    }
    set_private_value(
        scope,
        object,
        SVG_LENGTH_UNIT_SLOT,
        v8::Integer::new_from_unsigned(scope, specified.unit as u32).into(),
    );
    set_private_value(
        scope,
        object,
        SVG_LENGTH_VALUE_IN_SPECIFIED_UNITS_SLOT,
        v8::Number::new(scope, specified.value).into(),
    );
    set_private_value(
        scope,
        object,
        SVG_LENGTH_VALUE_SLOT,
        v8::Number::new(scope, value).into(),
    );
    set_private_value(
        scope,
        object,
        SVG_LENGTH_WEBIDL_FLOAT_SLOT,
        v8::Boolean::new(scope, specified.webidl_float).into(),
    );
}

pub(super) fn sync_svg_length_from_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    length: v8::Local<'s, v8::Object>,
) {
    if let Some(list) = get_private_value(scope, length, SVG_VALUE_LIST_ITEM_OWNER_LIST_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        sync_svg_value_list_from_owner_attribute(scope, list, SvgListKind::Length);
        return;
    }
    let Some(owner) = get_private_value(scope, length, SVG_LENGTH_OWNER_ELEMENT_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let Some(attribute) = get_private_value(scope, length, SVG_LENGTH_OWNER_ATTRIBUTE_SLOT)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
    else {
        return;
    };
    let (mut parsed, mut expression) =
        svg_animated_length_attribute_value(scope, owner, &attribute);
    if get_private_value(scope, length, SVG_LENGTH_READ_ONLY_SLOT)
        .is_some_and(|value| value.boolean_value(scope))
        && let Ok((runtime_ptr, handle)) =
            crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner)
        && let Some(value) =
            sampled_svg_length_for_handle(unsafe { &*runtime_ptr }, handle, &attribute, |parse| {
                match expression.as_deref() {
                    Some(raw) => parse(raw),
                    None => Some(parsed),
                }
            })
    {
        parsed = value;
        expression = None;
    }
    if let Some(expression) = expression {
        set_svg_length_expression(scope, length, &expression);
    } else {
        set_svg_length_from_specified_units(scope, length, parsed);
    }
}

fn sampled_svg_length_for_handle(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    attribute: &str,
    base: impl FnOnce(&dyn Fn(&str) -> Option<SvgLength>) -> Option<SvgLength>,
) -> Option<SvgLength> {
    let parse = |raw: &str| {
        svg_geometry::parse_length(raw).or_else(|| {
            resolve_svg_length_math_for_handle(runtime, handle, attribute, raw)
                .map(|value| SvgLength::new(value, SvgLengthUnit::Number))
        })
    };
    runtime.sampled_svg_length(
        handle,
        attribute,
        || base(&parse),
        parse,
        |length| {
            resolve_svg_length_for_handle(runtime, handle, attribute, length.value, length.unit)
        },
    )
}

pub(crate) fn sampled_svg_geometry_length(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    property: SvgProperty,
) -> Option<SvgLength> {
    let element = runtime.dom_host().svg_element(handle)?;
    let attribute = property.name().local_name;
    sampled_svg_length_for_handle(runtime, handle, attribute, |parse| {
        element.raw_attribute(property).and_then(parse).or_else(|| {
            if element.descriptor().kind == SvgElementKind::Rect {
                let fallback = match property {
                    SvgProperty::Rx => Some(SvgProperty::Ry),
                    SvgProperty::Ry => Some(SvgProperty::Rx),
                    _ => None,
                };
                if let Some(fallback) = fallback
                    && let Some(length) = element
                        .raw_attribute(fallback)
                        .and_then(svg_geometry::parse_length)
                    && let Some(value) = resolve_svg_length_for_handle(
                        runtime,
                        handle,
                        fallback.name().local_name,
                        length.value,
                        length.unit,
                    )
                {
                    return Some(SvgLength::new(value, SvgLengthUnit::Number));
                }
            }
            Some(SvgLength::new(0.0, SvgLengthUnit::Number))
        })
    })
}

fn svg_animated_length_attribute_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
) -> (SvgLength, Option<String>) {
    let Some((state, spec, _)) = materialized_svg_base_value(scope, owner, attribute) else {
        return Default::default();
    };
    let expression = if matches!(state, SvgAttributeState::Invalid) {
        svg_owner_attribute_value(scope, owner, attribute)
            .as_deref()
            .and_then(parse_svg_length_expression)
    } else {
        None
    };
    (
        spec.reflected_length(&state).unwrap_or_default(),
        expression,
    )
}

pub(super) fn sync_svg_animated_rect_from_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
) {
    let base = svg_view_box_attribute_value(scope, owner);
    let sampled = sampled_svg_view_box(scope, owner, base).unwrap_or(base);
    for (slot, values) in [
        (SVG_ANIMATED_RECT_BASE_VAL_SLOT, base),
        (SVG_ANIMATED_RECT_ANIM_VAL_SLOT, sampled),
    ] {
        if let Some(rect) = get_private_value(scope, animated, slot)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        {
            super::rect::set_svg_view_box_rect_values(scope, rect, values);
        }
    }
}

fn sampled_svg_view_box<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    base: [f64; 4],
) -> Option<[f64; 4]> {
    let (runtime_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner).ok()?;
    let runtime = unsafe { &*runtime_ptr };
    runtime.sampled_svg_value(
        handle,
        "viewBox",
        || base,
        |raw| round_svg_view_box(parse_svg_view_box_components(raw)?),
        // A signed `by` delta is valid. Check dimensions only after applying the effect.
        valid_svg_view_box,
    )
}

pub(super) fn sync_svg_view_box_rect_from_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rect: v8::Local<'s, v8::Object>,
) {
    let Some(owner) = super::rect::svg_view_box_rect_owner(scope, rect) else {
        return;
    };
    if let Some(animated) = get_private_value(scope, owner, SVG_FIT_VIEW_BOX_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        sync_svg_animated_rect_from_owner_attribute(scope, animated, owner);
    } else {
        let values = svg_view_box_attribute_value(scope, owner);
        super::rect::set_svg_view_box_rect_values(scope, rect, values);
    }
}

pub(super) fn reflect_svg_view_box_rect_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rect: v8::Local<'s, v8::Object>,
) {
    let Some(owner) = super::rect::svg_view_box_rect_owner(scope, rect) else {
        return;
    };
    let values = super::rect::svg_view_box_rect_values(scope, rect);
    set_svg_owner_base_value(
        scope,
        owner,
        SvgProperty::ViewBox,
        SvgValue::ViewBox(SvgViewBox(values.map(|value| value as f32))),
    );
    if let Some(animated) = get_private_value(scope, owner, SVG_FIT_VIEW_BOX_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        sync_svg_animated_rect_from_owner_attribute(scope, animated, owner);
    }
}

fn svg_view_box_attribute_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> [f64; 4] {
    match materialized_svg_base_value(scope, owner, "viewBox") {
        Some((SvgAttributeState::Valid(SvgValue::ViewBox(view_box)), _, _)) => {
            view_box.0.map(f64::from)
        }
        _ => [0.0; 4],
    }
}

fn parse_svg_view_box_components(raw: &str) -> Option<[f64; 4]> {
    svg_geometry::parse_number_list(raw)?.try_into().ok()
}

fn valid_svg_view_box(values: [f64; 4]) -> Option<[f64; 4]> {
    let [_, _, width, height] = values;
    if width < 0.0 || height < 0.0 {
        return None;
    }
    round_svg_view_box(values)
}

fn round_svg_view_box(values: [f64; 4]) -> Option<[f64; 4]> {
    let values = values.map(|value| f64::from(value as f32));
    values
        .iter()
        .all(|value| value.is_finite())
        .then_some(values)
}

pub(super) fn sync_svg_animated_preserve_aspect_ratio_from_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
) {
    let value = svg_preserve_aspect_ratio_attribute_value(scope, owner);
    for slot in [
        SVG_ANIMATED_PRESERVE_ASPECT_RATIO_BASE_VAL_SLOT,
        SVG_ANIMATED_PRESERVE_ASPECT_RATIO_ANIM_VAL_SLOT,
    ] {
        if let Some(aspect_ratio) = get_private_value(scope, animated, slot)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        {
            set_svg_preserve_aspect_ratio_value(scope, aspect_ratio, value);
        }
    }
}

pub(super) fn sync_svg_preserve_aspect_ratio_from_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    aspect_ratio: v8::Local<'s, v8::Object>,
) {
    let Some(owner) = get_private_value(
        scope,
        aspect_ratio,
        SVG_PRESERVE_ASPECT_RATIO_OWNER_ELEMENT_SLOT,
    )
    .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok()) else {
        return;
    };
    let value = svg_preserve_aspect_ratio_attribute_value(scope, owner);
    set_svg_preserve_aspect_ratio_value(scope, aspect_ratio, value);
}

pub(super) fn set_svg_preserve_aspect_ratio_value(
    scope: &mut v8::PinScope<'_, '_>,
    aspect_ratio: v8::Local<'_, v8::Object>,
    [align, meet_or_slice]: [u32; 2],
) {
    set_private_value(
        scope,
        aspect_ratio,
        SVG_PRESERVE_ASPECT_RATIO_ALIGN_SLOT,
        v8::Integer::new_from_unsigned(scope, align).into(),
    );
    set_private_value(
        scope,
        aspect_ratio,
        SVG_PRESERVE_ASPECT_RATIO_MEET_OR_SLICE_SLOT,
        v8::Integer::new_from_unsigned(scope, meet_or_slice).into(),
    );
}

pub(super) fn reflect_svg_preserve_aspect_ratio_to_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    aspect_ratio: v8::Local<'s, v8::Object>,
) {
    let Some(owner) = get_private_value(
        scope,
        aspect_ratio,
        SVG_PRESERVE_ASPECT_RATIO_OWNER_ELEMENT_SLOT,
    )
    .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok()) else {
        return;
    };
    let align = svg_number_slot(scope, aspect_ratio, SVG_PRESERVE_ASPECT_RATIO_ALIGN_SLOT)
        .unwrap_or(SVG_PRESERVE_ASPECT_RATIO_X_MID_Y_MID as f64) as u32;
    let meet_or_slice = svg_number_slot(
        scope,
        aspect_ratio,
        SVG_PRESERVE_ASPECT_RATIO_MEET_OR_SLICE_SLOT,
    )
    .unwrap_or(SVG_MEET_OR_SLICE_MEET as f64) as u32;
    let Some(&align) = align
        .checked_sub(1)
        .and_then(|index| ASPECT_RATIO_ALIGNS.get(index as usize))
    else {
        return;
    };
    set_svg_owner_base_value(
        scope,
        owner,
        SvgProperty::PreserveAspectRatio,
        SvgValue::PreserveAspectRatio(SvgAspectRatio {
            align,
            slice: meet_or_slice == SVG_MEET_OR_SLICE_SLICE,
            defer: false,
        }),
    );
    if let Some(animated) = get_private_value(scope, owner, SVG_FIT_PRESERVE_ASPECT_RATIO_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        sync_svg_animated_preserve_aspect_ratio_from_owner_attribute(scope, animated, owner);
    }
}

// Web IDL alignment codes start at one, with zero reserved for UNKNOWN.
const ASPECT_RATIO_ALIGNS: [SvgAlign; 10] = [
    SvgAlign::None,
    SvgAlign::XMinYMin,
    SvgAlign::XMidYMin,
    SvgAlign::XMaxYMin,
    SvgAlign::XMinYMid,
    SvgAlign::XMidYMid,
    SvgAlign::XMaxYMid,
    SvgAlign::XMinYMax,
    SvgAlign::XMidYMax,
    SvgAlign::XMaxYMax,
];

fn svg_preserve_aspect_ratio_attribute_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> [u32; 2] {
    let ratio = match materialized_svg_base_value(scope, owner, "preserveAspectRatio") {
        Some((SvgAttributeState::Valid(SvgValue::PreserveAspectRatio(value)), _, _)) => value,
        _ => SvgAspectRatio::default(),
    };
    let align = ASPECT_RATIO_ALIGNS
        .iter()
        .position(|&align| align == ratio.align)
        .expect("all SVG alignments have a Web IDL code") as u32
        + 1;
    let mode = if ratio.slice {
        SVG_MEET_OR_SLICE_SLICE
    } else {
        SVG_MEET_OR_SLICE_MEET
    };
    [align, mode]
}

pub(super) fn set_svg_animated_string_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
) {
    set_private_value(
        scope,
        animated,
        SVG_ANIMATED_STRING_OWNER_ELEMENT_SLOT,
        owner.into(),
    );
    set_private_value(
        scope,
        animated,
        SVG_ANIMATED_STRING_OWNER_ATTRIBUTE_SLOT,
        v8_string(scope, attribute)
            .unwrap_or_else(|| v8str(scope, ""))
            .into(),
    );
}

pub(super) fn sync_svg_animated_string_from_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
) {
    let Some(owner) = get_private_value(scope, animated, SVG_ANIMATED_STRING_OWNER_ELEMENT_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let Some(attribute) =
        get_private_value(scope, animated, SVG_ANIMATED_STRING_OWNER_ATTRIBUTE_SLOT)
            .and_then(|value| value.to_string(scope))
            .map(|value| value.to_rust_string_lossy(scope))
            .filter(|value| !value.is_empty())
    else {
        return;
    };
    let value = svg_owner_string_attribute_value(scope, owner, &attribute);
    set_private_value(
        scope,
        animated,
        SVG_ANIMATED_STRING_BASE_VAL_SLOT,
        value.into(),
    );
    set_private_value(
        scope,
        animated,
        SVG_ANIMATED_STRING_ANIM_VAL_SLOT,
        value.into(),
    );
}

pub(super) fn svg_animated_number_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    let owner = get_private_object(scope, animated, SVG_ANIMATED_NUMBER_OWNER_ELEMENT_SLOT)?;
    if let Some(property) = svg_animated_number_property_for_object(scope, animated) {
        return Some(
            svg_owner_attribute_value(scope, owner, property.attribute)
                .as_deref()
                .and_then(|raw| parse_svg_animated_number(property, raw))
                .unwrap_or(property.initial_value),
        );
    }
    // Geometry's pathLength is the only SVGAnimatedNumber with a native
    // number descriptor. Filter components use the property table above.
    match materialized_svg_base_value(scope, owner, "pathLength") {
        Some((SvgAttributeState::Valid(SvgValue::Number(value)), ..)) => {
            rounded_svg_float_value(value)
        }
        _ => None,
    }
}

pub(super) fn sample_svg_animated_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
    base: f64,
) -> Option<f64> {
    let owner =
        crate::util::get_private_object(scope, animated, SVG_ANIMATED_NUMBER_OWNER_ELEMENT_SLOT)?;
    let (runtime_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner).ok()?;
    let runtime = unsafe { &*runtime_ptr };
    let normalize = |value: f64| f64::from(value as f32);
    let property = svg_animated_number_property_for_object(scope, animated);
    if let Some(property) = property
        && matches!(
            property.component,
            SvgAnimatedNumberComponent::PairFirst | SvgAnimatedNumberComponent::PairSecondOrFirst
        )
    {
        let parse_pair =
            |raw: &str| parse_svg_number_pair(raw).map(|(first, second)| [first, second]);
        let [first, second] = runtime.sampled_svg_numbers(
            handle,
            property.attribute,
            || {
                runtime
                    .dom_host()
                    .get_attribute(handle, property.attribute)
                    .as_deref()
                    .and_then(parse_pair)
                    .unwrap_or([property.initial_value; 2])
            },
            parse_pair,
            normalize,
        )?;
        return Some(match property.component {
            SvgAnimatedNumberComponent::PairFirst => first,
            _ => second,
        });
    }
    let attribute = property.map_or("pathLength", |property| property.attribute);
    let [value] = runtime.sampled_svg_numbers(
        handle,
        attribute,
        || [base],
        |raw| {
            let value = match property {
                Some(property) => parse_svg_animated_number(property, raw),
                None => parse_svg_float_value(raw),
            }?;
            Some([value])
        },
        normalize,
    )?;
    Some(value)
}

pub(super) fn reflect_svg_animated_number_to_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
    value: f64,
) {
    let Some(owner) = get_private_object(scope, animated, SVG_ANIMATED_NUMBER_OWNER_ELEMENT_SLOT)
    else {
        return;
    };
    let Some(property) = svg_animated_number_property_for_object(scope, animated) else {
        set_svg_owner_base_value(
            scope,
            owner,
            SvgProperty::PathLength,
            SvgValue::Number(value),
        );
        return;
    };
    let serialized = match property.component {
        SvgAnimatedNumberComponent::Scalar | SvgAnimatedNumberComponent::NumberOrPercentage => {
            svg_geometry::serialize_number(value)
        }
        SvgAnimatedNumberComponent::PairFirst | SvgAnimatedNumberComponent::PairSecondOrFirst => {
            let (mut first, mut second) =
                svg_owner_attribute_value(scope, owner, property.attribute)
                    .as_deref()
                    .and_then(parse_svg_number_pair)
                    .unwrap_or((property.initial_value, property.initial_value));
            match property.component {
                SvgAnimatedNumberComponent::PairFirst => first = value,
                SvgAnimatedNumberComponent::PairSecondOrFirst => second = value,
                SvgAnimatedNumberComponent::Scalar
                | SvgAnimatedNumberComponent::NumberOrPercentage => unreachable!(),
            }
            format!(
                "{} {}",
                svg_geometry::serialize_number(first),
                svg_geometry::serialize_number(second)
            )
        }
    };
    let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner)
    else {
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let _ = runtime.set_attribute(scope, runtime_ptr, handle, property.attribute, &serialized);
}

pub(super) fn parse_svg_animated_number(
    property: SvgAnimatedNumberProperty,
    value: &str,
) -> Option<f64> {
    let value = match property.component {
        SvgAnimatedNumberComponent::Scalar => svg_geometry::parse_number(value),
        SvgAnimatedNumberComponent::PairFirst => {
            parse_svg_number_pair(value).map(|(first, _)| first)
        }
        SvgAnimatedNumberComponent::PairSecondOrFirst => {
            parse_svg_number_pair(value).map(|(_, second)| second)
        }
        SvgAnimatedNumberComponent::NumberOrPercentage => parse_svg_number_or_percentage(value),
    }?;
    rounded_svg_float_value(value)
}

fn rounded_svg_float_value(value: f64) -> Option<f64> {
    let value = value as f32;
    value.is_finite().then_some(f64::from(value))
}

fn parse_svg_float_value(value: &str) -> Option<f64> {
    rounded_svg_float_value(svg_geometry::parse_number(value)?)
}

fn parse_svg_number_pair(value: &str) -> Option<(f64, f64)> {
    // A comma requires a second number, even when followed only by whitespace.
    if let Some((x, y)) = value.split_once(',') {
        return Some((parse_svg_float_value(x)?, parse_svg_float_value(y)?));
    }
    let mut numbers = value.split_ascii_whitespace();
    let x = parse_svg_float_value(numbers.next()?)?;
    let y = match numbers.next() {
        Some(y) => parse_svg_float_value(y)?,
        None => x,
    };
    numbers.next().is_none().then_some((x, y))
}

fn parse_svg_number_or_percentage(value: &str) -> Option<f64> {
    let value = value.trim();
    match value.strip_suffix('%') {
        Some(percentage) if percentage.ends_with(char::is_whitespace) => None,
        Some(percentage) => svg_geometry::parse_number(percentage).map(|value| value / 100.0),
        None => svg_geometry::parse_number(value),
    }
}

pub(super) fn set_svg_length_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    length: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
) {
    set_private_value(scope, length, SVG_LENGTH_OWNER_ELEMENT_SLOT, owner.into());
    set_private_value(
        scope,
        length,
        SVG_LENGTH_OWNER_ATTRIBUTE_SLOT,
        v8_string(scope, attribute)
            .unwrap_or_else(|| v8str(scope, ""))
            .into(),
    );
}

pub(super) fn reflect_svg_length_to_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    length: v8::Local<'s, v8::Object>,
) {
    let Some(owner) = get_private_value(scope, length, SVG_LENGTH_OWNER_ELEMENT_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let Some(attribute) = get_private_value(scope, length, SVG_LENGTH_OWNER_ATTRIBUTE_SLOT)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
        .filter(|value| !value.is_empty())
    else {
        return;
    };
    let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner)
    else {
        return;
    };
    if let Some(text) = svg_length_expression(scope, length) {
        set_svg_owner_attribute_value(scope, owner, &attribute, &text);
        return;
    }
    let value = SvgValue::Length(svg_specified_length(scope, length));
    let runtime = unsafe { &mut *runtime_ptr };
    if let Some(spec) = runtime
        .dom_host()
        .svg_element(handle)
        .and_then(|element| element.descriptor().attribute_named("", &attribute))
    {
        let _ = runtime.set_svg_base_value(scope, runtime_ptr, handle, spec.property, &value);
    }
}

fn set_svg_owner_base_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    property: SvgProperty,
    value: SvgValue,
) {
    if let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner)
    {
        let _ = unsafe { &mut *runtime_ptr }.set_svg_base_value(
            scope,
            runtime_ptr,
            handle,
            property,
            &value,
        );
    }
}

fn materialized_svg_base_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    name: &str,
) -> Option<(SvgAttributeState, &'static SvgAttributeSpec, u64)> {
    let (runtime_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner).ok()?;
    let runtime = unsafe { &mut *runtime_ptr };
    let spec = runtime
        .dom_host()
        .svg_element(handle)?
        .descriptor()
        .attribute_named("", name)?;
    let (value, revision) = runtime
        .dom_host_mut()
        .materialize_svg_base_value_with_revision(handle, spec.property)?;
    Some((value, spec, revision))
}

pub(super) fn svg_owner_attribute_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
) -> Option<String> {
    let (runtime_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner).ok()?;
    let runtime = unsafe { &*runtime_ptr };
    if attribute != "href" {
        return runtime.dom_host().get_attribute(handle, attribute);
    }
    runtime
        .dom_host()
        .node(handle)?
        .as_element()?
        .svg_href()
        .map(str::to_owned)
}

fn svg_owner_string_attribute_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    name: &str,
) -> v8::Local<'s, v8::String> {
    if name == "crossorigin" {
        let raw =
            crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner)
                .ok()
                .and_then(|(runtime_ptr, handle)| {
                    unsafe { &*runtime_ptr }
                        .dom_host()
                        .get_attribute_ns(handle, None, name)
                });
        let value = raw
            .as_deref()
            .map(crate::native_bridge::element::canonical_cross_origin_value)
            .unwrap_or("");
        return v8str(scope, value);
    }
    let units = crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner)
        .ok()
        .and_then(|(runtime_ptr, handle)| {
            let dom = unsafe { &*runtime_ptr }.dom_host();
            if name == "href" {
                dom.get_attribute_ns_utf16_units(handle, None, name)
                    .or_else(|| {
                        dom.get_attribute_ns_utf16_units(
                            handle,
                            Some(crate::native_bridge::document::XLINK_NS),
                            name,
                        )
                    })
            } else {
                dom.get_attribute_ns_utf16_units(handle, None, name)
            }
        })
        .unwrap_or_default();
    crate::util::v8_string_from_utf16_units(scope, &units).unwrap_or_else(|| v8str(scope, ""))
}

pub(super) fn set_svg_owner_attribute_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
    value: &str,
) {
    let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner)
    else {
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let _ = runtime.set_attribute(scope, runtime_ptr, handle, attribute, value);
}

// The typed scalar fields stay authoritative for ordinary lengths. Keep the
// expression only for values that still need a substitution or a viewport.
const SVG_LENGTH_EXPRESSION_SLOT: &str = "__moliSvgLengthExpression";

pub(super) fn svg_length_expression<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    length: v8::Local<'s, v8::Object>,
) -> Option<String> {
    get_private_value(scope, length, SVG_LENGTH_EXPRESSION_SLOT)
        .and_then(|value| v8::Local::<v8::String>::try_from(value).ok())
        .map(|value| value.to_rust_string_lossy(scope))
}

pub(super) fn set_svg_length_expression<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    length: v8::Local<'s, v8::Object>,
    text: &str,
) {
    store_svg_length(scope, length, SvgLength::default(), 0.0);
    if let Some(value) = v8_string(scope, text) {
        set_private_value(scope, length, SVG_LENGTH_EXPRESSION_SLOT, value.into());
    }
}

fn starts_with_math_function(text: &str) -> bool {
    style::moli_declaration_block::with_detached_style_context(|context| {
        cssparser::Parser::new(text)
            .expect_function()
            .is_ok_and(|name| {
                style::values::specified::calc::CalcNode::math_function(context, name).is_ok()
            })
    })
}

pub(super) fn parse_svg_length_expression(raw: &str) -> Option<String> {
    if !raw.contains('(') {
        return None;
    }
    let property = style::moli_declaration_block::with_detached_style_context(|context| {
        moli_css_parse::ParsedCssomProperty::parse("width", raw, false, context)
    });
    if property.as_ref().is_some_and(|p| p.has_unresolved_value()) {
        return Some(raw.to_owned());
    }
    if !starts_with_math_function(raw) {
        return None;
    }
    if let Some(property) = property {
        let mut declarations = moli_css_parse::CssDeclarationBlock::default();
        declarations.set_parsed_property(property);
        if let Some(text) = declarations.property_value("width")
            && starts_with_math_function(&text)
        {
            return Some(text);
        }
        return Some(raw.trim().to_owned());
    }
    let number = style::moli_numeric::resolve_css_number(raw, None)?;
    Some(format!("calc({})", svg_geometry::serialize_number(number)))
}

pub(super) fn svg_length_unit_type(unit: SvgLengthUnit) -> u32 {
    match unit {
        SvgLengthUnit::Number => SVG_LENGTH_TYPE_NUMBER,
        SvgLengthUnit::Percentage => SVG_LENGTH_TYPE_PERCENTAGE,
        SvgLengthUnit::Ems => SVG_LENGTH_TYPE_EMS,
        SvgLengthUnit::Exs => SVG_LENGTH_TYPE_EXS,
        SvgLengthUnit::Ch
        | SvgLengthUnit::Rem
        | SvgLengthUnit::Lh
        | SvgLengthUnit::Rlh
        | SvgLengthUnit::Cap
        | SvgLengthUnit::Ic
        | SvgLengthUnit::Q
        | SvgLengthUnit::Vw
        | SvgLengthUnit::Vh
        | SvgLengthUnit::Vmin
        | SvgLengthUnit::Vmax => SVG_LENGTH_TYPE_UNKNOWN,
        SvgLengthUnit::Px => SVG_LENGTH_TYPE_PX,
        SvgLengthUnit::Cm => SVG_LENGTH_TYPE_CM,
        SvgLengthUnit::Mm => SVG_LENGTH_TYPE_MM,
        SvgLengthUnit::In => SVG_LENGTH_TYPE_IN,
        SvgLengthUnit::Pt => SVG_LENGTH_TYPE_PT,
        SvgLengthUnit::Pc => SVG_LENGTH_TYPE_PC,
    }
}

pub(super) fn svg_length_unit_from_type(unit_type: u32) -> Option<SvgLengthUnit> {
    Some(match unit_type {
        SVG_LENGTH_TYPE_NUMBER => SvgLengthUnit::Number,
        SVG_LENGTH_TYPE_PERCENTAGE => SvgLengthUnit::Percentage,
        SVG_LENGTH_TYPE_EMS => SvgLengthUnit::Ems,
        SVG_LENGTH_TYPE_EXS => SvgLengthUnit::Exs,
        SVG_LENGTH_TYPE_PX => SvgLengthUnit::Px,
        SVG_LENGTH_TYPE_CM => SvgLengthUnit::Cm,
        SVG_LENGTH_TYPE_MM => SvgLengthUnit::Mm,
        SVG_LENGTH_TYPE_IN => SvgLengthUnit::In,
        SVG_LENGTH_TYPE_PT => SvgLengthUnit::Pt,
        SVG_LENGTH_TYPE_PC => SvgLengthUnit::Pc,
        _ => return None,
    })
}

pub(super) fn svg_length_unit_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> SvgLengthUnit {
    get_private_value(scope, object, SVG_LENGTH_UNIT_SLOT)
        .and_then(|value| value.uint32_value(scope))
        .and_then(SvgLengthUnit::from_tag)
        .unwrap_or(SvgLengthUnit::Number)
}

pub(super) fn svg_length_value_in_user_units<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> f64 {
    if let Some(text) = svg_length_expression(scope, object) {
        return resolve_svg_length_math_for_object(scope, object, &text).unwrap_or_default();
    }
    let SvgLength {
        value: specified_value,
        unit,
        ..
    } = svg_specified_length(scope, object);
    if resolve_absolute_svg_length(1.0, unit).is_some() {
        return svg_number_slot(scope, object, SVG_LENGTH_VALUE_SLOT).unwrap_or(specified_value);
    }
    if let Some(value) =
        resolve_svg_length_user_value_for_unit(scope, object, specified_value, unit)
    {
        set_private_value(
            scope,
            object,
            SVG_LENGTH_VALUE_SLOT,
            v8::Number::new(scope, value).into(),
        );
        return value;
    }
    resolve_svg_length_without_context(specified_value, unit)
        .or_else(|| svg_number_slot(scope, object, SVG_LENGTH_VALUE_SLOT))
        .unwrap_or(specified_value)
}

pub(super) fn convert_svg_length_to_unit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    unit: SvgLengthUnit,
) -> bool {
    let value = if let Some(text) = svg_length_expression(scope, object) {
        let Some(value) = resolve_svg_length_math_for_object(scope, object, &text) else {
            return false;
        };
        value
    } else {
        svg_length_value_in_user_units(scope, object)
    };
    let Some(factor) = svg_length_unit_factor(scope, object, unit).filter(|factor| *factor != 0.0)
    else {
        return false;
    };
    store_svg_length(
        scope,
        object,
        SvgLength::from_webidl(value / factor, unit),
        value,
    );
    true
}

fn svg_length_unit_factor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    unit: SvgLengthUnit,
) -> Option<f64> {
    resolve_svg_length_user_value_for_unit(scope, object, 1.0, unit)
        .or_else(|| resolve_svg_length_without_context(1.0, unit))
}

fn resolve_svg_length_without_context(value: f64, unit: SvgLengthUnit) -> Option<f64> {
    if let Some(value) = resolve_absolute_svg_length(value, unit) {
        return Some(value);
    }
    if matches!(unit, SvgLengthUnit::Ems | SvgLengthUnit::Exs) {
        // SVGLength without an associated element uses the initial font size,
        // independently of the element on which createSVGLength was called.
        let context = moli_css_parse::CssNumericContext {
            font_size_px: Some(crate::style_engine::initial_font_size_px()),
            ..Default::default()
        };
        return resolve_svg_length(value, unit, 100.0, context);
    }
    matches!(unit, SvgLengthUnit::Percentage).then_some(value)
}

fn resolve_svg_length_user_value_for_unit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    value: f64,
    unit: SvgLengthUnit,
) -> Option<f64> {
    if let Some(value) = resolve_absolute_svg_length(value, unit) {
        return Some(value);
    }
    let owner = svg_length_owner_element(scope, object)?;
    let attribute = svg_length_owner_attribute(scope, object).unwrap_or_default();
    let (runtime_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner).ok()?;
    resolve_svg_length_for_handle(unsafe { &*runtime_ptr }, handle, &attribute, value, unit)
}

fn resolve_svg_length_for_handle(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    attribute: &str,
    value: f64,
    unit: SvgLengthUnit,
) -> Option<f64> {
    if let Some(value) = resolve_absolute_svg_length(value, unit) {
        return Some(value);
    }
    let connected = runtime
        .dom_host()
        .node(handle)
        .is_some_and(|node| node.is_connected());
    let reads = RefCell::new(StyleObservation::new(runtime));
    let source = PageSvgLayoutSource::new(runtime, &reads);
    let basis = if connected && unit == SvgLengthUnit::Percentage {
        super::coordinates::viewport(runtime, &source, handle, SvgQueryViewport::AttributeLength)
            .percentage_basis(attribute)
    } else {
        100.0
    };
    let context = if connected && unit != SvgLengthUnit::Percentage {
        source.length_context(handle, unit)
    } else {
        Default::default()
    };
    resolve_svg_length(value, unit, basis, context)
}

fn resolve_svg_length_math_for_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    raw: &str,
) -> Option<f64> {
    let owner = svg_length_owner_element(scope, object)?;
    let attribute = svg_length_owner_attribute(scope, object).unwrap_or_default();
    let (runtime_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner).ok()?;
    resolve_svg_length_math_for_handle(unsafe { &*runtime_ptr }, handle, &attribute, raw)
}

fn resolve_svg_length_math_for_handle(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    attribute: &str,
    raw: &str,
) -> Option<f64> {
    use style::moli_numeric::{CssNumericKind, UnitlessLength, resolve_css_numeric};

    if !starts_with_math_function(raw) || !runtime.dom_host().is_connected_to_document(handle) {
        return None;
    }
    let reads = RefCell::new(StyleObservation::new(runtime));
    let source = PageSvgLayoutSource::new(runtime, &reads);
    let basis =
        super::coordinates::viewport(runtime, &source, handle, SvgQueryViewport::AttributeLength)
            .percentage_basis(attribute);
    let context = source.length_context(handle, SvgLengthUnit::Number);
    resolve_css_numeric(
        raw,
        CssNumericKind::LengthPercentage {
            basis,
            unitless: UnitlessLength::ZeroOnly,
        },
        context,
    )
    .and_then(|value| value.px_length())
    .or_else(|| resolve_css_numeric(raw, CssNumericKind::Number, context)?.number())
}

fn svg_length_owner_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private_value(scope, object, SVG_LENGTH_OWNER_ELEMENT_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .or_else(|| {
            let list = get_private_value(scope, object, SVG_VALUE_LIST_ITEM_OWNER_LIST_SLOT)
                .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())?;
            get_private_value(scope, list, SVG_VALUE_LIST_OWNER_ELEMENT_SLOT)
                .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        })
}

fn svg_length_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<String> {
    get_private_value(scope, object, SVG_LENGTH_OWNER_ATTRIBUTE_SLOT)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
        .or_else(|| {
            let list = get_private_value(scope, object, SVG_VALUE_LIST_ITEM_OWNER_LIST_SLOT)
                .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())?;
            get_private_value(scope, list, SVG_VALUE_LIST_OWNER_ATTRIBUTE_SLOT)
                .and_then(|value| value.to_string(scope))
                .map(|value| value.to_rust_string_lossy(scope))
        })
}

pub(super) fn svg_geometry_viewport(
    runtime: &crate::native_bridge::PageScriptHost,
    source: &PageSvgLayoutSource<'_, '_>,
    handle: crate::document_runtime::DomHandle,
) -> SvgViewport {
    super::coordinates::viewport(runtime, source, handle, SvgQueryViewport::Geometry)
}
