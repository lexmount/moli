use crate::interfaces as web_api_interfaces;
use moli_v8_util::{get_private_value, throw_type_error};
use moli_webapi_declare::{BindError, WebApiFunctionTemplate, WebApiInstance, WebApiObject};

const TEXT_METRICS_WIDTH_SLOT: &str = "__moliTextMetricsWidth";
const TEXT_METRICS_ASCENT_SLOT: &str = "__moliTextMetricsActualBoundingBoxAscent";
const TEXT_METRICS_DESCENT_SLOT: &str = "__moliTextMetricsActualBoundingBoxDescent";

// The interface ID occupies field zero. Each measurement owns its snapshot.
const WIDTH: usize = 1;
const ASCENT: usize = 2;
const DESCENT: usize = 3;
const FIELD_COUNT: usize = DESCENT + 1;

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
        let (object, _) = interface.allocate(scope, true)?;
        if object.internal_field_count() == FIELD_COUNT {
            for (index, value) in [
                (WIDTH, self.width),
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

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::TextMetrics, enumerable, signature)]
struct TextMetricsPrototypeDeclaration {
    #[webapi(accessor_property, resolved_getter = text_metrics_width_getter)]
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

#[inline(always)]
fn text_metrics_width_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    return_metric(
        scope,
        instance.target(),
        rv,
        WIDTH,
        TEXT_METRICS_WIDTH_SLOT,
        "width",
    );
}

#[inline(always)]
fn text_metrics_ascent_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    return_metric(
        scope,
        instance.target(),
        rv,
        ASCENT,
        TEXT_METRICS_ASCENT_SLOT,
        "actualBoundingBoxAscent",
    );
}

#[inline(always)]
fn text_metrics_descent_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    return_metric(
        scope,
        instance.target(),
        rv,
        DESCENT,
        TEXT_METRICS_DESCENT_SLOT,
        "actualBoundingBoxDescent",
    );
}

#[inline(always)]
fn return_metric<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    field: usize,
    slot: &str,
    name: &str,
) {
    if let Some(value) = target
        .get_internal_field(scope, field)
        .and_then(|data| v8::Local::<v8::Value>::try_from(data).ok())
        .filter(|value| !value.is_undefined())
    {
        rv.set(value);
    } else {
        return_private_metric(scope, target, rv, slot, name);
    }
}

// Standalone hosts may use the original private-slot binding. Keep its
// lookup and error reporting out of the canvas snapshot getter.
#[cold]
fn return_private_metric<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    slot: &str,
    name: &str,
) {
    if let Some(value) = get_private_value(scope, target, slot) {
        rv.set(value);
    } else {
        throw_type_error(
            scope,
            &format!("TextMetrics.{name} called on incompatible receiver."),
        );
    }
}
