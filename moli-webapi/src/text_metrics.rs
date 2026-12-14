use crate::interfaces as web_api_interfaces;
use moli_v8_util::{throw_type_error, v8str};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
const TEXT_METRICS_WIDTH_SLOT: &str = "__moliTextMetricsWidth";
const TEXT_METRICS_LEFT_SLOT: &str = "__moliTextMetricsActualBoundingBoxLeft";
const TEXT_METRICS_RIGHT_SLOT: &str = "__moliTextMetricsActualBoundingBoxRight";
const TEXT_METRICS_FONT_ASCENT_SLOT: &str = "__moliTextMetricsFontBoundingBoxAscent";
const TEXT_METRICS_FONT_DESCENT_SLOT: &str = "__moliTextMetricsFontBoundingBoxDescent";
const TEXT_METRICS_ASCENT_SLOT: &str = "__moliTextMetricsActualBoundingBoxAscent";
const TEXT_METRICS_DESCENT_SLOT: &str = "__moliTextMetricsActualBoundingBoxDescent";
const TEXT_METRICS_HANGING_SLOT: &str = "__moliTextMetricsHangingBaseline";
const TEXT_METRICS_ALPHABETIC_SLOT: &str = "__moliTextMetricsAlphabeticBaseline";
const TEXT_METRICS_IDEOGRAPHIC_SLOT: &str = "__moliTextMetricsIdeographicBaseline";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::TextMetrics)]
pub struct CanvasTextMetricsDeclaration {
    #[webapi(slot = TEXT_METRICS_WIDTH_SLOT)]
    pub width: f64,
    #[webapi(slot = TEXT_METRICS_LEFT_SLOT)]
    pub actual_bounding_box_left: f64,
    #[webapi(slot = TEXT_METRICS_RIGHT_SLOT)]
    pub actual_bounding_box_right: f64,
    #[webapi(slot = TEXT_METRICS_FONT_ASCENT_SLOT)]
    pub font_bounding_box_ascent: f64,
    #[webapi(slot = TEXT_METRICS_FONT_DESCENT_SLOT)]
    pub font_bounding_box_descent: f64,
    #[webapi(slot = TEXT_METRICS_ASCENT_SLOT)]
    pub actual_bounding_box_ascent: f64,
    #[webapi(slot = TEXT_METRICS_DESCENT_SLOT)]
    pub actual_bounding_box_descent: f64,
    #[webapi(slot = TEXT_METRICS_HANGING_SLOT)]
    pub hanging_baseline: f64,
    #[webapi(slot = TEXT_METRICS_ALPHABETIC_SLOT)]
    pub alphabetic_baseline: f64,
    #[webapi(slot = TEXT_METRICS_IDEOGRAPHIC_SLOT)]
    pub ideographic_baseline: f64,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::TextMetrics, enumerable)]
struct TextMetricsPrototypeDeclaration {
    #[webapi(accessor_property, getter = text_metric, data = v8str(scope, TEXT_METRICS_WIDTH_SLOT))]
    width: (),
    #[webapi(accessor_property = "actualBoundingBoxLeft", getter = text_metric, data = v8str(scope, TEXT_METRICS_LEFT_SLOT))]
    actual_bounding_box_left: (),
    #[webapi(accessor_property = "actualBoundingBoxRight", getter = text_metric, data = v8str(scope, TEXT_METRICS_RIGHT_SLOT))]
    actual_bounding_box_right: (),
    #[webapi(accessor_property = "fontBoundingBoxAscent", getter = text_metric, data = v8str(scope, TEXT_METRICS_FONT_ASCENT_SLOT))]
    font_bounding_box_ascent: (),
    #[webapi(accessor_property = "fontBoundingBoxDescent", getter = text_metric, data = v8str(scope, TEXT_METRICS_FONT_DESCENT_SLOT))]
    font_bounding_box_descent: (),
    #[webapi(accessor_property = "actualBoundingBoxAscent", getter = text_metric, data = v8str(scope, TEXT_METRICS_ASCENT_SLOT))]
    actual_bounding_box_ascent: (),
    #[webapi(accessor_property = "actualBoundingBoxDescent", getter = text_metric, data = v8str(scope, TEXT_METRICS_DESCENT_SLOT))]
    actual_bounding_box_descent: (),
    #[webapi(accessor_property = "hangingBaseline", getter = text_metric, data = v8str(scope, TEXT_METRICS_HANGING_SLOT))]
    hanging_baseline: (),
    #[webapi(accessor_property = "alphabeticBaseline", getter = text_metric, data = v8str(scope, TEXT_METRICS_ALPHABETIC_SLOT))]
    alphabetic_baseline: (),
    #[webapi(accessor_property = "ideographicBaseline", getter = text_metric, data = v8str(scope, TEXT_METRICS_IDEOGRAPHIC_SLOT))]
    ideographic_baseline: (),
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

fn text_metric<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let name = v8::Local::<v8::String>::try_from(args.data()).expect("TextMetrics slot name");
    let key = v8::Private::for_api(scope, Some(name));
    match args.this().get_private(scope, key) {
        Some(value) if value.is_number() => rv.set(value),
        _ => throw_type_error(scope, "Illegal invocation"),
    }
}
