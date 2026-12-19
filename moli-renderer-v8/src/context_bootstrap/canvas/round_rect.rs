//! CanvasPath.roundRect accepts a single number or point, or a sequence of either.

use super::state::canvas_path_state;
use crate::{util::throw_range_error, webidl};
use kurbo::Vec2;
use moli_webapi::geometry::DomPointInit;
use moli_webapi_declare::web_api_object_target;

struct Radius(Vec2);

impl<'s> webidl::WebIdlConverter<'s> for Radius {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        _: &(),
    ) -> Result<Self, webidl::WebIdlError> {
        if value.is_object() || value.is_null_or_undefined() {
            let webidl::Dictionary(point) =
                webidl::convert::<webidl::Dictionary<DomPointInit>>(scope, value, context)?;
            Ok(Self(Vec2::new(point.x, point.y)))
        } else {
            let webidl::UnrestrictedDouble(r) =
                webidl::convert::<webidl::UnrestrictedDouble>(scope, value, context)?;
            Ok(Self(Vec2::new(r, r)))
        }
    }
}

enum Radii {
    One(Radius),
    Many(Vec<Radius>),
}

impl<'s> webidl::WebIdlConverter<'s> for Radii {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        _: &(),
    ) -> Result<Self, webidl::WebIdlError> {
        if let Some(sequence) =
            webidl::convert_optional_sequence::<Radius>(scope, value, context, &())?
        {
            return Ok(Self::Many(sequence.0));
        }
        webidl::convert::<Radius>(scope, value, context).map(Self::One)
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasPath.roundRect")]
struct RoundRectArgs {
    #[webidl(required)]
    x: f64,
    #[webidl(required)]
    y: f64,
    #[webidl(required)]
    width: f64,
    #[webidl(required)]
    height: f64,
    #[webidl(converter = "raw", default = Radii::One(Radius(Vec2::ZERO)))]
    radii: Radii,
}

pub(crate) fn round_rect_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = web_api_object_target(scope, args.this())
        .expect("generated CanvasPath binding validates the receiver");
    let Some(RoundRectArgs {
        x,
        y,
        width,
        height,
        radii,
    }) = webidl::parse_args::<RoundRectArgs>(scope, &args)
    else {
        return;
    };
    if ![x, y, width, height].into_iter().all(f64::is_finite) {
        return;
    }
    let radii = match &radii {
        Radii::One(radius) => std::slice::from_ref(radius),
        Radii::Many(sequence) => sequence.as_slice(),
    };
    let corners = match radii {
        [a] => [a.0; 4],
        [a, b] => [a.0, b.0, a.0, b.0],
        [a, b, c] => [a.0, b.0, c.0, b.0],
        [a, b, c, d] => [a.0, b.0, c.0, d.0],
        _ => {
            throw_range_error(scope, "roundRect requires one to four radii.");
            return;
        }
    };
    for Radius(radius) in radii {
        if !radius.is_finite() {
            return;
        }
        if radius.x < 0.0 || radius.y < 0.0 {
            throw_range_error(scope, "roundRect radii must be non-negative.");
            return;
        }
    }
    canvas_path_state(scope, receiver)
        .borrow_mut()
        .round_rect(x, y, width, height, corners);
}
