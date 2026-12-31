use super::super::super::{custom_elements, util::call_global_bridge_method};
use super::super::node::{
    node_arg_handle, node_is_document, node_or_foreign_arg_handle_allow_detached,
    node_runtime_and_handle_from_args, node_runtime_and_handle_from_object,
    node_runtime_and_handle_from_object_or_detached,
};
use super::super::{
    PageScriptHost, throw_dom_exception, validate_attribute_name, validate_element_name,
    validate_qualified_element_name_and_namespace,
};
use super::{
    DocumentCreateElementArgs, DocumentCreateElementNsArgs, XHTML_NS,
    clone_js_node_like_into_document_object, flatten_create_element_options,
    initialize_non_html_element, is_html_document, new_document_attr_object, normalize_namespace,
};
use super::{
    detached_create_attribute_method_callback, detached_create_attribute_ns_method_callback,
    detached_create_comment_method_callback, detached_create_document_fragment_method_callback,
    detached_create_html_element_method_callback, detached_create_html_element_ns_method_callback,
    detached_create_processing_instruction_method_callback,
    detached_create_text_node_method_callback, detached_create_xml_element_method_callback,
    detached_create_xml_element_ns_method_callback, detached_import_node_method_callback,
};
use crate::document_runtime::DomHandle;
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
    #[webidl(required, converter = "raw")]
    data: webidl::DomString16,
}

pub(super) fn validate_processing_instruction(
    scope: &mut v8::PinScope<'_, '_>,
    target: &[u16],
    data: &[u16],
) -> Option<String> {
    let target = String::from_utf16(target).ok().filter(|target| {
        let mut stream = xmlparser::Stream::from(target.as_str());
        stream.consume_name().is_ok() && stream.at_end()
    });
    if target.is_none() || data.windows(2).any(|units| units == [0x3f, 0x3e]) {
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

pub(crate) fn create_processing_instruction(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &mut PageScriptHost,
    document: DomHandle,
    target: &[u16],
    data: &[u16],
) -> Option<DomHandle> {
    let target = validate_processing_instruction(scope, target, data)?;
    let handle = runtime.create_processing_instruction_for_document(
        document,
        &target,
        moli_dom::native::DomStringValue::from_utf16(data),
    );
    runtime.capture_node_creation_stack_trace(scope, handle);
    Some(handle)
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

fn detached_document_receiver_kind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<DetachedDocumentReceiverKind> {
    let receiver = moli_webapi_declare::web_api_object_target(scope, args.this())?;
    if node_runtime_and_handle_from_object(scope, receiver).is_ok() {
        return None;
    }
    detached_kind_after_live_miss(scope, args)
}

// Factories with no argument conversion between dispatch and use can keep
// the live handle. Only classify a detached document after that lookup fails.
fn detached_kind_after_live_miss(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
) -> Option<DetachedDocumentReceiverKind> {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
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
