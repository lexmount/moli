use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
};

use indexmap::IndexSet;

use super::{DomHandle, DomHost, NativeDom, Node};
use crate::native::{DomStringValue, ProcessingInstructionAttributes};

static NAME_ATTRIBUTE: LazyLock<DomStringValue> = LazyLock::new(|| "name".into());

/// Markers owned by a native DOM arena. Tree membership and order are checked
/// when reading the index, since scripts can move even detached markers.
#[derive(Clone, Debug, Default)]
pub(in crate::native) struct ContentPatchMarkers {
    by_name: Option<Arc<HashMap<String, IndexSet<DomHandle>>>>,
}

impl ContentPatchMarkers {
    pub(in crate::native) fn insert_node(&mut self, node: &Node) {
        if let Some(name) = marker_name(node) {
            self.insert(name, node.id());
        }
    }

    pub(in crate::native) fn remove_node(&mut self, node: &Node) {
        if let Some(name) = marker_name(node) {
            self.remove(name, node.id());
        }
    }

    fn insert(&mut self, name: &str, marker: DomHandle) {
        let by_name = self.by_name.get_or_insert_with(Default::default);
        Arc::make_mut(by_name)
            .entry(name.to_owned())
            .or_default()
            .insert(marker);
    }

    fn remove(&mut self, name: &str, marker: DomHandle) {
        let Some(by_name) = &mut self.by_name else {
            return;
        };
        let by_name = Arc::make_mut(by_name);
        if let Some(markers) = by_name.get_mut(name) {
            markers.swap_remove(&marker);
            if markers.is_empty() {
                by_name.remove(name);
            }
        }
    }

    fn named(&self, name: &str) -> Option<&IndexSet<DomHandle>> {
        self.by_name.as_deref()?.get(name)
    }
}

fn name_attribute(attributes: &ProcessingInstructionAttributes) -> Option<&str> {
    attributes
        .get(&NAME_ATTRIBUTE)?
        .as_str()
        .filter(|name| !name.is_empty())
}

fn marker_name(node: &Node) -> Option<&str> {
    let instruction = node.as_processing_instruction()?;
    if matches!(instruction.target(), "start" | "marker") {
        return name_attribute(instruction.attributes());
    }
    None
}

impl NativeDom {
    pub(super) fn replace_processing_instruction_attributes(
        &mut self,
        handle: DomHandle,
        attributes: ProcessingInstructionAttributes,
    ) -> bool {
        let Some(instruction) = self.node(handle).and_then(Node::as_processing_instruction) else {
            return false;
        };
        if matches!(instruction.target(), "start" | "marker") {
            let previous = name_attribute(instruction.attributes());
            let next = name_attribute(&attributes);
            if previous != next {
                let previous = previous.map(str::to_owned);
                if let Some(previous) = previous {
                    self.content_patch_markers.remove(&previous, handle);
                }
                if let Some(next) = next {
                    self.content_patch_markers.insert(next, handle);
                }
            }
        }
        self.node_mut(handle)
            .and_then(|node| node.data_mut().as_processing_instruction_mut())
            .expect("the captured node is a processing instruction")
            .replace_attributes(attributes);
        true
    }
}

/// The DOM range selected by a parser-created template, captured before any
/// removal can invoke events or move the remaining nodes.
pub struct HtmlContentPatchPlan {
    pub target: DomHandle,
    /// A hostless fragment takes its namespace from the parser context.
    pub target_namespace: Option<html5ever::Namespace>,
    pub start_marker: DomHandle,
    pub end_marker: Option<DomHandle>,
    pub nodes_to_remove: Vec<DomHandle>,
}

impl DomHost {
    pub fn plan_html_content_patch(
        &self,
        scope: DomHandle,
        name: &str,
    ) -> Option<HtmlContentPatchPlan> {
        let start_marker = self
            .dom
            .content_patch_markers
            .named(name)?
            .iter()
            .copied()
            .filter(|&marker| self.dom.is_ancestor(scope, marker))
            .min_by(|&left, &right| self.compare_handles_in_document_order(left, right))?;
        let node = self.node(start_marker)?;
        let target = node.parent_node()?;
        let parent = self.node(target)?;
        let context = match parent.as_document_fragment() {
            Some(fragment) => fragment.host().and_then(|host| self.node(host)),
            None => Some(parent),
        };
        let target_namespace = match context {
            Some(node) => Some(match node.as_element() {
                Some(element) => {
                    html5ever::tree_builder::content_patch_namespace(element.expanded_name())?
                }
                None => html5ever::ns!(html),
            }),
            None => None,
        };
        if node.target() == Some("marker") {
            return Some(HtmlContentPatchPlan {
                target,
                target_namespace,
                start_marker,
                end_marker: Some(start_marker),
                nodes_to_remove: Vec::new(),
            });
        }

        let mut nesting = 0;
        let mut end_marker = None;
        let mut nodes_to_remove = Vec::new();
        let siblings =
            std::iter::successors(node.next_sibling(), |&sibling| self.next_sibling(sibling));
        for sibling in siblings {
            match self.node(sibling).and_then(Node::target) {
                Some("start") => nesting += 1,
                Some("end") if nesting == 0 => {
                    end_marker = Some(sibling);
                    break;
                }
                Some("end") => nesting -= 1,
                _ => {}
            }
            nodes_to_remove.push(sibling);
        }
        Some(HtmlContentPatchPlan {
            target,
            target_namespace,
            start_marker,
            end_marker,
            nodes_to_remove,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_index_follows_arena_transfers_and_preserves_snapshots() {
        let url = url::Url::parse("https://content-patch.test/").unwrap();
        let mut source = DomHost::from_dom(NativeDom::new_html(url.clone()));
        let scope = source.create_element("div");
        let marker = source.create_processing_instruction("marker", r#"name="part""#);
        assert!(source.append_child(scope, marker));
        let snapshot = source.snapshot_document();

        let mut destination = DomHost::from_dom(NativeDom::new_html(url));
        let document = destination.document_handle();
        let transfer = destination
            .transfer_detached_subtree_from(document, &mut source, scope)
            .unwrap();
        let new_scope = transfer.root();
        assert!(source.dom.content_patch_markers.named("part").is_none());
        assert_eq!(
            destination
                .plan_html_content_patch(new_scope, "part")
                .unwrap()
                .start_marker,
            destination.first_child(new_scope).unwrap()
        );

        assert_eq!(
            DomHost::from_dom(snapshot)
                .plan_html_content_patch(scope, "part")
                .unwrap()
                .start_marker,
            marker
        );
    }
}
