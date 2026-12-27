use super::*;

pub(super) fn bind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    channels: &[ColorChannel; 4],
) -> Option<[v8::Local<'s, v8::Value>; 4]> {
    let mut values = StyleValueFactory::default();
    let mut bind = |channel: &ColorChannel| {
        let object = match channel {
            ColorChannel::None => values::keyword_value(scope, "none".to_owned()),
            ColorChannel::Number(x) => values.unit(scope, *x, "number")?,
            ColorChannel::Percent(x) => values.unit(scope, *x, "percent")?,
            ColorChannel::Angle(x, unit) => values.unit(scope, *x, unit.as_str())?,
            ColorChannel::Math(nodes) => math::from_expression(scope, nodes, true)?,
        };
        Some(object.into())
    };
    let [x, y, z, alpha] = channels;
    Some([bind(x)?, bind(y)?, bind(z)?, bind(alpha)?])
}

fn component<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    index: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    array.get_index(scope, index)?.try_into().ok()
}

/// Style writes must not round through CSSStyleValue.toString(). Read live
/// units and math graphs only after all author argument conversions finish.
pub(in crate::context_bootstrap::css_runtime::typed_om) fn snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> Option<TypedColor> {
    let color = instance.target();
    let channels = components(scope, color)?;
    let function = Kind::of(instance);
    if function.is_none() && channels.length() != 3 {
        throw_type_error(scope, "A predefined color space requires three channels");
        return None;
    }
    let mut read = |index| {
        let value = component(scope, channels, index)?;
        snapshot_channel(scope, value)
    };
    let (x, y, z) = (read(0)?, read(1)?, read(2)?);
    if let Some(function) = function {
        let values = [x, y, z, read(3)?];
        return Some(function.input(values));
    }
    let (name, alpha) = predefined::space_and_alpha(scope, color)?;
    let Ok(space) = style::color::ColorSpace::from_ident(&name) else {
        throw_type_error(scope, "Invalid CSS color space");
        return None;
    };
    Some(TypedColor::Color(
        space,
        [x, y, z, snapshot_channel(scope, alpha)?],
    ))
}

fn snapshot_channel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Object>,
) -> Option<ColorChannel> {
    if let Some(unit) = math::read_unit(scope, value) {
        return ColorChannel::from_unit(unit);
    }
    if let Some(keyword) = moli_webapi::css_values::css_keyword_value(scope, value) {
        // The same CSSKeywordValue can have been edited since assignment.
        if !keyword.eq_ignore_ascii_case("none") {
            throw_type_error(scope, "Invalid CSS color component");
            return None;
        }
        return Some(ColorChannel::None);
    }
    math::snapshot(scope, value).map(ColorChannel::Math)
}

pub(in crate::context_bootstrap::css_runtime::typed_om) fn serialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> Option<String> {
    let color = instance.target();
    let channels = components(scope, color)?;
    let mut result = String::with_capacity(48);
    let (count, alpha) = if let Some(function) = Kind::of(instance) {
        result.push_str(function.name());
        result.push('(');
        (3, component(scope, channels, 3)?)
    } else {
        let (space, alpha) = predefined::space_and_alpha(scope, color)?;
        result.push_str("color(");
        cssparser::serialize_identifier(&space, &mut result).ok()?;
        if channels.length() != 0 {
            result.push(' ');
        }
        (channels.length(), alpha)
    };
    for index in 0..count {
        if index != 0 {
            result.push(' ');
        }
        let value = component(scope, channels, index)?;
        result.push_str(&serialize_channel(scope, value)?);
    }
    result.push_str(" / ");
    result.push_str(&serialize_channel(scope, alpha)?);
    result.push(')');
    Some(result)
}

fn serialize_channel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Object>,
) -> Option<String> {
    moli_webapi::css_values::serialize_style_value(scope, value)
        .or_else(|| math::serialize(scope, value))
}
