use crate::util::{get_private_value, set_private_value, v8str};
use anyhow::{Context, Result, ensure};

#[derive(crate::webidl::WebIdlArgs)]
#[webidl(prefix = "console")]
struct ConsoleLabelArgs {
    #[webidl(
        default = crate::webidl::DomString16("default".encode_utf16().collect()),
        converter = "raw"
    )]
    label: crate::webidl::DomString16,
}

pub(crate) fn takes_label(method: &str) -> bool {
    matches!(
        method,
        "count" | "countReset" | "time" | "timeLog" | "timeEnd"
    )
}

pub(crate) fn forwarded_arguments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    method: &str,
) -> Option<Vec<v8::Local<'s, v8::Value>>> {
    use moli_webapi_declare::WebApiValue;
    if !takes_label(method) {
        return Some((0..args.length()).map(|index| args.get(index)).collect());
    }

    // Coerce in the callee's realm, before the native counter or timer changes.
    let parsed = crate::webidl::parse_args::<ConsoleLabelArgs>(scope, args)?;
    let mut forwarded = vec![parsed.label.to_v8_value(scope)?];
    if method == "timeLog" {
        forwarded.extend((1..args.length()).map(|index| args.get(index)));
    }
    Some(forwarded)
}

pub(crate) trait ConsoleOverrides {
    const SLOT: &'static str;
    const METHODS: &'static [&'static str];

    fn invoke<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        args: &v8::FunctionCallbackArguments<'s>,
        method: &'static str,
    );
}

/// Keep V8's realm-local namespace, prototype and Inspector members. Capture
/// the originals before script can replace them, but build each renderer
/// function only when its data property is first observed.
pub(crate) fn install_console_overrides<'s, C: ConsoleOverrides>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> Result<v8::Local<'s, v8::Object>> {
    let console = global
        .get_real_named_property(scope, v8str(scope, "console").into())
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .context("V8 console namespace is missing")?;
    let native_methods = v8::Object::new(scope);
    for (index, &name) in C::METHODS.iter().enumerate() {
        let key = v8str(scope, name);
        let native = console
            .get(scope, key.into())
            .filter(|value| value.is_function())
            .with_context(|| format!("native console.{name} is missing"))?;
        let data = crate::util::callback_data_index_value(scope, index);
        ensure!(
            native_methods.create_data_property(scope, key.into(), native) == Some(true)
                && console.set_lazy_data_property_with_configuration(
                    scope,
                    key.into(),
                    v8::LazyDataPropertyConfiguration::new(console_method_getter::<C>)
                        .data(data)
                        .property_attribute(v8::PropertyAttribute::NONE),
                ) == Some(true),
            "failed to install console.{name}"
        );
    }
    set_private_value(scope, console, C::SLOT, native_methods.into());
    set_private_value(scope, global, C::SLOT, console.into());
    Ok(console)
}

#[cfg(test)]
thread_local! {
    pub(crate) static CONSOLE_METHOD_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn console_method_getter<'s, C: ConsoleOverrides>(
    scope: &mut v8::PinScope<'s, '_>,
    name: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    // The first reader may be a parent frame or use a different receiver.
    let Some(context) = args.holder().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(function) = v8::Function::builder(invoke_console_method::<C>)
        .data(args.data())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    function.set_name(v8::Local::<v8::String>::try_from(name).expect("console method name"));
    #[cfg(test)]
    CONSOLE_METHOD_BUILDS.set(CONSOLE_METHOD_BUILDS.get() + 1);
    rv.set(function.into());
}

fn invoke_console_method<'s, C: ConsoleOverrides>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(method) =
        crate::util::callback_data_item(scope, &args, C::METHODS, "console method")
    {
        if takes_label(method) {
            if let Some(arguments) = forwarded_arguments(scope, &args, method) {
                let name = v8str(scope, method);
                crate::context_bootstrap::forward_native_console_arguments(
                    scope,
                    &arguments,
                    name,
                    C::SLOT,
                );
            }
        } else {
            C::invoke(scope, &args, method);
        }
    }
    rv.set_undefined();
}

pub(crate) fn captured_console_method_by_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    console_slot: &'static str,
    method_name: v8::Local<'s, v8::String>,
) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Function>)> {
    let global = scope.get_current_context().global(scope);
    let console =
        v8::Local::<v8::Object>::try_from(get_private_value(scope, global, console_slot)?).ok()?;
    let native_methods =
        v8::Local::<v8::Object>::try_from(get_private_value(scope, console, console_slot)?).ok()?;
    let method = v8::Local::<v8::Function>::try_from(
        native_methods.get_real_named_property(scope, method_name.into())?,
    )
    .ok()?;
    Some((console, method))
}
