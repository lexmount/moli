use crate::events::subclasses::InputEventCoordinates;
use crate::interfaces as web_api_interfaces;
use moli_v8_util::{
    callback_data_index_value, get_private_object, get_private_value, set_private_value, v8str,
};
use moli_v8_util::{callback_data_item, throw_type_error};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiInstance, WebApiObject};
use moli_webidl as webidl;
use webidl::WebIdlDictionarySerialize;

mod list;

const TOUCH_IDENTIFIER_SLOT: &str = "__lmTouchIdentifier";
const TOUCH_TARGET_SLOT: &str = "__lmTouchTarget";
const TOUCH_SCREEN_X_SLOT: &str = "__lmTouchScreenX";
const TOUCH_SCREEN_Y_SLOT: &str = "__lmTouchScreenY";
const TOUCH_CLIENT_X_SLOT: &str = "__lmTouchClientX";
const TOUCH_CLIENT_Y_SLOT: &str = "__lmTouchClientY";
const TOUCH_PAGE_X_SLOT: &str = "__lmTouchPageX";
const TOUCH_PAGE_Y_SLOT: &str = "__lmTouchPageY";
const TOUCH_RADIUS_X_SLOT: &str = "__lmTouchRadiusX";
const TOUCH_RADIUS_Y_SLOT: &str = "__lmTouchRadiusY";
const TOUCH_ROTATION_ANGLE_SLOT: &str = "__lmTouchRotationAngle";
const TOUCH_FORCE_SLOT: &str = "__lmTouchForce";
const TOUCH_ALTITUDE_ANGLE_SLOT: &str = "__lmTouchAltitudeAngle";
const TOUCH_AZIMUTH_ANGLE_SLOT: &str = "__lmTouchAzimuthAngle";
const TOUCH_TYPE_SLOT: &str = "__lmTouchType";

const TOUCH_EVENT_TOUCHES_SLOT: &str = "__lmTouchEventTouches";
const TOUCH_EVENT_TARGET_TOUCHES_SLOT: &str = "__lmTouchEventTargetTouches";
const TOUCH_EVENT_CHANGED_TOUCHES_SLOT: &str = "__lmTouchEventChangedTouches";
#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::Touch)]
struct TouchObjectDeclaration {}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Touch, signature)]
struct TouchPrototypeDeclaration {
    #[webapi(accessor_property, resolved_getter = touch_getter, data = callback_data_index_value(scope, 0), enumerable)]
    identifier: (),
    #[webapi(accessor_property, resolved_getter = touch_getter, data = callback_data_index_value(scope, 1), enumerable)]
    target: (),
    #[webapi(accessor_property, resolved_getter = touch_getter, data = callback_data_index_value(scope, 2), enumerable)]
    screen_x: (),
    #[webapi(accessor_property, resolved_getter = touch_getter, data = callback_data_index_value(scope, 3), enumerable)]
    screen_y: (),
    #[webapi(accessor_property, resolved_getter = touch_getter, data = callback_data_index_value(scope, 4), enumerable)]
    client_x: (),
    #[webapi(accessor_property, resolved_getter = touch_getter, data = callback_data_index_value(scope, 5), enumerable)]
    client_y: (),
    #[webapi(accessor_property, resolved_getter = touch_getter, data = callback_data_index_value(scope, 6), enumerable)]
    page_x: (),
    #[webapi(accessor_property, resolved_getter = touch_getter, data = callback_data_index_value(scope, 7), enumerable)]
    page_y: (),
    #[webapi(accessor_property, resolved_getter = touch_getter, data = callback_data_index_value(scope, 8), enumerable)]
    radius_x: (),
    #[webapi(accessor_property, resolved_getter = touch_getter, data = callback_data_index_value(scope, 9), enumerable)]
    radius_y: (),
    #[webapi(accessor_property, resolved_getter = touch_getter, data = callback_data_index_value(scope, 10), enumerable)]
    rotation_angle: (),
    #[webapi(accessor_property, resolved_getter = touch_getter, data = callback_data_index_value(scope, 11), enumerable)]
    force: (),
    #[webapi(accessor_property, resolved_getter = touch_getter, data = callback_data_index_value(scope, 12), enumerable)]
    altitude_angle: (),
    #[webapi(accessor_property, resolved_getter = touch_getter, data = callback_data_index_value(scope, 13), enumerable)]
    azimuth_angle: (),
    #[webapi(accessor_property, resolved_getter = touch_getter, data = callback_data_index_value(scope, 14), enumerable)]
    touch_type: (),
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::TouchEvent)]
struct TouchEventObjectDeclaration<'scope> {
    #[webapi(slot = TOUCH_EVENT_TOUCHES_SLOT)]
    touches: v8::Local<'scope, v8::Object>,
    #[webapi(slot = TOUCH_EVENT_TARGET_TOUCHES_SLOT)]
    target_touches: v8::Local<'scope, v8::Object>,
    #[webapi(slot = TOUCH_EVENT_CHANGED_TOUCHES_SLOT)]
    changed_touches: v8::Local<'scope, v8::Object>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::TouchEvent, signature)]
struct TouchEventPrototypeDeclaration {
    #[webapi(accessor_property, resolved_getter = touch_event_getter, data = callback_data_index_value(scope, 0), enumerable)]
    touches: (),
    #[webapi(accessor_property, resolved_getter = touch_event_getter, data = callback_data_index_value(scope, 1), enumerable)]
    target_touches: (),
    #[webapi(accessor_property, resolved_getter = touch_event_getter, data = callback_data_index_value(scope, 2), enumerable)]
    changed_touches: (),
    #[webapi(accessor_property, resolved_getter = touch_event_modifier_getter, data = v8str(scope, "altKey"), enumerable)]
    alt_key: (),
    #[webapi(accessor_property, resolved_getter = touch_event_modifier_getter, data = v8str(scope, "metaKey"), enumerable)]
    meta_key: (),
    #[webapi(accessor_property, resolved_getter = touch_event_modifier_getter, data = v8str(scope, "ctrlKey"), enumerable)]
    ctrl_key: (),
    #[webapi(accessor_property, resolved_getter = touch_event_modifier_getter, data = v8str(scope, "shiftKey"), enumerable)]
    shift_key: (),
}

pub const TOUCH_EVENT_PROTOTYPE_ATTRIBUTES: &[&str] =
    <TouchEventPrototypeDeclaration as moli_webapi_declare::WebApiFunctionTemplateDeclaration>::PROTOTYPE_ATTRIBUTE_NAMES;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Touch")]
struct TouchConstructorArgs<'s> {
    #[webidl(
        required,
        dictionary,
        missing_message = "Failed to construct 'Touch': 1 argument required, but only 0 present."
    )]
    init: TouchInitMembers<'s>,
}

#[derive(Default, webidl::WebIdlEnum)]
#[webidl(name = "TouchType")]
enum TouchType {
    #[default]
    Direct,
    Stylus,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "TouchInit", snapshot)]
struct TouchInitMembers<'s> {
    #[webidl(required)]
    #[webidl(snapshot_slot = TOUCH_IDENTIFIER_SLOT)]
    identifier: i32,
    #[webidl(required, interface = web_api_interfaces::EventTarget)]
    #[webidl(snapshot_slot = TOUCH_TARGET_SLOT)]
    target: v8::Local<'s, v8::Object>,
    #[webidl(converter = "double", default = 0.0)]
    #[webidl(snapshot_slot = TOUCH_SCREEN_X_SLOT)]
    screen_x: f64,
    #[webidl(converter = "double", default = 0.0)]
    #[webidl(snapshot_slot = TOUCH_SCREEN_Y_SLOT)]
    screen_y: f64,
    #[webidl(converter = "double", default = 0.0)]
    #[webidl(snapshot_slot = TOUCH_CLIENT_X_SLOT)]
    client_x: f64,
    #[webidl(converter = "double", default = 0.0)]
    #[webidl(snapshot_slot = TOUCH_CLIENT_Y_SLOT)]
    client_y: f64,
    #[webidl(converter = "double", default = 0.0)]
    #[webidl(snapshot_slot = TOUCH_PAGE_X_SLOT)]
    page_x: f64,
    #[webidl(converter = "double", default = 0.0)]
    #[webidl(snapshot_slot = TOUCH_PAGE_Y_SLOT)]
    page_y: f64,
    #[webidl(converter = "float", default = 0.0)]
    #[webidl(snapshot_slot = TOUCH_RADIUS_X_SLOT)]
    radius_x: f32,
    #[webidl(converter = "float", default = 0.0)]
    #[webidl(snapshot_slot = TOUCH_RADIUS_Y_SLOT)]
    radius_y: f32,
    #[webidl(converter = "float", default = 0.0)]
    #[webidl(snapshot_slot = TOUCH_ROTATION_ANGLE_SLOT)]
    rotation_angle: f32,
    #[webidl(converter = "float", default = 0.0)]
    #[webidl(snapshot_slot = TOUCH_FORCE_SLOT)]
    force: f32,
    #[webidl(converter = "double", default = 0.0)]
    #[webidl(snapshot_slot = TOUCH_ALTITUDE_ANGLE_SLOT)]
    altitude_angle: f64,
    #[webidl(converter = "double", default = 0.0)]
    #[webidl(snapshot_slot = TOUCH_AZIMUTH_ANGLE_SLOT)]
    azimuth_angle: f64,
    #[webidl(converter = "enum", default = TouchType::Direct)]
    #[webidl(snapshot_slot = TOUCH_TYPE_SLOT)]
    touch_type: TouchType,
}

pub fn construct_native_touch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    identifier: i32,
    target: v8::Local<'s, v8::Object>,
    coordinates: InputEventCoordinates,
    (page_x, page_y): (f64, f64),
) -> Option<v8::Local<'s, v8::Object>> {
    let InputEventCoordinates {
        screen_x,
        screen_y,
        client_x,
        client_y,
        ..
    } = coordinates;
    if ![screen_x, screen_y, client_x, client_y, page_x, page_y]
        .into_iter()
        .all(f64::is_finite)
    {
        return None;
    }
    // Native input is already typed. Avoid public constructors and dictionary
    // conversion so author getters cannot run while producing trusted input.
    let init = TouchInitMembers {
        identifier,
        target,
        screen_x,
        screen_y,
        client_x,
        client_y,
        page_x,
        page_y,
        radius_x: 0.0,
        radius_y: 0.0,
        rotation_angle: 0.0,
        force: 0.0,
        altitude_angle: 0.0,
        azimuth_angle: 0.0,
        touch_type: TouchType::Direct,
    };
    let touch = TouchObjectDeclaration::new().bind(scope).ok()?;
    init.initialize_snapshot(scope, touch)?;
    Some(touch)
}

fn touch_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(slot) = callback_data_item(scope, &args, TOUCH_PROPERTY_SLOTS, "Touch property slots")
    else {
        rv.set_undefined();
        return;
    };
    let receiver = instance.target();
    match get_private_value(scope, receiver, slot) {
        Some(value) => rv.set(value),
        None => rv.set_undefined(),
    }
}

fn touch_event_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(slot) = callback_data_item(
        scope,
        &args,
        TOUCH_EVENT_PROPERTY_SLOTS,
        "TouchEvent property slots",
    ) else {
        rv.set_undefined();
        return;
    };
    let receiver = crate::events::state::event_backing(scope, instance.target());
    match get_private_value(scope, receiver, slot) {
        Some(value) => rv.set(value),
        None => rv.set_undefined(),
    }
}

fn touch_event_modifier_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let state = crate::events::state::event_backing(scope, instance.target());
    if let Some(value) = state.get(scope, args.data()) {
        rv.set(value);
    }
}

pub fn touch_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'Touch': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        );
        return;
    }
    let touch = args.this();
    let Some(parsed_args) = webidl::parse_args::<TouchConstructorArgs>(scope, &args) else {
        return;
    };
    parsed_args
        .init
        .initialize_snapshot(scope, touch)
        .expect("Touch state");
    web_api_interfaces::initialize(scope, touch, "Touch").expect("Touch brand");

    rv.set(touch.into());
}

pub fn initialize_touch_event_lists<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    touches: &[v8::Local<'s, v8::Object>],
    target_touches: &[v8::Local<'s, v8::Object>],
    changed_touches: &[v8::Local<'s, v8::Object>],
) {
    let touches = list::build(scope, touches);
    let target_touches = list::build(scope, target_touches);
    let changed_touches = list::build(scope, changed_touches);
    TouchEventObjectDeclaration::new(touches, target_touches, changed_touches)
        .initialize(scope, event)
        .expect("TouchEvent declaration should initialize object");
}

fn copy_touch_with_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    touch: v8::Local<'s, v8::Object>,
    target: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let copy = TouchObjectDeclaration::new().bind(scope).ok()?;
    for &slot in TOUCH_PROPERTY_SLOTS {
        let value = if slot == TOUCH_TARGET_SLOT {
            target.into()
        } else {
            get_private_value(scope, touch, slot)?
        };
        set_private_value(scope, copy, slot, value);
    }
    Some(copy)
}

/// A listener can retain a Touch or a TouchList after dispatch. Keep the
/// objects immutable and switch all three lists together on the event.
#[derive(Clone, Copy, PartialEq)]
pub struct TouchEventLists<'s>([v8::Local<'s, v8::Object>; 3]);

impl<'s> TouchEventLists<'s> {
    pub fn read(
        scope: &mut v8::PinScope<'s, '_>,
        backing: v8::Local<'s, v8::Object>,
    ) -> Option<Self> {
        Some(Self([
            get_private_object(scope, backing, TOUCH_EVENT_TOUCHES_SLOT)?,
            get_private_object(scope, backing, TOUCH_EVENT_TARGET_TOUCHES_SLOT)?,
            get_private_object(scope, backing, TOUCH_EVENT_CHANGED_TOUCHES_SLOT)?,
        ]))
    }

    pub fn install(self, scope: &mut v8::PinScope<'s, '_>, backing: v8::Local<'s, v8::Object>) {
        for (slot, list) in TOUCH_EVENT_PROPERTY_SLOTS.iter().zip(self.0) {
            set_private_value(scope, backing, slot, list.into());
        }
    }

    pub fn retarget(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        mut project: impl FnMut(
            &mut v8::PinScope<'s, '_>,
            v8::Local<'s, v8::Object>,
        ) -> Option<v8::Local<'s, v8::Object>>,
    ) -> Option<Self> {
        // The same Touch can occur in both touches and targetTouches.
        let mut mapped = Vec::new();
        let mut lists = self;
        for list in &mut lists.0 {
            let values = list::values(scope, *list)?;
            let mut touches = Vec::with_capacity(values.length() as usize);
            let mut changed = false;
            for index in 0..values.length() {
                let touch =
                    v8::Local::<v8::Object>::try_from(values.get_index(scope, index)?).ok()?;
                let next = if let Some(&(_, next)) =
                    mapped.iter().find(|(original, _)| *original == touch)
                {
                    next
                } else {
                    let target = get_private_object(scope, touch, TOUCH_TARGET_SLOT)?;
                    let adjusted = project(scope, target)?;
                    let next = if adjusted == target {
                        touch
                    } else {
                        copy_touch_with_target(scope, touch, adjusted)?
                    };
                    mapped.push((touch, next));
                    next
                };
                changed |= next != touch;
                touches.push(next);
            }
            if changed {
                *list = list::build(scope, &touches);
            }
        }
        Some(lists)
    }
}

pub fn install_touch_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    let prototype = template.prototype_template(scope);
    match interface_name {
        "Touch" => TouchPrototypeDeclaration::initialize_prototype_template(scope, prototype),
        "TouchList" => {
            list::install(scope, template);
        }
        "TouchEvent" => {
            TouchEventPrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        _ => {}
    }
}

const TOUCH_PROPERTY_SLOTS: &[&str] = &[
    TOUCH_IDENTIFIER_SLOT,
    TOUCH_TARGET_SLOT,
    TOUCH_SCREEN_X_SLOT,
    TOUCH_SCREEN_Y_SLOT,
    TOUCH_CLIENT_X_SLOT,
    TOUCH_CLIENT_Y_SLOT,
    TOUCH_PAGE_X_SLOT,
    TOUCH_PAGE_Y_SLOT,
    TOUCH_RADIUS_X_SLOT,
    TOUCH_RADIUS_Y_SLOT,
    TOUCH_ROTATION_ANGLE_SLOT,
    TOUCH_FORCE_SLOT,
    TOUCH_ALTITUDE_ANGLE_SLOT,
    TOUCH_AZIMUTH_ANGLE_SLOT,
    TOUCH_TYPE_SLOT,
];

const TOUCH_EVENT_PROPERTY_SLOTS: &[&str] = &[
    TOUCH_EVENT_TOUCHES_SLOT,
    TOUCH_EVENT_TARGET_TOUCHES_SLOT,
    TOUCH_EVENT_CHANGED_TOUCHES_SLOT,
];
