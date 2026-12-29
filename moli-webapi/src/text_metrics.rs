use crate::interfaces as web_api_interfaces;
use moli_v8_util::{CachedPrivateSlot, get_private_value, throw_type_error};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
const TEXT_METRICS_WIDTH_SLOT: &str = "__moliTextMetricsWidth";
const TEXT_METRICS_ASCENT_SLOT: &str = "__moliTextMetricsActualBoundingBoxAscent";
const TEXT_METRICS_DESCENT_SLOT: &str = "__moliTextMetricsActualBoundingBoxDescent";

struct Width;

impl CachedPrivateSlot for Width {
    const NAME: &'static str = TEXT_METRICS_WIDTH_SLOT;
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::TextMetrics)]
pub struct CanvasTextMetricsDeclaration {
    #[webapi(slot = TEXT_METRICS_WIDTH_SLOT)]
    pub width: f64,
    #[webapi(slot = TEXT_METRICS_ASCENT_SLOT)]
    pub actual_bounding_box_ascent: f64,
    #[webapi(slot = TEXT_METRICS_DESCENT_SLOT)]
    pub actual_bounding_box_descent: f64,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::TextMetrics, enumerable, signature)]
struct TextMetricsPrototypeDeclaration {
    #[webapi(accessor_property, signature_getter = text_metrics_width_getter)]
    width: (),
    #[webapi(accessor_property = "actualBoundingBoxAscent", resolved_getter = text_metrics_ascent_getter)]
    actual_bounding_box_ascent: (),
    #[webapi(accessor_property = "actualBoundingBoxDescent", resolved_getter = text_metrics_descent_getter)]
    actual_bounding_box_descent: (),
}

pub fn install_text_metrics_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    TextMetricsPrototypeDeclaration::initialize_prototype_template(
        scope,
        template.prototype_template(scope),
    );
}

fn text_metrics_width_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = Width::get(scope, target);
    return_metric(scope, rv, "width", value);
}

fn text_metrics_ascent_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = get_private_value(scope, instance.target(), TEXT_METRICS_ASCENT_SLOT);
    return_metric(scope, rv, "actualBoundingBoxAscent", value);
}

fn text_metrics_descent_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value = get_private_value(scope, instance.target(), TEXT_METRICS_DESCENT_SLOT);
    return_metric(scope, rv, "actualBoundingBoxDescent", value);
}

fn return_metric<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    name: &str,
    value: Option<v8::Local<'s, v8::Value>>,
) {
    if let Some(value) = value {
        rv.set(value);
    } else {
        throw_type_error(
            scope,
            &format!("TextMetrics.{name} called on incompatible receiver."),
        );
    }
}
