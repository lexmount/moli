use crate::interfaces as web_api_interfaces;
use moli_webapi_declare::{
    BindError, WebApiFunctionTemplate, WebApiObject, WebApiPayload, WebApiSnapshot,
};

const TEXT_METRICS_WIDTH_SLOT: &str = "__moliTextMetricsWidth";
const TEXT_METRICS_ASCENT_SLOT: &str = "__moliTextMetricsActualBoundingBoxAscent";
const TEXT_METRICS_DESCENT_SLOT: &str = "__moliTextMetricsActualBoundingBoxDescent";

// Measurements are relative to the start of the snapshot block.
const WIDTH: usize = 0;
const ASCENT: usize = 1;
const DESCENT: usize = 2;
const PAYLOAD: WebApiPayload = WebApiPayload::new(DESCENT + 1);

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

impl CanvasTextMetricsDeclaration {
    /// Allocate the snapshot in the canvas's realm. Standalone hosts can
    /// continue to use the derived private-slot bindings without this template.
    pub fn bind_for_canvas<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Object>, BindError> {
        let interface = web_api_interfaces::TextMetrics::DESCRIPTOR;
        let (allocation, _) = interface.allocate_for_binding(scope, true)?;
        let object = allocation.object();
        if let Some(offset) = PAYLOAD.offset(object) {
            for (index, value) in [
                (WIDTH, self.width),
                (ASCENT, self.actual_bounding_box_ascent),
                (DESCENT, self.actual_bounding_box_descent),
            ] {
                assert!(
                    object.set_internal_field(index + offset, v8::Number::new(scope, value).into())
                );
            }
            allocation.finish(scope, interface)?;
        } else {
            self.initialize(scope, object)?;
        }
        Ok(object)
    }
}

const WIDTH_VALUE: WebApiSnapshot = WebApiSnapshot::PayloadField {
    layout: PAYLOAD,
    index: WIDTH,
    slot: TEXT_METRICS_WIDTH_SLOT,
    property: "TextMetrics.width",
};
const ASCENT_VALUE: WebApiSnapshot = WebApiSnapshot::PayloadField {
    layout: PAYLOAD,
    index: ASCENT,
    slot: TEXT_METRICS_ASCENT_SLOT,
    property: "TextMetrics.actualBoundingBoxAscent",
};
const DESCENT_VALUE: WebApiSnapshot = WebApiSnapshot::PayloadField {
    layout: PAYLOAD,
    index: DESCENT,
    slot: TEXT_METRICS_DESCENT_SLOT,
    property: "TextMetrics.actualBoundingBoxDescent",
};

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::TextMetrics, enumerable, signature)]
struct TextMetricsPrototypeDeclaration {
    #[webapi(accessor_property, snapshot = WIDTH_VALUE)]
    width: (),
    #[webapi(accessor_property = "actualBoundingBoxAscent", snapshot = ASCENT_VALUE)]
    actual_bounding_box_ascent: (),
    #[webapi(accessor_property = "actualBoundingBoxDescent", snapshot = DESCENT_VALUE)]
    actual_bounding_box_descent: (),
}

pub fn install_text_metrics_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    PAYLOAD
        .install(scope, web_api_interfaces::TextMetrics::DESCRIPTOR, template)
        .expect("text metrics payload");
    TextMetricsPrototypeDeclaration::initialize_prototype_template(
        scope,
        template.prototype_template(scope),
    );
}
