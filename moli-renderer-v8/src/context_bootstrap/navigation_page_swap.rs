use super::navigation_handler_callbacks::{
    navigation_handler_array_is_empty, push_navigation_handler, run_navigation_handler_array,
};
use super::navigation_lifecycle::{
    finish_navigation_error_events, navigation_attempt_id_from_slot,
};
use super::navigation_window::runtime_window_dispatch_scope;
use crate::util::{context_host_ptr_from_global_bridge, get_private_object, set_private_value};
use crate::{web_api_interfaces, webidl};
use moli_webapi_declare::WebApiObject;

pub(super) const HANDLERS_SLOT: &str = "__lmNavigateEventPageSwapHandlers";
const RESTORE_SLOT: &str = "__lmNavigateEventRestoreCallbacks";
const CONTROLLER_SLOT: &str = "__lmNavigationPageSwapController";
const EVENT_SLOT: &str = "__lmPageSwapEvent";
const ATTEMPT_SLOT: &str = "__lmPageSwapAttempt";

#[derive(WebApiObject)]
#[webapi(prototype = "Object", interface = web_api_interfaces::NavigationDeferPageSwapController)]
struct PageSwapControllerDeclaration<'scope> {
    #[webapi(slot = EVENT_SLOT)]
    event: v8::Local<'scope, v8::Object>,
    #[webapi(slot = ATTEMPT_SLOT)]
    attempt: v8::Local<'scope, v8::BigInt>,
    #[webapi(method, length = 1, enumerable, callback = add_restore_callback, data = object)]
    add_restore_callback: (),
}

fn add_restore_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let handler = match webidl::convert::<webidl::WebIdlCallbackFunction>(
        scope,
        args.get(0),
        webidl::Context::argument("NavigationDeferPageSwapController.addRestoreCallback", 1),
    ) {
        Ok(handler) => handler,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    if let Ok(controller) = v8::Local::<v8::Object>::try_from(args.data())
        && let Some(event) = get_private_object(scope, controller, EVENT_SLOT)
    {
        let _residence = push_navigation_handler(scope, event, RESTORE_SLOT, handler);
    }
}

pub(super) fn run_handlers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    event: v8::Local<'s, v8::Object>,
    signal: v8::Local<'s, v8::Object>,
) {
    if navigation_handler_array_is_empty(scope, event, HANDLERS_SLOT) {
        return;
    }
    let Some(dispatch) = runtime_window_dispatch_scope(scope, owner) else {
        return;
    };
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let Some(attempt) = unsafe { &mut *host_ptr }.defer_page_swap(dispatch) else {
        return;
    };
    let id = v8::BigInt::new_from_u64(scope, attempt.raw());
    let controller = PageSwapControllerDeclaration::new(event, id)
        .bind(scope)
        .expect("page swap controller declaration should bind");
    // Install the controller before calling script. A handler can synchronously
    // stop this navigation or start another one in the same Window.
    set_private_value(scope, signal, CONTROLLER_SLOT, controller.into());
    let (_, result) =
        run_navigation_handler_array(scope, event, HANDLERS_SLOT, &[controller.into()]);
    // Both fulfillment of all handlers and the first rejection release the swap.
    if let Some(promise) = result.and_then(|value| v8::Local::<v8::Promise>::try_from(value).ok())
        && let Some(resume) = v8::Function::builder(resume_page_swap)
            .data(controller.into())
            .build(scope)
        && promise.then2(scope, resume, resume).is_some()
    {
        return;
    }
    unsafe { &mut *host_ptr }.settle_page_swap(attempt, true);
}

fn resume_page_swap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Ok(controller) = v8::Local::<v8::Object>::try_from(args.data())
        && let Some(id) = navigation_attempt_id_from_slot(scope, controller, ATTEMPT_SLOT)
        && let Some(host_ptr) = context_host_ptr_from_global_bridge(scope)
    {
        // A top-level navigation normally fires pagehide before handoff. Hold
        // that event with the handoff and ignore reactions for retired attempts.
        if unsafe { &mut *host_ptr }.resumes_top_level_page_swap(id) {
            let owner = scope.get_current_context().global(scope);
            super::navigation_events::dispatch_pagehide_for_runtime_owner(scope, owner);
        }
        unsafe { &mut *host_ptr }.settle_page_swap(id, true);
    }
}

pub(super) fn has_controller<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    signal: Option<v8::Local<'s, v8::Object>>,
) -> bool {
    signal
        .and_then(|signal| get_private_object(scope, signal, CONTROLLER_SLOT))
        .is_some()
}

pub(super) fn abort_navigation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    signal: Option<v8::Local<'s, v8::Object>>,
    error: v8::Local<'s, v8::Value>,
    href: &str,
    cancel_load: bool,
) {
    let controller = signal.and_then(|signal| get_private_object(scope, signal, CONTROLLER_SLOT));
    if let Some(controller) = controller
        && let Some(id) = navigation_attempt_id_from_slot(scope, controller, ATTEMPT_SLOT)
        && let Some(host_ptr) = context_host_ptr_from_global_bridge(scope)
    {
        unsafe { &mut *host_ptr }.settle_page_swap(id, !cancel_load);
    }
    if let Some(signal) = signal {
        crate::native_bridge::abort::abort_signal(scope, signal, error);
    }
    finish_navigation_error_events(scope, navigation, error, href);
    if let Some(controller) = controller
        && let Some(event) = get_private_object(scope, controller, EVENT_SLOT)
    {
        set_private_value(scope, controller, EVENT_SLOT, v8::undefined(scope).into());
        let (_, result) = run_navigation_handler_array(scope, event, RESTORE_SLOT, &[]);
        if let Some(promise) =
            result.and_then(|value| v8::Local::<v8::Promise>::try_from(value).ok())
        {
            super::navigation_result::suppress_unhandled_rejection(scope, promise);
        }
    }
}
