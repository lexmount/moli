use super::*;
use crate::util::v8str;
use moli_webapi_declare::{BindError, WebApiObject, WebApiValue};
use std::{cell::RefCell, rc::Rc};

struct PendingWindowConsoleMemory;

pub(in crate::context_bootstrap) fn prepare_window_console_memory<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    console: v8::Local<'s, v8::Object>,
) -> anyhow::Result<()> {
    // Inspector context registration installs the native createTask method.
    // An initial child Window can already have been registered at this point.
    let create_task = crate::util::v8str(scope, "createTask");
    if console.has_real_named_property(scope, create_task.into()) == Some(true) {
        return install_window_console_memory(scope, console);
    }
    scope
        .get_current_context()
        .set_slot(Rc::new(PendingWindowConsoleMemory));
    Ok(())
}

pub(crate) fn install_registered_window_console_memory<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    context: v8::Local<'s, v8::Context>,
) -> anyhow::Result<()> {
    if context
        .remove_slot::<PendingWindowConsoleMemory>()
        .is_none()
    {
        return Ok(());
    }
    let scope = &mut v8::ContextScope::new(scope, context);
    let global = context.global(scope);
    let console = crate::util::get_private_value(scope, global, WINDOW_ORIGINAL_CONSOLE_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .ok_or_else(|| anyhow::anyhow!("Window's original console namespace is missing"))?;
    install_window_console_memory(scope, console)
}

fn install_window_console_memory<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    console: v8::Local<'s, v8::Object>,
) -> anyhow::Result<()> {
    let getter = v8::Function::builder(console_memory_getter)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .side_effect_type(v8::SideEffectType::HasNoSideEffect)
        .build(scope)
        .ok_or_else(|| anyhow::anyhow!("failed to create console.memory getter"))?;
    let setter = v8::Function::builder(console_memory_setter)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .length(1)
        .build(scope)
        .ok_or_else(|| anyhow::anyhow!("failed to create console.memory setter"))?;
    let mut descriptor = v8::PropertyDescriptor::new_from_get_set(getter.into(), setter.into());
    descriptor.set_enumerable(true);
    descriptor.set_configurable(true);
    let key = crate::util::v8str(scope, "memory");
    anyhow::ensure!(
        console.define_property(scope, key.into(), &descriptor) == Some(true),
        "failed to install console.memory"
    );
    Ok(())
}

fn console_memory_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(snapshot) = moli_webapi::performance::memory::legacy_memory_info(scope) {
        rv.set(snapshot.into());
    }
}

fn console_memory_setter(
    _scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    // Blink's legacy setter accepts assignments without replacing the getter.
}

#[derive(Default, WebApiObject)]
#[webapi(plain)]
struct ConsoleNamespaceDeclaration {
    // The Console standard requires an extra empty object between the
    // namespace and this realm's intrinsic Object.prototype.
    #[webapi(prototype, init = "object")]
    prototype: (),
    #[webapi(to_string_tag, readonly, init = string("console"))]
    tag: (),
}

pub(crate) fn initialize_console_namespace<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    console: v8::Local<'s, v8::Object>,
) -> Result<(), BindError> {
    ConsoleNamespaceDeclaration::default().initialize(scope, console)
}

#[derive(crate::webidl::WebIdlArgs)]
#[webidl(prefix = "console")]
struct ConsoleLabelArgs {
    #[webidl(
        default = crate::webidl::DomString16("default".encode_utf16().collect()),
        converter = "raw"
    )]
    label: crate::webidl::DomString16,
}

pub(crate) fn console_label_arguments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<(v8::Local<'s, v8::String>, Vec<v8::Local<'s, v8::Value>>)> {
    let method = v8::Local::<v8::String>::try_from(args.data()).ok()?;
    let parsed = crate::webidl::parse_args::<ConsoleLabelArgs>(scope, args)?;
    let label = parsed.label.to_v8_value(scope)?;
    let mut arguments = vec![label];
    // Only timeLog has a variadic data argument. Conversion occurs once at
    // the WebIDL boundary; the native console receives the resulting string.
    if method.strict_equals(crate::util::v8str(scope, "timeLog").into()) {
        for index in 1..args.length() {
            arguments.push(args.get(index));
        }
    }
    Some((method, arguments))
}

#[derive(Debug, Default)]
pub(crate) struct ConsoleMessageBuffers {
    messages: Vec<String>,
    details: Vec<serde_json::Value>,
}

pub(crate) fn install_console_message_buffers_for_context(context: v8::Local<'_, v8::Context>) {
    let _previous = context.set_slot(Rc::new(RefCell::new(ConsoleMessageBuffers::default())));
}

fn current_console_message_buffers(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<Rc<RefCell<ConsoleMessageBuffers>>> {
    scope
        .get_current_context()
        .get_slot::<RefCell<ConsoleMessageBuffers>>()
}

pub(crate) fn snapshot_console_messages_for_current_context(
    scope: &mut v8::PinScope<'_, '_>,
) -> Vec<String> {
    current_console_message_buffers(scope)
        .map(|buffers| buffers.borrow().messages.clone())
        .unwrap_or_default()
}

pub(crate) fn snapshot_console_message_details_for_current_context(
    scope: &mut v8::PinScope<'_, '_>,
) -> Vec<serde_json::Value> {
    current_console_message_buffers(scope)
        .map(|buffers| buffers.borrow().details.clone())
        .unwrap_or_default()
}

pub(in crate::context_bootstrap) fn append_console_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    level: &str,
) {
    let mut parts = Vec::with_capacity(args.length().max(0) as usize);
    let mut arg_snapshot_values = Vec::with_capacity(parts.capacity());
    for index in 0..args.length() {
        let snapshot = console_arg_remote_object_json(scope, args.get(index));
        parts.push(console_arg_text(&snapshot));
        arg_snapshot_values.push(snapshot);
    }
    let text = parts.join(" ");
    let message = format!("{level}: {text}");
    let stack = current_console_stack(scope);

    if let Some(buffers) = current_console_message_buffers(scope) {
        let mut buffers = buffers.borrow_mut();
        buffers.messages.push(message.clone());
        let mut entry = serde_json::json!({
            "level": level,
            "text": text,
            "message": message,
            "args": arg_snapshot_values.clone(),
        });
        if let Some(stack) = stack.as_deref()
            && let Some(object) = entry.as_object_mut()
        {
            object.insert(
                "stack".to_owned(),
                serde_json::Value::String(stack.to_owned()),
            );
        }
        buffers.details.push(entry);
    }

    record_runtime_observable_console_source_event(scope, message, arg_snapshot_values, stack);
}

pub(crate) fn current_console_stack(scope: &mut v8::PinScope<'_, '_>) -> Option<String> {
    let stack = v8::StackTrace::current_stack_trace(scope, 32)?;
    let mut frames = Vec::with_capacity(stack.get_frame_count());
    for index in 0..stack.get_frame_count() {
        let Some(frame) = stack.get_frame(scope, index) else {
            continue;
        };
        let function_name = frame
            .get_function_name(scope)
            .map(|name| name.to_rust_string_lossy(scope))
            .unwrap_or_default();
        let url = frame
            .get_script_name_or_source_url(scope)
            .map(|name| name.to_rust_string_lossy(scope))
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| "<anonymous>".to_owned());
        let location = format!("{url}:{}:{}", frame.get_line_number(), frame.get_column());
        if function_name.is_empty() {
            frames.push(format!("at {location}"));
        } else {
            frames.push(format!("at {function_name} ({location})"));
        }
    }
    (!frames.is_empty()).then(|| frames.join("\n"))
}

pub(crate) fn console_arg_remote_object_json(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> serde_json::Value {
    if value.is_undefined() {
        return serde_json::json!({ "type": "undefined" });
    }
    if value.is_null() {
        return serde_json::json!({ "type": "object", "subtype": "null", "value": null });
    }
    if value.is_boolean() {
        return serde_json::json!({
            "type": "boolean",
            "value": value.boolean_value(scope),
        });
    }
    if value.is_number() {
        if let Some(number) = value.number_value(scope) {
            if let Some(unserializable) = number_unserializable_value(number) {
                return serde_json::json!({
                    "type": "number",
                    "unserializableValue": unserializable,
                });
            }
            if number.fract() == 0.0 && number >= i64::MIN as f64 && number <= i64::MAX as f64 {
                return serde_json::json!({
                    "type": "number",
                    "value": number as i64,
                });
            }
            return serde_json::json!({
                "type": "number",
                "value": number,
            });
        }
        return serde_json::json!({ "type": "number" });
    }
    if value.is_string() {
        let value = v8::Local::<v8::String>::try_from(value)
            .expect("string console argument")
            .to_rust_string_lossy(scope);
        return serde_json::json!({
            "type": "string",
            "value": value,
        });
    }
    if value.is_function() {
        return serde_json::json!({
            "type": "function",
            "description": console_value_description(scope, value),
        });
    }
    if value.is_symbol() {
        let symbol = v8::Local::<v8::Symbol>::try_from(value).expect("symbol console argument");
        let description = v8::Local::<v8::String>::try_from(symbol.description(scope))
            .map(|description| description.to_rust_string_lossy(scope))
            .unwrap_or_default();
        return serde_json::json!({
            "type": "symbol",
            "description": format!("Symbol({description})"),
        });
    }
    if value.is_big_int() {
        // ToString of a primitive BigInt cannot invoke author conversion hooks.
        let mut description = value
            .to_string(scope)
            .map(|value| value.to_rust_string_lossy(scope))
            .unwrap_or_default();
        description.push('n');
        return serde_json::json!({
            "type": "bigint",
            "unserializableValue": description,
        });
    }

    // This is the renderer-owned reporting snapshot, not the Inspector's
    // RemoteObject. The original V8 console still supplies inspectable objectIds
    // to CDP. Never serialize/coerce objects here: getters, toJSON, conversion
    // hooks and Proxy traps belong to the page, not to log bookkeeping.
    let subtype = if value.is_proxy() {
        Some("proxy")
    } else if value.is_array() {
        Some("array")
    } else if value.is_native_error() {
        Some("error")
    } else if value.is_reg_exp() {
        Some("regexp")
    } else if value.is_date() {
        Some("date")
    } else if value.is_promise() {
        Some("promise")
    } else if value.is_map() {
        Some("map")
    } else if value.is_set() {
        Some("set")
    } else if value.is_typed_array() {
        Some("typedarray")
    } else if value.is_array_buffer() {
        Some("arraybuffer")
    } else {
        None
    };
    let mut object = serde_json::json!({
        "type": "object", "description": console_value_description(scope, value)
    });
    if let Some(subtype) = subtype {
        object["subtype"] = serde_json::json!(subtype);
    }
    object
}

fn console_value_description(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> String {
    // V8 implements ToDetailString with NoSideEffectsToString under a
    // no-script scope. Unlike ToString, this cannot call author conversion
    // hooks, but still retains useful native Error/function descriptions.
    value
        .to_detail_string(scope)
        .map(|value| value.to_rust_string_lossy(scope))
        .unwrap_or_default()
}

fn console_arg_text(snapshot: &serde_json::Value) -> String {
    if let Some(value) = snapshot.get("value") {
        return value
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| value.to_string());
    }
    snapshot
        .get("description")
        .or_else(|| snapshot.get("unserializableValue"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("undefined")
        .to_owned()
}

fn record_runtime_observable_console_source_event(
    scope: &mut v8::PinScope<'_, '_>,
    message: String,
    args: Vec<serde_json::Value>,
    stack: Option<String>,
) {
    let Some(token) = crate::native_bridge::current_runtime_observable_context_token(scope) else {
        return;
    };
    let execution_context_id = i64::from(v8::inspector::V8Inspector::execution_context_id(
        scope.get_current_context(),
    ));
    if execution_context_id == 0 {
        return;
    }
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    unsafe {
        (*host_ptr).record_runtime_observable_console_source_event(
            token,
            execution_context_id,
            message,
            args,
            stack,
        );
    }
}

fn number_unserializable_value(value: f64) -> Option<&'static str> {
    if value.is_nan() {
        Some("NaN")
    } else if value == f64::INFINITY {
        Some("Infinity")
    } else if value == f64::NEG_INFINITY {
        Some("-Infinity")
    } else if value == 0.0 && value.is_sign_negative() {
        Some("-0")
    } else {
        None
    }
}

pub(in crate::context_bootstrap) fn throw_error(scope: &mut v8::PinScope<'_, '_>, message: &str) {
    let Some(message) = v8_string(scope, message) else {
        return;
    };
    let exception = v8::Exception::error(scope, message);
    scope.throw_exception(exception);
}

pub(in crate::context_bootstrap) fn throw_error_exception(
    scope: &mut v8::PinScope<'_, '_>,
    message: &str,
) {
    throw_error(scope, message);
}

pub(crate) fn forward_native_console_arguments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    forwarded_args: &[v8::Local<'s, v8::Value>],
    method_name: v8::Local<'s, v8::String>,
    original_console_slot: &'static str,
) {
    let Some((original_console, method)) =
        crate::console_forwarding::captured_console_method_by_name(
            scope,
            original_console_slot,
            method_name,
        )
    else {
        return;
    };

    let suppress_page_stack_hook = forwarded_args.iter().any(|value| value.is_native_error())
        && error_prepare_stack_trace_has_page_hook(scope);
    if suppress_page_stack_hook {
        scope.set_prepare_stack_trace_callback(inspector_console_stack_without_page_hook);
    }
    let _ = method.call(scope, original_console.into(), forwarded_args);
    if suppress_page_stack_hook {
        scope.clear_prepare_stack_trace_callback();
    }
}

fn error_prepare_stack_trace_has_page_hook(scope: &mut v8::PinScope<'_, '_>) -> bool {
    let global = scope.get_current_context().global(scope);
    let Some(descriptor) = own_property_descriptor(scope, global, "Error") else {
        return false;
    };
    // Inspect descriptor data, never the property itself. Looking for a page
    // hook must not invoke an Error/prepareStackTrace accessor or Proxy trap.
    if own_descriptor_value(scope, descriptor, "get").is_some_and(|v| v.is_function()) {
        return true;
    }
    let Some(error) = own_descriptor_value(scope, descriptor, "value")
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    if error.is_proxy() {
        return true;
    }
    let Some(descriptor) = own_property_descriptor(scope, error, "prepareStackTrace") else {
        return false;
    };
    ["value", "get"].into_iter().any(|key| {
        own_descriptor_value(scope, descriptor, key).is_some_and(|value| value.is_function())
    })
}

fn own_property_descriptor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: &'static str,
) -> Option<v8::Local<'s, v8::Object>> {
    object
        .get_own_property_descriptor(scope, v8str(scope, name).into())
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

fn own_descriptor_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    descriptor: v8::Local<'s, v8::Object>,
    name: &'static str,
) -> Option<v8::Local<'s, v8::Value>> {
    let key = v8str(scope, name);
    if descriptor.has_own_property(scope, key.into()) != Some(true) {
        return None;
    }
    descriptor.get(scope, key.into())
}

fn inspector_console_stack_without_page_hook<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _error: v8::Local<'s, v8::Value>,
    _sites: v8::Local<'s, v8::Array>,
) -> v8::Local<'s, v8::Value> {
    v8::String::empty(scope).into()
}
