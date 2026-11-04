use std::{rc::Rc, time::Duration};

/// Native event-loop budget query for an IdleDeadline's creating realm.
pub struct IdleDeadlineRuntime {
    pub pending_work_budget:
        for<'s, 'i> fn(&mut v8::PinScope<'s, 'i>, v8::Local<'s, v8::Object>) -> Option<Duration>,
}

pub fn install_runtime(scope: &mut v8::PinScope<'_, '_>, runtime: IdleDeadlineRuntime) {
    scope.get_current_context().set_slot(Rc::new(runtime));
}

use crate::interfaces as web_api_interfaces;
use crate::performance::clock;
use moli_v8_util::get_private_value;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
const IDLE_DEADLINE_DID_TIMEOUT_SLOT: &str = "__moliIdleDeadlineDidTimeout";
const IDLE_DEADLINE_MS_SLOT: &str = "__moliIdleDeadlineMs";
#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::IdleDeadline)]
struct IdleDeadlineDeclaration {
    #[webapi(slot = IDLE_DEADLINE_MS_SLOT)]
    deadline_ms: f64,
    #[webapi(slot = IDLE_DEADLINE_DID_TIMEOUT_SLOT)]
    did_timeout: bool,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::IdleDeadline, enumerable, signature)]
struct IdleDeadlinePrototypeDeclaration {
    #[webapi(
        accessor_property = "didTimeout",
        resolved_getter = window_idle_deadline_did_timeout_getter
    )]
    did_timeout: (),
    #[webapi(
        method,
        length = 0,
        resolved_callback = window_idle_deadline_time_remaining_callback
    )]
    time_remaining: (),
}

pub fn install_idle_deadline_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    IdleDeadlinePrototypeDeclaration::initialize_prototype_template(
        scope,
        template.prototype_template(scope),
    );
}

fn window_idle_deadline_did_timeout_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let deadline = instance.target();
    let did_timeout = get_private_value(scope, deadline, IDLE_DEADLINE_DID_TIMEOUT_SLOT)
        .is_some_and(|value| value.boolean_value(scope));
    rv.set_bool(did_timeout);
}

fn window_idle_deadline_time_remaining_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let deadline = instance.target();
    let Some(clock) = clock::get(scope, deadline) else {
        rv.set(v8::Number::new(scope, 0.0).into());
        return;
    };
    let remaining_ms = get_private_value(scope, deadline, IDLE_DEADLINE_MS_SLOT)
        .and_then(|value| value.number_value(scope))
        .map_or(0.0, |deadline_ms| {
            clock.remaining_millis(deadline_ms, moli_time::monotonic_epoch_millis())
        });
    let pending_work_budget = deadline
        .get_creation_context(scope)
        .and_then(|context| context.get_slot::<IdleDeadlineRuntime>())
        .and_then(|runtime| (runtime.pending_work_budget)(scope, deadline));
    let remaining_ms = pending_work_budget.map_or(remaining_ms, |budget| {
        // Round the duration down so the estimate stays within the time
        // before the next timer or rendering task.
        remaining_ms.min(clock.remaining_millis(budget.as_secs_f64() * 1000.0, 0.0))
    });
    rv.set(v8::Number::new(scope, remaining_ms).into());
}

pub fn build<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    deadline_ms: f64,
    did_timeout: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let deadline = IdleDeadlineDeclaration::new(deadline_ms, did_timeout)
        .bind(scope)
        .ok()?;
    let global = scope.get_current_context().global(scope);
    clock::inherit(scope, deadline, global)?;
    Some(deadline)
}
