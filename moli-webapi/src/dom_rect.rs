//! DOMRect and DOMRectReadOnly declarations, callbacks, and clone helpers.

use crate::interfaces as web_api_interfaces;
use moli_v8_util::{
    callback_data_index_value, callback_data_item, get_private_value, set_private_value,
    throw_type_error,
};
use moli_webapi_declare::{
    WebApiFunctionTemplate, WebApiInstance, WebApiObject, WebApiObjectDeclaration,
};
use moli_webidl as webidl;
use webidl::WebIdlDictionarySerialize;

const DOM_RECT_X_SLOT: &str = "__moliDomRectX";
const DOM_RECT_Y_SLOT: &str = "__moliDomRectY";
const DOM_RECT_WIDTH_SLOT: &str = "__moliDomRectWidth";
const DOM_RECT_HEIGHT_SLOT: &str = "__moliDomRectHeight";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::DOMRect)]
struct DomRectObjectDeclaration {}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::DOMRectReadOnly)]
struct DomRectReadOnlyObjectDeclaration {}

#[derive(WebApiObject)]
#[webapi(interface = "DOMRectReadOnly")]
struct DomRectReadOnlyObjectDeclaration {
    #[webapi(slot = DOM_RECT_BRAND_SLOT, init = true)]
    brand: (),

    #[webapi(slot = DOM_RECT_X_SLOT)]
    x: f64,
    #[webapi(slot = DOM_RECT_Y_SLOT)]
    y: f64,
    #[webapi(slot = DOM_RECT_WIDTH_SLOT)]
    width: f64,
    #[webapi(slot = DOM_RECT_HEIGHT_SLOT)]
    height: f64,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::DOMRectReadOnly, signature)]
struct DomRectReadOnlyPrototypeDeclaration {
    #[webapi(
        accessor_property,
        resolved_getter = dom_rect_writable_getter_callback,
        data = callback_data_index_value(scope, 0),
        enumerable
    )]
    x: (),
    #[webapi(
        accessor_property,
        resolved_getter = dom_rect_writable_getter_callback,
        data = callback_data_index_value(scope, 1),
        enumerable
    )]
    y: (),
    #[webapi(
        accessor_property,
        resolved_getter = dom_rect_writable_getter_callback,
        data = callback_data_index_value(scope, 2),
        enumerable
    )]
    width: (),
    #[webapi(
        accessor_property,
        resolved_getter = dom_rect_writable_getter_callback,
        data = callback_data_index_value(scope, 3),
        enumerable
    )]
    height: (),
    #[webapi(
        accessor_property,
        resolved_getter = dom_rect_readonly_getter_callback,
        data = callback_data_index_value(scope, 0),
        enumerable
    )]
    top: (),
    #[webapi(
        accessor_property,
        resolved_getter = dom_rect_readonly_getter_callback,
        data = callback_data_index_value(scope, 1),
        enumerable
    )]
    right: (),
    #[webapi(
        accessor_property,
        resolved_getter = dom_rect_readonly_getter_callback,
        data = callback_data_index_value(scope, 2),
        enumerable
    )]
    bottom: (),
    #[webapi(
        accessor_property,
        resolved_getter = dom_rect_readonly_getter_callback,
        data = callback_data_index_value(scope, 3),
        enumerable
    )]
    left: (),
    #[webapi(method = "toJSON", resolved_callback = dom_rect_to_json_callback, length = 0, enumerable)]
    to_json: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::DOMRect, signature)]
struct DomRectPrototypeDeclaration {
    #[webapi(
        accessor_property,
        resolved_getter = dom_rect_writable_getter_callback,
        resolved_setter = dom_rect_setter_callback,
        data = callback_data_index_value(scope, 0),
        enumerable
    )]
    x: (),
    #[webapi(
        accessor_property,
        resolved_getter = dom_rect_writable_getter_callback,
        resolved_setter = dom_rect_setter_callback,
        data = callback_data_index_value(scope, 1),
        enumerable
    )]
    y: (),
    #[webapi(
        accessor_property,
        resolved_getter = dom_rect_writable_getter_callback,
        resolved_setter = dom_rect_setter_callback,
        data = callback_data_index_value(scope, 2),
        enumerable
    )]
    width: (),
    #[webapi(
        accessor_property,
        resolved_getter = dom_rect_writable_getter_callback,
        resolved_setter = dom_rect_setter_callback,
        data = callback_data_index_value(scope, 3),
        enumerable
    )]
    height: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::DOMRectReadOnly, enumerable)]
struct DomRectReadOnlyConstructorDeclaration {
    #[webapi(
        static_method = "fromRect",
        length = 0,
        callback = dom_rect_readonly_from_rect_callback
    )]
    from_rect: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::DOMRect, enumerable)]
struct DomRectConstructorDeclaration {
    #[webapi(
        static_method = "fromRect",
        length = 0,
        callback = dom_rect_from_rect_callback
    )]
    from_rect: (),
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct DomRectJsonDeclaration {
    #[webapi(data_property, enumerable)]
    x: f64,
    #[webapi(data_property, enumerable)]
    y: f64,
    #[webapi(data_property, enumerable)]
    width: f64,
    #[webapi(data_property, enumerable)]
    height: f64,
    #[webapi(data_property, enumerable)]
    top: f64,
    #[webapi(data_property, enumerable)]
    right: f64,
    #[webapi(data_property, enumerable)]
    bottom: f64,
    #[webapi(data_property, enumerable)]
    left: f64,
}

#[derive(Clone, Copy)]
enum DomRectReadonlyAttribute {
    Top,
    Right,
    Bottom,
    Left,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "DOMRect")]
struct DomRectConstructorArgs {
    #[webidl(default = 0.0)]
    x: f64,
    #[webidl(default = 0.0)]
    y: f64,
    #[webidl(default = 0.0)]
    width: f64,
    #[webidl(default = 0.0)]
    height: f64,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "DOMRectReadOnly")]
struct DomRectReadOnlyConstructorArgs {
    #[webidl(default = 0.0)]
    x: f64,
    #[webidl(default = 0.0)]
    y: f64,
    #[webidl(default = 0.0)]
    width: f64,
    #[webidl(default = 0.0)]
    height: f64,
}

#[derive(Clone, Copy, Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "DOMRectInit", snapshot)]
pub struct DomRectInit {
    #[webidl(default = 0.0)]
    #[webidl(snapshot_slot = DOM_RECT_HEIGHT_SLOT)]
    pub height: f64,
    #[webidl(default = 0.0)]
    #[webidl(snapshot_slot = DOM_RECT_WIDTH_SLOT)]
    pub width: f64,
    #[webidl(default = 0.0)]
    #[webidl(snapshot_slot = DOM_RECT_X_SLOT)]
    pub x: f64,
    #[webidl(default = 0.0)]
    #[webidl(snapshot_slot = DOM_RECT_Y_SLOT)]
    pub y: f64,
}

/// Build the DOMRectReadOnly constructor template for a realm installer.
/// Member bindings are installed by [`install_dom_rect_template_bindings`].
pub fn build_dom_rect_readonly_constructor_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
        web_api_interfaces::DOMRectReadOnly,
        dom_rect_readonly_constructor_callback
    ))
    .length(0)
    .build(scope)
}

/// Build the DOMRect constructor template for a realm installer.
/// Member bindings are installed by [`install_dom_rect_template_bindings`].
pub fn build_dom_rect_constructor_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
        web_api_interfaces::DOMRect,
        dom_rect_constructor_callback
    ))
    .length(0)
    .build(scope)
}

fn dom_rect_readonly_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'DOMRectReadOnly': Please use the 'new' operator.",
        );
        return;
    }
    let Some(parsed) = webidl::parse_args::<DomRectReadOnlyConstructorArgs>(scope, &args) else {
        return;
    };
    initialize_rectangle(
        scope,
        DomRectReadOnlyObjectDeclaration::new(),
        Some(args.this()),
        [parsed.x, parsed.y, parsed.width, parsed.height],
    );
    rv.set(args.this().into());
}

fn dom_rect_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'DOMRect': Please use the 'new' operator.",
        );
        return;
    }
    let Some(parsed) = webidl::parse_args::<DomRectConstructorArgs>(scope, &args) else {
        return;
    };
    initialize_rectangle(
        scope,
        DomRectObjectDeclaration::new(),
        Some(args.this()),
        [parsed.x, parsed.y, parsed.width, parsed.height],
    );
    rv.set(args.this().into());
}

/// Create a mutable rectangle using the current realm's intrinsic prototype.
pub fn build_dom_rect_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> v8::Local<'s, v8::Object> {
    initialize_rectangle(
        scope,
        DomRectObjectDeclaration::new(),
        None,
        [x, y, width, height],
    )
}

/// Create a read-only rectangle using the current realm's intrinsic prototype.
pub fn build_dom_rect_readonly_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> v8::Local<'s, v8::Object> {
    initialize_rectangle(
        scope,
        DomRectReadOnlyObjectDeclaration::new(),
        None,
        [x, y, width, height],
    )
}

fn initialize_rectangle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    declaration: impl WebApiObjectDeclaration<'s>,
    receiver: Option<v8::Local<'s, v8::Object>>,
    values: [f64; 4],
) -> v8::Local<'s, v8::Object> {
    let object = declaration
        .bind_or_initialize(scope, receiver)
        .expect("rectangle declaration should initialize object");
    if object.internal_field_count() == 1 + values.len() {
        for (index, value) in values.into_iter().enumerate() {
            object.set_internal_field(1 + index, v8::Number::new(scope, value).into());
        }
    } else {
        // Standalone embedders without a realm resolver allocate ordinary
        // objects. Keep the dictionary snapshot as their backing store.
        let [x, y, width, height] = values;
        DomRectInit {
            x,
            y,
            width,
            height,
        }
        .initialize_snapshot(scope, object)
        .expect("rectangle state");
    }
    object
}

/// Install the members belonging to either rectangle interface on its template.
/// The realm installer supplies inheritance and interface prototype metadata.
pub fn install_dom_rect_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    if matches!(interface_name, "DOMRect" | "DOMRectReadOnly") {
        assert!(
            template
                .instance_template(scope)
                .set_internal_field_count(1 + RECT_FIELDS.len())
        );
    }
    let prototype = template.prototype_template(scope);
    match interface_name {
        "DOMRectReadOnly" => {
            DomRectReadOnlyConstructorDeclaration::initialize_template(scope, template);
            DomRectReadOnlyPrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        "DOMRect" => {
            DomRectConstructorDeclaration::initialize_template(scope, template);
            DomRectPrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        _ => {}
    }
}

fn dom_rect_readonly_from_rect_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(init) = dom_rect_init_arg(scope, &args, "DOMRectReadOnly.fromRect") else {
        return;
    };
    rv.set(build_dom_rect_readonly_object(scope, init.x, init.y, init.width, init.height).into());
}

fn dom_rect_from_rect_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(init) = dom_rect_init_arg(scope, &args, "DOMRect.fromRect") else {
        return;
    };
    rv.set(build_dom_rect_object(scope, init.x, init.y, init.width, init.height).into());
}

/// Convert an optional rectangle dictionary for geometry API arguments.
pub fn dom_rect_init_arg<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    prefix: &'static str,
) -> Option<DomRectInit> {
    if args.length() == 0 || args.get(0).is_undefined() {
        return Some(DomRectInit::default());
    }
    match webidl::parse_dictionary::<DomRectInit>(
        scope,
        args.get(0),
        webidl::Context::argument(prefix, 1),
    ) {
        Ok(Some(init)) => Some(init),
        Ok(None) => Some(DomRectInit::default()),
        Err(error) => {
            webidl::throw_error(scope, &error);
            None
        }
    }
}

fn dom_rect_writable_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(slot) = callback_data_item(
        scope,
        &args,
        RECT_FIELDS,
        "DOMRect writable attribute slots",
    ) else {
        rv.set_undefined();
        return;
    };
    let receiver = instance.target();
    rv.set(
        slot.get(scope, receiver)
            .unwrap_or_else(|| v8::undefined(scope).into()),
    );
}

fn dom_rect_readonly_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(attribute) = callback_data_item(
        scope,
        &args,
        DOM_RECT_READONLY_ATTRIBUTES,
        "DOMRect readonly attributes",
    ) else {
        rv.set_undefined();
        return;
    };
    let receiver = instance.target();
    let value = dom_rect_readonly_attribute_value(scope, receiver, attribute);
    rv.set(v8::Number::new(scope, value).into());
}

fn dom_rect_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(slot) = callback_data_item(
        scope,
        &args,
        RECT_FIELDS,
        "DOMRect writable attribute slots",
    ) else {
        rv.set_undefined();
        return;
    };
    let receiver = instance.target();
    let value = match webidl::convert::<webidl::UnrestrictedDouble>(
        scope,
        args.get(0),
        webidl::Context::member("DOMRect", slot.key()),
    ) {
        Ok(value) => value.0,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let value = v8::Number::new(scope, value);
    if !receiver.set_internal_field(1 + slot as usize, value.into()) {
        set_private_value(scope, receiver, slot.key(), value.into());
    }
    rv.set_undefined();
}

fn dom_rect_to_json_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let this = instance.target();
    let declaration = DomRectJsonDeclaration {
        x: RectField::X.value(scope, this),
        y: RectField::Y.value(scope, this),
        width: RectField::Width.value(scope, this),
        height: RectField::Height.value(scope, this),
        top: dom_rect_readonly_attribute_value(scope, this, DomRectReadonlyAttribute::Top),
        right: dom_rect_readonly_attribute_value(scope, this, DomRectReadonlyAttribute::Right),
        bottom: dom_rect_readonly_attribute_value(scope, this, DomRectReadonlyAttribute::Bottom),
        left: dom_rect_readonly_attribute_value(scope, this, DomRectReadonlyAttribute::Left),
    };
    let Ok(object) = declaration.bind(scope) else {
        return;
    };
    rv.set(object.into());
}

fn dom_rect_readonly_attribute_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    attribute: DomRectReadonlyAttribute,
) -> f64 {
    match attribute {
        DomRectReadonlyAttribute::Top => {
            let y = RectField::Y.value(scope, object);
            let height = RectField::Height.value(scope, object);
            dom_rect_min(y, y + height)
        }
        DomRectReadonlyAttribute::Right => {
            let x = RectField::X.value(scope, object);
            let width = RectField::Width.value(scope, object);
            dom_rect_max(x, x + width)
        }
        DomRectReadonlyAttribute::Bottom => {
            let y = RectField::Y.value(scope, object);
            let height = RectField::Height.value(scope, object);
            dom_rect_max(y, y + height)
        }
        DomRectReadonlyAttribute::Left => {
            let x = RectField::X.value(scope, object);
            let width = RectField::Width.value(scope, object);
            dom_rect_min(x, x + width)
        }
    }
}

fn dom_rect_min(lhs: f64, rhs: f64) -> f64 {
    if lhs.is_nan() || rhs.is_nan() {
        f64::NAN
    } else {
        lhs.min(rhs)
    }
}

fn dom_rect_max(lhs: f64, rhs: f64) -> f64 {
    if lhs.is_nan() || rhs.is_nan() {
        f64::NAN
    } else {
        lhs.max(rhs)
    }
}

#[derive(Clone, Copy)]
enum RectField {
    X,
    Y,
    Width,
    Height,
}

const RECT_FIELDS: &[RectField] = &[
    RectField::X,
    RectField::Y,
    RectField::Width,
    RectField::Height,
];

impl RectField {
    fn key(self) -> &'static str {
        match self {
            Self::X => DOM_RECT_X_SLOT,
            Self::Y => DOM_RECT_Y_SLOT,
            Self::Width => DOM_RECT_WIDTH_SLOT,
            Self::Height => DOM_RECT_HEIGHT_SLOT,
        }
    }

    fn get<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
    ) -> Option<v8::Local<'s, v8::Value>> {
        if let Some(value) = object.get_internal_field(scope, 1 + self as usize) {
            return v8::Local::<v8::Value>::try_from(value).ok();
        }
        get_private_value(scope, object, self.key())
    }

    fn value<'s>(self, scope: &mut v8::PinScope<'s, '_>, object: v8::Local<'s, v8::Object>) -> f64 {
        self.get(scope, object)
            .and_then(|value| value.number_value(scope))
            .unwrap_or(0.0)
    }
}

/// Extract native rectangle state and mutability for structured serialization.
pub fn dom_rect_clone_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<(bool, [f64; 4])> {
    let instance = WebApiInstance::from_object(scope, object)?;
    dom_rect_clone_data_from_instance(scope, instance)
}

pub(crate) fn dom_rect_clone_data_from_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> Option<(bool, [f64; 4])> {
    if !instance.implements(scope, web_api_interfaces::DOMRectReadOnly::DESCRIPTOR) {
        return None;
    }
    let object = instance.target();
    let mutable = instance.implements(scope, web_api_interfaces::DOMRect::DESCRIPTOR);
    Some((
        mutable,
        [
            RectField::X.value(scope, object),
            RectField::Y.value(scope, object),
            RectField::Width.value(scope, object),
            RectField::Height.value(scope, object),
        ],
    ))
}

/// Restore serialized rectangle state using the current realm's prototype.
pub fn build_dom_rect_clone_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    mutable: bool,
    [x, y, width, height]: [f64; 4],
) -> v8::Local<'s, v8::Object> {
    if mutable {
        build_dom_rect_object(scope, x, y, width, height)
    } else {
        build_dom_rect_readonly_object(scope, x, y, width, height)
    }
}

const DOM_RECT_READONLY_ATTRIBUTES: &[DomRectReadonlyAttribute] = &[
    DomRectReadonlyAttribute::Top,
    DomRectReadonlyAttribute::Right,
    DomRectReadonlyAttribute::Bottom,
    DomRectReadonlyAttribute::Left,
];
