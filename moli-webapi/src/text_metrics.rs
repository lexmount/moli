use crate::interfaces as web_api_interfaces;
use moli_webapi_declare::{BindError, WebApiFunctionTemplate, WebApiObject, WebApiSnapshot};

const TEXT_METRICS_WIDTH_SLOT: &str = "__moliTextMetricsWidth";
const TEXT_METRICS_LEFT_SLOT: &str = "__moliTextMetricsActualBoundingBoxLeft";
const TEXT_METRICS_RIGHT_SLOT: &str = "__moliTextMetricsActualBoundingBoxRight";
const TEXT_METRICS_ASCENT_SLOT: &str = "__moliTextMetricsActualBoundingBoxAscent";
const TEXT_METRICS_DESCENT_SLOT: &str = "__moliTextMetricsActualBoundingBoxDescent";

// The interface ID occupies field zero. Each measurement owns its snapshot.
const WIDTH: usize = 1;
const LEFT: usize = 2;
const RIGHT: usize = 3;
const ASCENT: usize = 4;
const DESCENT: usize = 5;
const FIELD_COUNT: usize = DESCENT + 1;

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
}

impl CanvasTextMetricsDeclaration {
    /// Allocate the snapshot in the canvas's realm. Standalone hosts can
    /// continue to use the derived private-slot bindings without this template.
    pub fn bind_for_canvas<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Object>, BindError> {
        let interface = web_api_interfaces::TextMetrics::DESCRIPTOR;
        let (object, _) = interface.allocate(scope, true)?;
        if object.internal_field_count() == FIELD_COUNT {
            for (index, value) in [
                (WIDTH, self.width),
                (LEFT, self.actual_bounding_box_left),
                (RIGHT, self.actual_bounding_box_right),
                (ASCENT, self.actual_bounding_box_ascent),
                (DESCENT, self.actual_bounding_box_descent),
            ] {
                object.set_internal_field(index, v8::Number::new(scope, value).into());
            }
            interface.initialize(scope, object)?;
        } else {
            self.initialize(scope, object)?;
        }
        Ok(object)
    }
}

const WIDTH_VALUE: WebApiSnapshot = WebApiSnapshot::Field {
    index: WIDTH,
    slot: TEXT_METRICS_WIDTH_SLOT,
    property: "TextMetrics.width",
};
const LEFT_VALUE: WebApiSnapshot = WebApiSnapshot::Field {
    index: LEFT,
    slot: TEXT_METRICS_LEFT_SLOT,
    property: "TextMetrics.actualBoundingBoxLeft",
};
const RIGHT_VALUE: WebApiSnapshot = WebApiSnapshot::Field {
    index: RIGHT,
    slot: TEXT_METRICS_RIGHT_SLOT,
    property: "TextMetrics.actualBoundingBoxRight",
};
const ASCENT_VALUE: WebApiSnapshot = WebApiSnapshot::Field {
    index: ASCENT,
    slot: TEXT_METRICS_ASCENT_SLOT,
    property: "TextMetrics.actualBoundingBoxAscent",
};
const DESCENT_VALUE: WebApiSnapshot = WebApiSnapshot::Field {
    index: DESCENT,
    slot: TEXT_METRICS_DESCENT_SLOT,
    property: "TextMetrics.actualBoundingBoxDescent",
};

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::TextMetrics, enumerable, signature)]
struct TextMetricsPrototypeDeclaration {
    #[webapi(accessor_property, snapshot = WIDTH_VALUE)]
    width: (),
    #[webapi(accessor_property = "actualBoundingBoxLeft", snapshot = LEFT_VALUE)]
    actual_bounding_box_left: (),
    #[webapi(accessor_property = "actualBoundingBoxRight", snapshot = RIGHT_VALUE)]
    actual_bounding_box_right: (),
    #[webapi(accessor_property = "actualBoundingBoxAscent", snapshot = ASCENT_VALUE)]
    actual_bounding_box_ascent: (),
    #[webapi(accessor_property = "actualBoundingBoxDescent", snapshot = DESCENT_VALUE)]
    actual_bounding_box_descent: (),
}

pub fn install_text_metrics_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    assert!(
        template
            .instance_template(scope)
            .set_internal_field_count(FIELD_COUNT)
    );
    TextMetricsPrototypeDeclaration::initialize_prototype_template(
        scope,
        template.prototype_template(scope),
    );
}
