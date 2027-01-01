//! DOMQuad values, accessors, bounds, and structured-clone helpers.

use crate::{dom_rect, geometry as geometry_runtime, interfaces as web_api_interfaces};
use moli_v8_util::{
    callback_data_index_value, callback_data_item, get_private_object, throw_type_error,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiInstance, WebApiObject};
use moli_webidl as webidl;

const DOM_QUAD_P1_SLOT: &str = "__moliDomQuadP1";
const DOM_QUAD_P2_SLOT: &str = "__moliDomQuadP2";
const DOM_QUAD_P3_SLOT: &str = "__moliDomQuadP3";
const DOM_QUAD_P4_SLOT: &str = "__moliDomQuadP4";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::DOMQuad, fallback_to_string_tag = "DOMQuad")]
struct DomQuadObjectDeclaration<'scope> {
    #[webapi(slot = DOM_QUAD_P1_SLOT)]
    p1: v8::Local<'scope, v8::Object>,
    #[webapi(slot = DOM_QUAD_P2_SLOT)]
    p2: v8::Local<'scope, v8::Object>,
    #[webapi(slot = DOM_QUAD_P3_SLOT)]
    p3: v8::Local<'scope, v8::Object>,
    #[webapi(slot = DOM_QUAD_P4_SLOT)]
    p4: v8::Local<'scope, v8::Object>,
}

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct DomQuadJsonDeclaration<'scope> {
    p1: v8::Local<'scope, v8::Object>,
    p2: v8::Local<'scope, v8::Object>,
    p3: v8::Local<'scope, v8::Object>,
    p4: v8::Local<'scope, v8::Object>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::DOMQuad, signature)]
struct DomQuadPrototypeDeclaration {
    #[webapi(
        accessor_property,
        resolved_getter = dom_quad_point_getter_callback,
        data = callback_data_index_value(scope, 0),
        enumerable
    )]
    p1: (),
    #[webapi(
        accessor_property,
        resolved_getter = dom_quad_point_getter_callback,
        data = callback_data_index_value(scope, 1),
        enumerable
    )]
    p2: (),
    #[webapi(
        accessor_property,
        resolved_getter = dom_quad_point_getter_callback,
        data = callback_data_index_value(scope, 2),
        enumerable
    )]
    p3: (),
    #[webapi(
        accessor_property,
        resolved_getter = dom_quad_point_getter_callback,
        data = callback_data_index_value(scope, 3),
        enumerable
    )]
    p4: (),

    #[webapi(
        method = "getBounds",
        resolved_callback = dom_quad_get_bounds_callback,
        length = 0,
        enumerable
    )]
    get_bounds: (),

    #[webapi(
        method = "toJSON",
        resolved_callback = dom_quad_to_json_callback,
        length = 0,
        enumerable
    )]
    to_json: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::DOMQuad, enumerable)]
struct DomQuadConstructorDeclaration {
    #[webapi(
        static_method = "fromRect",
        callback = dom_quad_from_rect_callback,
        length = 0
    )]
    from_rect: (),

    #[webapi(
        static_method = "fromQuad",
        callback = dom_quad_from_quad_callback,
        length = 0
    )]
    from_quad: (),
}

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "DOMQuadInit")]
struct DomQuadInit {
    #[webidl(dictionary)]
    p1: geometry_runtime::DomPointInit,
    #[webidl(dictionary)]
    p2: geometry_runtime::DomPointInit,
    #[webidl(dictionary)]
    p3: geometry_runtime::DomPointInit,
    #[webidl(dictionary)]
    p4: geometry_runtime::DomPointInit,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "DOMQuad")]
struct DomQuadConstructorArgs {
    #[webidl(dictionary)]
    p1: geometry_runtime::DomPointInit,
    #[webidl(dictionary)]
    p2: geometry_runtime::DomPointInit,
    #[webidl(dictionary)]
    p3: geometry_runtime::DomPointInit,
    #[webidl(dictionary)]
    p4: geometry_runtime::DomPointInit,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "DOMQuad.fromQuad")]
struct DomQuadFromQuadArgs {
    #[webidl(dictionary)]
    quad: DomQuadInit,
}

pub fn dom_quad_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'DOMQuad': Please use the 'new' operator.",
        );
        return;
    }

    let Some(init) = webidl::parse_args::<DomQuadConstructorArgs>(scope, &args) else {
        return;
    };
    let [p1, p2, p3, p4] =
        [init.p1, init.p2, init.p3, init.p4].map(|point| build_dom_point(scope, point));
    DomQuadObjectDeclaration::new(p1, p2, p3, p4)
        .initialize(scope, args.this())
        .expect("DOMQuad declaration should initialize object");
    rv.set(args.this().into());
}

pub fn install_dom_quad_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    if interface_name != "DOMQuad" {
        return;
    }
    DomQuadConstructorDeclaration::initialize_template(scope, template);
    DomQuadPrototypeDeclaration::initialize_prototype_template(
        scope,
        template.prototype_template(scope),
    );
}

fn dom_quad_from_rect_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(rect) = dom_rect::dom_rect_init_arg(scope, &args, "DOMQuad.fromRect") else {
        return;
    };
    let p1 = point(rect.x, rect.y);
    let p2 = point(rect.x + rect.width, rect.y);
    let p3 = point(rect.x + rect.width, rect.y + rect.height);
    let p4 = point(rect.x, rect.y + rect.height);
    rv.set(build_dom_quad(scope, [p1, p2, p3, p4]).into());
}

fn dom_quad_from_quad_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<DomQuadFromQuadArgs>(scope, &args) else {
        return;
    };
    let DomQuadInit { p1, p2, p3, p4 } = parsed.quad;
    rv.set(build_dom_quad(scope, [p1, p2, p3, p4]).into());
}

fn dom_quad_point_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(slot) = callback_data_item(scope, &args, DOM_QUAD_POINT_SLOTS, "DOMQuad point slots")
    else {
        rv.set_undefined();
        return;
    };
    let Some(point) = get_private_object(scope, instance.target(), slot) else {
        rv.set_undefined();
        return;
    };
    rv.set(point.into());
}

fn dom_quad_get_bounds_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(points) = dom_quad_points_from_instance(scope, instance) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let points = points.map(|point| geometry_runtime::dom_point_init_from_object(scope, point));
    let (x, width) = coordinate_bounds(points.map(|point| point.x));
    let (y, height) = coordinate_bounds(points.map(|point| point.y));
    rv.set(dom_rect::build_dom_rect_object(scope, x, y, width, height).into());
}

fn dom_quad_to_json_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some([p1, p2, p3, p4]) = dom_quad_points_from_instance(scope, instance) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let Ok(object) = DomQuadJsonDeclaration { p1, p2, p3, p4 }.bind(scope) else {
        return;
    };
    rv.set(object.into());
}

fn build_dom_quad<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    points: [geometry_runtime::DomPointInit; 4],
) -> v8::Local<'s, v8::Object> {
    let [p1, p2, p3, p4] = points.map(|point| build_dom_point(scope, point));
    DomQuadObjectDeclaration::new(p1, p2, p3, p4)
        .bind(scope)
        .expect("DOMQuad declaration should bind")
}

fn build_dom_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    point: geometry_runtime::DomPointInit,
) -> v8::Local<'s, v8::Object> {
    geometry_runtime::build_dom_point_object(scope, point.x, point.y, point.z, point.w)
}

fn point(x: f64, y: f64) -> geometry_runtime::DomPointInit {
    geometry_runtime::DomPointInit {
        x,
        y,
        ..Default::default()
    }
}

pub fn dom_quad_points<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<[v8::Local<'s, v8::Object>; 4]> {
    let instance = WebApiInstance::from_object(scope, receiver)?;
    dom_quad_points_from_instance(scope, instance)
}

pub(crate) fn dom_quad_points_from_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> Option<[v8::Local<'s, v8::Object>; 4]> {
    if !instance.implements(scope, web_api_interfaces::DOMQuad::DESCRIPTOR) {
        return None;
    }
    let receiver = instance.target();
    Some([
        get_private_object(scope, receiver, DOM_QUAD_P1_SLOT)?,
        get_private_object(scope, receiver, DOM_QUAD_P2_SLOT)?,
        get_private_object(scope, receiver, DOM_QUAD_P3_SLOT)?,
        get_private_object(scope, receiver, DOM_QUAD_P4_SLOT)?,
    ])
}

pub fn dom_quad_clone_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<[[f64; 4]; 4]> {
    let instance = WebApiInstance::from_object(scope, object)?;
    dom_quad_clone_data_from_instance(scope, instance)
}

pub(crate) fn dom_quad_clone_data_from_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> Option<[[f64; 4]; 4]> {
    let points = dom_quad_points_from_instance(scope, instance)?;
    Some(points.map(|point| {
        let point = geometry_runtime::dom_point_init_from_object(scope, point);
        [point.x, point.y, point.z, point.w]
    }))
}

pub fn build_dom_quad_clone_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    points: [[f64; 4]; 4],
) -> v8::Local<'s, v8::Object> {
    build_dom_quad(
        scope,
        points.map(|[x, y, z, w]| geometry_runtime::DomPointInit { x, y, z, w }),
    )
}

fn coordinate_bounds(values: [f64; 4]) -> (f64, f64) {
    if values.iter().any(|value| value.is_nan()) {
        return (f64::NAN, f64::NAN);
    }
    let minimum = values.into_iter().fold(f64::INFINITY, f64::min);
    let maximum = values.into_iter().fold(f64::NEG_INFINITY, f64::max);
    (minimum, maximum - minimum)
}

const DOM_QUAD_POINT_SLOTS: &[&str] = &[
    DOM_QUAD_P1_SLOT,
    DOM_QUAD_P2_SLOT,
    DOM_QUAD_P3_SLOT,
    DOM_QUAD_P4_SLOT,
];

pub fn build_dom_quad_from_cloned_points<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    [p1, p2, p3, p4]: [v8::Local<'s, v8::Object>; 4],
) -> v8::Local<'s, v8::Object> {
    DomQuadObjectDeclaration::new(p1, p2, p3, p4)
        .bind(scope)
        .expect("cloned DOMQuad points should bind")
}
