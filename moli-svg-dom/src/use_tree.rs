use moli_dom::native::{DomHost, NativeNodeId, Node};

// A shallow sprite can still multiply the number of instances exponentially.
const MAX_USE_INSTANCE_DEPTH: usize = 128;
const MAX_USE_INSTANCE_NODES: usize = 65_536;

struct SvgUseReconciliation<'a> {
    source_changes: Option<&'a [NativeNodeId]>,
    sources: Vec<NativeNodeId>,
    remaining_nodes: usize,
    invalidated: &'a mut Vec<NativeNodeId>,
}

impl<'a> SvgUseReconciliation<'a> {
    fn new(
        source_changes: Option<&'a [NativeNodeId]>,
        invalidated: &'a mut Vec<NativeNodeId>,
    ) -> Self {
        Self {
            source_changes,
            sources: Vec::new(),
            remaining_nodes: MAX_USE_INSTANCE_NODES,
            invalidated,
        }
    }

    fn source_changed(&self, dom: &DomHost, source: NativeNodeId) -> bool {
        self.source_changes.is_none_or(|changes| {
            changes
                .iter()
                .any(|&node| dom.is_host_including_inclusive_ancestor(source, node))
        })
    }
}

pub fn reconcile_svg_use_reference(
    dom: &mut DomHost,
    element: NativeNodeId,
    target: Option<NativeNodeId>,
    source_changes: Option<&[NativeNodeId]>,
    invalidated: &mut Vec<NativeNodeId>,
) {
    let mut reconciliation = SvgUseReconciliation::new(source_changes, invalidated);
    reconcile_svg_use_instance(dom, element, target, &mut reconciliation);
}

/// The image owns its private instance tree. A single expansion budget
/// covers all consumers in the image and no external fetcher is available.
pub(super) fn initialize_image_uses(dom: &mut DomHost) {
    let mut retired = Vec::new();
    let mut reconciliation = SvgUseReconciliation::new(None, &mut retired);
    for element in dom.svg_use_candidate_handles() {
        if reconciliation.remaining_nodes == 0 {
            break;
        }
        let target = local_reference_target(dom, element);
        reconcile_svg_use_instance(dom, element, target, &mut reconciliation);
    }
}

fn reconcile_svg_use_instance(
    dom: &mut DomHost,
    element: NativeNodeId,
    target: Option<NativeNodeId>,
    reconciliation: &mut SvgUseReconciliation<'_>,
) {
    let target = target.filter(|source| {
        reconciliation.sources.len() < MAX_USE_INSTANCE_DEPTH
            && !reconciliation.sources.contains(source)
    });
    if let Some((_, instance)) = dom.svg_use_instance(element) {
        let source = instance.source_root();
        let reuse = Some(source) == target
            && instance.node_count() <= reconciliation.remaining_nodes
            && (!reconciliation.source_changed(dom, source)
                || dom
                    .synchronize_svg_use_instance(element)
                    .is_some_and(|changed| {
                        reconciliation.invalidated.extend(changed);
                        true
                    }));
        if !reuse {
            reconciliation
                .invalidated
                .extend(dom.retire_svg_use_instance_root(element));
        }
    }
    let Some(target) = target else {
        return;
    };
    if dom
        .create_svg_use_instance_root(element, target, reconciliation.remaining_nodes)
        .is_none()
    {
        return;
    }
    let (_, instance) = dom
        .svg_use_instance(element)
        .expect("a materialized SVG binding");
    reconciliation.remaining_nodes = reconciliation
        .remaining_nodes
        .saturating_sub(instance.node_count());
    if instance.nested_uses().is_empty() {
        return;
    }
    reconciliation.sources.push(target);
    for &(host, source) in instance.nested_uses() {
        let target = local_reference_target(dom, source);
        reconcile_svg_use_instance(dom, host, target, reconciliation);
    }
    reconciliation.sources.pop();
}
pub fn local_reference_target(dom: &DomHost, element: NativeNodeId) -> Option<NativeNodeId> {
    let node = dom.node(element)?;
    let document = node.owner_document()?;
    let resource = dom.is_svg_use_resource_document(document);
    if (!node.is_connected() && !resource) || !node.as_element()?.is_svg_element("use") {
        return None;
    }
    let href = node.as_element()?.svg_href()?.trim();
    let fragment = if let Some(fragment) = href.strip_prefix('#') {
        fragment.to_owned()
    } else {
        let document = dom.node(document)?.as_document()?;
        let mut url = document.base_url().join(href).ok()?;
        let fragment = url.fragment()?.to_owned();
        url.set_fragment(None);
        let mut document_url = document.url().clone();
        document_url.set_fragment(None);
        if url != document_url {
            return None;
        }
        fragment
    };
    let fragment = percent_encoding::percent_decode_str(&fragment)
        .decode_utf8()
        .ok()?;
    if fragment.is_empty() {
        return None;
    }
    let scope = match dom.containing_shadow_root(element) {
        Some(root) if dom.author_shadow_root_host(root).is_some() => root,
        Some(_) => return None,
        None => document,
    };
    let source = if resource {
        dom.svg_use_resource_target(document, &fragment)
    } else if document == dom.document_handle() && scope == document {
        dom.element_handle_by_id(&fragment)
    } else {
        dom.element_handle_by_id_in_subtree(scope, &fragment)
    }?;
    // Targets that contain the same <use> would recursively instantiate it.
    let mut current = Some(element);
    while let Some(handle) = current {
        if handle == source {
            return None;
        }
        current = dom.node(handle).and_then(Node::parent_node);
    }
    dom.svg_element(source)?;
    Some(source)
}
