//! Event dictionaries and payloads independent of DOM dispatch and scheduling.
//!
//! State lives in V8's heap. The embedder supplies its realm clock and wrapper
//! projection, so these bindings do not own Documents, listeners or native hosts.

use std::rc::Rc;

pub mod audio;
pub mod device;
pub mod dispatch_init;
pub mod fallback;
pub mod fetch;
pub mod ice_error_event;
pub mod init;
pub mod kind;
pub mod legacy;
pub mod modifiers;
pub mod progress;
pub mod service_worker;
pub mod speech;
pub mod state;
pub mod subclasses;
pub mod task_priority_change_event;
pub mod ui;
pub mod value;
pub mod webrtc;

use init::EventInit;
use state::{
    define_event_property, event_private_value, mark_event_trusted, new_event_state,
    set_event_private_value,
};

/// An event constructor returns its wrapper only after attaching the private
/// event state. Preserve conversion exceptions and never let V8 substitute a
/// provisional receiver for a failed initialization that returned no object.
pub fn returning_event_constructor<F>(
    initialize: F,
) -> impl Copy
+ for<'s, 'i> Fn(
    &mut v8::PinScope<'s, 'i>,
    v8::FunctionCallbackArguments<'s>,
    v8::ReturnValue<'s>,
)
where
    F: Copy
        + for<'s, 'i> Fn(
            &mut v8::PinScope<'s, 'i>,
            v8::FunctionCallbackArguments<'s>,
            v8::ReturnValue<'s>,
        ),
{
    move |scope, args, rv| {
        if moli_v8_util::js::is_stopping(scope) {
            return;
        }
        v8::tc_scope!(let scope, scope);
        initialize(scope, args, rv);
        if moli_v8_util::js::propagate_termination(scope) {
            return;
        }
        if scope.has_caught() {
            scope.rethrow();
        } else if !rv.get(scope).is_object() {
            moli_v8_util::throw_type_error(scope, "Failed to initialize event wrapper.");
            scope.rethrow();
        }
    }
}

pub fn event_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        moli_v8_util::throw_type_error(
            scope,
            "Failed to construct 'Event': Please use the 'new' operator.",
        );
        return;
    }
    let Some(event_type) = init::event_type_argument(scope, &args, "Event") else {
        return;
    };
    let Some(init) = init::parse_event_dictionary(scope, &args, "Event") else {
        return;
    };
    let state = event_from_init(scope, event_type, init);
    if initialize_event_wrapper(
        scope,
        args.this(),
        state,
        crate::interfaces::Event::DESCRIPTOR,
    )
    .is_some()
    {
        rv.set(args.this().into());
    }
}

/// Build Event state in the selected realm. The dispatch owner sets trust.
pub fn construct_native_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    init: EventInit,
) -> Option<v8::Local<'s, v8::Object>> {
    let event_type = moli_v8_util::v8_string(scope, event_type)?;
    let state = event_from_init(scope, event_type, init);
    new_event_wrapper(scope, state, crate::interfaces::Event::DESCRIPTOR)
}

fn event_from_init<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: v8::Local<'s, v8::String>,
    init: EventInit,
) -> v8::Local<'s, v8::Object> {
    let event = new_event_state(scope);
    initialize_event_object_with_type(scope, event, event_type, init.bubbles, init.cancelable);
    define_event_property(
        scope,
        event,
        "composed",
        v8::Boolean::new(scope, init.composed).into(),
    );
    event
}

/// Build a public wrapper from an initialized private record. Only the
/// native producer chooses the concrete interface.
pub fn new_event_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'s, v8::Object>,
    interface: moli_webapi_declare::WebApiInterfaceDescriptor,
) -> Option<v8::Local<'s, v8::Object>> {
    bind_event_wrapper(scope, None, state, interface)
}

/// Project an existing event into another world. On a wrapper cache miss
/// derive the interface from the original wrapper, never its JS prototype.
pub fn project_event_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let source = crate::interfaces::Event::DESCRIPTOR.resolve_instance(scope, event)?;
    let interface = crate::interfaces::descriptor(source.ty().name())?;
    let backing = state::event_backing(scope, event);
    new_event_wrapper(scope, backing, interface)
}

// Keep a JS constructor's original receiver and its subclass prototype.
// Never rebrand the shared record during base or derived initialization.
fn bind_event_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: Option<v8::Local<'s, v8::Object>>,
    state: v8::Local<'s, v8::Object>,
    interface: moli_webapi_declare::WebApiInterfaceDescriptor,
) -> Option<v8::Local<'s, v8::Object>> {
    if !interface.is_or_inherits(crate::interfaces::Event::DESCRIPTOR) {
        return None;
    }
    let wrapper = match receiver {
        Some(wrapper) => {
            interface.initialize(scope, wrapper).ok()?;
            wrapper
        }
        None => interface.new_instance(scope).ok()?,
    };
    (runtime(scope).initialize_wrapper)(scope, wrapper, state, interface.name())?;
    Some(wrapper)
}

/// Capabilities needed when constructing an Event in a particular realm.
/// Install before exposing event constructors. Callbacks execute in the callee
/// realm and must not retain the supplied local handles.
pub struct EventRuntime {
    /// Returns this realm's DOM high resolution timestamp.
    pub timestamp: for<'s, 'i> fn(&mut v8::PinScope<'s, 'i>) -> f64,
    /// Applies the embedder's native Window predicate, including retained globals.
    pub is_window_receiver:
        for<'s, 'i> fn(&mut v8::PinScope<'s, 'i>, v8::Local<'s, v8::Object>) -> bool,
    /// Samples an accessible event view's layout viewport scroll offset.
    pub window_scroll_offset:
        for<'s, 'i> fn(&mut v8::PinScope<'s, 'i>, v8::Local<'s, v8::Object>) -> (f64, f64),
    /// Attaches the branded wrapper to private state and the embedder's world cache.
    pub initialize_wrapper: for<'s, 'i> fn(
        &mut v8::PinScope<'s, 'i>,
        v8::Local<'s, v8::Object>,
        v8::Local<'s, v8::Object>,
        &'static str,
    ) -> Option<()>,
}

pub fn install_runtime(scope: &mut v8::PinScope<'_, '_>, runtime: EventRuntime) {
    scope.get_current_context().set_slot(Rc::new(runtime));
}

fn runtime(scope: &mut v8::PinScope<'_, '_>) -> Rc<EventRuntime> {
    scope
        .get_current_context()
        .get_slot::<EventRuntime>()
        .expect("install the Event runtime before invoking event bindings")
        .clone()
}

fn initialize_event_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
    state: v8::Local<'s, v8::Object>,
    interface: moli_webapi_declare::WebApiInterfaceDescriptor,
) -> Option<()> {
    bind_event_wrapper(scope, Some(wrapper), state, interface).map(drop)
}

fn initialize_event_object_with_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    event_type: v8::Local<'s, v8::String>,
    bubbles: bool,
    cancelable: bool,
) {
    let timestamp = (runtime(scope).timestamp)(scope);
    state::initialize_event_object_with_type(
        scope, event, event_type, bubbles, cancelable, timestamp,
    );
}

fn initialize_event_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
) {
    let event_type = moli_v8_util::v8_string(scope, event_type).expect("event type value");
    initialize_event_object_with_type(scope, event, event_type, bubbles, cancelable);
}

pub mod idb_version_change_event;
pub mod media_query_list_event;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_constructors_cannot_publish_the_provisional_event() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        v8::scope!(let scope, &mut isolate);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let constructor = v8::Function::new(
            scope,
            returning_event_constructor(|scope, args, mut rv| {
                if args.length() != 0 {
                    rv.set(args.get(0));
                } else if args.is_construct_call() {
                    rv.set(v8::undefined(scope).into());
                }
            }),
        )
        .unwrap();
        for args in [
            vec![],
            vec![v8::null(scope).into()],
            vec![v8::Integer::new(scope, 42).into()],
        ] {
            v8::tc_scope!(let tc, scope);
            assert!(moli_v8_util::js::pending::construct(tc, constructor, &args).is_err());
            assert!(tc.has_caught());
        }
        let object = v8::Object::new(scope);
        assert_eq!(
            moli_v8_util::js::pending::construct(scope, constructor, &[object.into()]).unwrap(),
            object
        );
    }
}
