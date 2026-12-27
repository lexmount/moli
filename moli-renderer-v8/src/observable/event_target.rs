use crate::event_type::EventType;
use crate::{
    abort_signal_route::ResolvedAbortSignal,
    event_listener_args::{AddEventListenerArgs, AddEventListenerOptions},
    native_bridge::WindowExecutionContextIdentity,
    util::context_host_ptr_from_global_bridge,
    webidl,
    window_host::{capture_window_event_target_receiver, register_event_target_webidl_listener},
};

use super::{callbacks::is_current, state, subscriber_next};

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "ObservableEventListenerOptions")]
struct ObservableEventListenerOptions {
    #[webidl(default = false)]
    capture: bool,
    passive: Option<bool>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "EventTarget.when")]
struct WhenArgs {
    #[webidl(required, name = "type", converter = "raw")]
    event_type: EventType,
    #[webidl(with = options_arg)]
    options: ObservableEventListenerOptions,
}

fn options_arg<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Result<ObservableEventListenerOptions, webidl::WebIdlError> {
    webidl::parse_dictionary(
        scope,
        args.get(index),
        webidl::Context::argument("EventTarget.when", 2),
    )
    .map(Option::unwrap_or_default)
}

/// The source does not own its EventTarget. In particular, keeping an
/// Observable must not keep an otherwise unreachable standalone target alive.
pub(super) struct EventSource {
    target: v8::Weak<v8::Object>,
    event_type: EventType,
    options: webidl::EventListenerOptions,
    // A WindowProxy can survive navigation; retain only the exact identity,
    // never a strong context or a lookup that follows the replacement Window.
    window_identity: Option<WindowExecutionContextIdentity>,
}

pub(super) struct PreparedEventSource<'s> {
    target: v8::Local<'s, v8::Object>,
    event_type: EventType,
    options: webidl::EventListenerOptions,
    window_identity: Option<WindowExecutionContextIdentity>,
}

impl EventSource {
    pub(super) fn prepare<'s>(
        &self,
        scope: &v8::PinScope<'s, '_>,
    ) -> Option<PreparedEventSource<'s>> {
        Some(PreparedEventSource {
            target: self.target.to_local(scope)?,
            event_type: self.event_type.clone(),
            options: self.options,
            window_identity: self.window_identity,
        })
    }
}

pub(crate) fn event_target_when<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let target = args.this();
    // A WindowProxy can change its target during argument conversion. Keep
    // the original realm local to this call, even if the Window is detached.
    let window = context_host_ptr_from_global_bridge(scope).and_then(|host_ptr| {
        let host = unsafe { &*host_ptr };
        let receiver = capture_window_event_target_receiver(scope, target, host)?;
        let identity = receiver
            .resolve_live_binding(host)
            .and_then(|binding| binding.resolve_identity(host));
        Some((target.get_creation_context(scope), identity))
    });
    let Some(call) = webidl::parse_args::<WhenArgs>(scope, &args) else {
        return;
    };
    let (realm, window_identity) = match window {
        Some((Some(realm), identity)) => (realm, identity),
        None if is_current(scope, target) => (scope.get_current_context(), None),
        _ => return,
    };
    // Detached Windows still produce an Observable, but have no live event
    // source. For live Windows, subscribe() revalidates the captured identity.
    let source = (window.is_none() || window_identity.is_some()).then(|| EventSource {
        target: v8::Weak::new(scope, target),
        event_type: call.event_type,
        options: webidl::EventListenerOptions {
            capture: call.options.capture,
            passive: call.options.passive,
            once: false,
        },
        window_identity,
    });
    let scope = &mut v8::ContextScope::new(scope, realm);
    if let Some(observable) = state::new_native_observable(scope, source) {
        rv.set(observable.into());
    }
}

pub(super) fn subscribe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    observable: v8::Local<'s, v8::Object>,
    subscriber: v8::Local<'s, v8::Object>,
) {
    let Some(source) = state::event_source(scope, observable) else {
        return;
    };
    let Some(signal) = state::object_slot(scope, subscriber, state::SIGNAL)
        .and_then(|signal| ResolvedAbortSignal::resolve(scope, signal))
    else {
        return;
    };
    if signal.is_aborted(scope) {
        return;
    }
    let callback = v8::Function::builder(event_listener)
        .length(1)
        .data(subscriber.into())
        .build(scope)
        .expect("Observable event listener should allocate");
    let listener = webidl::convert::<webidl::LocalWebIdlCallbackInterface>(
        scope,
        callback.into(),
        webidl::Context::argument("EventTarget.when", 1),
    )
    .expect("native Observable event listener must convert");

    if let Some(identity) = source.window_identity {
        let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
            return;
        };
        let host = unsafe { &*host_ptr };
        if !host.window_execution_context_identity_is_current(identity) {
            return;
        }
        let Some(binding) = host
            .clone_window_execution_context_binding(
                scope,
                identity.owner(),
                identity.dispatch_scope(),
            )
            .filter(|binding| binding.resolve_identity(host) == Some(identity))
        else {
            return;
        };
        let listener = listener.root(scope);
        let target = v8::Global::new(scope, source.target);
        let signal = v8::Global::new(scope, signal.value());
        binding.with_current_scope(scope, host_ptr, |scope, _| {
            let listener = listener.local(scope);
            let target = v8::Local::new(scope, &target);
            let signal = v8::Local::new(scope, &signal);
            let signal = ResolvedAbortSignal::resolve(scope, signal);
            register_event_target_webidl_listener(
                scope,
                target,
                AddEventListenerArgs {
                    event_type: source.event_type,
                    listener: Some(listener),
                    options: AddEventListenerOptions {
                        options: source.options,
                        signal,
                    },
                },
            );
        });
    } else {
        register_event_target_webidl_listener(
            scope,
            source.target,
            AddEventListenerArgs {
                event_type: source.event_type,
                listener: Some(listener),
                options: AddEventListenerOptions {
                    options: source.options,
                    signal: Some(signal),
                },
            },
        );
    }
}

fn event_listener<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let subscriber = v8::Local::<v8::Object>::try_from(args.data())
        .expect("Observable Subscriber listener data");
    subscriber_next(scope, subscriber, args.get(0));
}
