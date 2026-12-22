//! Error and event constructors are usable even when there is no adapter.
use super::*;

pub(in crate::context_bootstrap) fn constructor_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    interface: moli_webapi_declare::WebApiInterfaceDescriptor,
) -> v8::Local<'s, v8::FunctionTemplate> {
    macro_rules! constructor {
        ($name:ident, $callback:ident, $length:literal) => {
            v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
                api::$name,
                $callback
            ))
            .length($length)
            .build(scope)
        };
    }
    match interface.name() {
        "GPUValidationError" => constructor!(GPUValidationError, gpu_error, 1),
        "GPUOutOfMemoryError" => constructor!(GPUOutOfMemoryError, gpu_error, 1),
        "GPUInternalError" => constructor!(GPUInternalError, gpu_error, 1),
        "GPUPipelineError" => constructor!(GPUPipelineError, pipeline_error, 1),
        "GPUUncapturedErrorEvent" => constructor!(GPUUncapturedErrorEvent, uncaptured, 2),
        _ => interface.illegal_constructor_template(scope),
    }
}

fn first_argument<'s>(
    scope: &mut Scope<'s, '_>,
    args: &Args<'s>,
) -> Option<v8::Local<'s, v8::String>> {
    if !args.is_construct_call() || args.length() == 0 {
        return invalid(scope, "Expected a constructor argument");
    }
    args.get(0).to_string(scope)
}

fn gpu_error<'s>(scope: &mut Scope<'s, '_>, args: Args<'s>, _: v8::ReturnValue<'s>) {
    if let Some(message) = first_argument(scope, &args) {
        attr(scope, args.this(), "message", message.into());
    }
}

pub(super) fn init_pipeline_error<'s>(
    scope: &mut Scope<'s, '_>,
    obj: Obj<'s>,
    message: &str,
    reason: &str,
) -> Option<()> {
    moli_webapi::dom_exception::initialize_gpu_pipeline_error(scope, obj, message)?;
    attr_str(scope, obj, "reason", reason);
    Some(())
}

fn pipeline_error<'s>(scope: &mut Scope<'s, '_>, args: Args<'s>, _: v8::ReturnValue<'s>) {
    let Some(message) = first_argument(scope, &args) else {
        return;
    };
    let Some(init) = dict(scope, args.get(1)) else {
        return;
    };
    let Some(reason) = text(scope, init, "reason", "") else {
        return;
    };
    if !matches!(reason.as_str(), "validation" | "internal") {
        throw_type_error(scope, "Expected a GPUPipelineErrorReason");
        return;
    }
    let message = message.to_rust_string_lossy(scope);
    init_pipeline_error(scope, args.this(), &message, &reason);
}

fn uncaptured<'s>(scope: &mut Scope<'s, '_>, args: Args<'s>, _: v8::ReturnValue<'s>) {
    let Some(kind) = first_argument(scope, &args) else {
        return;
    };
    let Some(init) = dict(scope, args.get(1)) else {
        return;
    };
    let Some(error) = field(scope, init, "error") else {
        return;
    };
    if !Obj::try_from(error).is_ok_and(|error| api::GPUError::is_instance(scope, error)) {
        throw_type_error(scope, "Expected a GPUError");
        return;
    }
    let kind = kind.to_rust_string_lossy(scope);
    init_uncaptured_error(scope, args.this(), &kind, error);
}

pub(super) fn init_uncaptured_error<'s>(
    scope: &mut Scope<'s, '_>,
    event: Obj<'s>,
    kind: &str,
    error: Val<'s>,
) -> Option<()> {
    use crate::context_bootstrap::events;
    let state = events::new_event_state(scope);
    events::initialize_event_object(scope, state, kind, false, false);
    events::initialize_event_wrapper(scope, event, state, api::GPUUncapturedErrorEvent::NAME)?;
    attr(scope, event, "error", error);
    Some(())
}
