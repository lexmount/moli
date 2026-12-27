use crate::web_api_interfaces;
use moli_web_mime::is_xml_document_mime;
use moli_webapi_declare::WebApiFunctionTemplate;
use url::Url;

use crate::{
    document_runtime::DomHandle,
    dom::native::{DomHost, NativeNodeId},
    host::{RuntimeScriptStartDecision, ScriptElementLoaderOptions, decide_runtime_script_start},
    parser::{HtmlParser, XmlParser},
    webidl,
};

use super::{
    native_bridge::{
        OwnerDispatchScope,
        document::{
            DetachedDocumentBuildContext,
            build_detached_document_object_from_dom_host_with_content_type, build_inert_document,
        },
    },
    util::{
        context_host_ptr_from_global_bridge, get_private_object, get_private_value,
        set_private_value, throw_type_error,
    },
};

use moli_v8_util::CachedPrivateSlot;
use moli_webapi::dom_parser_values::{DOM_PARSER_CONSTRUCTION_REALM_SLOT, DomParserSupportedType};
const DOM_PARSER_DOCUMENT_HANDLE_SLOT: &str = "__moliDomParserDocumentHandle";
const XML_PARSER_ERROR_NAMESPACE: &str = "http://www.mozilla.org/newlayout/xml/parsererror.xml";

#[derive(Clone, Copy)]
pub(super) enum XmlParseErrorBehavior {
    ParserErrorDocument,
    ReturnNone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DetachedDocumentKind {
    Document,
    Html,
    Xml,
}

impl DetachedDocumentKind {
    fn bridge_kind(self) -> &'static str {
        match self {
            Self::Document => "plain",
            Self::Html => "html",
            Self::Xml => "xml",
        }
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "DOMParser.parseFromString")]
struct DomParserParseFromStringArgs<'s> {
    #[webidl(required, with = dom_parser_source_arg)]
    source: DomParserSource<'s>,
    #[webidl(required, converter = "enum")]
    mime: DomParserSupportedType,
}

enum DomParserSource<'s> {
    TrustedHtml(String),
    String(v8::Local<'s, v8::String>),
}

fn dom_parser_source_arg<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Result<DomParserSource<'s>, webidl::WebIdlError> {
    if args.length() <= index {
        return Err(webidl::WebIdlError::custom_message(
            "Failed to execute 'parseFromString' on 'DOMParser': 2 arguments required, but only 0 present.",
        ));
    }
    let value = args.get(index);
    if let Some(value) = crate::context_bootstrap::trusted_html_value_string(scope, value) {
        return Ok(DomParserSource::TrustedHtml(value));
    }
    // Complete ToString before converting the MIME type. Keep the result in
    // V8 until the Trusted Types check can consume it after both arguments.
    webidl::convert::<v8::Local<v8::String>>(
        scope,
        value,
        webidl::Context::argument("DOMParser.parseFromString", (index + 1) as usize),
    )
    .map(DomParserSource::String)
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::DOMParser, signature, enumerable)]
struct DomParserPrototypeMethodsDeclaration {
    #[webapi(method, length = 2, callback = dom_parser_parse_from_string_callback)]
    parse_from_string: (),
}

pub(super) fn dom_parser_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "DOMParser constructor must be called with new");
        return;
    }
    let parser = args.this();
    moli_webapi::dom_parser_values::initialize_dom_parser_object(scope, parser);
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        throw_type_error(scope, "DOMParser constructor has no associated Document");
        return;
    };
    let runtime = unsafe { &*host_ptr };
    let document_handle = dom_parser_constructor_document_handle(scope, runtime);
    let handle_value = v8::BigInt::new_from_u64(scope, document_handle.index() as u64);
    set_private_value(
        scope,
        parser,
        DOM_PARSER_DOCUMENT_HANDLE_SLOT,
        handle_value.into(),
    );
    rv.set(parser.into());
}

pub(super) fn dom_parser_parse_from_string_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(document_handle) = dom_parser_document_handle(scope, args.this()) else {
        throw_type_error(
            scope,
            "Failed to execute 'parseFromString' on 'DOMParser': Illegal invocation.",
        );
        return;
    };
    let Some(parsed) = webidl::parse_args::<DomParserParseFromStringArgs>(scope, &args) else {
        return;
    };
    let source = match parsed.source {
        DomParserSource::TrustedHtml(source) => source,
        DomParserSource::String(value) => {
            let requirements = context_host_ptr_from_global_bridge(scope)
                .map(|host_ptr| unsafe { &*host_ptr }.trusted_types_for_script_requirements(scope))
                .unwrap_or_default();
            let Some(source) = crate::context_bootstrap::trusted_html_string_or_throw(
                scope,
                value.into(),
                requirements,
                "DOMParser parseFromString",
                "parseFromString",
            ) else {
                return;
            };
            source
        }
    };
    // Borrowing parseFromString from another Realm does not change the
    // parser's associated Window or the returned Document's wrapper Realm.
    let Some(context) = get_private_object(scope, args.this(), DOM_PARSER_CONSTRUCTION_REALM_SLOT)
        .and_then(|realm| realm.get_creation_context(scope))
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let host = unsafe { &*host_ptr };
    let execution_context = host.current_realm_window_for_inert_document(scope);
    // Read the associated Document's URL at parse time. A retained child
    // Window keeps its own Document even if the frame is later reused.
    let url = host.document_url_for_handle(document_handle);
    let document = match parsed.mime {
        DomParserSupportedType::Html => {
            parse_detached_html_document_from_source(scope, url, &source, false)
        }
        xml => parse_detached_xml_document_from_source(
            scope,
            url,
            &source,
            xml.as_mime(),
            XmlParseErrorBehavior::ParserErrorDocument,
        ),
    };
    let Some(obj) = document else {
        rv.set(v8::null(scope).into());
        return;
    };
    if let Ok((runtime_ptr, handle)) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, obj)
    {
        unsafe { &mut *runtime_ptr }
            .set_inert_document_execution_context(handle, execution_context);
    }
    if let Some(source_document) = crate::util::node_wrapper_from_handle(scope, document_handle) {
        crate::native_bridge::document::inherit_detached_document_origin(
            scope,
            obj,
            source_document,
        );
    }
    rv.set(obj.into());
}

fn dom_parser_constructor_document_handle(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &super::native_bridge::PageScriptHost,
) -> DomHandle {
    let context = scope.get_current_context();
    let Some(identity) = runtime.window_execution_context_identity_for_v8_context(scope, context)
    else {
        return runtime.document_handle();
    };
    match identity.dispatch_scope() {
        OwnerDispatchScope::Top => runtime.document_handle(),
        OwnerDispatchScope::Child(handle) => runtime
            .child_browsing_context_document_handle(handle)
            .unwrap_or_else(|| runtime.document_handle()),
        OwnerDispatchScope::LightweightPopup(popup_id) => runtime
            .lightweight_popup_document_handle(popup_id)
            .unwrap_or_else(|| runtime.document_handle()),
    }
}

fn dom_parser_document_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parser: v8::Local<'s, v8::Object>,
) -> Option<DomHandle> {
    let value = get_private_value(scope, parser, DOM_PARSER_DOCUMENT_HANDLE_SLOT)?;
    let value = v8::Local::<v8::BigInt>::try_from(value).ok()?;
    let (index, lossless) = value.u64_value();
    lossless.then(|| DomHandle::new(index as usize))
}

pub(crate) fn install_dom_parser_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    if interface_name != "DOMParser" {
        return;
    }
    DomParserPrototypeMethodsDeclaration::initialize_prototype_template(
        scope,
        template.prototype_template(scope),
    );
}

pub(super) fn parse_detached_xml_document_from_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document_url: Url,
    source: &str,
    mime: &str,
    error_behavior: XmlParseErrorBehavior,
) -> Option<v8::Local<'s, v8::Object>> {
    build_inert_document(
        scope,
        DetachedDocumentKind::Document.bridge_kind(),
        document_url,
        mime,
        |host, document| {
            XmlParser.parse_raw_into_document(host, document, source)?;
            let element = host.dom().document_element_handle_for_document(document);
            if !host.dom().parse_errors().is_empty() || element.is_none() {
                match error_behavior {
                    XmlParseErrorBehavior::ParserErrorDocument => {
                        materialize_xml_parser_error_document(host, document);
                    }
                    XmlParseErrorBehavior::ReturnNone => return None,
                }
            }
            // This parse exclusively owns the new nodes, including scripts
            // inside template contents which are outside the document tree.
            for index in document.index() + 1..host.dom().len() {
                let node = NativeNodeId::new(index);
                if host.is_script_element(node) {
                    host.set_script_already_started(node, true);
                }
            }
            Some(())
        },
    )
}

fn materialize_xml_parser_error_document(host: &mut DomHost, document: NativeNodeId) {
    let error_detail = host
        .dom()
        .parse_errors()
        .first()
        .cloned()
        .unwrap_or_else(|| "XML document has no document element".to_owned());
    // DOMParser's XML error document contains only the error root, even if
    // the underlying parser recovered a partial tree, doctype or prologue.
    for child in host.child_handles(document).collect::<Vec<_>>() {
        let _ = host.remove_child(document, child);
    }
    let parser_error = host.create_element_without_attributes_for_document(
        document,
        "parsererror".to_owned(),
        XML_PARSER_ERROR_NAMESPACE.to_owned(),
        None,
    );
    let detail = host.create_text_node_for_document(document, &error_detail);
    let _ = host.append_child(parser_error, detail);
    let _ = host.append_child(document, parser_error);
}

pub(crate) fn parse_detached_html_document_from_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document_url: Url,
    source: &str,
    allow_declarative_shadow_roots: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    parse_detached_html_document(
        scope,
        document_url,
        source,
        allow_declarative_shadow_roots,
        None,
        None,
    )
}

pub(crate) fn parse_detached_html_document_from_source_with_encoding<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document_url: Url,
    source: &str,
    character_set: Option<&str>,
) -> Option<v8::Local<'s, v8::Object>> {
    parse_detached_html_document(scope, document_url, source, false, character_set, None)
}

pub(crate) fn parse_html_document_for_insertion<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document_url: Url,
    source: &str,
    sanitizer: Option<moli_parser::HtmlSanitizer>,
) -> Option<v8::Local<'s, v8::Object>> {
    parse_detached_html_document(scope, document_url, source, true, None, sanitizer)
}

fn parse_detached_html_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document_url: Url,
    source: &str,
    allow_declarative_shadow_roots: bool,
    character_set: Option<&str>,
    sanitizer: Option<moli_parser::HtmlSanitizer>,
) -> Option<v8::Local<'s, v8::Object>> {
    build_inert_document(
        scope,
        DetachedDocumentKind::Html.bridge_kind(),
        document_url,
        "text/html",
        |host, document| {
            if let Some(encoding) = character_set {
                host.set_document_character_set_for_handle(document, encoding);
            }
            HtmlParser::with_scripting_enabled(false)
                .parse_inert_tree_with_sanitizer_into_document(
                    host,
                    document,
                    source,
                    allow_declarative_shadow_roots,
                    sanitizer,
                )?;
            prepare_windowless_html_document_scripts(host, document);
            Some(())
        },
    )
}

fn prepare_windowless_html_document_scripts(parsed: &mut DomHost, document: NativeNodeId) {
    let options = ScriptElementLoaderOptions::with_scripting_enabled(false);
    for script in parsed.script_handles_in_subtree(document) {
        if let RuntimeScriptStartDecision::Skip {
            commit_start: true, ..
        } = decide_runtime_script_start(parsed, script, options)
        {
            parsed.set_script_already_started(script, true);
        }
    }
}

/// Builds the DOM projection used for a non-top browsing-context document.
///
/// The projection never executes scripts itself. `html_parser` carries the
/// target Document's scripting state solely for parser behavior such as
/// `<noscript>` tokenization; every caller must select that state explicitly.
pub(crate) fn parse_browsing_context_document_projection_from_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document_url: Url,
    source: &str,
    content_type: Option<&str>,
    character_set: Option<&str>,
    html_parser: HtmlParser,
    inherited_meta_policies: &[crate::content_security_policy::ContentSecurityPolicy],
) -> Option<v8::Local<'s, v8::Object>> {
    let (parsed, kind) =
        parse_browsing_context_document_snapshot(document_url, source, content_type, html_parser);
    build_detached_document_object_from_dom_host_with_content_type(
        scope,
        kind.bridge_kind(),
        parsed,
        content_type,
        character_set,
        DetachedDocumentBuildContext::BrowsingContextProjection {
            inherited_meta_policies,
        },
    )
}

fn parse_browsing_context_document_snapshot(
    document_url: Url,
    source: &str,
    content_type: Option<&str>,
    html_parser: HtmlParser,
) -> (DomHost, DetachedDocumentKind) {
    if browsing_context_document_uses_xml_parser(&document_url, content_type) {
        let parser = XmlParser;
        return (
            parser.parse_dom_host(document_url, source),
            DetachedDocumentKind::Xml,
        );
    }
    if let Some(content_type) =
        content_type.filter(|mime| moli_web_mime::is_text_document_mime(mime))
    {
        let stream = HtmlParser::with_scripting_enabled(false)
            .start_text_document(document_url, content_type);
        stream.feed(source);
        return (stream.finish_dom_host(), DetachedDocumentKind::Html);
    }
    (
        html_parser.parse_dom_host(document_url, source),
        DetachedDocumentKind::Html,
    )
}

pub(crate) fn browsing_context_document_uses_xml_parser(
    url: &Url,
    content_type: Option<&str>,
) -> bool {
    if let Some(content_type) = content_type {
        return is_xml_document_mime(content_type);
    }
    let path = url.path().to_ascii_lowercase();
    path.ends_with(".xml") || path.ends_with(".xhtml") || path.ends_with(".svg")
}

pub(crate) struct ForeignNodeSlot;

impl CachedPrivateSlot for ForeignNodeSlot {
    const NAME: &'static str = "__moliDomParserForeignNode";
}

pub(crate) fn set_paired_foreign_node(
    scope: &mut v8::PinScope<'_, '_>,
    live: v8::Local<'_, v8::Object>,
    foreign: Option<v8::Local<'_, v8::Object>>,
) {
    let value = match foreign {
        Some(node) => node.into(),
        None => v8::undefined(scope).into(),
    };
    ForeignNodeSlot::set(scope, live, value);
}

// These pairings are created only on live pages by set_paired_foreign_node.
// Before the first write in this isolate no wrapper can have one. Cache the
// private key only and read the current value after reparenting or navigation.
#[inline]
pub(crate) fn paired_foreign_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let key = ForeignNodeSlot::cached_key(scope)?;
    v8::Local::<v8::Object>::try_from(object.get_private(scope, key)?).ok()
}

pub(crate) fn map_live_value_to_foreign<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> v8::Local<'s, v8::Value> {
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        return value;
    };
    paired_foreign_node(scope, object)
        .map(Into::into)
        .unwrap_or(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::native::{NativeDom, NativeNodeId};

    #[test]
    fn foreign_node_pairing_follows_the_wrapper_across_realms() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let live = v8::Object::new(scope);
        let other = v8::Object::new(scope);
        assert_eq!(paired_foreign_node(scope, live), None);
        assert!(ForeignNodeSlot::cached_key(scope).is_none());

        let peer = v8::Context::new(scope, Default::default());
        let foreign = {
            let scope = &mut v8::ContextScope::new(scope, peer);
            let node = v8::Object::new(scope);
            set_paired_foreign_node(scope, live, Some(node));
            node
        };
        assert_eq!(paired_foreign_node(scope, live), Some(foreign));
        assert_eq!(
            get_private_object(scope, live, ForeignNodeSlot::NAME),
            Some(foreign)
        );
        assert_eq!(paired_foreign_node(scope, other), None);
        set_paired_foreign_node(scope, live, Some(other));
        assert_eq!(map_live_value_to_foreign(scope, live.into()), other);
        set_paired_foreign_node(scope, live, None);
        assert_eq!(paired_foreign_node(scope, live), None);
        assert_eq!(map_live_value_to_foreign(scope, live.into()), live);
    }

    fn first_document_element(dom: &NativeDom) -> NativeNodeId {
        dom.find_child(dom.document_node_id(), |handle| {
            dom.node(handle)
                .and_then(|node| node.as_element())
                .is_some()
        })
        .expect("document element")
    }

    #[test]
    fn xml_parser_error_document_discards_the_tree_and_preserves_error_text() {
        let mut parsed = XmlParser.parse(
            Url::parse("https://example.test/source.xml").unwrap(),
            "<!DOCTYPE root><!--before--><?before data?><root><child/></root><?after data?>"
                .to_owned(),
        );
        assert!(parsed.parse_errors().is_empty());
        let detail = "Unexpected <script> & </parsererror> near \"quoted\" text";
        parsed.push_parse_error(detail.to_owned());
        let mut host = DomHost::from_dom(parsed);
        let document = host.document_handle();
        materialize_xml_parser_error_document(&mut host, document);
        let error_document = host.into_dom();
        let root = first_document_element(&error_document);
        assert_eq!(
            error_document
                .child_ids(error_document.document_node_id())
                .collect::<Vec<_>>(),
            vec![root]
        );
        let element = error_document.node(root).unwrap().as_element().unwrap();
        assert_eq!(element.local_name(), "parsererror");
        assert_eq!(element.namespace(), XML_PARSER_ERROR_NAMESPACE);
        assert_eq!(error_document.text_content(root).as_deref(), Some(detail));
        let children = error_document.child_ids(root).collect::<Vec<_>>();
        assert_eq!(children.len(), 1);
        assert!(error_document.node(children[0]).unwrap().is_text());
        assert!(
            error_document
                .serialize_document()
                .contains("Unexpected &lt;script&gt; &amp; &lt;/parsererror&gt;")
        );
    }

    #[test]
    fn child_document_snapshot_uses_xml_parser_for_xml_like_urls() {
        let (xml, xml_kind) = parse_browsing_context_document_snapshot(
            Url::parse("https://example.test/common/dummy.xml").unwrap(),
            "<foo>Dummy XML document</foo>\n",
            None,
            HtmlParser::SCRIPTING_ENABLED,
        );
        let xml_root = first_document_element(&xml);
        assert_eq!(xml_kind, DetachedDocumentKind::Xml);
        assert_eq!(
            xml.text_content(xml_root).as_deref(),
            Some("Dummy XML document")
        );

        let (xhtml, xhtml_kind) = parse_browsing_context_document_snapshot(
            Url::parse("https://example.test/common/dummy.xhtml").unwrap(),
            r#"<!DOCTYPE html><html xmlns="http://www.w3.org/1999/xhtml"><head><title>Dummy XHTML document</title></head><body /></html>
"#,
            None,
            HtmlParser::SCRIPTING_ENABLED,
        );
        let xhtml_root = first_document_element(&xhtml);
        assert_eq!(xhtml_kind, DetachedDocumentKind::Xml);
        assert_eq!(
            xhtml.text_content(xhtml_root).as_deref(),
            Some("Dummy XHTML document")
        );

        let (html, html_kind) = parse_browsing_context_document_snapshot(
            Url::parse("https://example.test/common/dummy.html").unwrap(),
            "<p>Dummy HTML document</p>\n",
            None,
            HtmlParser::SCRIPTING_ENABLED,
        );
        let html_root = html.document_element_handle().expect("html root");
        assert_eq!(html_kind, DetachedDocumentKind::Html);
        assert_eq!(
            html.text_content(html_root).as_deref(),
            Some("Dummy HTML document\n")
        );
    }

    #[test]
    fn browsing_context_document_projection_uses_explicit_scripting_mode() {
        let parse = |parser| {
            parse_browsing_context_document_snapshot(
                Url::parse("https://example.test/child.html").expect("test URL"),
                "<noscript><span id='fallback'></span></noscript>",
                Some("text/html"),
                parser,
            )
            .0
        };

        let enabled = parse(HtmlParser::SCRIPTING_ENABLED);
        assert!(enabled.element_handle_by_id("fallback").is_none());

        let disabled = parse(HtmlParser::SCRIPTING_DISABLED);
        assert!(disabled.element_handle_by_id("fallback").is_some());
    }

    #[test]
    fn child_projection_preserves_xml_suffix_document_structure_and_namespace() {
        let source = "<feed xmlns='http://www.w3.org/2005/Atom'><title>Example</title></feed>";
        for mime in [
            "application/atom+xml",
            "application/rss+xml",
            "text/example+xml",
        ] {
            for path in ["feed.xml", "feed.html", "feed"] {
                let (document, kind) = parse_browsing_context_document_snapshot(
                    Url::parse(&format!("https://example.test/{path}")).unwrap(),
                    source,
                    Some(mime),
                    HtmlParser::SCRIPTING_ENABLED,
                );
                let root = first_document_element(&document);
                let element = document
                    .node(root)
                    .and_then(|node| node.as_element())
                    .unwrap();
                assert_eq!(kind, DetachedDocumentKind::Xml, "{mime} at {path}");
                assert_eq!(element.local_name(), "feed", "{mime} at {path}");
                assert_eq!(element.namespace(), "http://www.w3.org/2005/Atom");
                assert_eq!(document.text_content(root).as_deref(), Some("Example"));
            }
        }
    }

    #[test]
    fn child_projection_explicit_mime_overrides_xml_extension() {
        let source = "\n<&amp;</pre><script>window.executed=1</script>";
        for mime in [
            "text/plain",
            "application/json",
            "application/problem+json",
            "text/javascript",
        ] {
            let (document, kind) = parse_browsing_context_document_snapshot(
                Url::parse("https://example.test/data.xml").unwrap(),
                source,
                Some(mime),
                HtmlParser::SCRIPTING_ENABLED,
            );
            let root = document.document_handle();
            assert_eq!(kind, DetachedDocumentKind::Html);
            assert_eq!(
                document.text_content(root).as_deref(),
                Some(source),
                "{mime}"
            );
            let children = document.child_handles(root).collect::<Vec<_>>();
            assert_eq!(children.len(), 1);
            assert!(document.is_html_element_named(children[0], "html"));
            assert_eq!(
                document.document_quirks_mode_for_handle(root),
                Some(selectors::matching::QuirksMode::NoQuirks)
            );
        }
        let (document, kind) = parse_browsing_context_document_snapshot(
            Url::parse("https://example.test/page.svg").unwrap(),
            "<!doctype html><b id='parsed'>&amp;</b>",
            Some("text/html"),
            HtmlParser::SCRIPTING_ENABLED,
        );
        assert_eq!(kind, DetachedDocumentKind::Html);
        assert!(document.element_handle_by_id("parsed").is_some());
        assert_eq!(
            document.text_content(document.document_handle()).as_deref(),
            Some("&")
        );
    }

    #[test]
    fn child_plain_text_document_uses_pre_and_no_quirks_mode() {
        let (document, kind) = parse_browsing_context_document_snapshot(
            Url::parse("https://example.test/sample.txt").expect("test URL"),
            "\nalpha<&amp;\r\nbeta\rgamma\0",
            Some("text/plain"),
            HtmlParser::SCRIPTING_ENABLED,
        );
        let document_handle = document.document_handle();
        let document_children = document.child_handles(document_handle).collect::<Vec<_>>();

        assert_eq!(kind, DetachedDocumentKind::Html);
        assert_eq!(document_children.len(), 1);
        assert!(document_children.iter().all(|child| {
            document
                .node(*child)
                .is_none_or(|node| node.as_document_type().is_none())
        }));
        assert_eq!(
            document.document_quirks_mode_for_handle(document_handle),
            Some(selectors::matching::QuirksMode::NoQuirks)
        );

        let html = document_children[0];
        let html_children = document.child_handles(html).collect::<Vec<_>>();
        assert_eq!(html_children.len(), 2);
        assert!(document.is_html_element_named(html_children[0], "head"));
        assert!(document.is_html_element_named(html_children[1], "body"));

        let body_children = document.child_handles(html_children[1]).collect::<Vec<_>>();
        assert_eq!(body_children.len(), 1);
        assert!(document.is_html_element_named(body_children[0], "pre"));
        assert_eq!(
            document.text_content(body_children[0]).as_deref(),
            Some("\nalpha<&amp;\nbeta\ngamma\u{fffd}")
        );
    }
}
