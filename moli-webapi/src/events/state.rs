//! V8-managed Event state shared by payload bindings and the host dispatcher.
//! Only fixed private symbols are retained on the isolate. Event values
//! and their wrappers stay on the JavaScript heap.

use crate::interfaces as web_api_interfaces;
use moli_v8_util::{
    CachedPrivateSlot, get_private_value, set_private_value, throw_type_error, v8_string, v8str,
};
use moli_webapi_declare::WebApiObject;

const EVENT_FLAGS_SLOT: &str = "__moliEventFlags";
pub const EVENT_COMPOSED_PATH_SLOT: &str = "__lmCp";
const EVENT_INITIALIZED_SLOT: &str = "__moliEventInitialized";
const EVENT_TRUSTED_PRIVATE_SLOT: &str = "__moliEventTrusted";
const EVENT_TIMESTAMP_PRIVATE_SLOT: &str = "__moliEventTimeStamp";
const EVENT_IS_TRUSTED_GETTER_FUNCTION_SLOT: &str = "__moliEventIsTrustedGetterFunction";
/// Private link to a fully constructed event state. Use [`attach_event_backing`]
/// when publishing a wrapper so its state is validated before any getter runs.
pub const EVENT_BACKING_SLOT: &str = "__moliEventBacking";
pub const EVENT_MOUSE_POSITIONLESS_SLOT: &str = "__moliMouseEventPositionless";
pub const MOUSE_EVENT_RELATIVE_POSITION_SLOT: &str = "__moliMouseEventRelativePosition";

struct EventBacking;
impl CachedPrivateSlot for EventBacking {
    const NAME: &'static str = EVENT_BACKING_SLOT;
}

struct Flags;
impl CachedPrivateSlot for Flags {
    const NAME: &'static str = EVENT_FLAGS_SLOT;
}

struct Initialized;
impl CachedPrivateSlot for Initialized {
    const NAME: &'static str = EVENT_INITIALIZED_SLOT;
}

struct Trusted;
impl CachedPrivateSlot for Trusted {
    const NAME: &'static str = EVENT_TRUSTED_PRIVATE_SLOT;
}

struct ComposedPath;
impl CachedPrivateSlot for ComposedPath {
    const NAME: &'static str = EVENT_COMPOSED_PATH_SLOT;
}

// Only platform activation events expose integral coordinates. Keep the
// underlying point intact for frame transforms and target-relative offsets.
struct ActivationCoordinates;
impl CachedPrivateSlot for ActivationCoordinates {
    const NAME: &'static str = "__moliActivationCoordinates";
}

struct MouseRelativePosition;
impl CachedPrivateSlot for MouseRelativePosition {
    const NAME: &'static str = MOUSE_EVENT_RELATIVE_POSITION_SLOT;
}

/// Bind a wrapper to event state only after the initialization marker exists.
/// A false marker from Document.createEvent is valid until initEvent is called.
pub fn attach_event_backing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
    backing: v8::Local<'s, v8::Object>,
) -> Option<()> {
    Initialized::get(scope, backing)?;
    let key = EventBacking::key(scope)?;
    wrapper
        .set_private(scope, key, backing.into())?
        .then_some(())
}

pub fn event_backing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'_, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    EventState::new(scope, event).backing()
}

// These bits live together on the backing object. Never retain a snapshot
// across a listener call, which can change propagation or cancellation.
const DISPATCHING: u32 = 1;
const STOP: u32 = 2;
const IMMEDIATE: u32 = 4;
const PASSIVE: u32 = 8;

#[derive(Clone, Copy)]
pub struct DispatchFlags(u32);

impl DispatchFlags {
    pub fn dispatching(self) -> bool {
        self.0 & DISPATCHING != 0
    }

    pub fn propagation_stopped(self) -> bool {
        self.0 & STOP != 0
    }

    pub fn immediate_propagation_stopped(self) -> bool {
        self.0 & IMMEDIATE != 0
    }

    pub fn passive(self) -> bool {
        self.0 & PASSIVE != 0
    }
}

/// A handle-scope view of the event and its world-independent state. Only
/// the handles are cached. Listener calls can change the state at any time.
#[derive(Clone, Copy)]
pub struct EventState<'s> {
    pub event: v8::Local<'s, v8::Object>,
    backing: v8::Local<'s, v8::Object>,
}

impl<'s> EventState<'s> {
    pub fn new(scope: &mut v8::PinScope<'s, '_>, event: v8::Local<'_, v8::Object>) -> Self {
        let event = v8::Local::new(scope, event);
        let target = moli_webapi_declare::web_api_object_target(scope, event).unwrap_or(event);
        let backing = EventBacking::get_object(scope, target).unwrap_or(target);
        Self { event, backing }
    }

    /// A wrapper's private link has already passed attach_event_backing.
    /// Plain events carry their state directly and still need the marker check.
    pub fn for_accessor(
        scope: &mut v8::PinScope<'s, '_>,
        event: v8::Local<'s, v8::Object>,
    ) -> Option<Self> {
        let backing = EventBacking::get_object(scope, event)
            .or_else(|| Initialized::get(scope, event).map(|_| event))?;
        Some(Self { event, backing })
    }

    pub fn backing(self) -> v8::Local<'s, v8::Object> {
        self.backing
    }

    /// Only private backing fields can be updated without invoking author accessors.
    pub fn has_private_backing(self) -> bool {
        self.event != self.backing
    }

    pub(super) fn set_activation_coordinates(self, scope: &mut v8::PinScope<'s, '_>, active: bool) {
        ActivationCoordinates::set(scope, self.backing, v8::Boolean::new(scope, active).into());
    }

    pub fn has_activation_coordinates(self, scope: &mut v8::PinScope<'s, '_>) -> bool {
        ActivationCoordinates::get(scope, self.backing).is_some_and(|value| value.is_true())
    }

    pub fn initialized(self, scope: &mut v8::PinScope<'s, '_>) -> Option<bool> {
        Initialized::get(scope, self.backing).map(|value| value.boolean_value(scope))
    }

    pub fn get(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        key: &'static str,
    ) -> Option<v8::Local<'s, v8::Value>> {
        self.backing.get(scope, v8str(scope, key).into())
    }

    pub fn event_type(self, scope: &mut v8::PinScope<'s, '_>) -> Option<String> {
        let value = self.get(scope, "type")?;
        if value.is_null_or_undefined() {
            return None;
        }
        Some(value.to_string(scope)?.to_rust_string_lossy(scope))
    }

    pub fn boolean(self, scope: &mut v8::PinScope<'s, '_>, key: &'static str) -> bool {
        self.get(scope, key)
            .is_some_and(|value| value.boolean_value(scope))
    }

    pub fn set(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        key: &'static str,
        value: v8::Local<'_, v8::Value>,
    ) {
        let _ = self.backing.set(scope, v8str(scope, key).into(), value);
    }

    pub fn trusted(self, scope: &mut v8::PinScope<'s, '_>) -> bool {
        Trusted::get(scope, self.backing).is_some_and(|value| value.boolean_value(scope))
    }

    pub fn set_trusted(self, scope: &mut v8::PinScope<'s, '_>, trusted: bool) {
        Trusted::set(scope, self.backing, v8::Boolean::new(scope, trusted).into());
    }

    pub fn set_target(self, scope: &mut v8::PinScope<'s, '_>, value: v8::Local<'_, v8::Value>) {
        set_target_on_backing(scope, self.backing, value);
    }

    pub fn flags(self, scope: &mut v8::PinScope<'s, '_>) -> DispatchFlags {
        let bits = Flags::get(scope, self.backing)
            .and_then(|value| value.uint32_value(scope))
            .unwrap_or_default();
        DispatchFlags(bits)
    }

    fn store_flags(self, scope: &mut v8::PinScope<'s, '_>, flags: u32) {
        Flags::set(
            scope,
            self.backing,
            v8::Integer::new_from_unsigned(scope, flags).into(),
        );
    }

    fn set_bits(self, scope: &mut v8::PinScope<'s, '_>, mask: u32, enabled: bool) {
        let bits = self.flags(scope).0;
        self.store_flags(scope, if enabled { bits | mask } else { bits & !mask });
    }

    pub fn set_passive(self, scope: &mut v8::PinScope<'s, '_>, passive: bool) {
        self.set_bits(scope, PASSIVE, passive);
    }

    pub fn stop_propagation(self, scope: &mut v8::PinScope<'s, '_>) {
        self.set_bits(scope, STOP, true);
    }

    pub fn stop_immediate_propagation(self, scope: &mut v8::PinScope<'s, '_>) {
        self.set_bits(scope, STOP | IMMEDIATE, true);
    }

    /// Start dispatch and report whether propagation was already stopped.
    pub fn begin(self, scope: &mut v8::PinScope<'s, '_>) -> bool {
        let flags = self.flags(scope);
        self.store_flags(scope, flags.0 | DISPATCHING);
        flags.propagation_stopped()
    }

    pub fn set_current_target(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        target: v8::Local<'_, v8::Value>,
        phase: u32,
    ) {
        self.set(scope, "currentTarget", target);
        self.set(
            scope,
            "eventPhase",
            v8::Integer::new_from_unsigned(scope, phase).into(),
        );
    }

    pub fn set_path(self, scope: &mut v8::PinScope<'s, '_>, path: v8::Local<'s, v8::Array>) {
        ComposedPath::set(scope, self.backing, path.into());
    }

    pub fn clear_path(self, scope: &mut v8::PinScope<'s, '_>) {
        // composedPath() creates a fresh array when script actually reads it.
        ComposedPath::set(scope, self.backing, v8::undefined(scope).into());
    }

    pub fn finish(self, scope: &mut v8::PinScope<'s, '_>) {
        self.set_current_target(scope, v8::null(scope).into(), 0);
        self.store_flags(scope, 0);
        self.clear_path(scope);
    }
}

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct InitializedEventHeaderDeclaration<'scope> {
    #[webapi(data_property = "type")]
    event_type: v8::Local<'scope, v8::String>,
    #[webapi(init = "null")]
    target: (),
    #[webapi(init = "null")]
    src_element: (),
    #[webapi(init = "null")]
    current_target: (),
    #[webapi(init = false)]
    default_prevented: (),
}

#[derive(WebApiObject)]
#[webapi(prototype = "Object", interface = web_api_interfaces::Event, data_properties, enumerable)]
struct InitializedEventStateDeclaration {
    bubbles: bool,
    cancelable: bool,
    #[webapi(slot = EVENT_FLAGS_SLOT, init = 0)]
    flags: (),
    #[webapi(slot = EVENT_TRUSTED_PRIVATE_SLOT, init = false)]
    trusted_slot: (),
    #[webapi(slot = EVENT_INITIALIZED_SLOT, init = true)]
    initialized: (),
}

#[derive(Default, WebApiObject)]
#[webapi(plain)]
struct InitializedEventIsTrustedAccessorDeclaration {
    #[webapi(
        accessor_property,
        getter_value = shared_event_is_trusted_getter_function(scope)?,
        enumerable,
        dont_delete
    )]
    is_trusted: (),
}

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct InitializedEventTailDeclaration {
    #[webapi(init = false)]
    composed: (),
    #[webapi(init = 0)]
    event_phase: (),
    #[webapi(slot = EVENT_TIMESTAMP_PRIVATE_SLOT)]
    timestamp_slot: f64,
    #[webapi(slot = EVENT_COMPOSED_PATH_SLOT, init = "undefined")]
    composed_path: (),
}

pub fn define_event_property(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
    key: &'static str,
    value: v8::Local<'_, v8::Value>,
) {
    let event = event_backing(scope, event);
    let _ = event.set(scope, v8str(scope, key).into(), value);
}

pub fn event_is_dispatching<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) -> bool {
    EventState::new(scope, event).flags(scope).dispatching()
}

pub fn set_event_dispatching(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
    dispatching: bool,
) {
    EventState::new(scope, event).set_bits(scope, DISPATCHING, dispatching);
}

pub fn event_initialized<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) -> Option<bool> {
    EventState::new(scope, event).initialized(scope)
}

pub fn set_event_initialized(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
    initialized: bool,
) {
    let event = event_backing(scope, event);
    Initialized::set(scope, event, v8::Boolean::new(scope, initialized).into());
}

pub fn set_event_dispatch_fields<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    event: v8::Local<'s, v8::Object>,
) {
    set_event_dispatch_fields_for_targets(scope, target, target, event);
}

/// Starts an at-target dispatch with a separate target override, such as the
/// Document exposed by a legacy Window event.
pub fn set_event_dispatch_fields_for_targets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    current_target: v8::Local<'s, v8::Object>,
    event: v8::Local<'s, v8::Object>,
) {
    let state = EventState::new(scope, event);
    state.begin(scope);
    state.set_target(scope, target.into());
    state.set_current_target(scope, current_target.into(), 2);
}

pub fn set_event_target(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
    target: v8::Local<'_, v8::Value>,
) {
    EventState::new(scope, event).set_target(scope, target);
}

fn set_target_on_backing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    target: v8::Local<'_, v8::Value>,
) {
    let key = v8str(scope, "target");
    // Keep coordinates observed inside a shadow tree when dispatch clears its target.
    if target.is_object()
        && MouseRelativePosition::get(scope, event).is_some()
        && !event
            .get(scope, key.into())
            .is_some_and(|previous| previous.strict_equals(target))
    {
        clear_mouse_event_relative_position(scope, event);
    }
    let _ = event.set(scope, key.into(), target);
    let _ = event.set(scope, v8str(scope, "srcElement").into(), target);
}

fn clear_mouse_event_relative_position(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
) {
    MouseRelativePosition::set(scope, event, v8::undefined(scope).into());
}

pub fn clear_event_dispatch_fields(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
) {
    let state = EventState::new(scope, event);
    state.set_current_target(scope, v8::null(scope).into(), 0);
    state.set_bits(scope, DISPATCHING, false);
}

pub fn event_internal_bool_flag<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    key: &'static str,
) -> bool {
    event_private_value(scope, event, key).is_some_and(|value| value.is_true())
}

pub fn set_event_internal_flag(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
    key: &'static str,
    value: bool,
) {
    set_event_private_value(scope, event, key, v8::Boolean::new(scope, value).into());
}

pub fn set_event_composed_path<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    path: v8::Local<'s, v8::Array>,
) {
    let event = event_backing(scope, event);
    ComposedPath::set(scope, event, path.into());
}

pub fn clear_event_composed_path<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) {
    EventState::new(scope, event).clear_path(scope);
}

fn event_is_trusted_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(state) = EventState::for_accessor(scope, args.this()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let trusted = state.trusted(scope);
    rv.set(v8::Boolean::new(scope, trusted).into());
}

pub fn event_trusted<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) -> bool {
    EventState::new(scope, event).trusted(scope)
}

pub fn mark_event_trusted(scope: &mut v8::PinScope<'_, '_>, event: v8::Local<'_, v8::Object>) {
    set_event_trusted(scope, event, true);
}

pub fn set_event_trusted(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
    trusted: bool,
) {
    EventState::new(scope, event).set_trusted(scope, trusted);
}

pub fn event_time_stamp<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) -> f64 {
    let event = event_backing(scope, event);
    get_private_value(scope, event, EVENT_TIMESTAMP_PRIVATE_SLOT)
        .and_then(|value| value.number_value(scope))
        .or_else(|| {
            event
                .get_own_property_descriptor(scope, v8str(scope, "timeStamp").into())
                .and_then(|descriptor| v8::Local::<v8::Object>::try_from(descriptor).ok())
                .and_then(|descriptor| descriptor.get(scope, v8str(scope, "value").into()))
                .and_then(|value| value.number_value(scope))
        })
        .unwrap_or(0.0)
}

/// A derived trusted event is associated with the input that created its source.
pub fn inherit_event_time_stamp<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    derived: v8::Local<'s, v8::Object>,
    source: v8::Local<'s, v8::Object>,
) {
    let timestamp = event_time_stamp(scope, source);
    set_event_time_stamp(scope, derived, timestamp);
}

pub fn set_event_time_stamp(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
    timestamp: f64,
) {
    let event = event_backing(scope, event);
    let timestamp = v8::Number::new(scope, timestamp);
    set_private_value(scope, event, EVENT_TIMESTAMP_PRIVATE_SLOT, timestamp.into());
}

pub fn initialize_event_object_with_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    event_type: v8::Local<'s, v8::String>,
    bubbles: bool,
    cancelable: bool,
    timestamp: f64,
) {
    let event = event_backing(scope, event);
    initialize_event_attributes(scope, event, event_type, bubbles, cancelable);
    if !event_has_own_property(scope, event, "isTrusted") {
        define_event_is_trusted_accessor(scope, event);
    }
    InitializedEventTailDeclaration::new(timestamp)
        .initialize(scope, event)
        .expect("initialized event tail declaration should initialize");
}

pub fn reinitialize_event_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    event_type: &[u16],
    bubbles: bool,
    cancelable: bool,
) -> bool {
    let event = event_backing(scope, event);
    // WebIDL arguments have already been converted before this method step.
    if event_is_dispatching(scope, event) {
        return false;
    }
    let Some(event_type) =
        v8::String::new_from_two_byte(scope, event_type, v8::NewStringType::Normal)
    else {
        return false;
    };
    // Creation-only state (including composed and timeStamp) is retained.
    clear_mouse_event_relative_position(scope, event);
    initialize_event_attributes(scope, event, event_type, bubbles, cancelable);
    true
}

fn initialize_event_attributes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    event_type: v8::Local<'s, v8::String>,
    bubbles: bool,
    cancelable: bool,
) {
    InitializedEventHeaderDeclaration::new(event_type)
        .initialize(scope, event)
        .expect("initialized event header declaration should initialize");
    InitializedEventStateDeclaration::new(bubbles, cancelable)
        .initialize(scope, event)
        .expect("initialized event state declaration should initialize");
}

pub fn define_event_is_trusted_accessor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) {
    InitializedEventIsTrustedAccessorDeclaration::default()
        .initialize(scope, event)
        .expect("initialized event isTrusted accessor declaration should initialize");
}

fn shared_event_is_trusted_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Function>, moli_webapi_declare::BindError> {
    let global = scope.get_current_context().global(scope);
    if let Some(getter) = get_private_value(scope, global, EVENT_IS_TRUSTED_GETTER_FUNCTION_SLOT)
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
    {
        return Ok(getter);
    }

    let getter = v8::Function::builder(event_is_trusted_getter_function)
        .length(0)
        .build(scope)
        .ok_or_else(|| {
            moli_webapi_declare::BindError::new("failed to build Event.isTrusted getter")
        })?;
    getter.set_name(v8str(scope, "get isTrusted"));
    set_private_value(
        scope,
        global,
        EVENT_IS_TRUSTED_GETTER_FUNCTION_SLOT,
        getter.into(),
    );
    Ok(getter)
}

fn event_has_own_property(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
    key: &'static str,
) -> bool {
    event
        .has_own_property(scope, v8str(scope, key).into())
        .unwrap_or(false)
}

pub fn new_event_state<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    let null = v8::null(scope);
    moli_webapi_declare::web_api_object_with_prototype(scope, null.into())
}

/// Engine reads bypass public wrappers, including own shadows and getters.
/// Constructors initialize these fields on the private state directly.
pub fn event_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'_, v8::Object>,
    property: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let state = event_backing(scope, event);
    state.get(scope, v8_string(scope, property)?.into())
}

pub fn event_bool_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'_, v8::Object>,
    property: &str,
) -> bool {
    event_attribute(scope, event, property).is_some_and(|value| value.boolean_value(scope))
}

pub fn event_private_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'_, v8::Object>,
    slot: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let state = event_backing(scope, event);
    get_private_value(scope, state, slot)
}

pub fn set_event_private_value(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
    slot: &str,
    value: v8::Local<'_, v8::Value>,
) {
    let state = event_backing(scope, event);
    set_private_value(scope, state, slot, value);
}

/// Returns a value payload without projecting DOM targets or platform objects.
pub fn event_value_attribute_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    read_event_value::<false>(scope, args, rv);
}

pub fn mouse_event_coordinate_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    read_event_value::<true>(scope, args, rv);
}

fn read_event_value<'s, const COORDINATE: bool>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(state) = EventState::for_accessor(scope, args.this()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    if let Some(value) = state.backing().get(scope, args.data()) {
        if COORDINATE
            && !value.is_int32()
            && state.has_activation_coordinates(scope)
            && let Some(number) = value.number_value(scope)
        {
            rv.set_double(number.floor());
        } else {
            rv.set(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn getter_state_requires_a_marker_before_a_wrapper_is_published() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(v8::CreateParams::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let backing = v8::Object::new(scope);
        let wrapper = v8::Object::new(scope);
        assert!(attach_event_backing(scope, wrapper, backing).is_none());
        assert!(EventState::for_accessor(scope, wrapper).is_none());
        assert!(EventState::for_accessor(scope, backing).is_none());
        set_event_initialized(scope, backing, false);
        attach_event_backing(scope, wrapper, backing).unwrap();
        for event in [backing, wrapper] {
            let state = EventState::for_accessor(scope, event).unwrap();
            assert_eq!(state.backing(), backing);
            assert_eq!(state.initialized(scope), Some(false));
        }
        set_event_initialized(scope, wrapper, true);
        assert_eq!(
            EventState::new(scope, backing).initialized(scope),
            Some(true)
        );
    }

    #[test]
    fn dispatch_keys_follow_the_backing_event_and_observe_reentrant_changes() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(v8::CreateParams::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let backing = v8::Object::new(scope);
        let wrapper = v8::Object::new(scope);
        let target = v8::Object::new(scope);
        set_private_value(scope, wrapper, EVENT_BACKING_SLOT, backing.into());
        set_event_initialized(scope, backing, true);
        let state = EventState::new(scope, wrapper);
        assert_eq!(state.backing(), backing);
        assert_eq!(state.initialized(scope), Some(true));
        state.set_trusted(scope, true);
        assert!(event_trusted(scope, backing));
        assert!(!state.begin(scope));
        assert!(event_is_dispatching(scope, backing));
        state.set_passive(scope, true);
        EventState::new(scope, backing).stop_immediate_propagation(scope);
        let flags = state.flags(scope);
        assert!(flags.dispatching() && flags.passive());
        assert!(flags.propagation_stopped() && flags.immediate_propagation_stopped());
        state.set_passive(scope, false);
        assert!(state.flags(scope).propagation_stopped());
        let path = v8::Array::new(scope, 0);
        state.set_path(scope, path);
        assert!(
            get_private_value(scope, backing, EVENT_COMPOSED_PATH_SLOT)
                .unwrap()
                .strict_equals(path.into())
        );
        set_private_value(
            scope,
            backing,
            MOUSE_EVENT_RELATIVE_POSITION_SLOT,
            target.into(),
        );
        state.set_target(scope, target.into());
        assert!(get_private_value(scope, backing, MOUSE_EVENT_RELATIVE_POSITION_SLOT).is_none());
        state.finish(scope);
        assert!(!event_is_dispatching(scope, backing));
        assert_eq!(state.flags(scope).0, 0);
        assert!(get_private_value(scope, backing, EVENT_COMPOSED_PATH_SLOT).is_none());
        assert!(event_trusted(scope, backing));
    }
}
