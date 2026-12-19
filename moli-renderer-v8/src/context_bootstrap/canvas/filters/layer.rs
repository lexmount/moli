//! Convert the CSS string, object or object sequence used by CanvasFilter and beginLayer.
//! Conversion finishes before the renderer allocates a layer or saves state.

use super::{CanvasFilter, Effect};
use crate::webidl::{self, Context, WebIdlConverter, WebIdlError};
use moli_layout::PaintFilter;
use std::rc::Rc;

pub(in super::super) struct LayerFilter(Input);

enum Input {
    Css(webidl::DomString16),
    Effects(Vec<Effect>),
}

impl<'s> WebIdlConverter<'s> for LayerFilter {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: Context,
        _: &(),
    ) -> Result<Self, WebIdlError> {
        if !value.is_object() {
            return webidl::convert(scope, value, context).map(|css| Self(Input::Css(css)));
        }
        let effects = if let Some(sequence) =
            webidl::convert_optional_sequence::<FilterObject>(scope, value, context, &())?
        {
            sequence
                .0
                .into_iter()
                .filter_map(|filter| filter.0)
                .collect()
        } else {
            webidl::convert::<FilterObject>(scope, value, context)?
                .0
                .into_iter()
                .collect()
        };
        Ok(Self(Input::Effects(effects)))
    }
}

impl LayerFilter {
    pub(in super::super) fn resolve<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Object>,
    ) -> Option<Rc<CanvasFilter>> {
        match self.0 {
            Input::Css(css) => CanvasFilter::parse(scope, context, &css).ok().flatten(),
            Input::Effects(effects) => {
                (!effects.is_empty()).then(|| Rc::new(CanvasFilter { effects }))
            }
        }
    }
}

struct FilterObject(Option<Effect>);

impl<'s> WebIdlConverter<'s> for FilterObject {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: Context,
        _: &(),
    ) -> Result<Self, WebIdlError> {
        let object = webidl::convert::<v8::Local<v8::Object>>(scope, value, context)?;
        let name = webidl::optional_member::<webidl::DomString>(scope, object, "name", context)?;
        let effect = match name.as_ref().map(|name| name.0.as_str()) {
            Some("dropShadow") => Some(drop_shadow(scope, object, context)?),
            Some("convolveMatrix") => {
                super::convolution::Convolution::parse(scope, object, context)?
                    .map(|kernel| Effect::Convolution(Rc::new(kernel)))
            }
            Some("colorMatrix") => Some(color_matrix(scope, object, context)?),
            Some("gaussianBlur") => {
                let deviation =
                    webidl::optional_member::<Deviation>(scope, object, "stdDeviation", context)?
                        .ok_or_else(|| WebIdlError::missing_required(context))?;
                Some(Effect::Blur(deviation.0))
            }
            _ => None,
        };
        Ok(Self(effect))
    }
}

struct Deviation([f64; 2]);

impl<'s> WebIdlConverter<'s> for Deviation {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: Context,
        _: &(),
    ) -> Result<Self, WebIdlError> {
        let sigma = if let Some(sequence) =
            webidl::convert_optional_sequence::<webidl::Double>(scope, value, context, &())?
        {
            match sequence.0.as_slice() {
                [] => [0.0; 2],
                [v] => [v.0; 2],
                [x, y] => [x.0, y.0],
                _ => {
                    return Err(WebIdlError::cannot_convert(
                        context,
                        "one or two blur deviations",
                    ));
                }
            }
        } else {
            [webidl::convert::<webidl::Double>(scope, value, context)?.0; 2]
        };
        Ok(Self(sigma.map(|v| v.clamp(0.0, super::MAX_SHADOW_SIGMA))))
    }
}

fn color_matrix<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    context: Context,
) -> Result<Effect, WebIdlError> {
    let kind = webidl::optional_member::<webidl::DomString>(scope, object, "type", context)?;
    let kind = kind.as_ref().map_or("matrix", |kind| kind.0.as_str());
    match kind {
        "hueRotate" | "saturate" => {
            let value = webidl::optional_member::<webidl::Float>(scope, object, "values", context)?
                .ok_or_else(|| WebIdlError::missing_required(context))?
                .0;
            let paint = if kind == "hueRotate" {
                PaintFilter::HueRotate(value.to_radians())
            } else {
                PaintFilter::Saturate(value)
            };
            Ok(Effect::Color(
                moli_paint::color_filter_matrix(&paint).expect("RGB filter"),
            ))
        }
        "luminanceToAlpha" => {
            let mut matrix = [0.0; 20];
            matrix[15..18].copy_from_slice(&[0.2126, 0.7152, 0.0722]);
            Ok(Effect::ColorMatrix(matrix))
        }
        "matrix" => {
            let values = webidl::optional_member::<webidl::Sequence<webidl::Float>>(
                scope, object, "values", context,
            )?
            .ok_or_else(|| WebIdlError::missing_required(context))?;
            let values: [webidl::Float; 20] = values.0.try_into().map_err(|_| {
                WebIdlError::custom_message("A color matrix must contain 20 finite values.")
            })?;
            Ok(Effect::ColorMatrix(values.map(|value| value.0)))
        }
        _ => Err(WebIdlError::cannot_convert(context, "color matrix type")),
    }
}

// Filter descriptors are objects. A missing member uses its default, while an
// explicitly present undefined still has to pass the requested conversion.
fn present_member<'s, T: WebIdlConverter<'s>>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    key: &'static str,
    context: Context,
) -> Result<Option<T>, WebIdlError> {
    let name = crate::util::v8str(scope, key);
    if !object
        .has(scope, name.into())
        .ok_or_else(|| WebIdlError::pending_exception(context))?
    {
        return Ok(None);
    }
    let value = webidl::property_result(scope, object, key, context)?
        .ok_or_else(|| WebIdlError::missing_required(context))?;
    webidl::convert(scope, value, context).map(Some)
}

fn drop_shadow<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    context: Context,
) -> Result<Effect, WebIdlError> {
    let mut offset = [2.0; 2];
    for (delta, key) in offset.iter_mut().zip(["dx", "dy"]) {
        if let Some(value) = present_member::<webidl::Float>(scope, object, key, context)? {
            *delta = f64::from(value.0);
        }
    }
    let sigma = present_member::<Deviation>(scope, object, "stdDeviation", context)?
        .map_or([2.0; 2], |deviation| deviation.0);
    let mut color = match present_member::<webidl::DomString>(scope, object, "floodColor", context)?
    {
        None => style::color::AbsoluteColor::BLACK,
        Some(text) => {
            moli_css_parse::parse_css_color_for_canvas(&text.0, None)
                .ok_or_else(|| WebIdlError::cannot_convert(context, "flood color"))?
                .absolute
        }
    };
    if let Some(opacity) = present_member::<webidl::Float>(scope, object, "floodOpacity", context)?
    {
        color.alpha *= opacity.0.clamp(0.0, 1.0);
    }
    Ok(Effect::DropShadow {
        offset,
        sigma,
        color,
    })
}
