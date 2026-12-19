use crate::interfaces as web_api_interfaces;
use moli_webapi_declare::{BindError, WebApiFunctionTemplate, WebApiObject, WebApiSnapshot};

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

// The interface ID occupies field zero. Each measurement owns its snapshot.
const WIDTH: usize = 1;
const LEFT: usize = 2;
const RIGHT: usize = 3;
const ASCENT: usize = 4;
const DESCENT: usize = 5;
const FONT_BOUNDING_BOX_ASCENT: usize = 6;
const FONT_BOUNDING_BOX_DESCENT: usize = 7;
const EM_HEIGHT_ASCENT: usize = 8;
const EM_HEIGHT_DESCENT: usize = 9;
const HANGING_BASELINE: usize = 10;
const ALPHABETIC_BASELINE: usize = 11;
const IDEOGRAPHIC_BASELINE: usize = 12;
const FIELD_COUNT: usize = IDEOGRAPHIC_BASELINE + 1;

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
                (FONT_BOUNDING_BOX_ASCENT, self.font_bounding_box_ascent),
                (FONT_BOUNDING_BOX_DESCENT, self.font_bounding_box_descent),
                (EM_HEIGHT_ASCENT, self.em_height_ascent),
                (EM_HEIGHT_DESCENT, self.em_height_descent),
                (HANGING_BASELINE, self.hanging_baseline),
                (ALPHABETIC_BASELINE, self.alphabetic_baseline),
                (IDEOGRAPHIC_BASELINE, self.ideographic_baseline),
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
const FONT_BOUNDING_BOX_ASCENT_VALUE: WebApiSnapshot = WebApiSnapshot::Field {
    index: FONT_BOUNDING_BOX_ASCENT,
    slot: TEXT_METRICS_FONT_BOUNDING_BOX_ASCENT_SLOT,
    property: "TextMetrics.fontBoundingBoxAscent",
};
const FONT_BOUNDING_BOX_DESCENT_VALUE: WebApiSnapshot = WebApiSnapshot::Field {
    index: FONT_BOUNDING_BOX_DESCENT,
    slot: TEXT_METRICS_FONT_BOUNDING_BOX_DESCENT_SLOT,
    property: "TextMetrics.fontBoundingBoxDescent",
};
const EM_HEIGHT_ASCENT_VALUE: WebApiSnapshot = WebApiSnapshot::Field {
    index: EM_HEIGHT_ASCENT,
    slot: TEXT_METRICS_EM_HEIGHT_ASCENT_SLOT,
    property: "TextMetrics.emHeightAscent",
};
const EM_HEIGHT_DESCENT_VALUE: WebApiSnapshot = WebApiSnapshot::Field {
    index: EM_HEIGHT_DESCENT,
    slot: TEXT_METRICS_EM_HEIGHT_DESCENT_SLOT,
    property: "TextMetrics.emHeightDescent",
};
const HANGING_BASELINE_VALUE: WebApiSnapshot = WebApiSnapshot::Field {
    index: HANGING_BASELINE,
    slot: TEXT_METRICS_HANGING_BASELINE_SLOT,
    property: "TextMetrics.hangingBaseline",
};
const ALPHABETIC_BASELINE_VALUE: WebApiSnapshot = WebApiSnapshot::Field {
    index: ALPHABETIC_BASELINE,
    slot: TEXT_METRICS_ALPHABETIC_BASELINE_SLOT,
    property: "TextMetrics.alphabeticBaseline",
};
const IDEOGRAPHIC_BASELINE_VALUE: WebApiSnapshot = WebApiSnapshot::Field {
    index: IDEOGRAPHIC_BASELINE,
    slot: TEXT_METRICS_IDEOGRAPHIC_BASELINE_SLOT,
    property: "TextMetrics.ideographicBaseline",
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
    #[webapi(accessor_property = "fontBoundingBoxAscent", snapshot = FONT_BOUNDING_BOX_ASCENT_VALUE)]
    font_bounding_box_ascent: (),
    #[webapi(accessor_property = "fontBoundingBoxDescent", snapshot = FONT_BOUNDING_BOX_DESCENT_VALUE)]
    font_bounding_box_descent: (),
    #[webapi(accessor_property = "emHeightAscent", snapshot = EM_HEIGHT_ASCENT_VALUE)]
    em_height_ascent: (),
    #[webapi(accessor_property = "emHeightDescent", snapshot = EM_HEIGHT_DESCENT_VALUE)]
    em_height_descent: (),
    #[webapi(accessor_property = "hangingBaseline", snapshot = HANGING_BASELINE_VALUE)]
    hanging_baseline: (),
    #[webapi(accessor_property = "alphabeticBaseline", snapshot = ALPHABETIC_BASELINE_VALUE)]
    alphabetic_baseline: (),
    #[webapi(accessor_property = "ideographicBaseline", snapshot = IDEOGRAPHIC_BASELINE_VALUE)]
    ideographic_baseline: (),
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
