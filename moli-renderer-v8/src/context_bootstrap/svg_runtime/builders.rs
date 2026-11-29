use std::borrow::Cow;

use super::callbacks::*;
use super::*;
use crate::native_bridge::element::svg_local_name_is_non_rendered_container;
use crate::native_bridge::svg_smil::SvgAnimatableValue;
use crate::web_api_interfaces;
pub(super) use moli_webapi::svg_values::{
    SvgAngleObjectDeclaration, SvgAnimatedAngleObjectDeclaration,
    SvgAnimatedBooleanObjectDeclaration, SvgAnimatedLengthListObjectDeclaration,
    SvgAnimatedLengthObjectDeclaration, SvgAnimatedNumberListObjectDeclaration,
    SvgAnimatedRectObjectDeclaration, SvgAnimatedStringObjectDeclaration,
    SvgAnimatedTransformListObjectDeclaration, SvgLengthObjectDeclaration,
    SvgStringListObjectDeclaration, build_svg_animated_enumeration, build_svg_animated_integer,
    build_svg_animated_number, build_svg_number,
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
    sync_svg_animated_value_list_from_owner_attribute(scope, object, owner, attribute, kind);
    if let Some(base_val) = svg_animated_value_list_member(scope, object, "baseVal", kind) {
        set_svg_value_list_owner_attribute(scope, base_val, owner, attribute);
    }
    if matches!(kind, SvgListKind::Number) {
        super::number_list_attributes::register(scope, owner, attribute, object);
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

pub(super) fn build_svg_animated_transform_list_for_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
) -> v8::Local<'s, v8::Object> {
    let object = build_svg_animated_transform_list(scope);
    sync_svg_animated_value_list_from_owner_attribute(
        scope,
        object,
        owner,
        attribute,
        SvgListKind::Transform,
    );
    object
}

pub(super) fn build_svg_animated_number_for_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
) -> v8::Local<'s, v8::Object> {
    let object = build_svg_animated_number(scope, 0.0);
    set_svg_animated_number_owner_attribute(scope, object, owner, attribute);
    sync_svg_animated_number_from_owner_attribute(scope, object, owner, attribute);
    object
}

pub(super) fn build_svg_animated_number_for_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    property: SvgAnimatedNumberProperty,
) -> v8::Local<'s, v8::Object> {
    let object = build_svg_animated_number(scope, property.initial_value);
    set_svg_animated_number_owner_attribute(scope, object, owner, property.attribute);
    let index = u32::try_from(property.index).expect("SVG number property index exceeds u32");
    let index = v8::Integer::new_from_unsigned(scope, index);
    set_private_value(
        scope,
        object,
        SVG_ANIMATED_NUMBER_PROPERTY_INDEX_SLOT,
        index.into(),
    );
    sync_svg_animated_number_from_property(scope, object);
    object
}

pub(super) fn svg_animated_number_property_for_object<'s>(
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
    let object = build_svg_animated_enumeration(scope, property.initial_value);
    set_private_value(
        scope,
        object,
        SVG_ANIMATED_ENUMERATION_OWNER_ELEMENT_SLOT,
        owner.into(),
    );
    let index = u32::try_from(property.index).expect("SVG enumeration property index exceeds u32");
    let index = v8::Integer::new_from_unsigned(scope, index);
    set_private_value(
        scope,
        object,
        SVG_ANIMATED_ENUMERATION_PROPERTY_INDEX_SLOT,
        index.into(),
    );
    sync_svg_animated_enumeration_from_owner_attribute(scope, object);
    object
}

pub(super) fn svg_animated_enumeration_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
) -> Option<SvgAnimatedEnumerationProperty> {
    let index = get_private_value(
        scope,
        animated,
        SVG_ANIMATED_ENUMERATION_PROPERTY_INDEX_SLOT,
    )?
    .uint32_value(scope)?;
    SVG_ANIMATED_ENUMERATION_PROPERTIES
        .get(index as usize)
        .copied()
}

pub(super) fn sync_svg_animated_enumeration_from_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
) {
    let Some(property) = svg_animated_enumeration_property(scope, animated) else {
        return;
    };
    let Some(owner) =
        get_private_value(scope, animated, SVG_ANIMATED_ENUMERATION_OWNER_ELEMENT_SLOT)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let value = svg_owner_attribute_value(scope, owner, property.attribute)
        .as_deref()
        .and_then(|raw| parse_svg_animated_enumeration(property.kind, raw))
        .unwrap_or(property.initial_value);
    set_svg_animated_enumeration_values(scope, animated, value);
}

pub(super) fn reflect_svg_animated_enumeration_to_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
) {
    let Some(property) = svg_animated_enumeration_property(scope, animated) else {
        return;
    };
    let Some(owner) =
        get_private_value(scope, animated, SVG_ANIMATED_ENUMERATION_OWNER_ELEMENT_SLOT)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let Some(value) =
        svg_length_number_slot(scope, animated, SVG_ANIMATED_ENUMERATION_BASE_VAL_SLOT)
            .map(|value| value as u32)
            .and_then(|value| serialize_svg_animated_enumeration(property.kind, value))
    else {
        return;
    };
    let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner)
    else {
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let _ = runtime.set_attribute(scope, runtime_ptr, handle, property.attribute, value);
}

pub(super) fn set_svg_animated_enumeration_values(
    scope: &mut v8::PinScope<'_, '_>,
    animated: v8::Local<'_, v8::Object>,
    value: u32,
) {
    let value = v8::Integer::new_from_unsigned(scope, value);
    set_private_value(
        scope,
        animated,
        SVG_ANIMATED_ENUMERATION_BASE_VAL_SLOT,
        value.into(),
    );
    set_private_value(
        scope,
        animated,
        SVG_ANIMATED_ENUMERATION_ANIM_VAL_SLOT,
        value.into(),
    );
}

pub(super) fn sample_svg_animated_orient_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
) -> Option<u32> {
    let property = svg_animated_enumeration_property(scope, animated)?;
    if !matches!(property.kind, SvgAnimatedEnumerationKind::MarkerOrient) {
        return None;
    }
    let owner = crate::util::get_private_object(
        scope,
        animated,
        SVG_ANIMATED_ENUMERATION_OWNER_ELEMENT_SLOT,
    )?;
    sample_svg_marker_orient(scope, owner).map(SvgMarkerOrientation::orient_type)
}

pub(super) fn parse_svg_animated_enumeration(
    kind: SvgAnimatedEnumerationKind,
    value: &str,
) -> Option<u32> {
    match kind {
        SvgAnimatedEnumerationKind::Keywords(values) => values
            .iter()
            .find_map(|(keyword, enumerated)| (*keyword == value).then_some(*enumerated)),
        SvgAnimatedEnumerationKind::MarkerOrient => match value {
            "auto" => Some(SVG_MARKER_ORIENT_AUTO),
            "auto-start-reverse" => Some(SVG_MARKER_ORIENT_AUTO_START_REVERSE),
            value if parse_svg_angle_value(value).is_some() => Some(SVG_MARKER_ORIENT_ANGLE),
            _ => None,
        },
    }
}

pub(super) fn serialize_svg_animated_enumeration(
    kind: SvgAnimatedEnumerationKind,
    value: u32,
) -> Option<&'static str> {
    match kind {
        SvgAnimatedEnumerationKind::Keywords(values) => values
            .iter()
            .find_map(|(keyword, enumerated)| (*enumerated == value).then_some(*keyword)),
        SvgAnimatedEnumerationKind::MarkerOrient => match value {
            SVG_MARKER_ORIENT_AUTO => Some("auto"),
            SVG_MARKER_ORIENT_ANGLE => Some("0"),
            SVG_MARKER_ORIENT_AUTO_START_REVERSE => Some("auto-start-reverse"),
            _ => None,
        },
    }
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
    set_svg_value_list_owner_attribute(scope, list, owner, "points");
    sync_svg_value_list_from_owner_attribute(scope, list, SvgListKind::Point);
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
    initial_value: &str,
) -> v8::Local<'s, v8::Object> {
    let parsed = svg_animated_length_attribute_value(scope, owner, attribute, initial_value);
    let base_val = build_svg_length_from_parsed(scope, &parsed);
    let anim_val = build_svg_length_from_parsed(scope, &parsed);
    for (value, read_only) in [(base_val, false), (anim_val, true)] {
        set_svg_length_owner_attribute(scope, value, owner, attribute);
        set_private_value(
            scope,
            value,
            SVG_LENGTH_INITIAL_VALUE_SLOT,
            v8_string(scope, initial_value)
                .unwrap_or_else(|| v8str(scope, "0"))
                .into(),
        );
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

pub(super) fn build_svg_animated_angle_for_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
) -> v8::Local<'s, v8::Object> {
    let parsed = svg_owner_attribute_value(scope, owner, attribute)
        .as_deref()
        .and_then(parse_svg_orient_angle_value)
        .unwrap_or_default();
    let base_val = build_svg_angle_from_parsed(scope, &parsed, false);
    set_svg_angle_owner_attribute(scope, base_val, owner, attribute);
    let anim_val = build_svg_angle_from_parsed(scope, &parsed, true);
    set_svg_angle_owner_attribute(scope, anim_val, owner, attribute);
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

pub(super) fn build_svg_angle<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    build_svg_angle_from_parsed(scope, &SvgParsedAngle::default(), false)
}

pub(super) fn build_svg_angle_from_parsed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parsed: &SvgParsedAngle,
    read_only: bool,
) -> v8::Local<'s, v8::Object> {
    SvgAngleObjectDeclaration::new(
        parsed.unit_type,
        parsed.value,
        parsed.value_in_specified_units,
        parsed.value_as_string.clone(),
        read_only,
    )
    .bind(scope)
    .expect("SVGAngle declaration should bind")
}

pub(super) fn build_svg_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: f64,
) -> v8::Local<'s, v8::Object> {
    build_svg_length_from_parsed(
        scope,
        &SvgParsedLength {
            value,
            unit_type: SVG_LENGTH_TYPE_NUMBER,
            unit: SvgLengthUnit::Number,
            raw: None,
        },
    )
}

pub(super) fn build_svg_length_from_parsed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parsed: &SvgParsedLength,
) -> v8::Local<'s, v8::Object> {
    let value =
        resolve_svg_length_without_context(parsed.value, parsed.unit).unwrap_or(parsed.value);
    SvgLengthObjectDeclaration::new(
        parsed.unit_type,
        parsed.unit.suffix().to_owned(),
        value,
        parsed.value,
        parsed.serialize().into_owned(),
    )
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
) -> Option<bool> {
    use style::properties::longhands::{
        stroke_linecap::computed_value::T as LineCap,
        stroke_linejoin::computed_value::T as LineJoin,
    };
    use style::values::{
        computed::Length,
        generics::svg::{SVGLength, SVGStrokeDashArray},
    };

    let (runtime_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, element)
            .ok()?;
    let runtime = unsafe { &*runtime_ptr };
    if !runtime.dom_host().node(handle)?.is_connected() {
        return Some(false);
    }
    let computed =
        crate::native_bridge::element::ComputedStyleRead::new(runtime, handle).computed_values()?;
    if computed.clone_display().is_none() {
        return Some(false);
    }
    let zoom = computed.effective_zoom;
    let basis =
        Length::new(zoom.zoom(svg_length_percentage_basis(runtime, handle, "stroke-width") as f32));
    let user_units = |length: Length| f64::from(zoom.unzoom(length.px()));
    let width = match computed.clone_stroke_width() {
        SVGLength::LengthPercentage(length) => user_units(length.0.resolve(basis)),
        SVGLength::ContextValue => 1.0,
    };
    let cap = match computed.clone_stroke_linecap() {
        LineCap::Butt => kurbo::Cap::Butt,
        LineCap::Round => kurbo::Cap::Round,
        LineCap::Square => kurbo::Cap::Square,
    };
    let join = match computed.clone_stroke_linejoin() {
        LineJoin::Miter => kurbo::Join::Miter,
        LineJoin::Round => kurbo::Join::Round,
        LineJoin::Bevel => kurbo::Join::Bevel,
    };
    let mut stroke = kurbo::Stroke::new(width)
        .with_caps(cap)
        .with_join(join)
        .with_miter_limit(f64::from(computed.clone_stroke_miterlimit().0));
    if let SVGStrokeDashArray::Values(lengths) = computed.clone_stroke_dasharray() {
        let offset = match computed.clone_stroke_dashoffset() {
            SVGLength::LengthPercentage(length) => user_units(length.resolve(basis)),
            SVGLength::ContextValue => 0.0,
        };
        stroke = stroke.with_dashes(
            offset,
            lengths
                .iter()
                .map(|length| user_units(length.0.resolve(basis))),
        );
    }
    let geometry = svg_geometry_element_for_handle(runtime, handle)?;
    let path_length = runtime
        .dom_host()
        .get_attribute(handle, "pathLength")
        .as_deref()
        .and_then(svg_geometry::parse_number);
    Some(svg_geometry::is_point_in_stroke(
        &geometry,
        point,
        stroke,
        path_length,
    ))
}

pub(super) fn svg_geometry_element_for_handle(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) -> Option<SvgGeometryElement> {
    let local_name = runtime
        .dom_host()
        .node(handle)?
        .local_name()?
        .to_ascii_lowercase();
    match local_name.as_str() {
        "circle" => Some(SvgGeometryElement::Circle {
            cx: svg_geometry_length_attribute_for_handle(runtime, handle, "cx"),
            cy: svg_geometry_length_attribute_for_handle(runtime, handle, "cy"),
            r: svg_geometry_length_attribute_for_handle(runtime, handle, "r"),
        }),
        "ellipse" => Some(SvgGeometryElement::Ellipse {
            cx: svg_geometry_length_attribute_for_handle(runtime, handle, "cx"),
            cy: svg_geometry_length_attribute_for_handle(runtime, handle, "cy"),
            rx: svg_geometry_length_attribute_for_handle(runtime, handle, "rx"),
            ry: svg_geometry_length_attribute_for_handle(runtime, handle, "ry"),
        }),
        "line" => Some(SvgGeometryElement::Line {
            x1: svg_geometry_length_attribute_for_handle(runtime, handle, "x1"),
            y1: svg_geometry_length_attribute_for_handle(runtime, handle, "y1"),
            x2: svg_geometry_length_attribute_for_handle(runtime, handle, "x2"),
            y2: svg_geometry_length_attribute_for_handle(runtime, handle, "y2"),
        }),
        "path" => Some(SvgGeometryElement::Path {
            d: svg_computed_path_data(runtime, handle)
                .or_else(|| runtime.dom_host().get_attribute(handle, "d"))
                .unwrap_or_default(),
        }),
        "polygon" => Some(SvgGeometryElement::Polygon {
            points: runtime
                .dom_host()
                .get_attribute(handle, "points")
                .unwrap_or_default(),
        }),
        "polyline" => Some(SvgGeometryElement::Polyline {
            points: runtime
                .dom_host()
                .get_attribute(handle, "points")
                .unwrap_or_default(),
        }),
        "rect" => Some(SvgGeometryElement::Rect {
            x: svg_geometry_length_attribute_for_handle(runtime, handle, "x"),
            y: svg_geometry_length_attribute_for_handle(runtime, handle, "y"),
            width: svg_geometry_length_attribute_for_handle(runtime, handle, "width"),
            height: svg_geometry_length_attribute_for_handle(runtime, handle, "height"),
            rx: svg_geometry_rect_radius_attribute_for_handle(runtime, handle, "rx", "ry"),
            ry: svg_geometry_rect_radius_attribute_for_handle(runtime, handle, "ry", "rx"),
        }),
        _ => None,
    }
}

fn svg_computed_path_data(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) -> Option<String> {
    let computed =
        crate::native_bridge::element::ComputedStyleRead::new(runtime, handle).computed_values()?;
    match computed.clone_d() {
        style::values::computed::DProperty::Path(path) => {
            Some(super::path_data::geometry_path_data(&path))
        }
        style::values::computed::DProperty::None => None,
    }
}

fn svg_geometry_length_attribute_for_handle(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    attribute: &str,
) -> f64 {
    svg_geometry_optional_length_attribute_for_handle(runtime, handle, attribute).unwrap_or(0.0)
}

fn svg_geometry_rect_radius_attribute_for_handle(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    attribute: &str,
    fallback_attribute: &str,
) -> f64 {
    svg_geometry_sampled_length(runtime, handle, attribute, Some(fallback_attribute))
        .or_else(|| {
            svg_geometry_optional_length_attribute_for_handle(runtime, handle, fallback_attribute)
        })
        .unwrap_or(0.0)
}

fn svg_geometry_optional_length_attribute_for_handle(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    attribute: &str,
) -> Option<f64> {
    svg_geometry_sampled_length(runtime, handle, attribute, None)
}

fn svg_geometry_sampled_length(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    attribute: &str,
    fallback_attribute: Option<&str>,
) -> Option<f64> {
    let raw = runtime.dom_host().get_attribute(handle, attribute);
    let authored = raw.as_deref().and_then(svg_geometry::parse_length);
    let animated = sampled_svg_length_for_handle(runtime, handle, attribute, |parse| {
        authored
            .or_else(|| raw.as_deref().and_then(parse))
            .or_else(|| {
                let fallback = fallback_attribute?;
                let raw = runtime.dom_host().get_attribute(handle, fallback)?;
                let length = svg_geometry::parse_length(&raw)?;
                let value = resolve_svg_length_for_handle(
                    runtime,
                    handle,
                    fallback,
                    length.value,
                    length.unit,
                )?;
                Some(SvgLength::new(value, SvgLengthUnit::Number))
            })
            .or(Some(SvgLength::new(0.0, SvgLengthUnit::Number)))
    });
    let length = animated.or(authored)?;
    resolve_svg_length_for_handle(runtime, handle, attribute, length.value, length.unit)
        .filter(|value| value.is_finite())
}

pub(super) fn svg_graphics_bounding_box<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
) -> Option<SvgGeometryBox> {
    let (runtime_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, element)
            .ok()?;
    let runtime = unsafe { &*runtime_ptr };
    let node = runtime.dom_host().node(handle)?;
    if !node.is_connected() || svg_bbox_has_non_rendered_ancestor(runtime, handle) {
        return None;
    }
    svg_bbox_for_handle(
        runtime,
        handle,
        SvgMatrixComponents::identity(),
        false,
        &mut Vec::new(),
    )
}

fn svg_bbox_for_handle(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    transform: SvgMatrixComponents,
    referenced: bool,
    reference_stack: &mut Vec<crate::document_runtime::DomHandle>,
) -> Option<SvgGeometryBox> {
    let local_name = runtime.dom_host().node(handle)?.local_name()?;
    if svg_element_has_display_none(runtime, handle)
        || (!referenced && svg_local_name_is_non_rendered_container(local_name))
    {
        return None;
    }

    if let Some(geometry) = svg_geometry_element_for_handle(runtime, handle) {
        return svg_geometry::bounding_box_for_transformed_element(&geometry, transform);
    }

    match local_name {
        "text" => None,
        "tspan" => svg_text_bounding_box(runtime, handle, transform),
        "image" => {
            let (width, height) = svg_image_dimensions(runtime, handle);
            let geometry = SvgGeometryElement::Rect {
                x: svg_geometry_length_attribute_for_handle(runtime, handle, "x"),
                y: svg_geometry_length_attribute_for_handle(runtime, handle, "y"),
                width,
                height,
                rx: 0.0,
                ry: 0.0,
            };
            svg_geometry::bounding_box_for_transformed_element(&geometry, transform)
        }
        "foreignObject" => {
            let geometry = SvgGeometryElement::Rect {
                x: svg_geometry_length_attribute_for_handle(runtime, handle, "x"),
                y: svg_geometry_length_attribute_for_handle(runtime, handle, "y"),
                width: svg_geometry_length_attribute_for_handle(runtime, handle, "width"),
                height: svg_geometry_length_attribute_for_handle(runtime, handle, "height"),
                rx: 0.0,
                ry: 0.0,
            };
            svg_geometry::bounding_box_for_transformed_element(&geometry, transform)
        }
        "use" => svg_use_bounding_box(runtime, handle, transform, reference_stack),
        _ => {
            let mut result: Option<SvgGeometryBox> = None;
            for child in runtime.dom_host().child_handles(handle) {
                let Some(child_name) = runtime
                    .dom_host()
                    .node(child)
                    .and_then(|node| node.local_name())
                else {
                    continue;
                };
                let child_transform = transform.multiply(svg_transform_for_handle(runtime, child));
                let child_transform = if child_name == "svg" {
                    child_transform.multiply(SvgMatrixComponents::translate(
                        svg_geometry_length_attribute_for_handle(runtime, child, "x"),
                        svg_geometry_length_attribute_for_handle(runtime, child, "y"),
                    ))
                } else {
                    child_transform
                };
                if let Some(child_box) = svg_bbox_for_handle(
                    runtime,
                    child,
                    child_transform,
                    referenced,
                    reference_stack,
                ) {
                    result = Some(result.map_or(child_box, |current| current.union(child_box)));
                }
            }
            result
        }
    }
}

fn svg_image_dimensions(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) -> (f64, f64) {
    let width =
        svg_geometry_optional_length_attribute_for_handle(runtime, handle, "width").unwrap_or(0.0);
    let height =
        svg_geometry_optional_length_attribute_for_handle(runtime, handle, "height").unwrap_or(0.0);
    let Some((intrinsic_width, intrinsic_height)) = runtime.image_resource_intrinsic_size(handle)
    else {
        return (width, height);
    };
    let intrinsic_width = intrinsic_width as f64;
    let intrinsic_height = intrinsic_height as f64;
    if intrinsic_width <= 0.0 || intrinsic_height <= 0.0 {
        return (width, height);
    }
    match (width.is_sign_negative(), height.is_sign_negative()) {
        (true, false) if height > 0.0 => (height * intrinsic_width / intrinsic_height, height),
        (false, true) if width > 0.0 => (width, width * intrinsic_height / intrinsic_width),
        _ => (width, height),
    }
}

fn svg_text_bounding_box(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    transform: SvgMatrixComponents,
) -> Option<SvgGeometryBox> {
    let text_root = svg_text_root(runtime, handle)?;
    let text = runtime.dom_host().text_content(handle)?;
    let character_count = svg_rendered_text_character_count(&text);
    if character_count == 0 {
        return None;
    }

    let font_size = crate::native_bridge::element::computed_style_property_for_handle(
        runtime,
        handle,
        "font-size",
    );
    let font_size = parse_svg_length_value(font_size.trim())
        .map(|length| length.value)
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(16.0);
    let font_family = crate::native_bridge::element::computed_style_property_for_handle(
        runtime,
        handle,
        "font-family",
    );
    let is_ahem = font_family.split(',').any(|family| {
        family
            .trim_matches([' ', '\'', '"'])
            .eq_ignore_ascii_case("Ahem")
    });
    let glyph_advance = if is_ahem { font_size } else { font_size * 0.6 };

    let explicit_x = svg_geometry_optional_length_attribute_for_handle(runtime, handle, "x");
    let preceding_characters = if handle == text_root || explicit_x.is_some() {
        0
    } else {
        svg_text_characters_before(runtime, text_root, handle).unwrap_or(0)
    };
    let x = explicit_x
        .or_else(|| svg_inherited_text_position(runtime, handle, text_root, "x"))
        .unwrap_or(0.0)
        + svg_geometry_optional_length_attribute_for_handle(runtime, handle, "dx")
            .or_else(|| svg_inherited_text_position(runtime, handle, text_root, "dx"))
            .unwrap_or(0.0)
        + preceding_characters as f64 * glyph_advance;
    let baseline = svg_geometry_optional_length_attribute_for_handle(runtime, handle, "y")
        .or_else(|| svg_inherited_text_position(runtime, handle, text_root, "y"))
        .unwrap_or(0.0)
        + svg_geometry_optional_length_attribute_for_handle(runtime, handle, "dy")
            .or_else(|| svg_inherited_text_position(runtime, handle, text_root, "dy"))
            .unwrap_or(0.0);

    let geometry = SvgGeometryElement::Rect {
        x,
        y: baseline - font_size * 0.8,
        width: character_count as f64 * glyph_advance,
        height: font_size,
        rx: 0.0,
        ry: 0.0,
    };
    svg_geometry::bounding_box_for_transformed_element(&geometry, transform)
}

fn svg_text_root(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) -> Option<crate::document_runtime::DomHandle> {
    let mut current = Some(handle);
    while let Some(candidate) = current {
        let node = runtime.dom_host().node(candidate)?;
        if node.local_name() == Some("text") {
            return Some(candidate);
        }
        current = node.parent_node_id();
    }
    None
}

fn svg_inherited_text_position(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    text_root: crate::document_runtime::DomHandle,
    attribute: &str,
) -> Option<f64> {
    let mut current = runtime.dom_host().node(handle)?.parent_node_id();
    while let Some(candidate) = current {
        if let Some(value) =
            svg_geometry_optional_length_attribute_for_handle(runtime, candidate, attribute)
        {
            return Some(value);
        }
        if candidate == text_root {
            break;
        }
        current = runtime.dom_host().node(candidate)?.parent_node_id();
    }
    None
}

fn svg_text_characters_before(
    runtime: &crate::native_bridge::PageScriptHost,
    root: crate::document_runtime::DomHandle,
    target: crate::document_runtime::DomHandle,
) -> Option<usize> {
    fn visit(
        runtime: &crate::native_bridge::PageScriptHost,
        current: crate::document_runtime::DomHandle,
        target: crate::document_runtime::DomHandle,
        count: &mut usize,
    ) -> bool {
        for child in runtime.dom_host().child_handles(current) {
            if child == target {
                return true;
            }
            let Some(node) = runtime.dom_host().node(child) else {
                continue;
            };
            if let Some(value) = node.data_value()
                && node.is_text()
            {
                *count += svg_rendered_text_character_count(value);
                continue;
            }
            if visit(runtime, child, target, count) {
                return true;
            }
        }
        false
    }

    let mut count = 0;
    visit(runtime, root, target, &mut count).then_some(count)
}

fn svg_rendered_text_character_count(text: &str) -> usize {
    text.split_whitespace()
        .map(|chunk| chunk.chars().count())
        .sum()
}

fn svg_use_bounding_box(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    transform: SvgMatrixComponents,
    reference_stack: &mut Vec<crate::document_runtime::DomHandle>,
) -> Option<SvgGeometryBox> {
    if reference_stack.contains(&handle) {
        return None;
    }
    let href = runtime
        .dom_host()
        .get_attribute(handle, "href")
        .or_else(|| runtime.dom_host().get_attribute(handle, "xlink:href"))?;
    let target = runtime.get_element_by_id(href.trim().strip_prefix('#')?)?;
    reference_stack.push(handle);
    let translated = transform.multiply(SvgMatrixComponents::translate(
        svg_geometry_length_attribute_for_handle(runtime, handle, "x"),
        svg_geometry_length_attribute_for_handle(runtime, handle, "y"),
    ));
    let target_transform = translated.multiply(svg_transform_for_handle(runtime, target));
    let result = svg_bbox_for_handle(runtime, target, target_transform, true, reference_stack);
    reference_stack.pop();
    result
}

fn svg_transform_for_handle(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) -> SvgMatrixComponents {
    runtime
        .dom_host()
        .get_attribute(handle, "transform")
        .as_deref()
        .and_then(svg_geometry::parse_transform_attribute)
        .and_then(|transforms| {
            svg_geometry::consolidate_transform_matrices(
                transforms.into_iter().map(|transform| transform.matrix),
            )
        })
        .unwrap_or_else(SvgMatrixComponents::identity)
}

fn svg_bbox_has_non_rendered_ancestor(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) -> bool {
    let mut current = Some(handle);
    while let Some(candidate) = current {
        let Some(node) = runtime.dom_host().node(candidate) else {
            return true;
        };
        if node
            .local_name()
            .is_some_and(svg_local_name_is_non_rendered_container)
            || svg_element_has_display_none(runtime, candidate)
        {
            return true;
        }
        current = node.parent_node_id();
    }
    false
}

fn svg_element_has_display_none(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) -> bool {
    crate::native_bridge::element::computed_style_property_for_handle(runtime, handle, "display")
        .trim()
        .eq_ignore_ascii_case("none")
}

pub(super) fn svg_geometry_fill_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
) -> svg_geometry::SvgFillRule {
    let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, element)
    else {
        return svg_geometry::SvgFillRule::NonZero;
    };
    let rule = crate::native_bridge::element::computed_style_property_for_handle(
        unsafe { &*runtime_ptr },
        handle,
        "fill-rule",
    );
    if rule.trim().eq_ignore_ascii_case("evenodd") {
        svg_geometry::SvgFillRule::EvenOdd
    } else {
        svg_geometry::SvgFillRule::NonZero
    }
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
    if !attached {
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
            let raw = get_private_value(scope, item, SVG_LENGTH_VALUE_AS_STRING_SLOT)
                .and_then(|value| value.to_string(scope))
                .map(|value| value.to_rust_string_lossy(scope))
                .unwrap_or_default();
            build_svg_length_from_parsed(
                scope,
                &parse_svg_length_dom_value(&raw).unwrap_or_default(),
            )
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
        detach_svg_value_list_items(scope, current);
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

pub(super) fn detach_svg_value_list_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: v8::Local<'s, v8::Array>,
) {
    for index in 0..items.length() {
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

pub(super) fn set_svg_value_list_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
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

pub(super) fn sync_svg_animated_value_list_from_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
    kind: SvgListKind,
) {
    for member in ["baseVal", "animVal"] {
        if let Some(list) = svg_animated_value_list_member(scope, animated, member, kind) {
            set_svg_value_list_owner_attribute(scope, list, owner, attribute);
            sync_svg_value_list_from_owner_attribute(scope, list, kind);
        }
    }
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
    let raw_value = raw.unwrap_or_default();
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
    let current = svg_value_list_items(scope, list, kind);
    let resized = current.length() as usize != values.len();
    let items = if resized {
        v8::Array::new(scope, values.len() as i32)
    } else {
        current
    };
    for (index, value) in values.into_iter().enumerate() {
        let existing = current
            .get_index(scope, index as u32)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok());
        let item = existing.unwrap_or_else(|| value.build(scope));
        value.set(scope, item);
        if resized || existing.is_none() {
            let _ = items.set_index(scope, index as u32, item.into());
            if !resized {
                set_svg_value_list_item_owner_list(scope, item, list);
            }
        }
    }
    if resized {
        set_svg_value_list_items(scope, list, items, kind);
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
                    .map(|value| {
                        SvgValueListItemValue::Length(svg_parsed_length_from_svg_length(value))
                    })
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

enum SvgValueListItemValue {
    Length(SvgParsedLength),
    Number(f64),
    Point([f64; 4]),
    Transform(SvgTransform),
}

impl SvgValueListItemValue {
    fn build<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
        match self {
            Self::Length(value) => build_svg_length_from_parsed(scope, value),
            Self::Number(value) => build_svg_number(scope, *value),
            Self::Point([x, y, _, _]) => build_svg_point_object_with_values(scope, *x, *y),
            Self::Transform(value) => build_svg_transform(scope, *value),
        }
    }

    fn set<'s>(self, scope: &mut v8::PinScope<'s, '_>, item: v8::Local<'s, v8::Object>) {
        match self {
            Self::Length(value) => set_svg_length_parsed_value(scope, item, &value),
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
            .map(|value| SvgValueListItemValue::Length(svg_parsed_length_from_svg_length(value)))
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
    let value = serialize_svg_value_list_items(scope, list, kind);
    let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner)
    else {
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let _ = runtime.set_attribute(scope, runtime_ptr, handle, &attribute, &value);
    set_svg_value_list_synced_attribute_value(scope, list, &value);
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
        SvgListKind::Length => get_private_value(scope, item, SVG_LENGTH_VALUE_AS_STRING_SLOT)
            .and_then(|value| value.to_string(scope))
            .map(|value| value.to_rust_string_lossy(scope)),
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

#[derive(Clone, Debug)]
pub(super) struct SvgParsedAngle {
    value: f64,
    value_in_specified_units: f64,
    unit_type: u32,
    value_as_string: String,
}

impl Default for SvgParsedAngle {
    fn default() -> Self {
        Self {
            value: 0.0,
            value_in_specified_units: 0.0,
            unit_type: SVG_ANGLE_TYPE_UNSPECIFIED,
            value_as_string: "0".to_owned(),
        }
    }
}

#[derive(Clone, Copy)]
struct SvgMarkerAngle {
    degrees: f64,
    unit_type: u32,
}

#[derive(Clone, Copy)]
enum SvgMarkerOrientation {
    Angle(SvgMarkerAngle),
    Auto,
    AutoStartReverse,
}

impl SvgMarkerOrientation {
    fn zero_angle() -> Self {
        Self::Angle(SvgMarkerAngle {
            degrees: 0.0,
            unit_type: SVG_ANGLE_TYPE_UNSPECIFIED,
        })
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "auto" => Some(Self::Auto),
            "auto-start-reverse" => Some(Self::AutoStartReverse),
            angle => {
                let parsed = parse_svg_angle_value(angle)?;
                parsed
                    .value
                    .is_finite()
                    .then_some(Self::Angle(SvgMarkerAngle {
                        degrees: parsed.value,
                        unit_type: parsed.unit_type,
                    }))
            }
        }
    }

    fn angle(self) -> Option<SvgMarkerAngle> {
        match self {
            Self::Angle(angle) => Some(angle),
            Self::Auto | Self::AutoStartReverse => None,
        }
    }

    fn parsed_angle(self) -> SvgParsedAngle {
        self.angle().map_or_else(SvgParsedAngle::default, |angle| {
            // This parser only uses SVGAngle's unknown unit for explicit turns.
            let is_turn = angle.unit_type == SVG_ANGLE_TYPE_UNKNOWN;
            svg_angle_from_specified_value(
                angle.degrees / svg_angle_degrees_per_unit(angle.unit_type, is_turn),
                angle.unit_type,
                is_turn,
            )
        })
    }

    fn orient_type(self) -> u32 {
        match self {
            Self::Angle(_) => SVG_MARKER_ORIENT_ANGLE,
            Self::Auto => SVG_MARKER_ORIENT_AUTO,
            Self::AutoStartReverse => SVG_MARKER_ORIENT_AUTO_START_REVERSE,
        }
    }
}

impl SvgAnimatableValue for SvgMarkerOrientation {
    fn zero_like(&self) -> Self {
        Self::zero_angle()
    }

    fn add(&self, other: &Self) -> Option<Self> {
        let to = other.angle()?;
        Some(Self::Angle(SvgMarkerAngle {
            degrees: self.angle()?.degrees + to.degrees,
            ..to
        }))
    }

    fn scale(&self, factor: f64) -> Self {
        self.angle().map_or(*self, |angle| {
            Self::Angle(SvgMarkerAngle {
                degrees: angle.degrees * factor,
                ..angle
            })
        })
    }

    fn interpolate(&self, other: &Self, progress: f64) -> Option<Self> {
        let from = self.angle()?;
        let to = other.angle()?;
        let degrees = from.degrees * (1.0 - progress) + to.degrees * progress;
        // Interpolation uses degrees. SVGAngle exposes the nearer keyframe's unit.
        let unit = if progress > 0.5 { to } else { from };
        Some(Self::Angle(SvgMarkerAngle { degrees, ..unit }))
    }

    fn distance(&self, other: &Self) -> Option<f64> {
        Some((other.angle()?.degrees - self.angle()?.degrees).abs())
    }
}

fn sample_svg_marker_orient<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> Option<SvgMarkerOrientation> {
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
                .and_then(SvgMarkerOrientation::parse)
                .unwrap_or_else(SvgMarkerOrientation::zero_angle)
        },
        SvgMarkerOrientation::parse,
        |value| {
            value
                .angle()
                .is_none_or(|angle| angle.degrees.is_finite())
                .then_some(value)
        },
    )
}

pub(super) fn parse_svg_orient_angle_value(raw: &str) -> Option<SvgParsedAngle> {
    if matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "auto" | "auto-start-reverse"
    ) {
        return Some(SvgParsedAngle::default());
    }
    parse_svg_angle_value(raw)
}

pub(super) fn parse_svg_angle_value(raw: &str) -> Option<SvgParsedAngle> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let lowercase = raw.to_ascii_lowercase();
    let (number_raw, unit_type, degrees_per_unit) = if lowercase.ends_with("deg") {
        (&raw[..raw.len() - 3], SVG_ANGLE_TYPE_DEG, 1.0)
    } else if lowercase.ends_with("grad") {
        (&raw[..raw.len() - 4], SVG_ANGLE_TYPE_GRAD, 0.9)
    } else if lowercase.ends_with("rad") {
        (
            &raw[..raw.len() - 3],
            SVG_ANGLE_TYPE_RAD,
            180.0 / std::f64::consts::PI,
        )
    } else if lowercase.ends_with("turn") {
        (&raw[..raw.len() - 4], SVG_ANGLE_TYPE_UNKNOWN, 360.0)
    } else {
        (raw, SVG_ANGLE_TYPE_UNSPECIFIED, 1.0)
    };
    let value_in_specified_units = moli_css_parse::parse_number(number_raw.trim())?;
    Some(SvgParsedAngle {
        value: value_in_specified_units * degrees_per_unit,
        value_in_specified_units,
        unit_type,
        value_as_string: raw.to_owned(),
    })
}

pub(super) fn svg_angle_number_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
) -> Option<f64> {
    get_private_value(scope, object, slot)?.number_value(scope)
}

pub(super) fn svg_angle_string_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
) -> Option<String> {
    get_private_value(scope, object, slot)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
}

pub(super) fn svg_angle_is_read_only<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> bool {
    get_private_value(scope, object, SVG_ANGLE_READ_ONLY_SLOT).is_some_and(|value| value.is_true())
}

pub(super) fn set_svg_angle_parsed_value(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    parsed: &SvgParsedAngle,
) {
    set_private_value(
        scope,
        object,
        SVG_ANGLE_UNIT_TYPE_SLOT,
        v8::Integer::new_from_unsigned(scope, parsed.unit_type).into(),
    );
    set_private_value(
        scope,
        object,
        SVG_ANGLE_VALUE_SLOT,
        v8::Number::new(scope, parsed.value).into(),
    );
    set_private_value(
        scope,
        object,
        SVG_ANGLE_VALUE_IN_SPECIFIED_UNITS_SLOT,
        v8::Number::new(scope, parsed.value_in_specified_units).into(),
    );
    set_private_value(
        scope,
        object,
        SVG_ANGLE_VALUE_AS_STRING_SLOT,
        v8_string(scope, &parsed.value_as_string)
            .unwrap_or_else(|| v8str(scope, "0"))
            .into(),
    );
}

fn svg_angle_current_unit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> (u32, bool) {
    let unit_type = svg_angle_number_slot(scope, object, SVG_ANGLE_UNIT_TYPE_SLOT)
        .unwrap_or(SVG_ANGLE_TYPE_UNSPECIFIED as f64) as u32;
    let is_turn = unit_type == SVG_ANGLE_TYPE_UNKNOWN
        && svg_angle_string_slot(scope, object, SVG_ANGLE_VALUE_AS_STRING_SLOT)
            .is_some_and(|value| value.trim().to_ascii_lowercase().ends_with("turn"));
    (unit_type, is_turn)
}

fn svg_angle_degrees_per_unit(unit_type: u32, is_turn: bool) -> f64 {
    match unit_type {
        SVG_ANGLE_TYPE_RAD => 180.0 / std::f64::consts::PI,
        SVG_ANGLE_TYPE_GRAD => 0.9,
        SVG_ANGLE_TYPE_UNKNOWN if is_turn => 360.0,
        _ => 1.0,
    }
}

fn svg_angle_unit_suffix(unit_type: u32, is_turn: bool) -> &'static str {
    match unit_type {
        SVG_ANGLE_TYPE_DEG => "deg",
        SVG_ANGLE_TYPE_RAD => "rad",
        SVG_ANGLE_TYPE_GRAD => "grad",
        SVG_ANGLE_TYPE_UNKNOWN if is_turn => "turn",
        _ => "",
    }
}

fn svg_angle_from_specified_value(
    value_in_specified_units: f64,
    unit_type: u32,
    is_turn: bool,
) -> SvgParsedAngle {
    SvgParsedAngle {
        value: value_in_specified_units * svg_angle_degrees_per_unit(unit_type, is_turn),
        value_in_specified_units,
        unit_type,
        value_as_string: format!(
            "{}{}",
            svg_geometry::serialize_number(value_in_specified_units),
            svg_angle_unit_suffix(unit_type, is_turn)
        ),
    }
}

pub(super) fn set_svg_angle_value_degrees<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    value: f64,
) {
    let (unit_type, is_turn) = svg_angle_current_unit(scope, object);
    let specified = value / svg_angle_degrees_per_unit(unit_type, is_turn);
    let parsed = svg_angle_from_specified_value(specified, unit_type, is_turn);
    set_svg_angle_parsed_value(scope, object, &parsed);
}

pub(super) fn set_svg_angle_value_in_specified_units<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    value: f64,
) {
    let (unit_type, is_turn) = svg_angle_current_unit(scope, object);
    let parsed = svg_angle_from_specified_value(value, unit_type, is_turn);
    set_svg_angle_parsed_value(scope, object, &parsed);
}

pub(super) fn set_svg_angle_new_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    unit_type: u32,
    value: f64,
) -> bool {
    if !(SVG_ANGLE_TYPE_UNSPECIFIED..=SVG_ANGLE_TYPE_GRAD).contains(&unit_type) {
        return false;
    }
    let parsed = svg_angle_from_specified_value(value, unit_type, false);
    set_svg_angle_parsed_value(scope, object, &parsed);
    true
}

pub(super) fn convert_svg_angle_to_unit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    unit_type: u32,
) -> bool {
    if !(SVG_ANGLE_TYPE_UNSPECIFIED..=SVG_ANGLE_TYPE_GRAD).contains(&unit_type) {
        return false;
    }
    let value = svg_angle_number_slot(scope, object, SVG_ANGLE_VALUE_SLOT).unwrap_or(0.0);
    let specified = value / svg_angle_degrees_per_unit(unit_type, false);
    let parsed = svg_angle_from_specified_value(specified, unit_type, false);
    set_svg_angle_parsed_value(scope, object, &parsed);
    true
}

pub(super) fn set_svg_angle_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    angle: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
) {
    set_private_value(scope, angle, SVG_ANGLE_OWNER_ELEMENT_SLOT, owner.into());
    set_private_value(
        scope,
        angle,
        SVG_ANGLE_OWNER_ATTRIBUTE_SLOT,
        v8_string(scope, attribute)
            .unwrap_or_else(|| v8str(scope, ""))
            .into(),
    );
}

pub(super) fn sync_svg_angle_from_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    angle: v8::Local<'s, v8::Object>,
) {
    let Some(owner) = get_private_value(scope, angle, SVG_ANGLE_OWNER_ELEMENT_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let Some(attribute) = svg_angle_string_slot(scope, angle, SVG_ANGLE_OWNER_ATTRIBUTE_SLOT)
        .filter(|value| !value.is_empty())
    else {
        return;
    };
    if attribute == "orient"
        && svg_angle_is_read_only(scope, angle)
        && let Some(value) = sample_svg_marker_orient(scope, owner)
    {
        set_svg_angle_parsed_value(scope, angle, &value.parsed_angle());
        return;
    }
    let parsed = svg_owner_attribute_value(scope, owner, &attribute)
        .as_deref()
        .and_then(parse_svg_orient_angle_value)
        .unwrap_or_default();
    set_svg_angle_parsed_value(scope, angle, &parsed);
}

pub(super) fn sync_svg_animated_angle_from_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
) {
    let parsed = svg_owner_attribute_value(scope, owner, attribute)
        .as_deref()
        .and_then(parse_svg_orient_angle_value)
        .unwrap_or_default();
    if let Some(base_val) = get_private_value(scope, animated, SVG_ANIMATED_ANGLE_BASE_VAL_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        set_svg_angle_parsed_value(scope, base_val, &parsed);
        set_svg_angle_owner_attribute(scope, base_val, owner, attribute);
    }
    if let Some(anim_val) = get_private_value(scope, animated, SVG_ANIMATED_ANGLE_ANIM_VAL_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        set_svg_angle_parsed_value(scope, anim_val, &parsed);
        set_svg_angle_owner_attribute(scope, anim_val, owner, attribute);
    }
}

pub(super) fn reflect_svg_angle_to_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    angle: v8::Local<'s, v8::Object>,
) {
    let Some(owner) = get_private_value(scope, angle, SVG_ANGLE_OWNER_ELEMENT_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let Some(attribute) = svg_angle_string_slot(scope, angle, SVG_ANGLE_OWNER_ATTRIBUTE_SLOT)
        .filter(|value| !value.is_empty())
    else {
        return;
    };
    let Some(value) = svg_angle_string_slot(scope, angle, SVG_ANGLE_VALUE_AS_STRING_SLOT) else {
        return;
    };
    let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner)
    else {
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let _ = runtime.set_attribute(scope, runtime_ptr, handle, &attribute, &value);
}

pub(super) struct SvgParsedLength {
    value: f64,
    unit_type: u32,
    unit: SvgLengthUnit,
    raw: Option<String>,
}

impl SvgParsedLength {
    fn serialize(&self) -> Cow<'_, str> {
        match &self.raw {
            Some(raw) => Cow::Borrowed(raw),
            None => Cow::Owned(SvgLength::new(self.value, self.unit).serialize()),
        }
    }
}

impl Default for SvgParsedLength {
    fn default() -> Self {
        Self {
            value: 0.0,
            unit_type: SVG_LENGTH_TYPE_NUMBER,
            unit: SvgLengthUnit::Number,
            raw: None,
        }
    }
}

pub(super) fn svg_length_number_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
) -> Option<f64> {
    let value = get_private_value(scope, object, slot)?;
    value.number_value(scope)
}

pub(super) fn set_svg_length_numeric_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    value: f32,
    unit_type: u32,
) {
    let unit = svg_length_unit_from_type(unit_type);
    let value_as_string = format!("{value}{}", unit.suffix());
    set_svg_length_parsed_value(
        scope,
        object,
        &SvgParsedLength {
            value: f64::from(value),
            unit_type,
            unit,
            raw: None,
        },
    );
    set_svg_length_value_string(scope, object, &value_as_string);
}

pub(super) fn set_svg_length_parsed_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    parsed: &SvgParsedLength,
) {
    set_private_value(
        scope,
        object,
        SVG_LENGTH_UNIT_TYPE_SLOT,
        v8::Number::new(scope, parsed.unit_type as f64).into(),
    );
    set_private_value(
        scope,
        object,
        SVG_LENGTH_UNIT_SUFFIX_SLOT,
        v8_string(scope, parsed.unit.suffix())
            .unwrap_or_else(|| v8str(scope, ""))
            .into(),
    );
    set_private_value(
        scope,
        object,
        SVG_LENGTH_VALUE_IN_SPECIFIED_UNITS_SLOT,
        v8::Number::new(scope, parsed.value).into(),
    );
    let value = if let Some(raw) = &parsed.raw {
        resolve_svg_length_math_for_object(scope, object, raw).unwrap_or(0.0)
    } else {
        resolve_svg_length_user_value_for_unit(scope, object, parsed.value, parsed.unit)
            .or_else(|| resolve_svg_length_without_context(parsed.value, parsed.unit))
            .unwrap_or(parsed.value)
    };
    set_svg_length_value(scope, object, value, &parsed.serialize());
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
    set_svg_length_specified_value(scope, object, specified_value, value, unit);
}

pub(super) fn set_svg_length_value_in_specified_units<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    specified_value: f32,
) {
    let unit = svg_length_unit_slot(scope, object);
    let specified = f64::from(specified_value);
    let value = resolve_svg_length_user_value_for_unit(scope, object, specified, unit)
        .or_else(|| resolve_svg_length_without_context(specified, unit))
        .unwrap_or(specified);
    set_svg_length_specified_value(scope, object, specified, value, unit);
}

fn set_svg_length_specified_value(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    specified_value: f64,
    value: f64,
    unit: SvgLengthUnit,
) {
    set_private_value(
        scope,
        object,
        SVG_LENGTH_UNIT_TYPE_SLOT,
        v8::Number::new(scope, f64::from(svg_length_unit_type(unit))).into(),
    );
    set_private_value(
        scope,
        object,
        SVG_LENGTH_VALUE_IN_SPECIFIED_UNITS_SLOT,
        v8::Number::new(scope, specified_value).into(),
    );
    // Float conversion belongs at the WebIDL boundary. A finite float can
    // require a wider specified value after changing units; narrowing it here
    // would serialize infinity or discard a nonzero subnormal result.
    let float_value = specified_value as f32;
    let value_as_string =
        if float_value.is_finite() && (float_value != 0.0 || specified_value == 0.0) {
            format!("{float_value}{}", unit.suffix())
        } else {
            SvgLength::new(specified_value, unit).serialize()
        };
    set_svg_length_value(scope, object, value, &value_as_string);
}

pub(super) fn set_svg_length_value(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    value: f64,
    value_as_string: &str,
) {
    set_private_value(
        scope,
        object,
        SVG_LENGTH_VALUE_SLOT,
        v8::Number::new(scope, value).into(),
    );
    set_svg_length_value_string(scope, object, value_as_string);
}

pub(super) fn set_svg_length_value_string(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    value_as_string: &str,
) {
    set_private_value(
        scope,
        object,
        SVG_LENGTH_VALUE_AS_STRING_SLOT,
        v8_string(scope, value_as_string)
            .unwrap_or_else(|| v8str(scope, "0"))
            .into(),
    );
}

pub(super) fn sync_svg_animated_length_from_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
    initial_value: &str,
) {
    let parsed = svg_animated_length_attribute_value(scope, owner, attribute, initial_value);
    if let Some(base_val) = get_private_value(scope, animated, SVG_ANIMATED_LENGTH_BASE_VAL_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        set_svg_length_parsed_value(scope, base_val, &parsed);
        set_svg_length_owner_attribute(scope, base_val, owner, attribute);
    }
    if let Some(anim_val) = get_private_value(scope, animated, SVG_ANIMATED_LENGTH_ANIM_VAL_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        set_svg_length_parsed_value(scope, anim_val, &parsed);
    }
}

pub(super) fn sync_svg_length_from_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    length: v8::Local<'s, v8::Object>,
) {
    sync_svg_value_list_item_from_owner_list(scope, length, SvgListKind::Length);
    // Only an individual animated attribute has a default.
    let Some(initial) = get_private_value(scope, length, SVG_LENGTH_INITIAL_VALUE_SLOT)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
    else {
        return;
    };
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
    let mut parsed = svg_animated_length_attribute_value(scope, owner, &attribute, &initial);
    if get_private_value(scope, length, SVG_LENGTH_READ_ONLY_SLOT)
        .is_some_and(|value| value.boolean_value(scope))
        && let Ok((runtime_ptr, handle)) =
            crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner)
    {
        let runtime = unsafe { &*runtime_ptr };
        if let Some(value) = sampled_svg_length_for_handle(runtime, handle, &attribute, |parse| {
            match parsed.raw.as_deref() {
                Some(raw) => parse(raw),
                None => Some(SvgLength::new(parsed.value, parsed.unit)),
            }
        }) {
            parsed = svg_parsed_length_from_svg_length(value);
        }
    }
    set_svg_length_parsed_value(scope, length, &parsed);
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

fn svg_animated_length_attribute_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
    initial_value: &str,
) -> SvgParsedLength {
    svg_owner_attribute_value(scope, owner, attribute)
        .as_deref()
        .and_then(parse_svg_length_dom_value)
        .or_else(|| parse_svg_length_value(initial_value))
        .unwrap_or_default()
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
    // Keep float round trips, including integral values outside the i64 range.
    let serialized = values
        .map(|value| {
            if value == 0.0 {
                "0".to_owned()
            } else {
                (value as f32).to_string()
            }
        })
        .join(" ");
    set_svg_owner_attribute_value(scope, owner, "viewBox", &serialized);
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
    svg_owner_attribute_value(scope, owner, "viewBox")
        .as_deref()
        .and_then(parse_svg_view_box_value)
        .unwrap_or([0.0; 4])
}

fn parse_svg_view_box_value(raw: &str) -> Option<[f64; 4]> {
    valid_svg_view_box(parse_svg_view_box_components(raw)?)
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
    let (Some(align), Some(meet_or_slice)) = (
        serialize_svg_preserve_aspect_ratio_align(align),
        serialize_svg_meet_or_slice(meet_or_slice),
    ) else {
        return;
    };
    let serialized = format!("{align} {meet_or_slice}");
    set_svg_owner_attribute_value(scope, owner, "preserveAspectRatio", &serialized);
    if let Some(animated) = get_private_value(scope, owner, SVG_FIT_PRESERVE_ASPECT_RATIO_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        sync_svg_animated_preserve_aspect_ratio_from_owner_attribute(scope, animated, owner);
    }
}

fn svg_preserve_aspect_ratio_attribute_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> [u32; 2] {
    svg_owner_attribute_value(scope, owner, "preserveAspectRatio")
        .as_deref()
        .and_then(parse_svg_preserve_aspect_ratio_value)
        .unwrap_or([
            SVG_PRESERVE_ASPECT_RATIO_X_MID_Y_MID,
            SVG_MEET_OR_SLICE_MEET,
        ])
}

fn parse_svg_preserve_aspect_ratio_value(raw: &str) -> Option<[u32; 2]> {
    let mut tokens = raw.split_ascii_whitespace();
    let mut align = tokens.next()?;
    if align == "defer" {
        align = tokens.next()?;
    }
    let align = parse_svg_preserve_aspect_ratio_align(align)?;
    let meet_or_slice = match tokens.next() {
        None | Some("meet") => SVG_MEET_OR_SLICE_MEET,
        Some("slice") => SVG_MEET_OR_SLICE_SLICE,
        Some(_) => return None,
    };
    tokens.next().is_none().then_some([align, meet_or_slice])
}

fn parse_svg_preserve_aspect_ratio_align(value: &str) -> Option<u32> {
    match value {
        "none" => Some(SVG_PRESERVE_ASPECT_RATIO_NONE),
        "xMinYMin" => Some(SVG_PRESERVE_ASPECT_RATIO_X_MIN_Y_MIN),
        "xMidYMin" => Some(SVG_PRESERVE_ASPECT_RATIO_X_MID_Y_MIN),
        "xMaxYMin" => Some(SVG_PRESERVE_ASPECT_RATIO_X_MAX_Y_MIN),
        "xMinYMid" => Some(SVG_PRESERVE_ASPECT_RATIO_X_MIN_Y_MID),
        "xMidYMid" => Some(SVG_PRESERVE_ASPECT_RATIO_X_MID_Y_MID),
        "xMaxYMid" => Some(SVG_PRESERVE_ASPECT_RATIO_X_MAX_Y_MID),
        "xMinYMax" => Some(SVG_PRESERVE_ASPECT_RATIO_X_MIN_Y_MAX),
        "xMidYMax" => Some(SVG_PRESERVE_ASPECT_RATIO_X_MID_Y_MAX),
        "xMaxYMax" => Some(SVG_PRESERVE_ASPECT_RATIO_X_MAX_Y_MAX),
        _ => None,
    }
}

fn serialize_svg_preserve_aspect_ratio_align(value: u32) -> Option<&'static str> {
    match value {
        SVG_PRESERVE_ASPECT_RATIO_NONE => Some("none"),
        SVG_PRESERVE_ASPECT_RATIO_X_MIN_Y_MIN => Some("xMinYMin"),
        SVG_PRESERVE_ASPECT_RATIO_X_MID_Y_MIN => Some("xMidYMin"),
        SVG_PRESERVE_ASPECT_RATIO_X_MAX_Y_MIN => Some("xMaxYMin"),
        SVG_PRESERVE_ASPECT_RATIO_X_MIN_Y_MID => Some("xMinYMid"),
        SVG_PRESERVE_ASPECT_RATIO_X_MID_Y_MID => Some("xMidYMid"),
        SVG_PRESERVE_ASPECT_RATIO_X_MAX_Y_MID => Some("xMaxYMid"),
        SVG_PRESERVE_ASPECT_RATIO_X_MIN_Y_MAX => Some("xMinYMax"),
        SVG_PRESERVE_ASPECT_RATIO_X_MID_Y_MAX => Some("xMidYMax"),
        SVG_PRESERVE_ASPECT_RATIO_X_MAX_Y_MAX => Some("xMaxYMax"),
        _ => None,
    }
}

fn serialize_svg_meet_or_slice(value: u32) -> Option<&'static str> {
    match value {
        SVG_MEET_OR_SLICE_MEET => Some("meet"),
        SVG_MEET_OR_SLICE_SLICE => Some("slice"),
        _ => None,
    }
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

pub(super) fn set_svg_animated_number_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
) {
    set_private_value(
        scope,
        animated,
        SVG_ANIMATED_NUMBER_OWNER_ELEMENT_SLOT,
        owner.into(),
    );
    set_private_value(
        scope,
        animated,
        SVG_ANIMATED_NUMBER_OWNER_ATTRIBUTE_SLOT,
        v8_string(scope, attribute)
            .unwrap_or_else(|| v8str(scope, ""))
            .into(),
    );
}

pub(super) fn sync_svg_animated_number_from_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
    attribute: &str,
) {
    set_svg_animated_number_owner_attribute(scope, animated, owner, attribute);
    let value = svg_owner_attribute_value(scope, owner, attribute)
        .as_deref()
        .and_then(parse_svg_float_value)
        .unwrap_or(0.0);
    set_svg_animated_number_values(scope, animated, value);
}

pub(super) fn sync_svg_animated_number_from_stored_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
) {
    if svg_animated_number_property_for_object(scope, animated).is_some() {
        sync_svg_animated_number_from_property(scope, animated);
        return;
    }
    let Some(owner) = get_private_value(scope, animated, SVG_ANIMATED_NUMBER_OWNER_ELEMENT_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let Some(attribute) =
        get_private_value(scope, animated, SVG_ANIMATED_NUMBER_OWNER_ATTRIBUTE_SLOT)
            .and_then(|value| value.to_string(scope))
            .map(|value| value.to_rust_string_lossy(scope))
            .filter(|value| !value.is_empty())
    else {
        return;
    };
    sync_svg_animated_number_from_owner_attribute(scope, animated, owner, &attribute);
}

pub(super) fn sync_svg_animated_number_from_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
) {
    let Some(property) = svg_animated_number_property_for_object(scope, animated) else {
        return;
    };
    let Some(owner) = get_private_value(scope, animated, SVG_ANIMATED_NUMBER_OWNER_ELEMENT_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let value = svg_owner_attribute_value(scope, owner, property.attribute)
        .as_deref()
        .and_then(|raw| parse_svg_animated_number(property, raw))
        .unwrap_or(property.initial_value);
    set_svg_animated_number_values(scope, animated, value);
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
    let attribute = get_private_value(scope, animated, SVG_ANIMATED_NUMBER_OWNER_ATTRIBUTE_SLOT)?
        .to_rust_string_lossy(scope);
    let [value] = runtime.sampled_svg_numbers(
        handle,
        &attribute,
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

pub(super) fn set_svg_animated_number_values(
    scope: &mut v8::PinScope<'_, '_>,
    animated: v8::Local<'_, v8::Object>,
    value: f64,
) {
    let value = v8::Number::new(scope, value);
    set_private_value(
        scope,
        animated,
        SVG_ANIMATED_NUMBER_BASE_VAL_SLOT,
        value.into(),
    );
    set_private_value(
        scope,
        animated,
        SVG_ANIMATED_NUMBER_ANIM_VAL_SLOT,
        value.into(),
    );
}

pub(super) fn reflect_svg_animated_number_to_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
) {
    if svg_animated_number_property_for_object(scope, animated).is_some() {
        reflect_svg_animated_number_property_to_owner_attribute(scope, animated);
        return;
    }
    let Some(owner) = get_private_value(scope, animated, SVG_ANIMATED_NUMBER_OWNER_ELEMENT_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let Some(attribute) =
        get_private_value(scope, animated, SVG_ANIMATED_NUMBER_OWNER_ATTRIBUTE_SLOT)
            .and_then(|value| value.to_string(scope))
            .map(|value| value.to_rust_string_lossy(scope))
            .filter(|value| !value.is_empty())
    else {
        return;
    };
    let value = svg_number_slot(scope, animated, SVG_ANIMATED_NUMBER_BASE_VAL_SLOT).unwrap_or(0.0);
    let value = svg_geometry::serialize_number(value);
    let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner)
    else {
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let _ = runtime.set_attribute(scope, runtime_ptr, handle, &attribute, &value);
}

pub(super) fn reflect_svg_animated_number_property_to_owner_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animated: v8::Local<'s, v8::Object>,
) {
    let Some(property) = svg_animated_number_property_for_object(scope, animated) else {
        return;
    };
    let Some(owner) = get_private_value(scope, animated, SVG_ANIMATED_NUMBER_OWNER_ELEMENT_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let value = svg_number_slot(scope, animated, SVG_ANIMATED_NUMBER_BASE_VAL_SLOT)
        .unwrap_or(property.initial_value);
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
        SvgAnimatedNumberComponent::Scalar => parse_svg_number_value(value),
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
    rounded_svg_float_value(parse_svg_number_value(value)?)
}

fn parse_svg_number_pair(value: &str) -> Option<(f64, f64)> {
    let values = svg_geometry::parse_number_list(value)?;
    match values.as_slice() {
        [first] => {
            let first = rounded_svg_float_value(*first)?;
            Some((first, first))
        }
        [first, second] => Some((
            rounded_svg_float_value(*first)?,
            rounded_svg_float_value(*second)?,
        )),
        _ => None,
    }
}

fn parse_svg_number_or_percentage(value: &str) -> Option<f64> {
    let value = value.trim();
    match value.strip_suffix('%') {
        Some(percentage) => parse_svg_number_value(percentage).map(|value| value / 100.0),
        None => parse_svg_number_value(value),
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
    let Some(value) = get_private_value(scope, length, SVG_LENGTH_VALUE_AS_STRING_SLOT)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
    else {
        return;
    };
    let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner)
    else {
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let _ = runtime.set_attribute(scope, runtime_ptr, handle, &attribute, &value);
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
    let value = runtime.dom_host().get_attribute_ns(handle, None, attribute);
    if value.is_some() {
        return value;
    }
    runtime.dom_host().get_attribute_ns(
        handle,
        Some(crate::native_bridge::document::XLINK_NS),
        attribute,
    )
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
                dom.get_attribute_utf16_units(handle, name)
            }
        })
        .unwrap_or_default();
    crate::util::v8_string_from_utf16_units(scope, &units).unwrap_or_else(|| v8str(scope, ""))
}

fn set_svg_owner_attribute_value<'s>(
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

fn parse_svg_length_value(raw: &str) -> Option<SvgParsedLength> {
    svg_geometry::parse_length(raw).map(svg_parsed_length_from_svg_length)
}

pub(super) fn parse_svg_length_dom_value(raw: &str) -> Option<SvgParsedLength> {
    let parsed = parse_svg_length_value(raw);
    if parsed.is_some() || !raw.contains('(') {
        return parsed;
    }

    // Preserve contextual values until they are read on an SVG element.
    let mut declarations = moli_css_parse::CssDeclarationBlock::default();
    declarations.set_property("width", raw, false);
    let specified = if declarations.property_has_unparsed_value("width") {
        raw.to_owned()
    } else if moli_css_parse::starts_with_supported_math_function(raw) {
        if let Some(serialized) = declarations.property_value("width") {
            if moli_css_parse::starts_with_supported_math_function(&serialized) {
                serialized
            } else {
                raw.trim().to_owned()
            }
        } else {
            let number = moli_css_parse::resolve_css_number(raw, None)?;
            format!("calc({})", svg_geometry::serialize_number(number))
        }
    } else {
        return None;
    };
    Some(SvgParsedLength {
        value: 0.0,
        unit_type: SVG_LENGTH_TYPE_UNKNOWN,
        unit: SvgLengthUnit::Number,
        raw: Some(specified),
    })
}

pub(super) fn svg_parsed_length_from_svg_length(length: SvgLength) -> SvgParsedLength {
    SvgParsedLength {
        value: length.value,
        unit_type: svg_length_unit_type(length.unit),
        unit: length.unit,
        raw: None,
    }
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

pub(super) fn parse_svg_number_value(raw: &str) -> Option<f64> {
    svg_geometry::parse_number(raw)
}

pub(super) fn svg_length_unit_from_type(unit_type: u32) -> SvgLengthUnit {
    match unit_type {
        SVG_LENGTH_TYPE_PERCENTAGE => SvgLengthUnit::Percentage,
        SVG_LENGTH_TYPE_EMS => SvgLengthUnit::Ems,
        SVG_LENGTH_TYPE_EXS => SvgLengthUnit::Exs,
        SVG_LENGTH_TYPE_PX => SvgLengthUnit::Px,
        SVG_LENGTH_TYPE_CM => SvgLengthUnit::Cm,
        SVG_LENGTH_TYPE_MM => SvgLengthUnit::Mm,
        SVG_LENGTH_TYPE_IN => SvgLengthUnit::In,
        SVG_LENGTH_TYPE_PT => SvgLengthUnit::Pt,
        SVG_LENGTH_TYPE_PC => SvgLengthUnit::Pc,
        _ => SvgLengthUnit::Number,
    }
}

fn svg_length_unit_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> SvgLengthUnit {
    get_private_value(scope, object, SVG_LENGTH_UNIT_SUFFIX_SLOT)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
        .and_then(|suffix| svg_geometry::parse_length(&format!("1{suffix}")))
        .map(|length| length.unit)
        .unwrap_or(SvgLengthUnit::Number)
}

pub(super) fn svg_length_value_in_user_units<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> f64 {
    let specified_value =
        svg_length_number_slot(scope, object, SVG_LENGTH_VALUE_IN_SPECIFIED_UNITS_SLOT)
            .unwrap_or(0.0);
    let unit = svg_length_unit_slot(scope, object);
    if resolve_svg_absolute_length(1.0, unit).is_some() {
        return svg_length_number_slot(scope, object, SVG_LENGTH_VALUE_SLOT)
            .unwrap_or(specified_value);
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
        .or_else(|| svg_length_number_slot(scope, object, SVG_LENGTH_VALUE_SLOT))
        .unwrap_or(specified_value)
}

pub(super) fn convert_svg_length_to_unit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    unit_type: u32,
) -> bool {
    // A contextual expression can be converted once its value is resolvable.
    if svg_length_number_slot(scope, object, SVG_LENGTH_UNIT_TYPE_SLOT)
        == Some(f64::from(SVG_LENGTH_TYPE_UNKNOWN))
        && svg_length_unit_slot(scope, object) == SvgLengthUnit::Number
    {
        let value = get_private_value(scope, object, SVG_LENGTH_VALUE_AS_STRING_SLOT)
            .and_then(|value| value.to_string(scope))
            .map(|value| value.to_rust_string_lossy(scope))
            .and_then(|raw| resolve_svg_length_math_for_object(scope, object, &raw));
        if value.is_none() {
            return false;
        }
    }
    let unit = svg_length_unit_from_type(unit_type);
    let value = svg_length_value_in_user_units(scope, object);
    let Some(factor) = svg_length_unit_factor(scope, object, unit).filter(|factor| *factor != 0.0)
    else {
        return false;
    };
    set_private_value(
        scope,
        object,
        SVG_LENGTH_UNIT_SUFFIX_SLOT,
        v8_string(scope, unit.suffix())
            .unwrap_or_else(|| v8str(scope, ""))
            .into(),
    );
    set_svg_length_specified_value(scope, object, value / factor, value, unit);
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
    if let Some(value) = resolve_svg_absolute_length(value, unit) {
        return Some(value);
    }
    if matches!(unit, SvgLengthUnit::Ems | SvgLengthUnit::Exs) {
        // SVGLength without an associated element uses the initial font size,
        // independently of the element on which createSVGLength was called.
        let context = moli_css_parse::CssNumericContext {
            font_size_px: Some(crate::style_engine::initial_font_size_px()),
            ..Default::default()
        };
        return resolve_svg_length_in_context(value, unit, 100.0, context);
    }
    matches!(unit, SvgLengthUnit::Percentage).then_some(value)
}

fn resolve_svg_length_user_value_for_unit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    value: f64,
    unit: SvgLengthUnit,
) -> Option<f64> {
    if let Some(value) = resolve_svg_absolute_length(value, unit) {
        return Some(value);
    }
    let owner = svg_length_owner_element(scope, object)?;
    let attribute = svg_length_owner_attribute(scope, object).unwrap_or_default();
    let (runtime_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, owner).ok()?;
    let runtime = unsafe { &*runtime_ptr };
    resolve_svg_length_for_handle(runtime, handle, &attribute, value, unit)
}

fn resolve_svg_length_for_handle(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    attribute: &str,
    value: f64,
    unit: SvgLengthUnit,
) -> Option<f64> {
    if let Some(value) = resolve_svg_absolute_length(value, unit) {
        return Some(value);
    }
    let connected = runtime.dom_host().is_connected_to_document(handle);
    let basis = if connected {
        svg_length_percentage_basis(runtime, handle, attribute)
    } else {
        100.0
    };
    let context = if matches!(unit, SvgLengthUnit::Percentage) {
        moli_css_parse::CssNumericContext::default()
    } else {
        svg_length_numeric_context(runtime, handle, unit, connected)
    };
    resolve_svg_length_in_context(value, unit, basis, context)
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
    use moli_css_parse::{CssNumericKind, UnitlessLength, resolve_css_numeric};

    if !moli_css_parse::starts_with_supported_math_function(raw)
        || !runtime.dom_host().is_connected_to_document(handle)
    {
        return None;
    }
    let basis = svg_length_percentage_basis(runtime, handle, attribute);
    let context = svg_length_numeric_context(runtime, handle, SvgLengthUnit::Number, true);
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

fn resolve_svg_length_in_context(
    value: f64,
    unit: SvgLengthUnit,
    basis: f64,
    context: moli_css_parse::CssNumericContext,
) -> Option<f64> {
    if let Some(value) = resolve_svg_absolute_length(value, unit) {
        return Some(value);
    }
    match unit {
        SvgLengthUnit::Percentage => Some(value * basis / 100.0),
        SvgLengthUnit::Ems => context.font_size_px.map(|basis| value * basis),
        SvgLengthUnit::Exs | SvgLengthUnit::Ch => {
            context.font_size_px.map(|basis| value * basis * 0.5)
        }
        SvgLengthUnit::Rem => context.root_font_size_px.map(|basis| value * basis),
        SvgLengthUnit::Lh | SvgLengthUnit::Rlh => context.line_height_px.map(|basis| value * basis),
        SvgLengthUnit::Cap => context.font_size_px.map(|basis| value * basis * 0.7),
        SvgLengthUnit::Ic => context.font_size_px.map(|basis| value * basis),
        SvgLengthUnit::Vw => context.viewport_width_px.map(|basis| value * basis / 100.0),
        SvgLengthUnit::Vh => context
            .viewport_height_px
            .map(|basis| value * basis / 100.0),
        SvgLengthUnit::Vmin => {
            Some(value * context.viewport_width_px?.min(context.viewport_height_px?) / 100.0)
        }
        SvgLengthUnit::Vmax => {
            Some(value * context.viewport_width_px?.max(context.viewport_height_px?) / 100.0)
        }
        SvgLengthUnit::Number
        | SvgLengthUnit::Px
        | SvgLengthUnit::Cm
        | SvgLengthUnit::Mm
        | SvgLengthUnit::Q
        | SvgLengthUnit::In
        | SvgLengthUnit::Pt
        | SvgLengthUnit::Pc => unreachable!("absolute SVG length handled above"),
    }
}

fn resolve_svg_absolute_length(value: f64, unit: SvgLengthUnit) -> Option<f64> {
    let pixels = match unit {
        SvgLengthUnit::Number | SvgLengthUnit::Px => value,
        SvgLengthUnit::Cm => value * 96.0 / 2.54,
        SvgLengthUnit::Mm => value * 96.0 / 25.4,
        SvgLengthUnit::Q => value * 96.0 / 101.6,
        SvgLengthUnit::In => value * 96.0,
        SvgLengthUnit::Pt => value * 96.0 / 72.0,
        SvgLengthUnit::Pc => value * 16.0,
        _ => return None,
    };
    Some(pixels)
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

fn svg_length_numeric_context(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    unit: SvgLengthUnit,
    connected: bool,
) -> moli_css_parse::CssNumericContext {
    if !connected {
        return moli_css_parse::CssNumericContext::default();
    }
    let font_size_px = svg_computed_pixel_value(runtime, handle, "font-size");
    let line_height_px = svg_computed_pixel_value(runtime, handle, "line-height")
        .or_else(|| font_size_px.map(|font_size| font_size * 1.2));
    let document = runtime.dom_host().owner_document_handle(handle);
    let root = document.and_then(|document| {
        runtime
            .dom_host()
            .document_element_handle_for_document(document)
    });
    let root_font_size_px = root
        .and_then(|root| svg_computed_pixel_value(runtime, root, "font-size"))
        .or(font_size_px);
    let root_line_height_px = root
        .and_then(|root| svg_computed_pixel_value(runtime, root, "line-height"))
        .or_else(|| root_font_size_px.map(|font_size| font_size * 1.2));
    let viewport = runtime.style_viewport();
    moli_css_parse::CssNumericContext {
        font_size_px,
        root_font_size_px,
        line_height_px: if matches!(unit, SvgLengthUnit::Rlh) {
            root_line_height_px
        } else {
            line_height_px
        },
        viewport_width_px: viewport.width,
        viewport_height_px: viewport.height,
        ..moli_css_parse::CssNumericContext::default()
    }
}

fn svg_computed_pixel_value(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    property: &str,
) -> Option<f64> {
    let value = crate::native_bridge::element::computed_style_property_for_handle(
        runtime, handle, property,
    );
    moli_css_parse::parse_px_length(&value, moli_css_parse::UnitlessLength::Any)
}

fn svg_length_percentage_basis(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    attribute: &str,
) -> f64 {
    // The viewport element's own position and size are relative to its parent
    // viewport. Its descendants use the coordinate system it establishes.
    let node = runtime.dom_host().node(handle);
    let viewport_handle = if matches!(attribute, "x" | "y" | "width" | "height")
        && node.is_some_and(|node| {
            node.as_element()
                .is_some_and(|element| element.is_svg_element("svg"))
        }) {
        node.and_then(|node| node.parent_node())
    } else {
        Some(handle)
    };
    let (width, height) = viewport_handle
        .and_then(|handle| svg_nearest_viewport_dimensions(runtime, handle))
        .unwrap_or_else(|| {
            let viewport = runtime.style_viewport();
            (
                viewport.width.unwrap_or(100.0),
                viewport.height.unwrap_or(100.0),
            )
        });
    match attribute {
        "x" | "x1" | "x2" | "cx" | "rx" | "width" | "markerWidth" | "refX" => width,
        "y" | "y1" | "y2" | "cy" | "ry" | "height" | "markerHeight" | "refY" => height,
        _ => ((width * width + height * height) / 2.0).sqrt(),
    }
}

fn svg_nearest_viewport_dimensions(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) -> Option<(f64, f64)> {
    let dom = runtime.dom_host();
    let mut current = Some(handle);
    let mut viewports = Vec::new();
    while let Some(candidate) = current {
        let node = dom.node(candidate)?;
        if node
            .as_element()
            .is_some_and(|element| element.is_svg_element("svg"))
        {
            viewports.push(candidate);
        }
        current = node.parent_node();
    }
    if viewports.is_empty() {
        return None;
    }
    let viewport = runtime.style_viewport();
    let (mut width, mut height) = (
        viewport.width.unwrap_or(100.0),
        viewport.height.unwrap_or(100.0),
    );
    // Resolve nested viewport percentages against the enclosing user space,
    // and preserve each independently specified axis.
    for viewport in viewports.into_iter().rev() {
        if let Some(view_box) = dom.get_attribute(viewport, "viewBox")
            && let Some([_, _, view_width, view_height]) = parse_svg_view_box_value(&view_box)
            && view_width > 0.0
            && view_height > 0.0
        {
            (width, height) = (view_width, view_height);
            continue;
        }
        width = resolve_svg_viewport_dimension(runtime, viewport, "width", width).unwrap_or(width);
        height =
            resolve_svg_viewport_dimension(runtime, viewport, "height", height).unwrap_or(height);
    }
    Some((width, height))
}

fn resolve_svg_viewport_dimension(
    runtime: &crate::native_bridge::PageScriptHost,
    viewport: crate::document_runtime::DomHandle,
    attribute: &str,
    basis: f64,
) -> Option<f64> {
    let dom = runtime.dom_host();
    let parsed = dom
        .get_attribute(viewport, attribute)
        .as_deref()
        .and_then(parse_svg_length_value)?;
    let context = if resolve_svg_absolute_length(parsed.value, parsed.unit).is_some()
        || matches!(parsed.unit, SvgLengthUnit::Percentage)
    {
        moli_css_parse::CssNumericContext::default()
    } else {
        let connected = dom.is_connected_to_document(viewport);
        svg_length_numeric_context(runtime, viewport, parsed.unit, connected)
    };
    resolve_svg_length_in_context(parsed.value, parsed.unit, basis, context)
        .filter(|value| value.is_finite() && *value >= 0.0)
}
