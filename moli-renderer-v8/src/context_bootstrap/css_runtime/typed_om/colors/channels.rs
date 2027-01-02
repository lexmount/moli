use super::*;
use style::moli_declaration_block::ChannelProjection as Projection;

// Only a projection created by the color parser in this reference range can
// be unwrapped. An author-created product of the same shape is ordinary math.
fn projection_slot(projection: Projection) -> &'static str {
    match projection {
        Projection::Fraction => "__moliCssFraction",
        Projection::Hundred => "__moliCssPercent100",
        Projection::Lab => "__moliCssLabAxis",
        Projection::OkLab => "__moliCssOkLabAxis",
        Projection::Lch => "__moliCssLchChroma",
        Projection::OkLch => "__moliCssOkLchChroma",
    }
}

pub(super) fn bind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    channels: &[ColorChannel; 4],
) -> Option<[v8::Local<'s, v8::Object>; 4]> {
    let mut values = StyleValueFactory::default();
    let mut bind = |channel: &ColorChannel| bind_one(scope, &mut values, channel);
    let [x, y, z, alpha] = channels;
    Some([bind(x)?, bind(y)?, bind(z)?, bind(alpha)?])
}

pub(super) fn bind_one<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &mut StyleValueFactory<'s>,
    channel: &ColorChannel,
) -> Option<v8::Local<'s, v8::Object>> {
    let object = match channel {
        ColorChannel::Projected(range, source) => {
            let (object, marker) = match source.as_ref() {
                ColorChannel::Number(x) | ColorChannel::Percent(x) => {
                    let object = match range.scalar(*x).1 {
                        ColorChannel::Number(v) => values.unit(scope, v, "number")?,
                        ColorChannel::Percent(v) => values.unit(scope, v, "percent")?,
                        _ => return None,
                    };
                    (object, v8::Number::new(scope, *x).into())
                }
                ColorChannel::Math(nodes) => {
                    let (scale, divide) = range.scale();
                    let object = values.scaled_percentage(scope, nodes, scale, divide)?;
                    (object, v8::Boolean::new(scope, true).into())
                }
                _ => return None,
            };
            set_private_value(scope, object, projection_slot(*range), marker);
            object
        }
        ColorChannel::None => values::keyword_value(scope, "none".to_owned()),
        ColorChannel::Number(x) => values.unit(scope, *x, "number")?,
        ColorChannel::Percent(x) => values.unit(scope, *x, "percent")?,
        ColorChannel::Angle(x, unit) => values.unit(scope, *x, unit.as_str())?,
        ColorChannel::Math(nodes) => values.expression(scope, nodes, true)?,
    };
    Some(object)
}

fn array_item<'s>(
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
) -> Option<Arc<TypedColor>> {
    let color = instance.target();
    let Some(function) = Kind::of(instance) else {
        let channels = indexed::items(scope, color)?;
        if channels.length() != 3 {
            throw_type_error(scope, "A predefined color space requires three channels");
            return None;
        }
        let mut read = |index| {
            let value = array_item(scope, channels, index)?;
            read_channel(scope, value, Some(Projection::Fraction))
        };
        let (x, y, z) = (read(0)?, read(1)?, read(2)?);
        let (name, alpha) = predefined::space_and_alpha(scope, color)?;
        let Ok(space) = ColorSpace::from_ident(&name) else {
            throw_type_error(scope, "Invalid CSS color space");
            return None;
        };
        return Some(Arc::new(TypedColor::Color(
            space,
            [
                x,
                y,
                z,
                read_channel(scope, alpha, Some(Projection::Fraction))?,
            ],
        )));
    };
    // Even a non-leading component can be edited before the first write.
    let fields = ColorFields::new(color)?;
    if (0..4).all(|i| fields.get(scope, i).is_none()) {
        return crate::native_value::parsed_color(scope, instance);
    }
    let mut read = |index| {
        let value = component(scope, instance, index)?;
        let projection = Projection::for_channel(function.space(), index).or_else(|| {
            matches!(function.component_types()[index], ComponentType::Percent)
                .then_some(Projection::Fraction)
        });
        read_channel(scope, value, projection)
    };
    Some(Arc::new(function.input([
        read(0)?,
        read(1)?,
        read(2)?,
        read(3)?,
    ])))
}

fn read_channel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Object>,
    projection: Option<Projection>,
) -> Option<ColorChannel> {
    if let Some(range) = projection
        && let Some(marker) = get_private_value(scope, value, projection_slot(range))
    {
        if marker.is_true() {
            let (factor, divide) = range.scale();
            let args = math::children(scope, value)?;
            let mut operand = array_item(scope, args, 1)?;
            if divide {
                let inverse = math::children(scope, operand)?;
                operand = array_item(scope, inverse, 0)?;
            }
            if values::css_unit_value_number(scope, operand)? == factor {
                let source = array_item(scope, args, 0)?;
                return snapshot_channel(scope, source);
            }
        } else if marker.is_number() {
            let (source, view) = range.scalar(marker.number_value(scope)?);
            let current = snapshot_channel(scope, value)?;
            return Some(if current == view { source } else { current });
        }
    }
    snapshot_channel(scope, value)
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
    let mut result = String::with_capacity(48);
    let (channels, count, alpha) = if let Some(function) = Kind::of(instance) {
        result.push_str(function.name());
        result.push('(');
        (None, 3, component(scope, instance, 3)?)
    } else {
        let channels = indexed::items(scope, color)?;
        let (space, alpha) = predefined::space_and_alpha(scope, color)?;
        result.push_str("color(");
        cssparser::serialize_identifier(&space, &mut result).ok()?;
        if channels.length() != 0 {
            result.push(' ');
        }
        (Some(channels), channels.length(), alpha)
    };
    for index in 0..count {
        if index != 0 {
            result.push(' ');
        }
        let value = match channels {
            Some(array) => array_item(scope, array, index)?,
            None => component(scope, instance, index as usize)?,
        };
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
