//! Worker console bindings and forwarding to captured native console methods.

use super::*;

const WORKER_ORIGINAL_CONSOLE_SLOT: &str = "__moliWorkerOriginalConsole";
const CONSOLE_LOG_LEVELS: &[&str] = &["log", "info", "warn", "error", "debug", "trace"];

#[derive(Default, WebApiObject)]
#[webapi(plain)]
struct WorkerConsoleOverridesDeclaration {
    #[webapi(method, enumerable, callback = console_log_callback, data = crate::util::callback_data_index_value(scope, 0))]
    log: (),
    #[webapi(method, enumerable, callback = console_log_callback, data = crate::util::callback_data_index_value(scope, 1))]
    info: (),
    #[webapi(method, enumerable, callback = console_log_callback, data = crate::util::callback_data_index_value(scope, 2))]
    warn: (),
    #[webapi(method, enumerable, callback = console_log_callback, data = crate::util::callback_data_index_value(scope, 3))]
    error: (),
    #[webapi(method, enumerable, callback = console_log_callback, data = crate::util::callback_data_index_value(scope, 4))]
    debug: (),
    #[webapi(method, enumerable, callback = console_log_callback, data = crate::util::callback_data_index_value(scope, 5))]
    trace: (),
    #[webapi(method, enumerable, callback = console_label_callback, data = v8str(scope, "time"))]
    time: (),
    #[webapi(method, enumerable, callback = console_label_callback, data = v8str(scope, "timeLog"))]
    time_log: (),
    #[webapi(method, enumerable, callback = console_label_callback, data = v8str(scope, "timeEnd"))]
    time_end: (),
    #[webapi(method, enumerable, callback = console_label_callback, data = v8str(scope, "count"))]
    count: (),
    #[webapi(method, enumerable, callback = console_label_callback, data = v8str(scope, "countReset"))]
    count_reset: (),
    #[webapi(method, enumerable, callback = console_profile_callback)]
    profile: (),
    #[webapi(method, enumerable, callback = console_profile_end_callback)]
    profile_end: (),
}

pub(super) fn install_console<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> Result<()> {
    let overrides = WorkerConsoleOverridesDeclaration::default()
        .bind(scope)
        .map_err(|error| anyhow!("failed to create Worker console overrides: {error}"))?;
    let console = crate::console_forwarding::install_console_overrides(
        scope,
        global,
        overrides,
        WORKER_ORIGINAL_CONSOLE_SLOT,
    )?;
    crate::context_bootstrap::initialize_console_namespace(scope, console)?;
    Ok(())
}

fn format_console_args(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
) -> String {
    let mut parts = Vec::new();
    for i in 0..args.length() {
        let val = args.get(i);
        if let Some(s) = val.to_detail_string(scope) {
            parts.push(s.to_rust_string_lossy(scope));
        }
    }
    parts.join(" ")
}

fn console_arg_snapshots_json(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
) -> Vec<serde_json::Value> {
    let mut snapshots = Vec::with_capacity(args.length().max(0) as usize);
    for index in 0..args.length() {
        snapshots.push(crate::context_bootstrap::console_arg_remote_object_json(
            scope,
            args.get(index),
        ));
    }
    snapshots
}

fn console_log_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(level) =
        crate::util::callback_data_item(scope, &args, CONSOLE_LOG_LEVELS, "Worker console method")
    else {
        return;
    };
    let text = format_console_args(scope, &args);
    let message = format!("{level}: {text}");
    let arg_snapshots = console_arg_snapshots_json(scope, &args);
    let stack = crate::context_bootstrap::current_console_stack(scope);
    tracing::trace!("{}", message);
    if let Some(state) = get_worker_state(scope) {
        let parent_tx = state.borrow().parent_tx.clone();
        let _ = parent_tx.send(WorkerToParentMessage::Console(WorkerConsoleMessage {
            message,
            args: arg_snapshots,
            stack,
        }));
    }
    let method_name = v8str(scope, level);
    call_original_worker_console_method(scope, &args, method_name);
}

fn console_label_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((method, arguments)) = crate::context_bootstrap::console_label_arguments(scope, &args)
    else {
        return;
    };
    crate::context_bootstrap::forward_native_console_arguments(
        scope,
        &arguments,
        method,
        WORKER_ORIGINAL_CONSOLE_SLOT,
    );
    rv.set_undefined();
}

fn console_profile_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let method = v8str(scope, "profile");
    call_original_worker_console_method(scope, &args, method);
    rv.set_undefined();
}

fn console_profile_end_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let method = v8str(scope, "profileEnd");
    call_original_worker_console_method(scope, &args, method);
    rv.set_undefined();
}

fn call_original_worker_console_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    method_name: v8::Local<'s, v8::String>,
) {
    let mut forwarded_args = Vec::with_capacity(args.length().max(0) as usize);
    for index in 0..args.length() {
        forwarded_args.push(args.get(index));
    }
    crate::context_bootstrap::forward_native_console_arguments(
        scope,
        &forwarded_args,
        method_name,
        WORKER_ORIGINAL_CONSOLE_SLOT,
    );
}
