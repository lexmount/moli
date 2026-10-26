use super::*;
use crate::util::v8str;

pub(in crate::context_bootstrap) struct WindowConsole;

impl crate::console_forwarding::ConsoleOverrides for WindowConsole {
    const SLOT: &'static str = WINDOW_ORIGINAL_CONSOLE_SLOT;
    const METHODS: &'static [&'static str] = &[
        "log",
        "info",
        "warn",
        "error",
        "debug",
        "trace",
        "clear",
        "assert",
        "table",
        "dir",
        "dirxml",
        "time",
        "timeLog",
        "timeEnd",
        "count",
        "countReset",
        "group",
        "groupCollapsed",
        "groupEnd",
        "profile",
        "profileEnd",
    ];

    fn invoke<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        args: &v8::FunctionCallbackArguments<'s>,
        method: &'static str,
    ) {
        match method {
            "clear" => return,
            "assert" if args.get(0).boolean_value(scope) => return,
            "groupEnd" | "profile" | "profileEnd" => {}
            _ => append_console_message(scope, args, method),
        }
        call_original_console_method(scope, args, method);
    }
}

fn call_original_console_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    method_name: &'static str,
) {
    let mut forwarded_args = Vec::with_capacity(args.length().max(0) as usize);
    for index in 0..args.length() {
        forwarded_args.push(args.get(index));
    }
    let method_name = v8str(scope, method_name);
    forward_native_console_arguments(
        scope,
        &forwarded_args,
        method_name,
        WINDOW_ORIGINAL_CONSOLE_SLOT,
    );
}
