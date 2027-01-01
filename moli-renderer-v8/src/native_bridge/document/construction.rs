use super::super::super::{custom_elements, util::call_global_bridge_method};
use super::super::node::{
    node_arg_handle, node_is_document, node_or_foreign_arg_handle_allow_detached,
    node_runtime_and_handle_from_args, node_runtime_and_handle_from_args_or_detached,
    node_runtime_and_handle_from_object,
};
use super::super::{
    PageScriptHost, throw_dom_exception, validate_attribute_name, validate_element_name,
    validate_qualified_element_name_and_namespace,
};
use super::{
    DocumentCreateElementArgs, DocumentCreateElementNsArgs, XHTML_NS,
    clone_js_node_like_into_document_object, flatten_create_element_options,
    initialize_non_html_element, is_html_document, is_valid_pi_target, new_document_attr_object,
    normalize_namespace,
};
use super::{
    detached_adopt_node_method_callback, detached_create_attribute_method_callback,
    detached_create_attribute_ns_method_callback, detached_create_comment_method_callback,
    detached_create_document_fragment_method_callback,
    detached_create_html_element_method_callback, detached_create_html_element_ns_method_callback,
    detached_create_processing_instruction_method_callback,
    detached_create_text_node_method_callback, detached_create_xml_element_method_callback,
    detached_create_xml_element_ns_method_callback, detached_import_node_method_callback,
};
use crate::webidl;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Document.createTextNode")]
struct DocumentCreateTextNodeArgs {
    #[webidl(required, converter = "raw")]
    data: webidl::DomString16,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Document.createComment")]
struct DocumentCreateCommentArgs {
    #[webidl(required, converter = "raw")]
    data: webidl::DomString16,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Document.createProcessingInstruction")]
struct DocumentCreateProcessingInstructionArgs {
    #[webidl(required, converter = "raw")]
    target: webidl::DomString16,
    #[webidl(required)]
    data: String,
}

pub(super) fn validate_processing_instruction(
    scope: &mut v8::PinScope<'_, '_>,
    target: &[u16],
    data: &str,
) -> Option<String> {
    let target = String::from_utf16(target)
        .ok()
        .filter(|target| is_valid_pi_target(target));
    if target.is_none() || data.contains("?>") {
        throw_dom_exception(
            scope,
            "InvalidCharacterError",
            5,
            "String contains an invalid character",
        );
        return None;
    }
    target
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Document.createAttribute")]
struct DocumentCreateAttributeArgs {
    #[webidl(required)]
    name: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Document.createAttributeNS")]
struct DocumentCreateAttributeNsArgs {
    #[webidl(required, nullable)]
    namespace: Option<String>,
    #[webidl(required)]
    qualified_name: String,
}

mod attributes;
mod bridge_callbacks;
mod character_nodes;
mod elements;
mod helpers;
mod import_adopt;

pub(in crate::native_bridge) use attributes::{
    node_create_attribute_callback, node_create_attribute_ns_callback,
};
pub(in crate::native_bridge) use bridge_callbacks::{
    bridge_create_comment_callback, bridge_create_element_callback,
    bridge_create_element_ns_callback, bridge_create_processing_instruction_callback,
    bridge_create_text_node_callback,
};
pub(in crate::native_bridge) use character_nodes::{
    node_create_cdata_section_callback, node_create_comment_callback,
    node_create_document_fragment_callback, node_create_processing_instruction_callback,
    node_create_text_node_callback,
};
pub(in crate::native_bridge) use elements::{
    node_create_element_callback, node_create_element_ns_callback,
};
pub(in crate::native_bridge) use import_adopt::{
    node_adopt_node_callback, node_import_node_callback,
};

#[derive(Clone, Copy)]
enum DetachedDocumentReceiverKind {
    Html,
    Xml,
}

enum ConstructionReceiver {
    Live(*mut PageScriptHost, crate::document_runtime::DomHandle),
    Detached(DetachedDocumentReceiverKind),
    Invalid,
}

impl ConstructionReceiver {
    fn resolve(scope: &mut v8::PinScope<'_, '_>, args: &v8::FunctionCallbackArguments<'_>) -> Self {
        if let Ok((host, document)) = node_runtime_and_handle_from_args(scope, args) {
            Self::Live(host, document)
        } else if let Some(kind) = detached_receiver_after_live_miss(scope, args) {
            Self::Detached(kind)
        } else {
            Self::Invalid
        }
    }

    // Primitive DOMStrings cannot execute script. Conversions of objects
    // and dictionary options may re-enter JS and change the receiver's realm.
    fn after_string_conversion(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        args: &v8::FunctionCallbackArguments<'_>,
        arity: i32,
    ) -> Option<(*mut PageScriptHost, crate::document_runtime::DomHandle)> {
        if let Self::Live(host, document) = self
            && args.length() == arity
            && (0..arity).all(|i| args.get(i).is_string())
        {
            Some((host, document))
        } else {
            node_runtime_and_handle_from_args(scope, args).ok()
        }
    }
}

fn detached_document_receiver_kind(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
) -> Option<DetachedDocumentReceiverKind> {
    match ConstructionReceiver::resolve(scope, args) {
        ConstructionReceiver::Detached(kind) => Some(kind),
        _ => None,
    }
}

fn detached_receiver_after_live_miss(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
) -> Option<DetachedDocumentReceiverKind> {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, args)
    else {
        return None;
    };
    let runtime = unsafe { &*runtime_ptr };
    if !node_is_document(runtime, handle) {
        return None;
    }
    Some(if is_html_document(runtime, handle) {
        DetachedDocumentReceiverKind::Html
    } else {
        DetachedDocumentReceiverKind::Xml
    })
}
