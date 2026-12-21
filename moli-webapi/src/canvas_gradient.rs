use crate::interfaces as web_api_interfaces;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
use moli_webidl as webidl;
#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CanvasGradient, enumerable)]
struct CanvasGradientTemplateMethodsDeclaration {
    #[webapi(
        method = "addColorStop",
        length = 2,
        callback = canvas_gradient_add_color_stop_callback
    )]
    add_color_stop: (),
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasGradient.addColorStop")]
struct CanvasGradientAddColorStopArgs {
    #[webidl(required, converter = "double")]
    offset: f64,
    #[webidl(required)]
    color: String,
}

pub fn canvas_gradient_add_color_stop_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if parse_color_stop(scope, &args).is_some() {
        rv.set_undefined();
    }
}

pub fn parse_color_stop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<(f64, String)> {
    let parsed = webidl::parse_args::<CanvasGradientAddColorStopArgs>(scope, args)?;
    if !(0.0..=1.0).contains(&parsed.offset) {
        webidl::throw_index_size_error(scope);
        return None;
    }
    if !moli_css_parse::is_valid_css_color(&parsed.color) {
        webidl::throw_dom_exception(scope, "SyntaxError", "Invalid Canvas gradient color");
        return None;
    }
    Some((parsed.offset, parsed.color))
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CanvasGradient)]
struct CanvasGradient {}

pub fn build<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    CanvasGradient::new()
        .bind(scope)
        .expect("CanvasGradient should bind")
}
pub fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    CanvasGradientTemplateMethodsDeclaration::initialize_prototype_template(
        scope,
        template.prototype_template(scope),
    );
}
