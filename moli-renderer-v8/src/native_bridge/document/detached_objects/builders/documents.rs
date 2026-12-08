use super::*;
use crate::dom::native::DomHost;
use crate::util::context_host_ptr_from_global_bridge;
use url::Url;

#[derive(Clone, Copy)]
pub(crate) enum DetachedDocumentBuildContext<'a> {
    Windowless,
    BrowsingContextProjection {
        inherited_meta_policies: &'a [crate::content_security_policy::ContentSecurityPolicy],
    },
}

fn detached_document_constructor_name(kind: &str) -> &'static str {
    if kind == "html" {
        "HTMLDocument"
    } else if kind == "plain" {
        "Document"
    } else {
        "XMLDocument"
    }
}

fn detached_document_url(parsed: &DomHost) -> Url {
    parsed
        .dom()
        .final_url()
        .cloned()
        .unwrap_or_else(|| Url::parse("about:blank").expect("static about:blank parses"))
}

fn new_detached_document_shell<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: &str,
    content_type: &str,
    url: Url,
    scripting_enabled: bool,
    build_context: DetachedDocumentBuildContext<'_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let runtime_ptr = context_host_ptr_from_global_bridge(scope)?;
    let runtime = unsafe { &mut *runtime_ptr };
    let handle = if kind == "html" {
        runtime.create_detached_html_document_with_url_and_scripting(url, scripting_enabled)
    } else {
        runtime.create_detached_xml_document_with_url(url)
    };
    let _ = runtime
        .dom_host_mut()
        .set_document_scripting_enabled_for_handle(handle, scripting_enabled);
    wrap_detached_document(scope, kind, content_type, handle, build_context)
}

fn wrap_detached_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: &str,
    content_type: &str,
    handle: DomHandle,
    build_context: DetachedDocumentBuildContext<'_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let document = new_detached_node_object(scope, detached_document_constructor_name(kind))?;
    let state = new_detached_state_object(scope, "document", 9, "#document")?;
    let _ = state.set(
        scope,
        v8str(scope, "documentKind").into(),
        v8_string(scope, kind)?.into(),
    );
    define_detached_state(scope, document, state);
    let runtime_ptr = context_host_ptr_from_global_bridge(scope)?;
    let runtime = unsafe { &mut *runtime_ptr };
    let source = runtime.current_realm_document_execution_context(scope);
    runtime.set_inert_document_execution_context(handle, source);
    if matches!(build_context, DetachedDocumentBuildContext::Windowless) {
        let runtime_ptr = context_host_ptr_from_global_bridge(scope)?;
        let context = document.get_creation_context(scope)?;
        unsafe { &mut *runtime_ptr }.register_windowless_document_csp_context(handle, context);
    }
    define_detached_native_handle(scope, document, handle);
    set_detached_document_content_type(scope, document, content_type)?;
    Some(document)
}

// The native clone already owns its metadata and descendants. Pair its handle
// with the same kind of windowless Document wrapper as the source.
pub(in crate::native_bridge) fn pair_detached_document_clone<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    clone_handle: DomHandle,
) -> Option<()> {
    let source = canonical_detached_node_object(scope, source)?;
    let context = source.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let runtime_ptr = context_host_ptr_from_global_bridge(scope)?;
    let metadata = unsafe { &*runtime_ptr }
        .dom_host()
        .node(clone_handle)?
        .as_document()?;
    let kind = detached_state_string(scope, source, "documentKind").unwrap_or_else(|| {
        if metadata.is_html_document() {
            "html"
        } else {
            "xml"
        }
        .to_owned()
    });
    let content_type = metadata.content_type().to_owned();
    let cloned = wrap_detached_document(
        scope,
        &kind,
        &content_type,
        clone_handle,
        DetachedDocumentBuildContext::Windowless,
    )?;
    crate::native_bridge::document::inherit_detached_document_origin(scope, cloned, source);
    Some(())
}

const EAGER_DOCUMENT_WRAPPER_LIMIT: usize = 1_000;

fn import_detached_document_children_from_host<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
    parsed: &DomHost,
    preserve_parser_frames: bool,
) -> Option<()> {
    let runtime_ptr = context_host_ptr_from_global_bridge(scope)?;
    let document_handle = detached_native_handle(scope, document)?;
    let children = parsed
        .child_handles(parsed.document_handle())
        .collect::<Vec<_>>();
    let lazy_native_import = parsed.dom().len() > EAGER_DOCUMENT_WRAPPER_LIMIT;
    for child in children {
        let mut imported_handles = std::collections::HashMap::new();
        let imported = unsafe { &mut *runtime_ptr }
            .dom_host_mut()
            .import_foreign_node_with_shadow_roots_and_handle_map(
                document_handle,
                parsed,
                child,
                true,
                &mut imported_handles,
            )?;
        if !preserve_parser_frames {
            // Admit these attributes using the new Document's relevant global
            // before insertion reactions or adoption can change their owner.
            unsafe { &mut *runtime_ptr }.initialize_cloned_event_handler_content_attributes(
                scope,
                runtime_ptr,
                imported,
            );
        }
        if preserve_parser_frames {
            // This is a navigation Document projection, not author importNode.
            // Preserve parser frame identity before insertion can discover its
            // child navigables. Other clone/import paths intentionally clear it.
            let runtime = unsafe { &mut *runtime_ptr };
            for (source, destination) in imported_handles {
                if parsed
                    .node(source)
                    .is_some_and(|node| node.flags().parser_created())
                    && ["iframe", "frame", "object", "embed"]
                        .iter()
                        .any(|name| parsed.is_html_element_named(source, name))
                    && let Some(node) = runtime.dom_host_mut().node_mut(destination)
                {
                    node.set_parser_created(true);
                }
            }
        }
        crate::native_bridge::element::queue_parser_details_toggle_events_in_subtrees(
            scope,
            runtime_ptr,
            &[imported],
        );
        let inserted = unsafe { &mut *runtime_ptr }.insert_detached_native_child(
            scope,
            runtime_ptr,
            document_handle,
            imported,
            None,
        );
        if !inserted {
            return None;
        }
        if !lazy_native_import {
            let imported_object = detached_native_object_for_handle(scope, runtime_ptr, imported)?;
            adopt_attached_imported_node_as_detached(scope, document, imported_object, document)?;
        }
    }
    finish_detached_document(unsafe { &mut *runtime_ptr }, document_handle);
    Some(())
}

fn finish_detached_document(runtime: &mut PageScriptHost, document_handle: DomHandle) {
    if runtime
        .dom_host()
        .document_target_element(document_handle)
        .is_none()
    {
        runtime
            .dom_host_mut()
            .update_document_target_from_url(document_handle);
    }
    runtime.initialize_style_element_sources_for_document(document_handle);
}

/// The parser owns construction until EOF. Only publish the document and
/// initialize its wrappers and styles once all children have been closed.
pub(crate) fn build_inert_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: &str,
    url: Url,
    content_type: &str,
    parse: impl FnOnce(&mut DomHost, DomHandle) -> Option<()>,
) -> Option<v8::Local<'s, v8::Object>> {
    let runtime_ptr = context_host_ptr_from_global_bridge(scope)?;
    let metadata = if kind == "html" {
        moli_dom::native::Document::new_html_with_scripting(url, false)
    } else {
        moli_dom::native::Document::new_xml(url)
    };
    let host = unsafe { &mut *runtime_ptr }.dom_host_mut();
    let handle = host.parse_inert_document(metadata, parse)?;
    let lazy = host.dom().len() - handle.index() > EAGER_DOCUMENT_WRAPPER_LIMIT;
    let roots = host.child_handles(handle).collect::<Vec<_>>();
    let document = wrap_detached_document(
        scope,
        kind,
        content_type,
        handle,
        DetachedDocumentBuildContext::Windowless,
    )?;
    let runtime = unsafe { &mut *runtime_ptr };
    runtime.initialize_cloned_event_handler_content_attributes(scope, runtime_ptr, handle);
    runtime.finish_inert_document_parse(scope, runtime_ptr, handle, &roots);
    if !lazy {
        for root in roots {
            let object = detached_native_object_for_handle(scope, runtime_ptr, root)?;
            adopt_attached_imported_node_as_detached(scope, document, object, document)?;
        }
    }
    finish_detached_document(unsafe { &mut *runtime_ptr }, handle);
    Some(document)
}

pub(crate) fn build_detached_document_object_from_dom_host_with_content_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: &str,
    parsed: DomHost,
    content_type: Option<&str>,
    character_set: Option<&str>,
    build_context: DetachedDocumentBuildContext<'_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let url = detached_document_url(&parsed);
    let quirks_mode = parsed.dom().document()?.quirks_mode();
    let scripting_enabled = parsed.dom().document()?.scripting_enabled();
    let content_type = content_type.unwrap_or(parsed.dom().document()?.content_type());
    let character_set = character_set.unwrap_or(parsed.dom().document()?.character_set());
    let allow_declarative_shadow_roots = parsed.dom().document()?.allow_declarative_shadow_roots();
    let document = new_detached_document_shell(
        scope,
        kind,
        content_type,
        url,
        scripting_enabled,
        build_context,
    )?;
    if let DetachedDocumentBuildContext::BrowsingContextProjection {
        inherited_meta_policies,
    } = build_context
    {
        let runtime_ptr = context_host_ptr_from_global_bridge(scope)?;
        let document_handle = detached_native_handle(scope, document)?;
        // Importing the parsed tree can deliver its own meta policies. Seed
        // inherited policies first so both sets retain their delivery order.
        unsafe { &*runtime_ptr }.initialize_inherited_meta_content_security_policies(
            document_handle,
            inherited_meta_policies,
        );
    }
    if let Some(document_handle) = detached_native_handle(scope, document)
        && let Some(runtime_ptr) = context_host_ptr_from_global_bridge(scope)
    {
        let dom_host = unsafe { &mut *runtime_ptr }.dom_host_mut();
        let _ = dom_host.set_document_quirks_mode_for_handle(document_handle, quirks_mode);
        dom_host.set_document_allow_declarative_shadow_roots_for_handle(
            document_handle,
            allow_declarative_shadow_roots,
        );
    }
    set_detached_document_character_set(scope, document, character_set)?;
    let preserve_parser_frames = matches!(
        build_context,
        DetachedDocumentBuildContext::BrowsingContextProjection { .. }
    );
    import_detached_document_children_from_host(scope, document, &parsed, preserve_parser_frames)?;
    Some(document)
}

fn insert_detached_document_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent: v8::Local<'s, v8::Object>,
    child: v8::Local<'s, v8::Object>,
) -> bool {
    sync_detached_native_insert(scope, parent, child, None)
}

fn create_native_html_shell_element(
    runtime: &mut PageScriptHost,
    document_handle: DomHandle,
    local_name: &str,
    registry_association: custom_elements::CustomElementRegistryAssociation,
) -> Option<DomHandle> {
    let handle = runtime.create_element_ns(Some(XHTML_NS), local_name)?;
    runtime.initialize_new_native_node_owner_document(document_handle, handle)?;
    runtime.set_custom_element_registry_association(handle, registry_association);
    Some(handle)
}

fn populate_native_html_document_shell<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
    title: Option<Vec<u16>>,
) -> Option<()> {
    let runtime_ptr = context_host_ptr_from_global_bridge(scope)?;
    let document_handle = detached_native_handle(scope, document)?;
    let registry_association =
        unsafe { &*runtime_ptr }.effective_custom_element_registry_association(document_handle);
    let runtime = unsafe { &mut *runtime_ptr };

    let doctype = runtime.create_document_type("html", "", "");
    runtime.initialize_new_native_node_owner_document(document_handle, doctype)?;
    let html =
        create_native_html_shell_element(runtime, document_handle, "html", registry_association)?;
    let head =
        create_native_html_shell_element(runtime, document_handle, "head", registry_association)?;
    let body =
        create_native_html_shell_element(runtime, document_handle, "body", registry_association)?;
    let title_nodes = if let Some(title) = title {
        let title_element = create_native_html_shell_element(
            runtime,
            document_handle,
            "title",
            registry_association,
        )?;
        let title_text = runtime.create_text_node_for_document(
            document_handle,
            moli_dom::native::DomStringValue::from_utf16(&title),
        );
        Some((title_element, title_text))
    } else {
        None
    };

    runtime
        .dom_host_mut()
        .append_child_without_mutation_effects(document_handle, doctype)
        .then_some(())?;
    runtime
        .dom_host_mut()
        .append_child_without_mutation_effects(document_handle, html)
        .then_some(())?;
    runtime
        .dom_host_mut()
        .append_child_without_mutation_effects(html, head)
        .then_some(())?;
    if let Some((title_element, title_text)) = title_nodes {
        runtime
            .dom_host_mut()
            .append_child_without_mutation_effects(head, title_element)
            .then_some(())?;
        runtime
            .dom_host_mut()
            .append_child_without_mutation_effects(title_element, title_text)
            .then_some(())?;
    }
    runtime
        .dom_host_mut()
        .append_child_without_mutation_effects(html, body)
        .then_some(())?;
    Some(())
}

pub(in crate::native_bridge::document) fn build_detached_html_document_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    title: Option<Vec<u16>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let document = new_detached_document_shell(
        scope,
        "html",
        "text/html",
        Url::parse("about:blank").expect("static about:blank parses"),
        false,
        DetachedDocumentBuildContext::Windowless,
    )?;
    populate_native_html_document_shell(scope, document, title)?;
    Some(document)
}

pub(in crate::native_bridge::document) fn build_detached_document_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: &str,
    namespace_uri: Option<String>,
    qualified_name: Option<String>,
    doctype: Option<v8::Local<'s, v8::Object>>,
) -> Option<v8::Local<'s, v8::Object>> {
    if kind == "html" {
        return build_detached_html_document_object(scope, None);
    }
    let content_type = match namespace_uri.as_deref() {
        Some(XHTML_NS) => "application/xhtml+xml",
        Some(SVG_NS) => "image/svg+xml",
        _ => "application/xml",
    };
    let document = new_detached_document_shell(
        scope,
        kind,
        content_type,
        Url::parse("about:blank").expect("static about:blank parses"),
        false,
        DetachedDocumentBuildContext::Windowless,
    )?;
    if let Some(doctype) = doctype {
        let doctype = if detached_is_node(scope, doctype) {
            doctype
        } else {
            adopt_live_node_as_detached(scope, document, doctype)?
        };
        detached_set_owner_document(scope, doctype, document);
        insert_detached_document_child(scope, document, doctype).then_some(())?;
    }
    if let Some(qualified_name) = qualified_name {
        let root = build_detached_element_object(
            scope,
            document,
            &qualified_name,
            namespace_uri,
            "xml",
            true,
            None,
            None,
        )?;
        insert_detached_document_child(scope, document, root).then_some(())?;
    }
    Some(document)
}
