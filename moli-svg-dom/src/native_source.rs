use moli_dom::native::{DomHost, NativeNodeId};
use moli_layout::svg::solver::{SvgReference, SvgUseInstance};
use style::{
    properties::{ComputedValues, LonghandId},
    servo_arc::Arc,
};
use url::Url;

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
    let owner = dom
        .svg_use_source_for_node(element)
        .map(|(document, _)| document)
        .or_else(|| dom.owner_document_handle(element))?;
    let document = dom.node(owner)?.as_document()?;
    let href = href.trim();
    let base = if href.starts_with('#') {
        document.url()
    } else {
        document.base_url()
    };
    let url = base.join(href).ok()?;
    fragment_target(dom, element, &url, observe_lookup)
}

fn fragment_target(
    dom: &DomHost,
    element: NativeNodeId,
    url: &Url,
    observe_lookup: &mut impl FnMut(NativeNodeId, &str, Option<NativeNodeId>),
) -> Option<NativeNodeId> {
    let fragment = percent_encoding::percent_decode_str(url.fragment()?)
        .decode_utf8()
        .ok()?;
    if fragment.is_empty() {
        return None;
    }
    let (document, origin) = dom.svg_use_source_for_node(element).or_else(|| {
        dom.owner_document_handle(element)
            .map(|document| (document, element))
    })?;
    let document_url = dom.node(document)?.as_document()?.url();
    let mut absolute = url.clone();
    absolute.set_fragment(None);
    let mut document_url = document_url.clone();
    document_url.set_fragment(None);
    if absolute != document_url {
        return None;
    }
    let scope = if dom.is_svg_use_resource_document(document) {
        document
    } else {
        dom.containing_shadow_root(origin).unwrap_or(document)
    };
    let target = svg_id_target(dom, scope, &fragment);
    observe_lookup(scope, &fragment, target);
    target
}

pub fn svg_id_target(dom: &DomHost, scope: NativeNodeId, id: &str) -> Option<NativeNodeId> {
    if dom.is_svg_use_resource_document(scope) {
        dom.svg_use_resource_target(scope, id)
    } else {
        dom.element_handle_by_id_in_tree_scope(scope, id)
    }
}
