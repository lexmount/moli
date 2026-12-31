use super::*;
use crate::context_bootstrap::window_accessors::window_current_document;
use crate::document_runtime::DomHandle;
use crate::native_bridge::{PageScriptHost, WindowEnvironmentSettings};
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

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "ProcessingInstruction")]
struct ProcessingInstructionConstructorArgs {
    #[webidl(required, converter = "raw")]
    target: webidl::DomString16,
    #[webidl(default = webidl::DomString16(Vec::new()), converter = "raw")]
    data: webidl::DomString16,
}

// V8 returns the provisional receiver when a constructor returns a primitive.
// Never hand that receiver to author code. Return an initialized factory
// object with the prototype V8 selected from new.target, or throw.
fn construct_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
    name: &str,
    create: impl FnOnce(
        &mut v8::PinScope<'s, '_>,
        &v8::FunctionCallbackArguments<'s>,
    ) -> Option<v8::Local<'s, v8::Object>>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            &format!("Failed to construct '{name}': Please use the 'new' operator."),
        );
        return;
    }
    v8::tc_scope!(let scope, scope);
    let result = create(scope, &args).and_then(|object| {
        let prototype = args.this().get_prototype(scope)?;
        if object.get_prototype(scope)? != prototype && !object.set_prototype(scope, prototype)? {
            return None;
        }
        Some(object)
    });
    if moli_v8_util::js::propagate_termination(scope) {
        return;
    }
    if scope.has_caught() {
        scope.rethrow();
    } else if let Some(object) = result {
        rv.set(object.into());
    } else {
        throw_type_error(
            scope,
            &format!("Failed to construct '{name}': Node creation failed."),
        );
        scope.rethrow();
    }
}

fn current_document_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    global
        .get(scope, v8str(scope, "document").into())
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

fn constructor_document(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    // Use the constructor realm's associated document even if new.target
    // belongs to another realm or argument conversion has navigated the frame.
    let (host, document) =
        if let Some(settings) = WindowEnvironmentSettings::for_current_realm(scope) {
            (
                context_host_ptr_from_global_bridge(scope)?,
                settings.document_handle(),
            )
        } else {
            let window = scope.get_current_context().global(scope);
            window_current_document(scope, window)?
        };
    Some((host, document))
}

fn create_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    create: impl FnOnce(&mut PageScriptHost, DomHandle) -> DomHandle,
) -> Option<v8::Local<'s, v8::Object>> {
    let (host, document) = constructor_document(scope)?;
    let handle = create(unsafe { &mut *host }, document);
    unsafe { &mut *host }.capture_node_creation_stack_trace(scope, handle);
    unsafe { &mut *host }
        .native_bridge_mut()
        .wrap_handle(scope, host, handle)
}

pub(in crate::context_bootstrap) fn document_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    construct_node(scope, args, rv, "Document", |scope, _| {
        let origin_document = current_document_object(scope);
        let document = crate::native_bridge::document::new_plain_document(scope)?;
        if let Some(origin_document) = origin_document {
            crate::native_bridge::document::inherit_detached_document_origin(
                scope,
                document,
                origin_document,
            );
        }
        Some(document)
    });
}

pub(in crate::context_bootstrap) fn document_fragment_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    construct_node(scope, args, rv, "DocumentFragment", |scope, _| {
        create_node(scope, |host, document| {
            host.create_document_fragment_for_document(document)
        })
    });
}

pub(in crate::context_bootstrap) fn text_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    construct_node(scope, args, rv, "Text", |scope, args| {
        let parsed = webidl::parse_args::<TextConstructorArgs>(scope, args)?;
        create_node(scope, |host, document| {
            host.create_text_node_for_document(
                document,
                moli_dom::native::DomStringValue::from_utf16(parsed.data.0.as_slice()),
            )
        })
    });
}

pub(in crate::context_bootstrap) fn comment_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    construct_node(scope, args, rv, "Comment", |scope, args| {
        let parsed = webidl::parse_args::<CommentConstructorArgs>(scope, args)?;
        create_node(scope, |host, document| {
            host.create_comment_for_document(
                document,
                moli_dom::native::DomStringValue::from_utf16(parsed.data.0.as_slice()),
            )
        })
    });
}

pub(in crate::context_bootstrap) fn processing_instruction_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    construct_node(scope, args, rv, "ProcessingInstruction", |scope, args| {
        let parsed = webidl::parse_args::<ProcessingInstructionConstructorArgs>(scope, args)?;
        let (host, document) = constructor_document(scope)?;
        let handle = crate::native_bridge::document::create_processing_instruction(
            scope,
            unsafe { &mut *host },
            document,
            &parsed.target.0,
            &parsed.data.0,
        )?;
        unsafe { &mut *host }
            .native_bridge_mut()
            .wrap_handle(scope, host, handle)
    });
}
