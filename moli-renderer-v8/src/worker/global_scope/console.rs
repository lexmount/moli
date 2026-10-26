//! Worker console bindings and forwarding to captured native console methods.

use super::*;

const WORKER_ORIGINAL_CONSOLE_SLOT: &str = "__moliWorkerOriginalConsole";

struct WorkerConsole;

impl crate::console_forwarding::ConsoleOverrides for WorkerConsole {
    const SLOT: &'static str = WORKER_ORIGINAL_CONSOLE_SLOT;
    const METHODS: &'static [&'static str] = &[
        "log",
        "info",
        "warn",
        "error",
        "debug",
        "trace",
        "time",
        "timeLog",
        "timeEnd",
        "count",
        "countReset",
        "profile",
        "profileEnd",
    ];

    fn invoke<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        args: &v8::FunctionCallbackArguments<'s>,
        method: &'static str,
    ) {
        if !matches!(method, "profile" | "profileEnd") {
            report_worker_console_message(scope, args, method);
        }
        let name = v8str(scope, method);
        call_original_worker_console_method(scope, args, name);
    }
}

pub(super) fn install_console<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> Result<()> {
    let console =
        crate::console_forwarding::install_console_overrides::<WorkerConsole>(scope, global)?;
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

fn report_worker_console_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    level: &'static str,
) {
    let text = format_console_args(scope, args);
    let message = format!("{level}: {text}");
    let arg_snapshots = console_arg_snapshots_json(scope, args);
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
