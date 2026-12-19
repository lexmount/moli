use crate::interfaces as web_api_interfaces;
use moli_v8_util::{get_private_value, v8str};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
const TEXT_METRICS_WIDTH_SLOT: &str = "__moliTextMetricsWidth";
const TEXT_METRICS_LEFT_SLOT: &str = "__moliTextMetricsActualBoundingBoxLeft";
const TEXT_METRICS_RIGHT_SLOT: &str = "__moliTextMetricsActualBoundingBoxRight";
const TEXT_METRICS_ASCENT_SLOT: &str = "__moliTextMetricsActualBoundingBoxAscent";
const TEXT_METRICS_DESCENT_SLOT: &str = "__moliTextMetricsActualBoundingBoxDescent";
const TEXT_METRICS_FONT_BOUNDING_BOX_ASCENT_SLOT: &str = "__moliTextMetricsFontBoundingBoxAscent";
const TEXT_METRICS_FONT_BOUNDING_BOX_DESCENT_SLOT: &str = "__moliTextMetricsFontBoundingBoxDescent";
const TEXT_METRICS_EM_HEIGHT_ASCENT_SLOT: &str = "__moliTextMetricsEmHeightAscent";
const TEXT_METRICS_EM_HEIGHT_DESCENT_SLOT: &str = "__moliTextMetricsEmHeightDescent";
const TEXT_METRICS_HANGING_BASELINE_SLOT: &str = "__moliTextMetricsHangingBaseline";
const TEXT_METRICS_ALPHABETIC_BASELINE_SLOT: &str = "__moliTextMetricsAlphabeticBaseline";
const TEXT_METRICS_IDEOGRAPHIC_BASELINE_SLOT: &str = "__moliTextMetricsIdeographicBaseline";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::TextMetrics)]
pub struct CanvasTextMetricsDeclaration {
    #[webapi(slot = TEXT_METRICS_WIDTH_SLOT)]
    pub width: f64,
    #[webapi(slot = TEXT_METRICS_LEFT_SLOT)]
    pub actual_bounding_box_left: f64,
    #[webapi(slot = TEXT_METRICS_RIGHT_SLOT)]
    pub actual_bounding_box_right: f64,
    #[webapi(slot = TEXT_METRICS_ASCENT_SLOT)]
    pub actual_bounding_box_ascent: f64,
    #[webapi(slot = TEXT_METRICS_DESCENT_SLOT)]
    pub actual_bounding_box_descent: f64,
    #[webapi(slot = TEXT_METRICS_FONT_BOUNDING_BOX_ASCENT_SLOT)]
    pub font_bounding_box_ascent: f64,
    #[webapi(slot = TEXT_METRICS_FONT_BOUNDING_BOX_DESCENT_SLOT)]
    pub font_bounding_box_descent: f64,
    #[webapi(slot = TEXT_METRICS_EM_HEIGHT_ASCENT_SLOT)]
    pub em_height_ascent: f64,
    #[webapi(slot = TEXT_METRICS_EM_HEIGHT_DESCENT_SLOT)]
    pub em_height_descent: f64,
    #[webapi(slot = TEXT_METRICS_HANGING_BASELINE_SLOT)]
    pub hanging_baseline: f64,
    #[webapi(slot = TEXT_METRICS_ALPHABETIC_BASELINE_SLOT)]
    pub alphabetic_baseline: f64,
    #[webapi(slot = TEXT_METRICS_IDEOGRAPHIC_BASELINE_SLOT)]
    pub ideographic_baseline: f64,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::TextMetrics, enumerable)]
struct TextMetricsPrototypeDeclaration {
    #[webapi(accessor_property, resolved_getter = text_metric, data = v8str(scope, TEXT_METRICS_WIDTH_SLOT))]
    width: (),
    #[webapi(accessor_property = "actualBoundingBoxLeft", resolved_getter = text_metric, data = v8str(scope, TEXT_METRICS_LEFT_SLOT))]
    actual_bounding_box_left: (),
    #[webapi(accessor_property = "actualBoundingBoxRight", resolved_getter = text_metric, data = v8str(scope, TEXT_METRICS_RIGHT_SLOT))]
    actual_bounding_box_right: (),
    #[webapi(accessor_property = "actualBoundingBoxAscent", resolved_getter = text_metric, data = v8str(scope, TEXT_METRICS_ASCENT_SLOT))]
    actual_bounding_box_ascent: (),
    #[webapi(accessor_property = "actualBoundingBoxDescent", resolved_getter = text_metric, data = v8str(scope, TEXT_METRICS_DESCENT_SLOT))]
    actual_bounding_box_descent: (),
    #[webapi(accessor_property = "fontBoundingBoxAscent", resolved_getter = text_metric, data = v8str(scope, TEXT_METRICS_FONT_BOUNDING_BOX_ASCENT_SLOT))]
    font_bounding_box_ascent: (),
    #[webapi(accessor_property = "fontBoundingBoxDescent", resolved_getter = text_metric, data = v8str(scope, TEXT_METRICS_FONT_BOUNDING_BOX_DESCENT_SLOT))]
    font_bounding_box_descent: (),
    #[webapi(accessor_property = "emHeightAscent", resolved_getter = text_metric, data = v8str(scope, TEXT_METRICS_EM_HEIGHT_ASCENT_SLOT))]
    em_height_ascent: (),
    #[webapi(accessor_property = "emHeightDescent", resolved_getter = text_metric, data = v8str(scope, TEXT_METRICS_EM_HEIGHT_DESCENT_SLOT))]
    em_height_descent: (),
    #[webapi(accessor_property = "hangingBaseline", resolved_getter = text_metric, data = v8str(scope, TEXT_METRICS_HANGING_BASELINE_SLOT))]
    hanging_baseline: (),
    #[webapi(accessor_property = "alphabeticBaseline", resolved_getter = text_metric, data = v8str(scope, TEXT_METRICS_ALPHABETIC_BASELINE_SLOT))]
    alphabetic_baseline: (),
    #[webapi(accessor_property = "ideographicBaseline", resolved_getter = text_metric, data = v8str(scope, TEXT_METRICS_IDEOGRAPHIC_BASELINE_SLOT))]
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
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let slot = args.data().to_rust_string_lossy(scope);
    let receiver = instance.target();
    if let Some(value) = get_private_value(scope, receiver, &slot) {
        rv.set(value);
    }
}
