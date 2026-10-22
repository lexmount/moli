use crate::util::{get_private_value, set_private_value, v8str};
use anyhow::{Context, Result, ensure};

/// Keep V8's realm-local console namespace, including its prototype and
/// members provided by the Inspector. Capture the native implementations of
/// just the methods that have a renderer wrapper.
pub(crate) fn install_console_overrides<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    overrides: v8::Local<'s, v8::Object>,
    console_slot: &'static str,
) -> Result<v8::Local<'s, v8::Object>> {
    let console = global
        .get_real_named_property(scope, v8str(scope, "console").into())
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .context("V8 console namespace is missing")?;
    let native_methods = v8::Object::new(scope);
    let names = overrides
        .get_own_property_names(
            scope,
            v8::GetPropertyNamesArgs {
                property_filter: v8::PropertyFilter::ALL_PROPERTIES,
                ..Default::default()
            },
        )
        .context("cannot enumerate console overrides")?;
    for index in 0..names.length() {
        let key = names
            .get_index(scope, index)
            .and_then(|value| v8::Local::<v8::Name>::try_from(value).ok())
            .context("console override name is missing")?;
        let native = console
            .get(scope, key.into())
            .filter(|value| value.is_function())
            .context("native console method is missing")?;
        let replacement = overrides
            .get(scope, key.into())
            .context("console override function is missing")?;
        ensure!(
            native_methods.create_data_property(scope, key, native) == Some(true)
                && console.define_own_property(
                    scope,
                    key,
                    replacement,
                    v8::PropertyAttribute::NONE,
                ) == Some(true),
            "failed to install a console method override"
        );
    }
    set_private_value(scope, console, console_slot, native_methods.into());
    set_private_value(scope, global, console_slot, console.into());
    Ok(console)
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
