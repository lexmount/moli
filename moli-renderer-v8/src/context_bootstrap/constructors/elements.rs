use super::*;
use crate::webidl;
use moli_v8_util::CachedPrivateSlot;
use moli_webapi_declare::WebApiObject;

struct HtmlConstructorHandler;

impl CachedPrivateSlot for HtmlConstructorHandler {
    const NAME: &'static str = "__moliHtmlConstructorHandler";
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct HtmlElementConstructorTrapHandlerDeclaration<'scope> {
    #[webapi(prototype, value = v8::null(scope))]
    prototype: (),
    #[webapi(data_property)]
    construct: v8::Local<'scope, v8::Function>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Image")]
struct ImageConstructorArgs {
    width: Option<u32>,
    height: Option<u32>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Audio")]
struct AudioConstructorArgs {
    src: Option<String>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Option")]
struct OptionConstructorArgs {
    #[webidl(default = webidl::DomString16(Vec::new()), converter = "raw")]
    text: webidl::DomString16,
    #[webidl(converter = "raw")]
    value: Option<webidl::DomString16>,
    #[webidl(default = false)]
    default_selected: bool,
    #[webidl(default = false)]
    selected: bool,
}

pub(in crate::context_bootstrap) fn image_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "Image constructor must be called with new");
        return;
    }
    let Some(parsed) = webidl::parse_args::<ImageConstructorArgs>(scope, &args) else {
        rv.set_undefined();
        return;
    };
    let global = scope.get_current_context().global(scope);
    let Some(document) = global.get(scope, v8str(scope, "document").into()) else {
        rv.set_undefined();
        return;
    };
    let Ok(document) = v8::Local::<v8::Object>::try_from(document) else {
        rv.set_undefined();
        return;
    };
    let Some(create_element) = document.get(scope, v8str(scope, "createElement").into()) else {
        rv.set_undefined();
        return;
    };
    let Ok(create_element) = v8::Local::<v8::Function>::try_from(create_element) else {
        rv.set_undefined();
        return;
    };
    let Some(tag) = v8_string(scope, "img") else {
        rv.set_undefined();
        return;
    };
    let Ok(image) =
        moli_v8_util::js::pending::call(scope, create_element, document.into(), &[tag.into()])
    else {
        rv.set_undefined();
        return;
    };
    let Ok(image) = v8::Local::<v8::Object>::try_from(image) else {
        rv.set_undefined();
        return;
    };
    if let Some(width) = parsed.width {
        let value = v8::Integer::new_from_unsigned(scope, width);
        let _ = image.set(scope, v8str(scope, "width").into(), value.into());
    }
    if let Some(height) = parsed.height {
        let value = v8::Integer::new_from_unsigned(scope, height);
        let _ = image.set(scope, v8str(scope, "height").into(), value.into());
    }
    copy_legacy_factory_receiver_prototype(scope, &args, image);
    rv.set(image.into());
}

pub(in crate::context_bootstrap) fn audio_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "Audio constructor must be called with new");
        return;
    }
    let Some(parsed) = webidl::parse_args::<AudioConstructorArgs>(scope, &args) else {
        rv.set_undefined();
        return;
    };
    let global = scope.get_current_context().global(scope);
    let Some(document) = global.get(scope, v8str(scope, "document").into()) else {
        rv.set_undefined();
        return;
    };
    let Ok(document) = v8::Local::<v8::Object>::try_from(document) else {
        rv.set_undefined();
        return;
    };
    let Some(create_element) = document.get(scope, v8str(scope, "createElement").into()) else {
        rv.set_undefined();
        return;
    };
    let Ok(create_element) = v8::Local::<v8::Function>::try_from(create_element) else {
        rv.set_undefined();
        return;
    };
    let Some(tag) = v8_string(scope, "audio") else {
        rv.set_undefined();
        return;
    };
    let Ok(audio) =
        moli_v8_util::js::pending::call(scope, create_element, document.into(), &[tag.into()])
    else {
        rv.set_undefined();
        return;
    };
    let Ok(audio) = v8::Local::<v8::Object>::try_from(audio) else {
        rv.set_undefined();
        return;
    };
    if let Some(set_attribute) = audio.get(scope, v8str(scope, "setAttribute").into())
        && let Ok(set_attribute) = v8::Local::<v8::Function>::try_from(set_attribute)
    {
        let _ = moli_v8_util::js::pending::call(
            scope,
            set_attribute,
            audio.into(),
            &[v8str(scope, "preload").into(), v8str(scope, "auto").into()],
        );
    }
    if let Some(src) = parsed.src {
        let Some(src) = v8_string(scope, &src) else {
            rv.set_undefined();
            return;
        };
        if let Some(set_attribute) = audio.get(scope, v8str(scope, "setAttribute").into())
            && let Ok(set_attribute) = v8::Local::<v8::Function>::try_from(set_attribute)
        {
            let _ = moli_v8_util::js::pending::call(
                scope,
                set_attribute,
                audio.into(),
                &[v8str(scope, "src").into(), src.into()],
            );
        }
    }
    copy_legacy_factory_receiver_prototype(scope, &args, audio);
    rv.set(audio.into());
}

pub(in crate::context_bootstrap) fn option_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "Option constructor must be called with new");
        return;
    }
    let Some(parsed) = webidl::parse_args::<OptionConstructorArgs>(scope, &args) else {
        rv.set_undefined();
        return;
    };
    let global = scope.get_current_context().global(scope);
    let Some(document) = global.get(scope, v8str(scope, "document").into()) else {
        rv.set_undefined();
        return;
    };
    let Ok(document) = v8::Local::<v8::Object>::try_from(document) else {
        rv.set_undefined();
        return;
    };
    let Some(create_element) = document.get(scope, v8str(scope, "createElement").into()) else {
        rv.set_undefined();
        return;
    };
    let Ok(create_element) = v8::Local::<v8::Function>::try_from(create_element) else {
        rv.set_undefined();
        return;
    };
    let Some(tag) = v8_string(scope, "option") else {
        rv.set_undefined();
        return;
    };
    let Ok(option) =
        moli_v8_util::js::pending::call(scope, create_element, document.into(), &[tag.into()])
    else {
        rv.set_undefined();
        return;
    };
    let Ok(option) = v8::Local::<v8::Object>::try_from(option) else {
        rv.set_undefined();
        return;
    };

    let Some(text) = crate::util::v8_string_from_utf16_units(scope, &parsed.text.0) else {
        rv.set_undefined();
        return;
    };
    let _ = option.set(scope, v8str(scope, "text").into(), text.into());

    if let Some(value) = parsed.value {
        let Some(value) = crate::util::v8_string_from_utf16_units(scope, &value.0) else {
            rv.set_undefined();
            return;
        };
        let _ = option.set(scope, v8str(scope, "value").into(), value.into());
    }

    if parsed.default_selected {
        let _ = option.set(
            scope,
            v8str(scope, "defaultSelected").into(),
            v8::Boolean::new(scope, true).into(),
        );
        if args.length() < 4
            && let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object(scope, option)
        {
            let _ = unsafe { &mut *runtime_ptr }.set_selected_state_with_dirty(
                scope,
                runtime_ptr,
                handle,
                false,
                false,
            );
        }
    }
    if let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object(scope, option) {
        // WHATWG HTML's legacy Option() factory overrides selectedness to
        // false when the fourth argument is omitted, even if defaultSelected
        // set the selected attribute.
        let _ = unsafe { &mut *runtime_ptr }.set_selected_state_with_dirty(
            scope,
            runtime_ptr,
            handle,
            parsed.selected,
            false,
        );
    }
    copy_legacy_factory_receiver_prototype(scope, &args, option);
    rv.set(option.into());
}

fn html_constructor_name(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
) -> String {
    args.data()
        .to_string(scope)
        .map(|value| value.to_rust_string_lossy(scope))
        .unwrap_or_else(|| "HTMLElement".to_owned())
}

fn throw_html_constructor_error(scope: &mut v8::PinScope<'_, '_>, name: &str, reason: &str) {
    throw_type_error(scope, &format!("Failed to construct '{name}': {reason}"));
}

fn copy_legacy_factory_receiver_prototype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    result: v8::Local<'s, v8::Object>,
) {
    let receiver = args.this();
    if let Some(prototype) = receiver.get_prototype(scope) {
        let _ = result.set_prototype(scope, prototype);
    }
}

pub(crate) fn html_element_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let active_constructor_name = html_constructor_name(scope, &args);
    if !args.is_construct_call() {
        throw_html_constructor_error(
            scope,
            &active_constructor_name,
            "Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        );
        return;
    }
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        throw_type_error(
            scope,
            "Missing native bridge host for HTML element construction",
        );
        return;
    };
    let Ok(new_target) = v8::Local::<v8::Function>::try_from(args.new_target()) else {
        throw_type_error(scope, "Invalid custom element constructor target");
        return;
    };
    let wrapper = match custom_elements::html_constructor_target(
        scope,
        host_ptr,
        new_target,
        &active_constructor_name,
    ) {
        Some(custom_elements::HtmlConstructorTarget::Pending) => {
            match unsafe { &mut *host_ptr }
                .take_pending_custom_element_wrapper_for(scope, new_target)
            {
                Some(custom_elements::PendingCustomElementConstruction::Wrapper(wrapper, _id)) => {
                    custom_elements::set_wrapper_custom_element_constructor_prototype(
                        scope, wrapper, new_target,
                    );
                    Some(wrapper)
                }
                Some(custom_elements::PendingCustomElementConstruction::AlreadyConstructed(
                    handle,
                )) => {
                    custom_elements::throw_already_constructed_custom_element_error(scope, handle);
                    return;
                }
                None => None,
            }
        }
        Some(custom_elements::HtmlConstructorTarget::NewElement(definition)) => {
            custom_elements::create_element_from_registered_constructor(
                scope,
                host_ptr,
                new_target,
                &active_constructor_name,
                args.this(),
                definition,
            )
        }
        None => None,
    };
    if let Some(wrapper) = wrapper {
        rv.set(wrapper.into());
    } else {
        throw_html_constructor_error(scope, &active_constructor_name, "Illegal constructor");
    }
}

pub(crate) fn html_element_constructor_with_early_sanity_trap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    constructor: v8::Local<'s, v8::Function>,
) -> Option<v8::Local<'s, v8::Proxy>> {
    let global = scope.get_current_context().global(scope);
    let handler = if let Some(handler) = HtmlConstructorHandler::get_object(scope, global) {
        handler
    } else {
        let construct = v8::Function::builder(html_element_constructor_construct_trap_callback)
            .length(3)
            .build(scope)?;
        let handler = HtmlElementConstructorTrapHandlerDeclaration::new(construct)
            .bind(scope)
            .ok()?;
        // Inherited traps must never run, even if Object.prototype was changed.
        if !handler.set_prototype(scope, v8::null(scope).into())? {
            return None;
        }
        HtmlConstructorHandler::set(scope, global, handler.into());
        handler
    };
    v8::Proxy::new(scope, constructor.into(), handler)
}

fn html_element_constructor_construct_trap_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        throw_type_error(
            scope,
            "Missing native bridge host for HTML element construction",
        );
        return;
    };
    // V8 passes the original target as argument zero. Its FunctionTemplate
    // class name is independent of the public name property and new.target.
    let Some(name) = v8::Local::<v8::Function>::try_from(args.get(0))
        .ok()
        .and_then(|target| v8::Local::<v8::String>::try_from(target.get_name(scope)).ok())
    else {
        throw_type_error(scope, "Invalid HTML constructor target");
        return;
    };
    let active_constructor_name = name.to_rust_string_lossy(scope);
    let active_target = args.get(0);
    let new_target_value = args.get(2);
    let Ok(new_target) = v8::Local::<v8::Function>::try_from(new_target_value) else {
        throw_type_error(scope, "Invalid custom element constructor target");
        return;
    };
    // The exposed interface is a proxy for this native target. Compare
    // their identity before allowing an active custom-element construction.
    let new_target_is_active_interface = new_target_value.strict_equals(active_target)
        || v8::Local::<v8::Proxy>::try_from(new_target_value)
            .is_ok_and(|proxy| proxy.get_target(scope).strict_equals(active_target));
    if new_target_is_active_interface
        || custom_elements::html_constructor_target(
            scope,
            host_ptr,
            new_target,
            &active_constructor_name,
        )
        .is_none()
    {
        throw_html_constructor_error(scope, &active_constructor_name, "Illegal constructor");
        return;
    }
    let Some(reflect_construct) = crate::webidl_iterator::reflect_construct_intrinsic(scope) else {
        throw_type_error(
            scope,
            "Missing intrinsic Reflect.construct for HTML element construction",
        );
        return;
    };
    let forwarded = [active_target, args.get(1), new_target.into()];
    let Ok(value) = moli_v8_util::js::pending::call(
        scope,
        reflect_construct,
        v8::undefined(scope).into(),
        &forwarded,
    ) else {
        return;
    };
    rv.set(value);
}
