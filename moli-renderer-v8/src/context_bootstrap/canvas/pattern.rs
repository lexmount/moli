//! CanvasPattern keeps a snapshot of its source and a live pattern transform.
//! The context references the wrapper through V8, so author references back
//! to the context cannot form a cycle rooted in a native handle.
use std::cell::Cell;

use moli_canvas::{PatternSampler, PatternTile};
use moli_webapi::canvas_context_values::transform::transform_init_coefficients;
use moli_webapi::geometry::DomMatrix2DInit;

use moli_webapi::canvas_context_values::CanvasImageSource;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiInstance, WebApiObject};

use super::{
    backing_store::canvas_like_dimensions,
    context2d::canvas_context_relevant_context,
    image_source::image_source_snapshot,
    state::{pattern_state, register_pattern},
};
use crate::{native_bridge::CanvasImageSize, web_api_interfaces, webidl};

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CanvasPattern)]
struct CanvasPattern {}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CanvasPattern, enumerable)]
struct PatternMethods {
    #[webapi(method = "setTransform", length = 0, callback = set_transform)]
    set_transform: (),
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    PatternMethods::initialize_prototype_template(scope, template.prototype_template(scope));
}

pub(super) struct PatternState {
    tile: PatternTile,
    pub(super) origin_clean: bool,
    transform: Cell<kurbo::Affine>,
}

impl PatternState {
    pub(super) fn sampler(&self, ctm: moli_layout::PaintTransform2D) -> PatternSampler {
        let inverse = (kurbo::Affine::new(ctm.coefficients) * self.transform.get()).inverse();
        self.tile.sampler(inverse.as_coeffs())
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.createPattern")]
struct PatternArgs<'s> {
    #[webidl(required, converter = "raw")]
    source: CanvasImageSource<'s>,
    #[webidl(required, treat_null_as_empty_string)]
    repetition: String,
}

pub(crate) fn canvas_context_create_pattern_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(PatternArgs {
        source: CanvasImageSource(source),
        repetition,
    }) = webidl::parse_args(scope, &args)
    else {
        return;
    };
    if (source.implements(scope, web_api_interfaces::HTMLCanvasElement::DESCRIPTOR)
        || source.implements(scope, web_api_interfaces::OffscreenCanvas::DESCRIPTOR))
        && matches!(
            canvas_like_dimensions(scope, source.target()),
            Some((0, _) | (_, 0))
        )
    {
        webidl::throw_dom_exception(
            scope,
            "InvalidStateError",
            "The source canvas has zero size.",
        );
        return;
    }
    let Some((image, origin_clean)) =
        image_source_snapshot(scope, source, CanvasImageSize::NaturalPixels)
    else {
        rv.set_null();
        return;
    };
    let Ok(repetition) = repetition.parse() else {
        webidl::throw_dom_exception(scope, "SyntaxError", "Invalid pattern repetition.");
        return;
    };
    let Some(tile) = PatternTile::new(image, repetition) else {
        rv.set_null();
        return;
    };
    let realm = canvas_context_relevant_context(scope, instance.target())
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, realm);
    let Ok(pattern) = CanvasPattern::new().bind(scope) else {
        return;
    };
    register_pattern(
        scope,
        pattern,
        PatternState {
            tile,
            origin_clean,
            transform: Cell::new(kurbo::Affine::IDENTITY),
        },
    );
    rv.set(pattern.into());
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasPattern.setTransform")]
struct SetTransformArgs {
    #[webidl(dictionary, default = DomMatrix2DInit::default())]
    transform: DomMatrix2DInit,
}

fn set_transform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<SetTransformArgs>(scope, &args) else {
        return;
    };
    if let Some(matrix) = transform_init_coefficients(scope, &parsed.transform)
        && matrix.iter().all(|n| n.is_finite())
        && let Some(pattern) = pattern_state(scope, args.this())
    {
        pattern.transform.set(kurbo::Affine::new(matrix));
    }
}
