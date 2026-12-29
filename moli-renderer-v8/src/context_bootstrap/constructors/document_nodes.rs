use super::*;
use crate::webidl;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Text")]
struct TextConstructorArgs {
    #[webidl(default = webidl::DomString16(Vec::new()), converter = "raw")]
    data: webidl::DomString16,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Comment")]
struct CommentConstructorArgs {
    #[webidl(default = webidl::DomString16(Vec::new()), converter = "raw")]
    data: webidl::DomString16,
}

pub(in crate::context_bootstrap) fn document_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'Document': Please use the 'new' operator.",
        );
        return;
    }
    // The native source is the constructor Realm's Document; newTarget may
    // choose a prototype from an entirely different Window.
    let context = scope.get_current_context();
    let Some(host_ptr) = crate::util::context_host_ptr_from_context_slot(context) else {
        return;
    };
    let execution_context = unsafe { &*host_ptr }.current_realm_document_execution_context(scope);
    match call_global_bridge_method(scope, "__createDetachedDocument", &[]) {
        Ok(value) => {
            if let Ok(document) = v8::Local::<v8::Object>::try_from(value)
                && let Ok((host, handle)) =
                    crate::native_bridge::node_runtime_and_handle_from_object_or_detached(
                        scope, document,
                    )
            {
                unsafe { &mut *host }
                    .set_inert_document_execution_context(handle, execution_context);
                if let Some(prototype) = args.this().get_prototype(scope)
                    && document.set_prototype(scope, prototype) != Some(true)
                {
                    return;
                }
            }
            rv.set(value);
        }
        Err(_) => rv.set_undefined(),
    }
}

pub(in crate::context_bootstrap) fn document_fragment_constructor_callback(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'DocumentFragment': Please use the 'new' operator.",
        );
        return;
    }
    if let Some(value) = call_current_document_method(scope, "createDocumentFragment", &[]) {
        rv.set(value);
        return;
    }
    match call_global_bridge_method(scope, "__createDetachedDocumentFragment", &[]) {
        Ok(value) => rv.set(value),
        Err(_) => rv.set_undefined(),
    }
}

pub(in crate::context_bootstrap) fn text_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'Text': Please use the 'new' operator.",
        );
        return;
    }
    let Some(parsed) = webidl::parse_args::<TextConstructorArgs>(scope, &args) else {
        rv.set_undefined();
        return;
    };
    let Some(data) = crate::util::v8_string_from_utf16_units(scope, &parsed.data.0).map(Into::into)
    else {
        rv.set_undefined();
        return;
    };
    if let Some(value) = call_current_document_method(scope, "createTextNode", &[data]) {
        rv.set(value);
        return;
    }
    match call_global_bridge_method(scope, "__createDetachedText", &[data]) {
        Ok(value) => rv.set(value),
        Err(_) => rv.set_undefined(),
    }
}

pub(in crate::context_bootstrap) fn comment_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'Comment': Please use the 'new' operator.",
        );
        return;
    }
    let Some(parsed) = webidl::parse_args::<CommentConstructorArgs>(scope, &args) else {
        rv.set_undefined();
        return;
    };
    let Some(data) = crate::util::v8_string_from_utf16_units(scope, &parsed.data.0).map(Into::into)
    else {
        rv.set_undefined();
        return;
    };
    if let Some(value) = call_current_document_method(scope, "createComment", &[data]) {
        rv.set(value);
        return;
    }
    match call_global_bridge_method(scope, "__createDetachedComment", &[data]) {
        Ok(value) => rv.set(value),
        Err(_) => rv.set_undefined(),
    }
}

fn call_current_document_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method_name: &str,
    args: &[v8::Local<'s, v8::Value>],
) -> Option<v8::Local<'s, v8::Value>> {
    let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
    let scope = try_catch.init();
    let global = scope.get_current_context().global(&scope);
    let document_key = v8str(&scope, "document");
    let document = global.get(&scope, document_key.into())?;
    let document = v8::Local::<v8::Object>::try_from(document).ok()?;
    let method_key = v8_string(&scope, method_name)?;
    let method = document.get(&scope, method_key.into())?;
    let method = v8::Local::<v8::Function>::try_from(method).ok()?;
    moli_v8_util::js::pending::call(&scope, method, document.into(), args).ok()
}
