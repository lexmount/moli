use std::borrow::Cow;

use moli_dom::native::{Document, DomHost, NativeNodeId};
use moli_layout::svg::solver::{SvgReference, SvgUseInstance};
use style::{
    properties::{ComputedValues, LonghandId},
    servo_arc::Arc,
};
use url::{Position, Url};

pub fn native_svg_text(dom: &DomHost, node: NativeNodeId) -> Option<&str> {
    let node = dom.node(node)?;
    if node.is_text() || node.is_cdata_section() {
        node.data_value()
    } else {
        None
    }
}

pub fn native_svg_use_instance(
    dom: &DomHost,
    element: NativeNodeId,
) -> Option<SvgUseInstance<NativeNodeId>> {
    let (root, _) = dom.svg_use_instance(element)?;
    Some(SvgUseInstance {
        root,
        target: dom.first_child(root)?,
    })
}

pub fn native_svg_hit_target(dom: &DomHost, mut node: NativeNodeId) -> Option<NativeNodeId> {
    while dom.svg_use_source_for_node(node).is_some() {
        node = dom.shadow_root_host(dom.containing_shadow_root(node)?)?;
    }
    Some(node)
}

pub fn native_svg_reference_target(
    dom: &DomHost,
    element: NativeNodeId,
    reference: SvgReference<'_>,
    read_style: impl Fn(NativeNodeId) -> Option<Arc<ComputedValues>>,
    specified_url_is_local: impl Fn(&ComputedValues, LonghandId, &Url) -> Option<bool>,
    mut observe_lookup: impl FnMut(NativeNodeId, &str, Option<NativeNodeId>),
) -> Option<NativeNodeId> {
    let (style, property, url) = match reference {
        SvgReference::Computed {
            style,
            property,
            url,
        } => (style, property, url),
        SvgReference::Href(href) => return href_target(dom, element, href, &mut observe_lookup),
    };
    let url = url.url()?;
    if let Some(target) = fragment_target(dom, element, url, &mut observe_lookup) {
        return Some(target);
    }
    let fragment = url.fragment()?;
    // A stylesheet's url(#id) can be local to the declaration's tree even
    // when the stylesheet came from another URL. Follow style inheritance
    // into the consumer when an instance gets paint from its host <use>.
    let mut declaration_target =
        |node| href_target(dom, node, &format!("#{fragment}"), &mut observe_lookup);
    if let Some(local) = specified_url_is_local(style, property, url) {
        return local.then(|| declaration_target(element)).flatten();
    }
    let parent = |node| {
        dom.assigned_slot_for_node(node).or_else(|| {
            let parent = dom.parent_node(node)?;
            let parent = dom.shadow_root_host(parent).unwrap_or(parent);
            dom.element(parent).map(|_| parent)
        })
    };
    let mut node = element;
    while let Some(ancestor) = parent(node) {
        let style = read_style(ancestor)?;
        if let Some(local) = specified_url_is_local(&style, property, url) {
            return local.then(|| declaration_target(ancestor)).flatten();
        }
        node = ancestor;
    }
    None
}

fn href_target(
    dom: &DomHost,
    element: NativeNodeId,
    href: &str,
    observe_lookup: &mut impl FnMut(NativeNodeId, &str, Option<NativeNodeId>),
) -> Option<NativeNodeId> {
    let (document, origin) = reference_origin(dom, element)?;
    let document_node = dom.node(document)?.as_document()?;
    let fragment = local_svg_href_fragment(document_node, href)?;
    lookup_target(dom, document, origin, &fragment, observe_lookup)
}

fn fragment_target(
    dom: &DomHost,
    element: NativeNodeId,
    url: &Url,
    observe_lookup: &mut impl FnMut(NativeNodeId, &str, Option<NativeNodeId>),
) -> Option<NativeNodeId> {
    let (document, origin) = reference_origin(dom, element)?;
    let fragment = local_svg_url_fragment(dom.node(document)?.as_document()?, url)?;
    lookup_target(dom, document, origin, &fragment, observe_lookup)
}

fn reference_origin(dom: &DomHost, node: NativeNodeId) -> Option<(NativeNodeId, NativeNodeId)> {
    dom.svg_use_source_for_node(node)
        .or_else(|| Some((dom.owner_document_handle(node)?, node)))
}

fn lookup_target(
    dom: &DomHost,
    document: NativeNodeId,
    origin: NativeNodeId,
    fragment: &str,
    observe_lookup: &mut impl FnMut(NativeNodeId, &str, Option<NativeNodeId>),
) -> Option<NativeNodeId> {
    let scope = if dom.is_svg_use_resource_document(document) {
        document
    } else {
        dom.containing_shadow_root(origin).unwrap_or(document)
    };
    let target = svg_id_target(dom, scope, fragment);
    observe_lookup(scope, fragment, target);
    target
}

pub(super) fn local_svg_href_fragment<'a>(
    document: &Document,
    href: &'a str,
) -> Option<Cow<'a, str>> {
    let href = href.trim();
    if let Some(fragment) = href.strip_prefix('#') {
        return decode_fragment(fragment);
    }
    let url = document.base_url().join(href).ok()?;
    Some(Cow::Owned(
        local_svg_url_fragment(document, &url)?.into_owned(),
    ))
}

fn local_svg_url_fragment<'a>(document: &Document, url: &'a Url) -> Option<Cow<'a, str>> {
    if url[..Position::BeforeFragment] != document.url()[..Position::BeforeFragment] {
        return None;
    }
    decode_fragment(url.fragment()?)
}

fn decode_fragment(fragment: &str) -> Option<Cow<'_, str>> {
    let decoded = percent_encoding::percent_decode_str(fragment)
        .decode_utf8()
        .ok()?;
    (!decoded.is_empty()).then_some(decoded)
}

pub fn svg_id_target(dom: &DomHost, scope: NativeNodeId, id: &str) -> Option<NativeNodeId> {
    if dom.is_svg_use_resource_document(scope) {
        dom.svg_use_resource_target(scope, id)
    } else {
        dom.element_handle_by_id_in_tree_scope(scope, id)
    }
}
