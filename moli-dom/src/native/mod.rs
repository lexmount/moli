mod attributes;
mod document;
mod element;
mod focusgroup;
mod host;
mod html_serialization;
pub mod inline_style;
mod interaction;
mod markdown;
mod node;
mod node_storage;
mod parser_attributes;
mod parser_construction;
mod queries;
mod scripts;
#[cfg(any(test, feature = "test-support"))]
pub mod serialization_probe;
mod source_location;
mod string_value;
mod svg_user_transform;

use std::{collections::HashMap, sync::Arc};

pub use attributes::parse_html_legacy_font_size;
use document::DocumentKind;
pub use document::{
    DialogOpening, DialogOpeningChange, Document, DocumentBaseUrlPolicyCheck, DocumentFragment,
    DocumentMetaReferrerPolicySource, DocumentReadyState, DocumentTitleSetterTarget, DocumentType,
    ParagraphSeparator,
};
pub use element::{
    Attribute, CustomElementState, Element, InlineStyleAttribute, SelectedFile, SvgBaseValueWrite,
    SvgElementRef, SvgGeometryRef, SvgUserTransform, html_element_interface_name,
    mathml_element_interface_name, svg_element_interface_name,
};
pub use focusgroup::{FocusGroup, LinearFocusGroupBehavior};
pub use host::{
    ConnectedShadowRootSnapshot, CssDirection, DomAdoptionTarget, DomAssociatedTreeEdgeKind,
    DomAttributeMutation, DomAttributeMutationOutcome, DomChildListMutation, DomFocusStateChange,
    DomHost, DomMutationEffects, DomMutationObserverEffect, DomMutationRecord,
    DomMutationRecordBatch, DomMutationRecordKind, DomScriptMutationEffects,
    DomSlotAssignmentChange, DomSlotMutationEffects, DomStyleInvalidationInputs,
    DomStylesheetOwnerChange, DomStylesheetOwnerChangeKind, DomStylesheetOwnerTransitions,
    DomStylesheetOwnerTreeScopes, DomSubtreeTransfer, DomSubtreeTransferError,
    DomTextNormalizationStep, DomTextareaValueChange, DomTreeMutationEffects, LayoutTargetChange,
    LayoutUpdateScope, ScriptPrepareTrigger, ScriptPrepareTriggerKind,
    StylesheetCandidateTreeScopeSnapshots, first_strong_text_direction,
    html_auto_directionality_root,
};
use host::{ContentPatchMarkers, StylesheetCandidateRegistries};
pub use host::{
    ElementReference, HostElementSnapshot, HtmlContentPatchPlan, LabelAssociation,
    ShadowRootBindingSnapshot, ShadowRootInclusion, ShadowRootInit, ShadowRootKind,
    ShadowRootMarkupProfile, ShadowRootRegistryAttributePolicy, SvgUseInstance,
};
pub use html_serialization::{
    HtmlEmbeddedDocument, HtmlEmbeddedDocumentProvider, HtmlInsertionPoint, HtmlSerializationError,
    HtmlSerializationInsertion, HtmlSerializationLimitExceeded, HtmlSerializationPolicy,
    escape_html_attribute_into_string,
};
pub use interaction::{ContentEditableState, FocusSupport, FocusTarget};
pub use node::{
    CDataSection, Comment, LiveDomNodeMetadata, NativeNodeId, Node, NodeData, NodeFlags, NodeType,
    ProcessingInstruction, ProcessingInstructionAttributes, Text,
};
pub use node_storage::NativeDomNodes;
use node_storage::NativeNodeStorage;
pub use parser_attributes::ParserAttributes;
pub use parser_construction::ParserConstruction;
pub use queries::select_display_size;
pub use source_location::SourceLocation;
pub use string_value::DomStringValue;

// Node IDs are monotonically allocated slot indexes. Immutable snapshots share
// chunks; a mutation detaches only its 256-node chunk. Transferred slots are
// vacant and are never reused for a different node.
const NATIVE_DOM_NODE_CHUNK_CAPACITY: usize = 256;

#[derive(Debug)]
pub struct NativeDom {
    nodes: NativeNodeStorage,
    document_node_id: NativeNodeId,
    tree_version: u64,
    stylesheet_candidate_registries: StylesheetCandidateRegistries,
    content_patch_markers: ContentPatchMarkers,
    element_reference_handles: Option<Arc<HashMap<ElementReference, NativeNodeId>>>,
    pending_base_url_documents: Vec<NativeNodeId>,
    dialog_opening_changes: Option<Vec<DialogOpeningChange>>,
    parse_errors: Vec<String>,
}

impl Clone for NativeDom {
    fn clone(&self) -> Self {
        #[cfg(any(test, feature = "test-support"))]
        serialization_probe::record(serialization_probe::Access::Clone);
        Self {
            nodes: self.nodes.clone(),
            document_node_id: self.document_node_id,
            tree_version: self.tree_version,
            stylesheet_candidate_registries: self.stylesheet_candidate_registries.clone(),
            content_patch_markers: self.content_patch_markers.clone(),
            element_reference_handles: self.element_reference_handles.clone(),
            pending_base_url_documents: self.pending_base_url_documents.clone(),
            dialog_opening_changes: None,
            parse_errors: self.parse_errors.clone(),
        }
    }
}

impl AsRef<NativeDom> for NativeDom {
    fn as_ref(&self) -> &NativeDom {
        self
    }
}

impl NativeDom {
    fn retire_private_nodes(&mut self, handles: &[NativeNodeId]) {
        #[cfg(any(test, feature = "test-support"))]
        serialization_probe::record(serialization_probe::Access::Mutation);
        self.nodes.retire_private_nodes(handles);
    }

    pub fn new(final_url: url::Url) -> Self {
        Self::new_html(final_url)
    }

    pub fn new_html(final_url: url::Url) -> Self {
        Self::new_html_with_scripting(final_url, true)
    }

    pub fn new_html_with_scripting(final_url: url::Url, scripting_enabled: bool) -> Self {
        let document_node_id = NativeNodeId::new(0);
        let document_node = Node::new(
            document_node_id,
            None,
            None,
            NodeFlags::new(true),
            NodeData::Document(Box::new(Document::new_html_with_scripting(
                final_url,
                scripting_enabled,
            ))),
        );
        Self {
            nodes: NativeNodeStorage::from_node(document_node),
            document_node_id,
            tree_version: 0,
            stylesheet_candidate_registries: StylesheetCandidateRegistries::default(),
            content_patch_markers: ContentPatchMarkers::default(),
            element_reference_handles: None,
            pending_base_url_documents: Vec::new(),
            dialog_opening_changes: None,
            parse_errors: Vec::new(),
        }
    }

    pub fn new_xml(final_url: url::Url) -> Self {
        let document_node_id = NativeNodeId::new(0);
        let document_node = Node::new(
            document_node_id,
            None,
            None,
            NodeFlags::new(true),
            NodeData::Document(Box::new(Document::new_xml(final_url))),
        );
        Self {
            nodes: NativeNodeStorage::from_node(document_node),
            document_node_id,
            tree_version: 0,
            stylesheet_candidate_registries: StylesheetCandidateRegistries::default(),
            content_patch_markers: ContentPatchMarkers::default(),
            element_reference_handles: None,
            pending_base_url_documents: Vec::new(),
            dialog_opening_changes: None,
            parse_errors: Vec::new(),
        }
    }

    /// Number of allocated handle slots, including transferred vacancies.
    /// Use `nodes().len()` for the number of nodes currently owned by this DOM.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn nodes(&self) -> NativeDomNodes<'_> {
        self.nodes.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn document_node_id(&self) -> NativeNodeId {
        self.document_node_id
    }

    /// Admit a new active Document without reusing any retained node handles.
    pub(crate) fn replace_main_document(&mut self, document: &Document) -> NativeNodeId {
        let handle = self.create_node(
            NodeData::Document(Box::new(document.clone_metadata_for_new_arena())),
            None,
            true,
            true,
        );
        self.document_node_id = handle;
        handle
    }

    pub fn final_url(&self) -> Option<&url::Url> {
        self.document().map(Document::url)
    }

    pub fn parse_errors(&self) -> &[String] {
        &self.parse_errors
    }

    pub fn push_parse_error(&mut self, error: String) {
        self.parse_errors.push(error);
    }

    pub fn node(&self, node_id: NativeNodeId) -> Option<&Node> {
        self.nodes.get(node_id.index())
    }

    pub fn node_mut(&mut self, node_id: NativeNodeId) -> Option<&mut Node> {
        #[cfg(any(test, feature = "test-support"))]
        serialization_probe::record(serialization_probe::Access::MutableNode);
        self.nodes.get_mut(node_id.index())
    }

    pub fn document(&self) -> Option<&Document> {
        self.node(self.document_node_id).and_then(Node::as_document)
    }

    pub fn set_document_content_type(&mut self, content_type: impl Into<String>) -> bool {
        let content_type = content_type.into();
        let document = self
            .node_mut(self.document_node_id)
            .and_then(|node| node.data_mut().as_document_mut())
            .expect("NativeDom must retain its document node");
        if document.content_type() == content_type {
            return false;
        }
        document.set_content_type(content_type);
        true
    }

    pub fn element(&self, node_id: NativeNodeId) -> Option<&Element> {
        self.node(node_id).and_then(Node::as_element)
    }

    pub fn child_ids(&self, node_id: NativeNodeId) -> impl Iterator<Item = NativeNodeId> + '_ {
        let mut next = self.first_child(node_id);
        std::iter::from_fn(move || {
            let child = next?;
            next = self.next_sibling(child);
            Some(child)
        })
    }

    pub fn child_ids_reversed(
        &self,
        node_id: NativeNodeId,
    ) -> impl Iterator<Item = NativeNodeId> + '_ {
        let mut previous = self.last_child(node_id);
        std::iter::from_fn(move || {
            let child = previous?;
            previous = self.previous_sibling(child);
            Some(child)
        })
    }

    pub fn find_child(
        &self,
        node_id: NativeNodeId,
        mut predicate: impl FnMut(NativeNodeId) -> bool,
    ) -> Option<NativeNodeId> {
        self.child_ids(node_id).find(|child| predicate(*child))
    }

    pub fn nth_child(&self, node_id: NativeNodeId, index: usize) -> Option<NativeNodeId> {
        self.child_ids(node_id).nth(index)
    }

    pub fn child_index(&self, parent: NativeNodeId, child: NativeNodeId) -> Option<usize> {
        if self.parent_node(child)? != parent {
            return None;
        }
        let mut index = 0;
        let mut current = child;
        while let Some(previous) = self.previous_sibling(current) {
            index += 1;
            current = previous;
        }
        Some(index)
    }

    pub fn parent_node(&self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        self.node(node_id).and_then(Node::parent_node)
    }

    /// Version of the parent and fragment host links, independent of attribute changes.
    pub fn tree_version(&self) -> u64 {
        self.tree_version
    }

    fn record_tree_mutation(&mut self) {
        self.tree_version = self.tree_version.wrapping_add(1);
    }

    pub fn first_child(&self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        self.node(node_id).and_then(Node::first_child)
    }

    pub fn last_child(&self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        self.node(node_id).and_then(Node::last_child)
    }

    pub fn next_sibling(&self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        self.node(node_id).and_then(Node::next_sibling)
    }

    pub fn previous_sibling(&self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        self.node(node_id).and_then(Node::prev_sibling)
    }

    pub fn child_nodes(&self, node_id: NativeNodeId) -> Option<Vec<NativeNodeId>> {
        self.node(node_id)?;
        Some(self.child_ids(node_id).collect())
    }

    pub fn create_node(
        &mut self,
        data: NodeData,
        owner_document: Option<NativeNodeId>,
        connected: bool,
        in_document_tree: bool,
    ) -> NativeNodeId {
        let node_id = NativeNodeId::new(self.nodes.len());
        let mut flags = NodeFlags::new(in_document_tree);
        flags.set_connected(connected);
        self.push_node(Node::new(node_id, None, owner_document, flags, data));
        node_id
    }

    fn push_node(&mut self, node: Node) {
        self.content_patch_markers.insert_node(&node);
        if let Some(reference) = node.as_element().and_then(Element::reference) {
            self.index_element_reference(reference, node.id());
        }
        self.nodes.push(node);
    }

    fn take_node_for_transfer(&mut self, handle: NativeNodeId) -> Option<Node> {
        let node = self.nodes.take(handle.index())?;
        self.content_patch_markers.remove_node(&node);
        if let Some(reference) = node.as_element().and_then(Element::reference)
            && let Some(handles) = &mut self.element_reference_handles
        {
            Arc::make_mut(handles).remove(&reference);
        }
        Some(node)
    }

    pub fn create_element(&mut self, local_name: &str) -> NativeNodeId {
        self.allocate_element_for_document(self.document_node_id, Element::new_html(local_name))
    }

    pub fn create_element_ns(
        &mut self,
        namespace: Option<&str>,
        qualified_name: &str,
    ) -> Option<NativeNodeId> {
        let (prefix, local_name) = split_qualified_name(qualified_name)?;
        Some(self.create_element_with_parts(namespace, prefix, local_name))
    }

    pub fn create_element_with_parts(
        &mut self,
        namespace: Option<&str>,
        prefix: Option<&str>,
        local_name: &str,
    ) -> NativeNodeId {
        let element = Element::new(
            local_name.to_owned(),
            namespace.unwrap_or_default().to_owned(),
            prefix.map(str::to_owned),
            Vec::new(),
        );
        self.allocate_element_for_document(self.document_node_id, element)
    }

    fn allocate_element_for_document(
        &mut self,
        document_handle: NativeNodeId,
        element: Element,
    ) -> NativeNodeId {
        let is_template = element.is_html_element("template");
        let handle = self.create_node(
            NodeData::Element(element),
            Some(document_handle),
            false,
            false,
        );
        if is_template {
            let fragment =
                self.create_template_contents_fragment_for_document(document_handle, Some(handle));
            if let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            {
                element.set_template_contents(Some(fragment));
            }
        }
        handle
    }

    pub fn create_text_node(
        &mut self,
        data: impl Into<crate::native::DomStringValue>,
    ) -> NativeNodeId {
        self.create_text_node_for_document(self.document_node_id, data)
    }

    pub fn create_text_node_for_document(
        &mut self,
        owner_document: NativeNodeId,
        data: impl Into<crate::native::DomStringValue>,
    ) -> NativeNodeId {
        self.create_node(
            NodeData::Text(Text::new(data)),
            Some(owner_document),
            false,
            false,
        )
    }

    pub fn create_cdata_section(
        &mut self,
        data: impl Into<crate::native::DomStringValue>,
    ) -> NativeNodeId {
        self.create_cdata_section_for_document(self.document_node_id, data)
    }

    pub fn create_cdata_section_for_document(
        &mut self,
        owner_document: NativeNodeId,
        data: impl Into<crate::native::DomStringValue>,
    ) -> NativeNodeId {
        self.create_node(
            NodeData::CDataSection(CDataSection::new(data)),
            Some(owner_document),
            false,
            false,
        )
    }

    pub fn create_comment(
        &mut self,
        data: impl Into<crate::native::DomStringValue>,
    ) -> NativeNodeId {
        self.create_comment_for_document(self.document_node_id, data)
    }

    pub fn create_comment_for_document(
        &mut self,
        owner_document: NativeNodeId,
        data: impl Into<crate::native::DomStringValue>,
    ) -> NativeNodeId {
        self.create_node(
            NodeData::Comment(Comment::new(data)),
            Some(owner_document),
            false,
            false,
        )
    }

    pub fn create_document_type(
        &mut self,
        name: impl Into<DomStringValue>,
        public_id: impl Into<DomStringValue>,
        system_id: impl Into<DomStringValue>,
    ) -> NativeNodeId {
        self.create_document_type_for_document(self.document_node_id, name, public_id, system_id)
    }

    pub fn create_document_type_for_document(
        &mut self,
        owner_document: NativeNodeId,
        name: impl Into<DomStringValue>,
        public_id: impl Into<DomStringValue>,
        system_id: impl Into<DomStringValue>,
    ) -> NativeNodeId {
        self.create_node(
            NodeData::DocumentType(DocumentType::new(name, public_id, system_id)),
            Some(owner_document),
            false,
            false,
        )
    }

    pub fn create_document(&mut self, url: url::Url) -> NativeNodeId {
        self.create_node(
            NodeData::Document(Box::new(Document::new_html(url))),
            None,
            false,
            false,
        )
    }

    pub fn create_document_fragment(&mut self) -> NativeNodeId {
        self.create_document_fragment_for_document(self.document_node_id)
    }

    pub fn create_document_fragment_for_document(
        &mut self,
        owner_document: NativeNodeId,
    ) -> NativeNodeId {
        self.create_node(
            NodeData::DocumentFragment(DocumentFragment::default()),
            Some(owner_document),
            false,
            false,
        )
    }

    pub fn create_template_contents_fragment(&mut self, host: NativeNodeId) -> NativeNodeId {
        self.create_template_contents_fragment_for_document(self.document_node_id, Some(host))
    }

    pub fn is_inert_template_document(&self, document_handle: NativeNodeId) -> bool {
        self.node(document_handle)
            .and_then(Node::as_document)
            .is_some_and(Document::is_inert_template_document)
    }

    /// Template contents keep their original creator's realm policy.
    pub fn inert_template_document_creator(
        &self,
        document_handle: NativeNodeId,
    ) -> Option<NativeNodeId> {
        self.nodes().find_map(|node| {
            (node.as_document()?.associated_inert_template_document() == Some(document_handle))
                .then_some(node.id())
        })
    }

    pub fn create_template_contents_fragment_for_document(
        &mut self,
        document_handle: NativeNodeId,
        host: Option<NativeNodeId>,
    ) -> NativeNodeId {
        let owner_document = self.appropriate_template_contents_owner_document(document_handle);
        if host.is_some() {
            self.record_tree_mutation();
        }
        self.create_node(
            NodeData::DocumentFragment(DocumentFragment::new(host)),
            Some(owner_document),
            false,
            false,
        )
    }

    pub(crate) fn appropriate_template_contents_owner_document(
        &mut self,
        document_handle: NativeNodeId,
    ) -> NativeNodeId {
        let document = self.node(document_handle).and_then(Node::as_document);
        if document.is_some_and(Document::is_inert_template_document) {
            return document_handle;
        }
        if let Some(owner) = document.and_then(Document::associated_inert_template_document) {
            return owner;
        }
        let kind = document.map(Document::kind).unwrap_or(DocumentKind::Html);
        let document = Document::new_inert_template(kind);
        let owner_document =
            self.create_node(NodeData::Document(Box::new(document)), None, false, false);
        if let Some(document) = self
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        {
            document.set_associated_inert_template_document(owner_document);
        }
        owner_document
    }

    pub fn set_document_fragment_host(
        &mut self,
        fragment: NativeNodeId,
        host: NativeNodeId,
    ) -> bool {
        let Some(fragment) = self
            .node_mut(fragment)
            .and_then(|node| node.data_mut().as_document_fragment_mut())
        else {
            return false;
        };
        if fragment.host() == Some(host) {
            return false;
        }
        fragment.set_host(host);
        self.record_tree_mutation();
        true
    }

    pub(crate) fn template_contents_fragment(
        &self,
        template: NativeNodeId,
    ) -> Option<NativeNodeId> {
        let contents = self.node(template)?.as_element()?.template_contents()?;
        // During declarative shadow parsing the parser redirects this slot to
        // a different host's ShadowRoot, which must keep its own tree scope.
        (self.node(contents)?.data().as_document_fragment()?.host() == Some(template))
            .then_some(contents)
    }

    pub fn create_processing_instruction(
        &mut self,
        target: &str,
        data: impl Into<crate::native::DomStringValue>,
    ) -> NativeNodeId {
        self.create_processing_instruction_for_document(self.document_node_id, target, data)
    }

    pub fn create_processing_instruction_for_document(
        &mut self,
        owner_document: NativeNodeId,
        target: &str,
        data: impl Into<crate::native::DomStringValue>,
    ) -> NativeNodeId {
        self.create_node(
            NodeData::ProcessingInstruction(ProcessingInstruction::new(target.to_owned(), data)),
            Some(owner_document),
            false,
            false,
        )
    }

    pub fn can_have_children(&self, node_id: NativeNodeId) -> bool {
        self.node(node_id).is_some_and(Node::can_have_children)
    }

    pub fn contains(&self, parent: NativeNodeId, child: NativeNodeId) -> bool {
        self.node(parent)
            .is_some_and(|node| node.contains(self, child))
    }

    pub fn is_ancestor(&self, candidate_ancestor: NativeNodeId, node_id: NativeNodeId) -> bool {
        // A valid parent chain cannot visit more nodes than the DOM owns.
        // Bound malformed chains without allocating a visited set per query.
        let mut current = node_id;
        for _ in 0..self.len() {
            let Some(parent) = self.parent_node(current) else {
                return false;
            };
            if parent == candidate_ancestor {
                return true;
            }
            current = parent;
        }
        false
    }

    pub fn is_host_including_inclusive_ancestor(
        &self,
        candidate_ancestor: NativeNodeId,
        node_id: NativeNodeId,
    ) -> bool {
        let mut current = Some(node_id);
        while let Some(handle) = current {
            if handle == candidate_ancestor {
                return true;
            }
            let Some(node) = self.node(handle) else {
                return false;
            };
            current = node.parent_node().or_else(|| {
                node.data()
                    .as_document_fragment()
                    .and_then(DocumentFragment::host)
            });
        }
        false
    }

    pub fn detach_from_parent(&mut self, child: NativeNodeId) {
        let _ = self.detach_from_parent_with_stylesheet_candidate_changes(child);
    }

    pub fn mark_subtree_tree_scope(
        &mut self,
        node_id: NativeNodeId,
        owner_document: Option<NativeNodeId>,
        connected: bool,
        in_document_tree: bool,
    ) {
        self.mark_subtree_tree_scope_preserving_stylesheet_candidates(
            node_id,
            owner_document,
            connected,
            in_document_tree,
        );
    }

    pub fn append_child(&mut self, parent: NativeNodeId, child: NativeNodeId) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        serialization_probe::record(serialization_probe::Access::Mutation);
        self.insert_before(parent, child, None)
    }

    pub fn remove_child(&mut self, parent: NativeNodeId, child: NativeNodeId) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        serialization_probe::record(serialization_probe::Access::Mutation);
        self.remove_child_with_stylesheet_candidate_changes(parent, child)
            .is_some()
    }

    pub fn insert_before(
        &mut self,
        parent: NativeNodeId,
        child: NativeNodeId,
        reference_child: Option<NativeNodeId>,
    ) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        serialization_probe::record(serialization_probe::Access::Mutation);
        self.insert_before_with_stylesheet_candidate_changes(parent, child, reference_child)
            .is_some()
    }

    fn can_insert_child_type(parent_type: NodeType, child_type: NodeType) -> bool {
        match parent_type {
            NodeType::Document => !matches!(
                child_type,
                NodeType::Document | NodeType::Text | NodeType::CDataSection
            ),
            NodeType::DocumentFragment | NodeType::Element => {
                !matches!(child_type, NodeType::Document | NodeType::DocumentType)
            }
            NodeType::DocumentType
            | NodeType::Text
            | NodeType::CDataSection
            | NodeType::Comment
            | NodeType::ProcessingInstruction => false,
        }
    }

    pub fn document_element_handle(&self) -> Option<NativeNodeId> {
        self.document_element_handle_for_document(self.document_node_id)
    }

    pub fn document_element_handle_for_document(
        &self,
        document_node_id: NativeNodeId,
    ) -> Option<NativeNodeId> {
        self.node(document_node_id)
            .and_then(Node::as_document)
            .and_then(|document| document.document_element_handle(self, document_node_id))
    }

    pub fn document_element_node_id(&self) -> Option<NativeNodeId> {
        self.document_element_handle()
    }

    pub fn document_head_handle(&self) -> Option<NativeNodeId> {
        self.document_head_handle_for_document(self.document_node_id)
    }

    pub fn document_head_handle_for_document(
        &self,
        document_node_id: NativeNodeId,
    ) -> Option<NativeNodeId> {
        self.node(document_node_id)
            .and_then(Node::as_document)
            .and_then(|document| document.head_handle(self, document_node_id))
    }

    pub fn document_title(&self) -> String {
        self.document_title_for_document(self.document_node_id)
    }

    pub fn document_title_for_document(&self, document_node_id: NativeNodeId) -> String {
        let raw_title = self
            .document_title_element_for_document(document_node_id)
            .map(|title| self.child_text_content(title))
            .unwrap_or_default();
        strip_and_collapse_html_ascii_whitespace(&raw_title)
    }

    pub fn document_title_element_for_document(
        &self,
        document_node_id: NativeNodeId,
    ) -> Option<NativeNodeId> {
        let root = self.document_element_handle_for_document(document_node_id)?;
        if self.is_svg_svg_element(root) {
            return self.find_child(root, |handle| self.is_svg_title_element(handle));
        }
        self.find_first_html_element_in_tree_order(root, "title")
    }

    pub fn document_title_setter_target_for_document(
        &self,
        document_node_id: NativeNodeId,
    ) -> Option<DocumentTitleSetterTarget> {
        let root = self.document_element_handle_for_document(document_node_id)?;
        if self.is_svg_svg_element(root) {
            return Some(
                self.find_child(root, |handle| self.is_svg_title_element(handle))
                    .map(DocumentTitleSetterTarget::ExistingTitle)
                    .unwrap_or(DocumentTitleSetterTarget::PrependToSvgRoot(root)),
            );
        }

        let root_element = self.node(root).and_then(Node::as_element)?;
        if root_element.namespace() != "http://www.w3.org/1999/xhtml" {
            return None;
        }
        if let Some(title) = self.find_first_html_element_in_tree_order(root, "title") {
            return Some(DocumentTitleSetterTarget::ExistingTitle(title));
        }
        if !root_element.is_html_element("html") {
            return None;
        }
        let head = self.find_child(root, |handle| {
            self.node(handle)
                .is_some_and(|node| node.is_html_element_named("head"))
        })?;
        Some(DocumentTitleSetterTarget::AppendToHtmlHead(head))
    }

    /// Returns the first HTML `<title>` element found in tree order under the
    /// document element. Spec: HTML §"the title element of the document".
    pub fn first_html_title_in_tree_order(&self) -> Option<NativeNodeId> {
        self.first_html_title_in_tree_order_for_document(self.document_node_id)
    }

    pub fn first_html_title_in_tree_order_for_document(
        &self,
        document_node_id: NativeNodeId,
    ) -> Option<NativeNodeId> {
        let root = self.document_element_handle_for_document(document_node_id)?;
        self.find_first_html_element_in_tree_order(root, "title")
    }

    fn find_first_html_element_in_tree_order(
        &self,
        root: NativeNodeId,
        local_name: &str,
    ) -> Option<NativeNodeId> {
        let mut stack = vec![root];
        while let Some(node_id) = stack.pop() {
            if self
                .node(node_id)
                .and_then(Node::as_element)
                .is_some_and(|element| element.is_html_element(local_name))
            {
                return Some(node_id);
            }
            let mut child = self.last_child(node_id);
            while let Some(child_id) = child {
                child = self.previous_sibling(child_id);
                stack.push(child_id);
            }
        }
        None
    }

    fn is_svg_svg_element(&self, handle: NativeNodeId) -> bool {
        self.node(handle)
            .and_then(Node::as_element)
            .is_some_and(|element| {
                element.namespace() == "http://www.w3.org/2000/svg" && element.local_name() == "svg"
            })
    }

    fn is_svg_title_element(&self, handle: NativeNodeId) -> bool {
        self.node(handle)
            .and_then(Node::as_element)
            .is_some_and(|element| {
                element.namespace() == "http://www.w3.org/2000/svg"
                    && element.local_name() == "title"
            })
    }

    pub fn child_text_content(&self, handle: NativeNodeId) -> String {
        self.child_ids(handle)
            .filter_map(|child| match self.node(child)?.data() {
                NodeData::Text(text) => Some(text.data()),
                NodeData::CDataSection(cdata) => Some(cdata.data()),
                _ => None,
            })
            .fold(String::new(), |mut value, text| {
                value.push_str(text);
                value
            })
    }

    pub fn head_node_id(&self) -> Option<NativeNodeId> {
        self.document_head_handle()
    }

    pub fn document_body_handle(&self) -> Option<NativeNodeId> {
        self.document_body_handle_for_document(self.document_node_id)
    }

    pub fn document_allows_adding_render_blocking_elements(&self, document: NativeNodeId) -> bool {
        self.node(document)
            .and_then(Node::as_document)
            .is_some_and(|data| {
                data.content_type() == "text/html"
                    && data.body_or_frameset_handle(self, document).is_none()
            })
    }

    pub fn document_body_handle_for_document(
        &self,
        document_node_id: NativeNodeId,
    ) -> Option<NativeNodeId> {
        self.node(document_node_id)
            .and_then(Node::as_document)
            .and_then(|document| document.body_handle(self, document_node_id))
    }

    pub fn body_node_id(&self) -> Option<NativeNodeId> {
        self.document_body_handle()
    }

    pub fn text_content(&self, node_id: NativeNodeId) -> Option<String> {
        self.node(node_id).map(|node| node.text_content(self))
    }

    pub fn direct_text_content(&self, node_id: NativeNodeId) -> Option<String> {
        self.node(node_id)
            .map(|node| node.direct_text_content(self))
    }

    pub fn node_metadata(&self, node_id: NativeNodeId) -> Option<LiveDomNodeMetadata> {
        self.node(node_id).map(Node::metadata)
    }

    pub fn wrapper_prototype_name(&self, node_id: NativeNodeId) -> &'static str {
        self.node(node_id)
            .map(Node::wrapper_prototype_name)
            .unwrap_or("Node")
    }
}

fn strip_and_collapse_html_ascii_whitespace(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    let mut pending_space = false;
    for character in value.chars() {
        if matches!(
            character,
            '\u{0009}' | '\u{000A}' | '\u{000C}' | '\u{000D}' | ' '
        ) {
            pending_space = !result.is_empty();
        } else {
            if pending_space {
                result.push(' ');
                pending_space = false;
            }
            result.push(character);
        }
    }
    result
}

fn split_qualified_name(qualified_name: &str) -> Option<(Option<&str>, &str)> {
    if qualified_name.is_empty() {
        return None;
    }
    match qualified_name.split_once(':') {
        Some((prefix, local_name)) if !prefix.is_empty() && !local_name.is_empty() => {
            Some((Some(prefix), local_name))
        }
        Some(_) => None,
        None => Some((None, qualified_name)),
    }
}

pub use host::is_builtin_reassociateable_form_associated_element;

#[cfg(test)]
mod tests {
    use std::mem::size_of;

    use super::*;

    fn test_url() -> url::Url {
        url::Url::parse("https://example.test/").expect("valid test url")
    }

    #[test]
    fn mutation_observer_and_devtools_recording_interests_are_independent() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let element = host.create_element("div");

        let effects = host.set_attribute_effects(element, "data-none", "0");
        assert!(effects.observer_records().records().is_empty());

        host.set_devtools_mutation_records_enabled(true);
        let effects = host.set_attribute_effects(element, "data-devtools", "1");
        assert_eq!(effects.observer_records().records().len(), 1);

        host.set_mutation_observer_records_enabled(true);
        host.set_devtools_mutation_records_enabled(false);
        let effects = host.set_attribute_effects(element, "data-observer", "2");
        assert_eq!(effects.observer_records().records().len(), 1);

        host.set_mutation_observer_records_enabled(false);
        let effects = host.set_attribute_effects(element, "data-disabled", "3");
        assert!(effects.observer_records().records().is_empty());
    }

    #[test]
    fn observer_removals_capture_the_original_ancestors_before_moves_and_suppression() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let parent = host.create_element("div");
        let branch = host.create_element("section");
        let leaf = host.create_element("span");
        let destination = host.create_element("aside");
        assert!(host.append_child(parent, branch));
        assert!(host.append_child(branch, leaf));
        host.set_mutation_observer_records_enabled(true);

        let mut effects = host.remove_child_effects(branch, leaf);
        effects.suppress_child_list_mutations_for_target(branch);
        assert!(host.append_child(destination, branch));
        let removal = effects.observer_records().effects().collect::<Vec<_>>();
        assert_eq!(removal.len(), 1);
        assert!(
            matches!(removal[0], DomMutationObserverEffect::SubtreeRemoval { node, ancestors } if node == leaf && ancestors == [branch, parent])
        );

        let effects = host.append_child_effects(parent, branch);
        let removal = effects.observer_records().effects().next().unwrap();
        assert!(
            matches!(removal, DomMutationObserverEffect::SubtreeRemoval { node, ancestors } if node == branch && ancestors == [destination])
        );

        host.set_mutation_observer_records_enabled(false);
        let effects = host.remove_child_effects(parent, branch);
        assert_eq!(effects.observer_records().effects().count(), 0);

        assert!(host.append_child(parent, branch));
        host.set_devtools_mutation_records_enabled(true);
        let effects = host.remove_child_effects(parent, branch);
        assert_eq!(effects.observer_records().records().len(), 1);
        assert!(
            effects
                .observer_records()
                .effects()
                .all(|effect| matches!(effect, DomMutationObserverEffect::Record(_)))
        );
    }

    #[test]
    fn appending_text_preserves_replacement_mutation_effects() {
        for parent_name in ["p", "style", "script", "textarea"] {
            for recording in [false, true] {
                let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
                host.reset_html_document_shell();
                let body = host.document_body_handle().expect("document body");
                let parent = host.create_element(parent_name);
                let text = host.create_text_node("before🙂");
                assert!(host.append_child(body, parent));
                assert!(host.append_child(parent, text));
                host.set_mutation_observer_records_enabled(recording);
                let mut replacement = host.clone();

                let effects = host.append_text_to_text_node_effects(text, "追加\n");
                let expected = replacement.set_text_content_effects(text, "before🙂追加\n");

                assert_eq!(
                    effects, expected,
                    "parent={parent_name}, recording={recording}"
                );
                assert_eq!(host.text_content(text).as_deref(), Some("before🙂追加\n"));
                assert_eq!(host.query_version(), replacement.query_version());
            }
        }
    }

    #[test]
    fn creating_text_in_another_document_reuses_the_owned_buffer() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let owner = host.create_detached_html_document();
        let data = String::from("before🙂追加");
        let buffer = data.as_ptr();
        let text = host.create_text_node_for_document(owner, data);
        let node = host.node(text).unwrap();
        assert_eq!(node.owner_document(), Some(owner));
        assert_eq!(node.parent_node(), None);
        let stored = node.as_text().unwrap().data();
        assert_eq!(stored, "before🙂追加");
        assert_eq!(stored.as_ptr(), buffer);
    }

    #[test]
    fn appending_scalar_text_preserves_lossless_mutation_effects() {
        for parent_name in ["p", "textarea"] {
            for recording in [false, true] {
                let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
                let document = host.document_handle();
                let parent = host.create_element(parent_name);
                let value = DomStringValue::from_utf16(&[0xd800]);
                let text = host.create_text_node_for_document(document, value);
                assert!(host.append_child(parent, text));
                host.set_mutation_observer_records_enabled(recording);
                let mut replacement = host.clone();
                let effects = host.append_text_to_text_node_effects(text, "🙂tail");
                let mut expected = vec![0xd800];
                expected.extend("🙂tail".encode_utf16());
                let expected_effects = replacement.set_character_data_value_effects(
                    text,
                    DomStringValue::from_utf16(&expected),
                    false,
                );
                assert_eq!(
                    effects, expected_effects,
                    "parent={parent_name}, recording={recording}"
                );
                assert_eq!(
                    &*host
                        .node(text)
                        .unwrap()
                        .character_data_value()
                        .unwrap()
                        .utf16_units(),
                    expected
                );
            }
        }
    }

    #[test]
    fn appending_text_keeps_existing_dom_snapshots_unchanged() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let text = host.create_text_node("before🙂");
        let snapshot = host.snapshot_document();

        assert!(
            host.append_text_to_text_node_effects(text, "追加")
                .did_change()
        );

        assert_eq!(host.text_content(text).as_deref(), Some("before🙂追加"));
        assert_eq!(snapshot.text_content(text).as_deref(), Some("before🙂"));
    }

    #[test]
    fn appending_empty_text_or_non_text_nodes_has_no_mutation_effects() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let text = host.create_text_node("original");
        let element = host.create_element("div");
        let document = host.document_handle();
        let cdata = host.create_cdata_section_for_document(document, "cdata");
        host.set_mutation_observer_records_enabled(true);
        let version = host.query_version();

        assert_eq!(
            host.append_text_to_text_node_effects(text, ""),
            DomMutationEffects::default()
        );
        for handle in [element, cdata, NativeNodeId::new(99_999)] {
            assert_eq!(
                host.append_text_to_text_node_effects(handle, "ignored"),
                DomMutationEffects::default()
            );
        }
        assert_eq!(host.query_version(), version);
        assert_eq!(host.text_content(text).as_deref(), Some("original"));
        assert_eq!(host.text_content(element).as_deref(), Some(""));
        assert_eq!(host.text_content(cdata).as_deref(), Some("cdata"));
    }

    #[test]
    fn insert_before_self_reference_reports_remove_and_reinsert() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        host.reset_html_document_shell();
        let body = host.document_body_handle().expect("document body");
        let first = host.create_element("first");
        let second = host.create_element("second");
        assert!(host.append_child(body, first));
        assert!(host.append_child(body, second));
        host.set_devtools_mutation_records_enabled(true);

        let effects = host.insert_before_effects(body, first, Some(first));

        assert!(effects.did_change());
        assert_eq!(
            host.child_handles(body).collect::<Vec<_>>(),
            [first, second]
        );
        let records = effects.observer_records().records();
        assert_eq!(records.len(), 2);
        let DomMutationRecordKind::ChildList(removal) = records[0].kind() else {
            panic!("expected removal record");
        };
        assert_eq!(removal.removed_nodes(), &[first]);
        assert!(removal.added_nodes().is_empty());
        let DomMutationRecordKind::ChildList(insertion) = records[1].kind() else {
            panic!("expected insertion record");
        };
        assert_eq!(insertion.added_nodes(), &[first]);
        assert!(insertion.removed_nodes().is_empty());
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn common_node_layout_stays_compact() {
        assert_eq!(size_of::<Option<NativeNodeId>>(), size_of::<NativeNodeId>());
        assert_eq!(size_of::<NativeNodeId>(), size_of::<u32>());
        assert!(
            size_of::<DocumentType>() <= 48,
            "DocumentType grew to {} bytes",
            size_of::<DocumentType>()
        );
        // Growable lossless strings retain one thin pointer for rare unpaired
        // units; the full NodeData and Node arena bounds below remain unchanged.
        assert_eq!(size_of::<Text>(), 32);
        assert_eq!(size_of::<CDataSection>(), 32);
        assert_eq!(size_of::<Comment>(), 32);
        assert_eq!(size_of::<ProcessingInstruction>(), 40);
        assert!(
            size_of::<Attribute>() <= 40,
            "Attribute common record grew to {} bytes",
            size_of::<Attribute>()
        );
        assert!(size_of::<InlineStyleAttribute>() <= 48);
        assert!(
            size_of::<Element>() <= 40,
            "Element common record grew to {} bytes",
            size_of::<Element>()
        );
        assert!(
            size_of::<NodeData>() <= 56,
            "NodeData grew to {} bytes",
            size_of::<NodeData>()
        );
        assert!(
            size_of::<Node>() <= 88,
            "Node grew to {} bytes",
            size_of::<Node>()
        );
    }

    #[test]
    fn document_ready_state_has_only_the_web_observable_states() {
        let mut document = Document::new_html(test_url());
        assert_eq!(document.ready_state(), DocumentReadyState::Complete);
        assert_eq!(document.ready_state().as_str(), "complete");

        document.set_ready_state(DocumentReadyState::Loading);
        assert_eq!(document.ready_state().as_str(), "loading");
        document.set_ready_state(DocumentReadyState::Interactive);
        assert_eq!(document.ready_state().as_str(), "interactive");
    }

    #[test]
    fn native_node_id_keeps_dense_zero_based_indexes_with_a_nonzero_niche() {
        for index in [0, 1, 255, 65_535, (u32::MAX - 1) as usize] {
            let id = NativeNodeId::new(index);
            assert_eq!(id.index(), index);
            assert_eq!(id.index_u32(), index as u32);
            assert_eq!(id.encoded(), index as u32 + 1);
            assert_eq!(format!("{id:?}"), format!("NativeNodeId({index})"));
        }
        assert_eq!(size_of::<Option<NativeNodeId>>(), size_of::<u32>());
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    #[should_panic(expected = "native DOM exceeds the u32 node limit")]
    fn native_node_id_rejects_indexes_outside_the_u32_encoding() {
        let _ = NativeNodeId::new(u32::MAX as usize);
    }

    #[test]
    fn element_node_name_preserves_namespace_and_prefix_rules() {
        let mut dom = NativeDom::new_html(test_url());

        let html = dom.create_element("span");
        assert_eq!(dom.node(html).expect("html element").node_name(), "SPAN");

        let svg = dom
            .create_element_ns(Some("http://www.w3.org/2000/svg"), "svg:linearGradient")
            .expect("svg element");
        assert_eq!(
            dom.node(svg).expect("svg element").node_name(),
            "svg:linearGradient"
        );

        let foreign = dom
            .create_element_ns(Some("urn:moli:test"), "lm:node")
            .expect("foreign element");
        assert_eq!(
            dom.node(foreign).expect("foreign element").node_name(),
            "lm:node"
        );
    }

    #[test]
    fn document_structure_distinguishes_body_from_body_or_frameset() {
        let mut non_html_root_dom = NativeDom::new_html(test_url());
        let non_html_document = non_html_root_dom.document_node_id();
        let test_root = non_html_root_dom.create_element("test");
        assert!(non_html_root_dom.append_child(non_html_document, test_root));
        assert_eq!(non_html_root_dom.document_element_handle(), Some(test_root));
        assert_eq!(non_html_root_dom.document_body_handle(), None);

        let mut dom = NativeDom::new_html(test_url());
        let document = dom.document_node_id();
        let html = dom.create_element("html");
        let nested_container = dom.create_element("x");
        let nested_frameset = dom.create_element("frameset");
        let direct_frameset = dom.create_element("frameset");
        let trailing_body = dom.create_element("body");
        assert!(dom.append_child(document, html));
        assert!(dom.append_child(html, nested_container));
        assert!(dom.append_child(nested_container, nested_frameset));
        assert!(dom.append_child(html, direct_frameset));
        assert!(dom.append_child(html, trailing_body));

        let document_node = dom
            .node(document)
            .and_then(Node::as_document)
            .expect("document node");
        assert_eq!(
            document_node.body_handle(&dom, document),
            Some(trailing_body)
        );
        assert_eq!(
            document_node.body_or_frameset_handle(&dom, document),
            Some(direct_frameset)
        );
    }

    #[test]
    fn document_title_selects_html_and_svg_targets_and_normalizes_ascii_whitespace() {
        let mut html_dom = NativeDom::new_html(test_url());
        let html_document = html_dom.document_node_id();
        let html = html_dom.create_element("html");
        let head = html_dom.create_element("head");
        let title = html_dom.create_element("title");
        let title_text = html_dom.create_text_node(" \tone\n\n two\u{000B}three\r ");
        assert!(html_dom.append_child(html_document, html));
        assert!(html_dom.append_child(html, head));
        assert!(html_dom.append_child(head, title));
        assert!(html_dom.append_child(title, title_text));

        assert_eq!(html_dom.document_title(), "one two\u{000B}three");
        assert_eq!(
            html_dom.document_title_setter_target_for_document(html_document),
            Some(DocumentTitleSetterTarget::ExistingTitle(title))
        );

        let mut empty_html_dom = NativeDom::new_html(test_url());
        let empty_document = empty_html_dom.document_node_id();
        let empty_html = empty_html_dom.create_element("html");
        let empty_head = empty_html_dom.create_element("head");
        assert!(empty_html_dom.append_child(empty_document, empty_html));
        assert!(empty_html_dom.append_child(empty_html, empty_head));
        assert_eq!(
            empty_html_dom.document_title_setter_target_for_document(empty_document),
            Some(DocumentTitleSetterTarget::AppendToHtmlHead(empty_head))
        );

        let mut svg_dom = NativeDom::new_xml(test_url());
        let svg_document = svg_dom.document_node_id();
        let svg = svg_dom
            .create_element_ns(Some("http://www.w3.org/2000/svg"), "svg")
            .expect("SVG root");
        let nested = svg_dom
            .create_element_ns(Some("http://www.w3.org/2000/svg"), "g")
            .expect("SVG group");
        let nested_title = svg_dom
            .create_element_ns(Some("http://www.w3.org/2000/svg"), "title")
            .expect("nested SVG title");
        assert!(svg_dom.append_child(svg_document, svg));
        assert!(svg_dom.append_child(svg, nested));
        assert!(svg_dom.append_child(nested, nested_title));
        assert_eq!(svg_dom.document_title(), "");
        assert_eq!(
            svg_dom.document_title_setter_target_for_document(svg_document),
            Some(DocumentTitleSetterTarget::PrependToSvgRoot(svg))
        );

        let direct_title = svg_dom
            .create_element_ns(Some("http://www.w3.org/2000/svg"), "title")
            .expect("direct SVG title");
        let direct_text = svg_dom.create_text_node(" svg\t title ");
        assert!(svg_dom.append_child(direct_title, direct_text));
        assert!(svg_dom.insert_before(svg, direct_title, Some(nested)));
        assert_eq!(svg_dom.document_title(), "svg title");
        assert_eq!(
            svg_dom.document_title_setter_target_for_document(svg_document),
            Some(DocumentTitleSetterTarget::ExistingTitle(direct_title))
        );

        let mut xml_dom = NativeDom::new_xml(test_url());
        let xml_document = xml_dom.document_node_id();
        let xml_root = xml_dom.create_element_ns(None, "root").expect("XML root");
        let html_title = xml_dom
            .create_element_ns(Some("http://www.w3.org/1999/xhtml"), "title")
            .expect("HTML title");
        let html_title_text = xml_dom.create_text_node("unchanged");
        assert!(xml_dom.append_child(xml_document, xml_root));
        assert!(xml_dom.append_child(xml_root, html_title));
        assert!(xml_dom.append_child(html_title, html_title_text));
        assert_eq!(xml_dom.document_title(), "unchanged");
        assert_eq!(
            xml_dom.document_title_setter_target_for_document(xml_document),
            None
        );
    }

    #[test]
    fn document_fragment_commit_splices_roots_and_registers_descendants_in_order() {
        let mut dom = NativeDom::new_html(test_url());
        let document = dom.document_node_id();
        let parent = dom.create_element("section");
        let before = dom.create_text_node("before");
        let after = dom.create_text_node("after");
        assert!(dom.append_child(document, parent));
        assert!(dom.append_child(parent, before));
        assert!(dom.append_child(parent, after));
        let fragment = dom.create_document_fragment();
        let wrapper = dom.create_element("div");
        let branch = dom.create_element("div");
        let nested = dom.create_element("style");
        let sibling = dom.create_element("style");
        let text = dom.create_text_node("text");
        let style = dom.create_element("style");
        assert!(dom.append_child(wrapper, branch));
        assert!(dom.append_child(branch, nested));
        assert!(dom.append_child(wrapper, sibling));
        for root in [wrapper, text, style] {
            assert!(dom.append_child(fragment, root));
        }
        assert!(dom.insert_before(parent, fragment, Some(after)));
        assert_eq!(
            dom.child_ids(parent).collect::<Vec<_>>(),
            [before, wrapper, text, style, after]
        );
        assert_eq!(
            dom.child_ids_reversed(parent).collect::<Vec<_>>(),
            [after, style, text, wrapper, before]
        );
        assert_eq!(dom.first_child(fragment), None);
        assert_eq!(dom.last_child(fragment), None);
        for root in [wrapper, text, style] {
            assert_eq!(dom.parent_node(root), Some(parent));
        }
        assert!(dom.node(nested).unwrap().is_connected());
        assert_eq!(
            dom.stylesheet_candidate_handles_for_tree_scope(document)
                .as_slice(),
            [nested, sibling, style]
        );

        let only = dom.create_text_node("first");
        assert!(dom.append_child(fragment, only));
        assert!(dom.insert_before(parent, fragment, Some(before)));
        assert_eq!(dom.first_child(parent), Some(only));
        assert_eq!(dom.previous_sibling(before), Some(only));
    }

    #[test]
    fn document_fragment_insertion_preflights_all_children_before_mutating_tree() {
        let mut dom = NativeDom::new_html(test_url());
        let document = dom.document_node_id();
        let fragment = dom.create_document_fragment();
        let style = dom.create_element("style");
        let invalid_text = dom.create_text_node("not allowed under Document");

        assert!(dom.append_child(fragment, style));
        assert!(dom.append_child(fragment, invalid_text));
        let document_children_before = dom.child_ids(document).collect::<Vec<_>>();
        let document_candidates_before = dom.stylesheet_candidate_handles_for_tree_scope(document);

        assert!(!dom.append_child(document, fragment));
        assert_eq!(
            dom.child_ids(document).collect::<Vec<_>>(),
            document_children_before
        );
        assert_eq!(
            dom.child_ids(fragment).collect::<Vec<_>>(),
            vec![style, invalid_text]
        );
        assert_eq!(dom.parent_node(style), Some(fragment));
        assert_eq!(dom.parent_node(invalid_text), Some(fragment));
        assert_eq!(
            dom.stylesheet_candidate_handles_for_tree_scope(document),
            document_candidates_before,
        );
    }

    #[test]
    fn child_browsing_context_candidate_index_restores_and_tracks_document_order() {
        let mut source = DomHost::from_dom(NativeDom::new_html(test_url()));
        source.reset_html_document_shell();
        let body = source.document_body_handle().expect("document body");
        let first_created = source.create_element("iframe");
        let second_created = source.create_element("frame");
        let embed = source.create_element("embed");
        let object = source.create_element("object");
        assert!(source.append_child(body, second_created));
        assert!(source.append_child(body, embed));
        assert!(source.append_child(body, first_created));
        assert!(source.append_child(body, object));

        let mut host = DomHost::from_dom(source.into_dom());
        let document = host.document_handle();
        assert_eq!(
            host.child_browsing_context_host_candidate_handles_in_subtree_in_document_order(
                document
            ),
            vec![second_created, embed, first_created, object]
        );

        assert!(host.remove_child(body, second_created));
        assert_eq!(
            host.child_browsing_context_host_candidate_handles_in_subtree_in_document_order(
                document
            ),
            vec![embed, first_created, object]
        );
        assert_eq!(
            host.child_browsing_context_host_candidate_handles_in_subtree_in_document_order(
                second_created
            ),
            vec![second_created]
        );

        assert!(host.append_child(body, second_created));
        assert_eq!(
            host.child_browsing_context_host_candidate_handles_in_subtree_in_document_order(
                document
            ),
            vec![embed, first_created, object, second_created]
        );
    }

    #[test]
    fn child_browsing_context_candidates_follow_shadow_including_subtree_order() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();
        // Creation/index order deliberately differs from shadow-including order.
        let light_frame = host.create_element("iframe");
        let first_host = host.create_element("div");
        let last_host = host.create_element("section");
        assert!(host.append_child(body, first_host));
        assert!(host.append_child(body, last_host));
        assert!(host.append_child(first_host, light_frame));
        let root = host.attach_shadow_root(first_host, "closed").unwrap();
        let nested_host = host.create_element("div");
        let nested_root = host.attach_shadow_root(nested_host, "open").unwrap();
        let nested_frame = host.create_element("iframe");
        assert!(host.append_child(nested_root, nested_frame));
        let shadow_frame = host.create_element("iframe");
        assert!(host.append_child(root, shadow_frame));
        assert!(host.append_child(root, nested_host));
        let last_root = host.attach_shadow_root(last_host, "open").unwrap();
        let last_frame = host.create_element("iframe");
        assert!(host.append_child(last_root, last_frame));
        let detached_host = host.create_element("div");
        let detached_root = host.attach_shadow_root(detached_host, "closed").unwrap();
        let detached_frame = host.create_element("iframe");
        assert!(host.append_child(detached_root, detached_frame));
        let template = host.create_element("template");
        let contents = host.parser_template_contents_handle(template).unwrap();
        let inert_frame = host.create_element("iframe");
        assert!(host.append_child(contents, inert_frame));
        assert!(host.append_child(body, template));
        assert!(host.is_connected(template));
        assert!(!host.is_connected(inert_frame));
        let document = host.document_handle();
        assert!(host.is_connected(nested_frame));
        assert!(!host.dom().contains(document, nested_frame));
        assert_eq!(
            host.child_browsing_context_host_candidate_handles_in_subtree_in_document_order(
                document
            ),
            vec![shadow_frame, nested_frame, light_frame, last_frame]
        );
        assert_eq!(
            host.child_browsing_context_host_candidate_handles_in_subtree_in_document_order(root),
            vec![shadow_frame, nested_frame]
        );
        assert!(host.insert_before(body, last_host, Some(first_host)));
        assert_eq!(
            host.child_browsing_context_host_candidate_handles_in_subtree_in_document_order(
                document
            ),
            vec![last_frame, shadow_frame, nested_frame, light_frame]
        );
        assert!(host.remove_child(body, first_host));
        assert_eq!(
            host.child_browsing_context_host_candidate_handles_in_subtree_in_document_order(
                document
            ),
            vec![last_frame]
        );
        assert_eq!(
            host.child_browsing_context_host_candidate_handles_in_subtree_in_document_order(
                first_host
            ),
            vec![shadow_frame, nested_frame, light_frame]
        );
    }

    #[test]
    fn option_value_collects_nested_text_without_script_content() {
        let mut dom = NativeDom::new_html(test_url());
        let option = dom.create_element("option");
        let leading = dom.create_text_node("  Alpha\n");
        let span = dom.create_element("span");
        let nested = dom.create_text_node(" Beta ");
        let script = dom.create_element("script");
        let script_text = dom.create_text_node("ignored");

        assert!(dom.append_child(option, leading));
        assert!(dom.append_child(option, span));
        assert!(dom.append_child(span, nested));
        assert!(dom.append_child(option, script));
        assert!(dom.append_child(script, script_text));

        assert_eq!(dom.option_value(option).as_deref(), Some("Alpha Beta"));
    }

    #[test]
    fn option_value_walk_handles_deep_trees_iteratively() {
        const DEPTH: usize = 4096;

        let mut dom = NativeDom::new_html(test_url());
        let option = dom.create_element("option");
        assert!(dom.append_child(dom.document_node_id(), option));

        let mut parent = option;
        for _ in 0..DEPTH {
            let child = dom.create_element("span");
            assert!(dom.append_child(parent, child));
            parent = child;
        }
        let text = dom.create_text_node("deep value");
        let script = dom.create_element("script");
        let script_text = dom.create_text_node("ignored");
        assert!(dom.append_child(parent, text));
        assert!(dom.append_child(parent, script));
        assert!(dom.append_child(script, script_text));

        assert_eq!(dom.option_value(option).as_deref(), Some("deep value"));
    }

    #[test]
    fn radio_groups_include_disconnected_tree_roots_and_follow_form_owners() {
        fn radio(host: &mut DomHost, name: &str) -> NativeNodeId {
            let handle = host.create_element("input");
            assert!(host.set_attribute(handle, "type", "radio"));
            assert!(host.set_attribute(handle, "name", name));
            handle
        }

        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));

        let unnamed = host.create_element("input");
        assert!(host.set_attribute(unnamed, "type", "radio"));
        assert!(host.radio_group_members(unnamed).is_empty());

        let root_radio = radio(&mut host, "root-group");
        let child_radio = radio(&mut host, "root-group");
        assert!(host.set_checked_state(root_radio, true));
        assert!(host.set_checked_state(child_radio, true));
        assert!(host.append_child(root_radio, child_radio));
        assert_eq!(
            host.radio_group_members(root_radio),
            vec![root_radio, child_radio]
        );
        assert!(
            host.node(root_radio)
                .and_then(Node::as_element)
                .unwrap()
                .checked()
        );
        assert!(
            host.node(child_radio)
                .and_then(Node::as_element)
                .unwrap()
                .checked()
        );
        assert!(host.set_checked_state(root_radio, true));
        assert!(
            !host
                .node(child_radio)
                .and_then(Node::as_element)
                .unwrap()
                .checked()
        );

        let container = host.create_element("div");
        let loose_first = radio(&mut host, "loose-group");
        let loose_second = radio(&mut host, "loose-group");
        assert!(host.set_checked_state(loose_first, true));
        assert!(host.set_checked_state(loose_second, true));
        assert!(host.append_child(container, loose_first));
        assert!(host.append_child(container, loose_second));
        assert!(
            host.node(loose_first)
                .and_then(Node::as_element)
                .unwrap()
                .checked()
        );
        assert!(
            host.node(loose_second)
                .and_then(Node::as_element)
                .unwrap()
                .checked()
        );

        let form = host.create_element("form");
        let form_first = radio(&mut host, "form-group");
        let form_second = radio(&mut host, "form-group");
        assert!(host.set_checked_state(form_first, true));
        assert!(host.set_checked_state(form_second, true));
        assert!(host.append_child(form, form_first));
        assert!(host.append_child(form, form_second));
        assert!(
            !host
                .node(form_first)
                .and_then(Node::as_element)
                .unwrap()
                .checked()
        );
        assert!(
            host.node(form_second)
                .and_then(Node::as_element)
                .unwrap()
                .checked()
        );
    }

    #[test]
    fn radio_form_owner_updates_when_an_id_target_enters_and_leaves_the_tree() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        host.reset_html_document_shell();
        let body = host.document_body_handle().expect("document body");
        let form = host.create_element("form");
        assert!(host.set_attribute(form, "id", "owner"));
        assert!(host.append_child(body, form));

        let radio = |host: &mut DomHost, parent| {
            let input = host.create_element("input");
            assert!(host.set_attribute(input, "type", "radio"));
            assert!(host.set_attribute(input, "name", "group"));
            assert!(host.append_child(parent, input));
            input
        };
        let form_peer = radio(&mut host, form);
        let moving = radio(&mut host, body);
        let ownerless_peer = radio(&mut host, body);
        assert!(host.set_attribute(moving, "form", "owner"));
        assert!(host.set_checked_state(moving, true));
        assert!(host.set_checked_state(ownerless_peer, true));

        let earlier_id = host.create_element("div");
        assert!(host.set_attribute(earlier_id, "id", "owner"));
        assert!(host.insert_before(body, earlier_id, Some(form)));
        assert_eq!(host.form_control_owner(moving), None);
        assert!(
            !host
                .node(ownerless_peer)
                .unwrap()
                .as_element()
                .unwrap()
                .checked()
        );
        assert!(host.node(moving).unwrap().as_element().unwrap().checked());

        assert!(host.set_attribute(form_peer, "checked", ""));
        assert!(host.remove_child(body, earlier_id));
        assert_eq!(host.form_control_owner(moving), Some(form));
        let form_peer_element = host.node(form_peer).unwrap().as_element().unwrap();
        assert!(!form_peer_element.checked());
        assert!(!form_peer_element.checked_dirty());
        assert!(host.node(moving).unwrap().as_element().unwrap().checked());

        assert!(host.set_attribute(moving, "form", "updated"));
        assert!(host.set_checked_state(form_peer, true));
        assert!(host.set_attribute(form, "id", "updated"));
        assert_eq!(host.form_control_owner(moving), Some(form));
        assert!(
            !host
                .node(form_peer)
                .unwrap()
                .as_element()
                .unwrap()
                .checked()
        );
    }

    #[test]
    fn parser_form_owner_resets_when_the_control_moves_without_its_owner() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        host.reset_html_document_shell();
        let body = host.document_body_handle().expect("document body");
        let first_form = host.create_element("form");
        let parser_form = host.create_element("form");
        let input = host.create_parser_element_without_attributes(
            "input".to_owned(),
            "http://www.w3.org/1999/xhtml".to_owned(),
            None,
        );

        assert!(host.append_child(body, first_form));
        assert!(host.append_child(body, parser_form));
        assert!(host.associate_parser_form_owner(input, parser_form));
        assert!(host.append_child(parser_form, input));
        assert_eq!(host.form_control_owner(input), Some(parser_form));

        assert!(host.append_child(first_form, input));
        assert_eq!(host.form_control_owner(input), Some(first_form));
        assert_eq!(
            host.node(input)
                .and_then(Node::as_element)
                .and_then(Element::parser_associated_form_owner),
            None
        );
    }

    #[test]
    fn parser_form_owner_survives_only_while_control_and_owner_move_together() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        host.reset_html_document_shell();
        let body = host.document_body_handle().expect("document body");
        let destination = host.create_element("div");
        let subtree = host.create_element("section");
        let parser_form = host.create_element("form");
        let control_container = host.create_element("div");
        let input = host.create_parser_element_without_attributes(
            "input".to_owned(),
            "http://www.w3.org/1999/xhtml".to_owned(),
            None,
        );

        assert!(host.append_child(body, destination));
        assert!(host.append_child(body, subtree));
        assert!(host.append_child(subtree, parser_form));
        assert!(host.append_child(subtree, control_container));
        assert!(host.associate_parser_form_owner(input, parser_form));
        assert!(host.append_child(control_container, input));
        assert_eq!(host.form_control_owner(input), Some(parser_form));

        assert!(host.remove_child(body, subtree));
        assert_eq!(host.form_control_owner(input), Some(parser_form));
        assert!(host.append_child(destination, subtree));
        assert_eq!(host.form_control_owner(input), Some(parser_form));

        assert!(host.append_child(destination, input));
        assert_eq!(host.form_control_owner(input), None);
    }

    #[test]
    fn moving_parser_form_without_its_control_resets_the_external_control() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        host.reset_html_document_shell();
        let body = host.document_body_handle().expect("document body");
        let destination = host.create_element("div");
        let parser_form = host.create_element("form");
        let input = host.create_parser_element_without_attributes(
            "input".to_owned(),
            "http://www.w3.org/1999/xhtml".to_owned(),
            None,
        );

        assert!(host.append_child(body, destination));
        assert!(host.append_child(body, parser_form));
        assert!(host.associate_parser_form_owner(input, parser_form));
        assert!(host.append_child(body, input));
        assert_eq!(host.form_control_owner(input), Some(parser_form));

        assert!(host.append_child(destination, parser_form));
        assert_eq!(host.form_control_owner(input), None);
        assert_eq!(
            host.node(input)
                .and_then(Node::as_element)
                .and_then(Element::parser_associated_form_owner),
            None
        );
    }

    #[test]
    fn disconnected_form_attribute_uses_only_a_nearest_ancestor_form() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        host.reset_html_document_shell();
        let body = host.document_body_handle().expect("document body");
        let form = host.create_element("form");
        let outside = host.create_element("div");
        let outside_input = host.create_element("input");
        let nested_input = host.create_element("input");

        assert!(host.set_attribute(form, "id", "owner"));
        assert!(host.set_attribute(outside_input, "form", "owner"));
        assert!(host.set_attribute(nested_input, "form", "missing"));
        assert!(host.append_child(body, form));
        assert!(host.append_child(body, outside));
        assert!(host.append_child(outside, outside_input));
        assert!(host.append_child(form, nested_input));
        assert_eq!(host.form_control_owner(outside_input), Some(form));

        assert!(host.remove_child(body, outside));
        assert!(!host.is_connected_to_document(outside_input));
        assert_eq!(host.form_control_owner(outside_input), None);
        assert!(host.remove_child(body, form));
        assert!(!host.is_connected_to_document(nested_input));
        assert_eq!(host.form_control_owner(nested_input), Some(form));
    }

    #[test]
    fn image_form_owner_tracks_parser_and_ancestor_without_becoming_listed() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        host.reset_html_document_shell();
        let body = host.document_body_handle().expect("document body");
        let parser_form = host.create_element("form");
        let ancestor_form = host.create_element("form");
        let image = host.create_parser_element_without_attributes(
            "img".to_owned(),
            "http://www.w3.org/1999/xhtml".to_owned(),
            None,
        );

        assert!(host.set_attribute(ancestor_form, "id", "attribute-owner"));
        assert!(host.append_child(body, parser_form));
        assert!(host.append_child(body, ancestor_form));
        assert!(host.associate_parser_form_owner(image, parser_form));
        assert!(host.append_child(body, image));
        assert_eq!(host.builtin_form_associated_owner(image), Some(parser_form));
        assert_eq!(host.form_control_owner(image), None);
        assert!(host.form_control_elements(parser_form).is_empty());

        assert!(host.set_attribute(image, "form", "attribute-owner"));
        assert_eq!(host.builtin_form_associated_owner(image), Some(parser_form));

        assert!(host.append_child(ancestor_form, image));
        assert_eq!(
            host.builtin_form_associated_owner(image),
            Some(ancestor_form)
        );
        assert_eq!(
            host.node(image)
                .and_then(Node::as_element)
                .and_then(Element::parser_associated_form_owner),
            None
        );
        assert!(host.form_control_elements(ancestor_form).is_empty());
    }

    #[test]
    fn secondary_document_form_attribute_remains_authoritative() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.create_detached_html_document();
        let mut create_element = |local_name: &str| {
            host.create_parser_element_without_attributes_for_document(
                document,
                local_name.to_owned(),
                "http://www.w3.org/1999/xhtml".to_owned(),
                None,
            )
        };
        let root = create_element("html");
        let form = create_element("form");
        let external_input = create_element("input");
        let nested_input = create_element("input");

        assert!(host.set_attribute(form, "id", "owner"));
        assert!(host.set_attribute(external_input, "form", "owner"));
        assert!(host.set_attribute(nested_input, "form", ""));
        assert!(host.append_child(document, root));
        assert!(host.append_child(root, form));
        assert!(host.append_child(root, external_input));
        assert!(host.append_child(form, nested_input));

        assert!(host.is_connected_to_document(external_input));
        assert_eq!(host.form_control_owner(external_input), Some(form));
        assert_eq!(host.form_control_owner(nested_input), None);
    }

    #[test]
    fn native_dom_select_queries_use_effective_selectedness() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.document_node_id();

        let single = host.create_element("select");
        let single_first = host.create_element("option");
        let single_second = host.create_element("option");
        assert!(host.append_child(document, single));
        assert!(host.append_child(single, single_first));
        assert!(host.append_child(single, single_second));
        assert_eq!(
            host.dom().select_selected_option_elements(single),
            vec![single_first]
        );
        assert!(host.dom().option_effectively_selected(single_first));
        assert!(!host.dom().option_effectively_selected(single_second));

        let explicit = host.create_element("select");
        let explicit_first = host.create_element("option");
        let explicit_second = host.create_element("option");
        assert!(host.set_attribute(explicit_first, "selected", ""));
        assert!(host.set_attribute(explicit_second, "selected", ""));
        assert!(host.append_child(document, explicit));
        assert!(host.append_child(explicit, explicit_first));
        assert!(host.append_child(explicit, explicit_second));
        assert_eq!(
            host.dom().select_selected_option_elements(explicit),
            vec![explicit_second]
        );

        let multiple = host.create_element("select");
        let multiple_first = host.create_element("option");
        let multiple_second = host.create_element("option");
        assert!(host.set_attribute(multiple, "multiple", ""));
        assert!(host.set_attribute(multiple_second, "selected", ""));
        assert!(host.append_child(document, multiple));
        assert!(host.append_child(multiple, multiple_first));
        assert!(host.append_child(multiple, multiple_second));
        assert_eq!(
            host.dom().select_selected_option_elements(multiple),
            vec![multiple_second]
        );
        assert!(!host.dom().option_effectively_selected(multiple_first));

        let disabled_fallback = host.create_element("select");
        let disabled_first = host.create_element("option");
        let enabled_second = host.create_element("option");
        assert!(host.set_attribute(disabled_first, "disabled", ""));
        assert!(host.append_child(document, disabled_fallback));
        assert!(host.append_child(disabled_fallback, disabled_first));
        assert!(host.append_child(disabled_fallback, enabled_second));
        assert_eq!(
            host.dom()
                .select_selected_option_elements(disabled_fallback),
            vec![enabled_second]
        );

        let listbox = host.create_element("select");
        let listbox_first = host.create_element("option");
        let listbox_second = host.create_element("option");
        assert!(host.set_attribute(listbox, "size", "2"));
        assert!(host.append_child(document, listbox));
        assert!(host.append_child(listbox, listbox_first));
        assert!(host.append_child(listbox, listbox_second));
        assert!(
            host.dom()
                .select_selected_option_elements(listbox)
                .is_empty()
        );
    }

    #[test]
    fn selectedcontent_excludes_clones_from_the_select_options() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let select = host.create_element("select");
        let selected = host.create_element("option");
        let content = host.create_element("selectedcontent");
        let clone = host.create_element("option");
        let foreign = host
            .create_element_ns(Some("urn:other"), "selectedcontent")
            .unwrap();
        let other = host.create_element("option");
        assert!(host.set_attribute(selected, "selected", ""));
        assert!(host.set_attribute(clone, "selected", ""));
        assert!(host.append_child(select, selected));
        assert!(host.append_child(select, content));
        assert!(host.append_child(content, clone));
        assert!(host.append_child(select, foreign));
        assert!(host.append_child(foreign, other));
        assert_eq!(host.option_nearest_ancestor_select(clone), None);
        assert_eq!(host.option_nearest_ancestor_select(other), Some(select));
        assert_eq!(host.select_option_elements(select), [selected, other]);
        assert_eq!(host.select_selected_option_elements(select), [selected]);
    }

    #[test]
    fn select_option_list_uses_option_nearest_ancestor_select() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.document_node_id();
        let parent_select = host.create_element("select");
        let child_select = host.create_element("select");
        assert!(host.append_child(document, parent_select));
        assert!(host.append_child(parent_select, child_select));

        let normal_option = host.create_element("option");
        let nested_option = host.create_element("option");
        assert!(host.append_child(child_select, normal_option));
        assert!(host.append_child(normal_option, nested_option));

        let div = host.create_element("div");
        let div_option = host.create_element("option");
        assert!(host.append_child(child_select, div));
        assert!(host.append_child(div, div_option));

        let hr = host.create_element("hr");
        let hr_option = host.create_element("option");
        assert!(host.append_child(child_select, hr));
        assert!(host.append_child(hr, hr_option));

        let datalist = host.create_element("datalist");
        let datalist_option = host.create_element("option");
        assert!(host.append_child(child_select, datalist));
        assert!(host.append_child(datalist, datalist_option));

        let optgroup = host.create_element("optgroup");
        let optgroup_div = host.create_element("div");
        let optgroup_option = host.create_element("option");
        let nested_optgroup = host.create_element("optgroup");
        let nested_optgroup_option = host.create_element("option");
        assert!(host.append_child(child_select, optgroup));
        assert!(host.append_child(optgroup, optgroup_div));
        assert!(host.append_child(optgroup_div, optgroup_option));
        assert!(host.append_child(optgroup, nested_optgroup));
        assert!(host.append_child(nested_optgroup, nested_optgroup_option));

        let selectedcontent = host.create_element("selectedcontent");
        let cloned_optgroup = host.create_element("optgroup");
        let cloned_option = host.create_element("option");
        assert!(host.set_attribute(div_option, "selected", ""));
        assert!(host.set_attribute(cloned_option, "selected", ""));
        assert!(host.append_child(child_select, selectedcontent));
        assert!(host.append_child(selectedcontent, cloned_optgroup));
        assert!(host.append_child(cloned_optgroup, cloned_option));
        assert_eq!(host.optgroup_nearest_ancestor_select(cloned_optgroup), None);
        assert_eq!(
            host.select_selected_option_elements(child_select),
            [div_option]
        );

        let foreign_selectedcontent = host
            .create_element_ns(Some("urn:selectedcontent-test"), "selectedcontent")
            .unwrap();
        let foreign_wrapper_option = host.create_element("option");
        assert!(host.append_child(child_select, foreign_selectedcontent));
        assert!(host.append_child(foreign_selectedcontent, foreign_wrapper_option));

        assert!(host.select_option_elements(parent_select).is_empty());
        assert_eq!(
            host.select_option_elements(child_select),
            vec![
                normal_option,
                div_option,
                optgroup_option,
                foreign_wrapper_option
            ]
        );
        for option in [
            normal_option,
            div_option,
            optgroup_option,
            foreign_wrapper_option,
        ] {
            assert_eq!(
                host.option_nearest_ancestor_select(option),
                Some(child_select)
            );
        }
        for option in [
            nested_option,
            hr_option,
            datalist_option,
            nested_optgroup_option,
            cloned_option,
        ] {
            assert_eq!(host.option_nearest_ancestor_select(option), None);
        }

        assert!(host.set_attribute(optgroup, "disabled", ""));
        assert!(host.option_is_disabled(optgroup_option));
        for option in [
            normal_option,
            nested_option,
            hr_option,
            datalist_option,
            nested_optgroup_option,
        ] {
            assert!(!host.option_is_disabled(option));
        }
    }

    #[test]
    fn selectedcontent_owner_rejects_recursive_clone_boundaries() {
        let url = url::Url::parse("https://selectedcontent-owner.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        host.reset_html_document_shell();
        let body = host.document_body_handle().unwrap();

        let select = host.create_element("select");
        assert!(host.append_child(body, select));
        assert!(host.select_selectedcontent_elements(select).is_empty());

        let button = host.create_element("button");
        let selectedcontent = host.create_element("selectedcontent");
        assert!(host.append_child(select, button));
        assert!(host.append_child(button, selectedcontent));
        assert_eq!(
            host.selectedcontent_nearest_ancestor_select(selectedcontent),
            Some(select)
        );

        let option = host.create_element("option");
        let option_selectedcontent = host.create_element("selectedcontent");
        assert!(host.append_child(select, option));
        assert!(host.append_child(option, option_selectedcontent));

        let nested_selectedcontent = host.create_element("selectedcontent");
        assert!(host.append_child(selectedcontent, nested_selectedcontent));

        let nested_select = host.create_element("select");
        let nested_select_selectedcontent = host.create_element("selectedcontent");
        assert!(host.append_child(select, nested_select));
        assert!(host.append_child(nested_select, nested_select_selectedcontent));

        for rejected in [
            option_selectedcontent,
            nested_selectedcontent,
            nested_select_selectedcontent,
        ] {
            assert_eq!(host.selectedcontent_nearest_ancestor_select(rejected), None);
        }
        assert_eq!(
            host.select_selectedcontent_elements(select),
            vec![selectedcontent]
        );

        assert!(host.remove_child(button, selectedcontent));
        assert!(host.select_selectedcontent_elements(select).is_empty());
        assert!(host.append_child(button, selectedcontent));
        assert_eq!(
            host.select_selectedcontent_elements(select),
            vec![selectedcontent]
        );
    }

    #[test]
    fn selectedcontent_query_index_preserves_detached_subtree_order_and_namespace() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let select = host.create_element("select");
        assert!(host.select_selectedcontent_elements(select).is_empty());

        let first_button = host.create_element("button");
        let first = host.create_element("selectedcontent");
        let second_button = host.create_element("button");
        let second = host.create_element("selectedcontent");
        let foreign = host
            .create_element_ns(Some("urn:selectedcontent-test"), "selectedcontent")
            .expect("foreign selectedcontent element");
        assert!(host.append_child(select, first_button));
        assert!(host.append_child(first_button, first));
        assert!(host.append_child(select, second_button));
        assert!(host.append_child(second_button, second));
        assert!(host.append_child(select, foreign));

        assert_eq!(
            host.select_selectedcontent_elements(select),
            vec![first, second]
        );
        assert!(host.insert_before(select, second_button, Some(first_button)));
        assert_eq!(
            host.select_selectedcontent_elements(select),
            vec![second, first]
        );
    }

    #[test]
    fn selected_option_insertion_deselects_single_select_peers_without_dirtying_them() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.document_node_id();
        let select = host.create_element("select");
        let first = host.create_element("option");
        let existing_selected = host.create_element("option");
        let inserted_selected = host.create_element("option");

        assert!(host.set_attribute(existing_selected, "selected", ""));
        assert!(host.append_child(document, select));
        assert!(host.append_child(select, first));
        assert!(host.append_child(select, existing_selected));
        assert!(host.set_selected_state(inserted_selected, true));
        assert!(host.insert_before(select, inserted_selected, Some(first)));

        assert_eq!(
            host.select_selected_option_elements(select),
            vec![inserted_selected]
        );
        let existing = host
            .node(existing_selected)
            .and_then(Node::as_element)
            .unwrap();
        assert!(!existing.selected());
        assert!(!existing.selected_dirty());
        let inserted = host
            .node(inserted_selected)
            .and_then(Node::as_element)
            .unwrap();
        assert!(inserted.selected());
        assert!(inserted.selected_dirty());

        let fragment_select = host.create_element("select");
        let fragment = host.create_document_fragment();
        let fragment_first = host.create_element("option");
        let fragment_second = host.create_element("option");
        assert!(host.set_selected_state(fragment_first, true));
        assert!(host.set_selected_state(fragment_second, true));
        assert!(host.append_child(fragment, fragment_first));
        assert!(host.append_child(fragment, fragment_second));
        assert!(host.append_child(document, fragment_select));
        assert!(host.append_child(fragment_select, fragment));
        assert_eq!(
            host.select_selected_option_elements(fragment_select),
            vec![fragment_second]
        );
    }

    #[test]
    fn manual_slot_reassignment_signals_both_roots_without_distributing_foreign_nodes() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let mut make_slot = || {
            let parent = host.create_element("section");
            let mut init = ShadowRootInit::new("open");
            init.set_slot_assignment("manual");
            let root = host.attach_shadow_root_with_init(parent, init).unwrap();
            let slot = host.create_element("slot");
            assert!(host.append_child(root, slot));
            (parent, slot)
        };
        let (first_host, first) = make_slot();
        let (second_host, second) = make_slot();
        let node = host.create_text_node("text");
        assert!(host.append_child(first_host, node));
        host.assign_nodes_to_slot(first, vec![node]);
        assert_eq!(host.assigned_slot_for_node(node), Some(first));

        let moved = host.assign_nodes_to_slot(second, vec![node]);
        let slots = moved.slots();
        assert_eq!(slots.changed_slots().len(), 2);
        assert!(slots.changed_slots().contains(&first));
        assert!(slots.changed_slots().contains(&second));
        assert_eq!(slots.assignment_changes().len(), 1);
        assert_eq!(slots.assignment_changes()[0].slot(), first);
        assert_eq!(host.assigned_slot_for_node(node), None);
        assert!(
            host.assigned_nodes_for_slot_with_options(second, false)
                .is_empty()
        );

        let repeated = host.assign_nodes_to_slot(second, vec![node, node]);
        assert!(repeated.slots().changed_slots().is_empty());
        assert!(host.append_child(second_host, node));
        assert_eq!(host.assigned_slot_for_node(node), Some(second));
    }

    #[test]
    fn manual_lists_do_not_signal_detached_or_named_slots() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let node = host.create_element("span");
        let slot = host.create_element("slot");
        let detached = host.assign_nodes_to_slot(slot, vec![node]);
        assert!(detached.slots().changed_slots().is_empty());

        let parent = host.create_element("div");
        let root = host.attach_shadow_root(parent, "open").unwrap();
        assert!(host.append_child(root, slot));
        assert!(host.append_child(parent, node));
        let cleared = host.assign_nodes_to_slot(slot, Vec::new());
        assert!(cleared.slots().changed_slots().is_empty());
        assert_eq!(host.assigned_slot_for_node(node), Some(slot));
    }

    #[test]
    fn manual_slot_assignment_reports_previous_and_current_assigned_nodes() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let shadow_host = host.create_element("section");
        let mut init = ShadowRootInit::new("open");
        init.set_slot_assignment("manual");
        let shadow_root = host
            .attach_shadow_root_with_init(shadow_host, init)
            .expect("shadow root");
        let first_slot = host.create_element("slot");
        let second_slot = host.create_element("slot");
        let first = host.create_element("span");
        let second = host.create_element("span");

        assert!(host.append_child(host.document_node_id(), shadow_host));
        assert!(host.append_child(shadow_root, first_slot));
        assert!(host.append_child(shadow_root, second_slot));
        assert!(host.append_child(shadow_host, first));
        assert!(host.append_child(shadow_host, second));

        let initial = host.assign_nodes_to_slot(first_slot, vec![first]);
        let initial = initial.slots().assignment_changes();
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].slot(), first_slot);
        assert_eq!(initial[0].previous_assigned_nodes(), &[]);
        assert_eq!(initial[0].assigned_nodes(), &[first]);

        let changed = host.assign_nodes_to_slot(second_slot, vec![first, second]);
        let changed = changed.slots().assignment_changes();
        assert_eq!(changed.len(), 2);
        assert_eq!(changed[0].slot(), first_slot);
        assert_eq!(changed[0].previous_assigned_nodes(), &[first]);
        assert_eq!(changed[0].assigned_nodes(), &[]);
        assert_eq!(changed[1].slot(), second_slot);
        assert_eq!(changed[1].previous_assigned_nodes(), &[]);
        assert_eq!(changed[1].assigned_nodes(), &[first, second]);
    }

    #[test]
    fn shadow_root_reference_target_changes_invalidate_query_state() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let shadow_host = host.create_element("section");
        let shadow_root = host
            .attach_shadow_root(shadow_host, "open")
            .expect("shadow root");
        let target = host.create_element("input");
        assert!(host.set_attribute(target, "id", "forwarded"));
        assert!(host.append_child(host.document_node_id(), shadow_host));
        assert!(host.append_child(shadow_root, target));

        let before = host.query_version();
        assert!(host.set_shadow_root_reference_target(shadow_root, Some("forwarded".to_owned())));
        assert!(host.query_version() > before);
        assert_eq!(
            host.resolve_reference_target_chain(shadow_host),
            Some(target)
        );

        let after_change = host.query_version();
        assert!(!host.set_shadow_root_reference_target(shadow_root, Some("forwarded".to_owned())));
        assert_eq!(host.query_version(), after_change);

        assert!(host.set_shadow_root_reference_target(shadow_root, None));
        assert!(host.query_version() > after_change);
        assert_eq!(
            host.resolve_reference_target_chain(shadow_host),
            Some(shadow_host)
        );
    }

    #[test]
    fn flattened_slots_filter_comments_and_include_cdata_text() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let shadow_host = host.create_element("section");
        let shadow_root = host.attach_shadow_root(shadow_host, "open").unwrap();
        let slot = host.create_element("slot");
        let fallback_comment = host.create_comment("fallback comment");
        let fallback_text = host.create_cdata_section("fallback text");
        let light_comment = host.create_comment("light comment");
        let light_text = host.create_cdata_section("light text");
        assert!(host.append_child(host.document_node_id(), shadow_host));
        assert!(host.append_child(shadow_root, slot));
        assert!(host.append_child(slot, fallback_comment));
        assert!(host.append_child(slot, fallback_text));
        assert!(host.append_child(shadow_host, light_comment));

        assert_eq!(host.assigned_slot_for_node(light_comment), None);
        assert!(
            host.assigned_nodes_for_slot_with_options(slot, false)
                .is_empty()
        );
        assert_eq!(
            host.assigned_nodes_for_slot_with_options(slot, true),
            [fallback_text]
        );

        assert!(host.append_child(shadow_host, light_text));
        assert_eq!(host.assigned_slot_for_node(light_text), Some(slot));
        assert_eq!(
            host.assigned_nodes_for_slot_with_options(slot, true),
            [light_text]
        );
    }

    #[test]
    fn host_child_mutations_report_slot_assignment_snapshots() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let shadow_host = host.create_element("section");
        let shadow_root = host
            .attach_shadow_root(shadow_host, "open")
            .expect("shadow root");
        let slot = host.create_element("slot");
        let child = host.create_element("span");

        assert!(host.set_attribute(slot, "name", "content"));
        assert!(host.set_attribute(child, "slot", "content"));
        assert!(host.append_child(host.document_node_id(), shadow_host));
        assert!(host.append_child(shadow_root, slot));

        let inserted = host.append_child_effects(shadow_host, child);
        assert_eq!(inserted.slots().assignment_changes().len(), 1);
        assert_eq!(inserted.slots().assignment_changes()[0].slot(), slot);
        assert_eq!(
            inserted.slots().assignment_changes()[0].previous_assigned_nodes(),
            &[]
        );
        assert_eq!(
            inserted.slots().assignment_changes()[0].assigned_nodes(),
            &[child]
        );

        let removed = host.remove_child_effects(shadow_host, child);
        assert_eq!(removed.slots().assignment_changes().len(), 1);
        assert_eq!(removed.slots().assignment_changes()[0].slot(), slot);
        assert_eq!(
            removed.slots().assignment_changes()[0].previous_assigned_nodes(),
            &[child]
        );
        assert_eq!(
            removed.slots().assignment_changes()[0].assigned_nodes(),
            &[]
        );
    }

    #[test]
    fn shadow_slot_assignment_uses_null_namespace_names() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let shadow_host = host.create_element("div");
        let shadow_root = host.attach_shadow_root(shadow_host, "open").unwrap();
        let slot = host.create_element("slot");
        let child = host.create_element("span");
        let namespace = Some("urn:attribute-test");
        assert!(host.set_attribute_ns(slot, namespace, None, "name", "named"));
        assert!(host.set_attribute_ns(child, namespace, None, "slot", "other"));
        assert!(host.append_child(shadow_root, slot));
        assert!(host.append_child(shadow_host, child));

        assert_eq!(host.assigned_slot_for_node(child), Some(slot));
        let renamed = host.set_attribute_ns_effects(slot, None, None, "name", "name", "named");
        assert_eq!(renamed.slots().changed_slots(), &[slot]);
        assert_eq!(host.assigned_slot_for_node(child), None);
        let assigned = host.set_attribute_ns_effects(child, None, None, "slot", "slot", "named");
        assert_eq!(assigned.slots().changed_slots(), &[slot]);
        assert_eq!(host.assigned_slot_for_node(child), Some(slot));

        let foreign = host.remove_attribute_ns_effects(child, namespace, "slot");
        assert!(foreign.slots().changed_slots().is_empty());
        let removed = host.remove_attribute_ns_effects(child, None, "slot");
        assert_eq!(removed.slots().changed_slots(), &[slot]);
        assert_eq!(host.assigned_slot_for_node(child), None);
        let restored = host.remove_attribute_ns_effects(slot, None, "name");
        assert_eq!(restored.slots().changed_slots(), &[slot]);
        assert_eq!(host.assigned_slot_for_node(child), Some(slot));
    }

    #[test]
    fn host_child_slot_attribute_mutation_reports_slot_assignment_snapshots() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let shadow_host = host.create_element("section");
        let shadow_root = host
            .attach_shadow_root(shadow_host, "open")
            .expect("shadow root");
        let old_slot = host.create_element("slot");
        let new_slot = host.create_element("slot");
        let child = host.create_element("span");

        assert!(host.set_attribute(old_slot, "name", "old"));
        assert!(host.set_attribute(new_slot, "name", "new"));
        assert!(host.set_attribute(child, "slot", "old"));
        assert!(host.append_child(host.document_node_id(), shadow_host));
        assert!(host.append_child(shadow_root, old_slot));
        assert!(host.append_child(shadow_root, new_slot));
        assert!(host.append_child(shadow_host, child));

        let changed = host.set_attribute_effects(child, "slot", "new");
        assert_eq!(changed.slots().assignment_changes().len(), 2);
        assert_eq!(changed.slots().assignment_changes()[0].slot(), old_slot);
        assert_eq!(
            changed.slots().assignment_changes()[0].previous_assigned_nodes(),
            &[child]
        );
        assert_eq!(
            changed.slots().assignment_changes()[0].assigned_nodes(),
            &[]
        );
        assert_eq!(changed.slots().assignment_changes()[1].slot(), new_slot);
        assert_eq!(
            changed.slots().assignment_changes()[1].previous_assigned_nodes(),
            &[]
        );
        assert_eq!(
            changed.slots().assignment_changes()[1].assigned_nodes(),
            &[child]
        );
    }

    #[test]
    fn host_child_slot_snapshot_batch_preserves_duplicate_slotchange_order() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let shadow_host = host.create_element("section");
        let shadow_root = host
            .attach_shadow_root(shadow_host, "open")
            .expect("shadow root");
        let old_first = host.create_element("slot");
        let old_second = host.create_element("slot");
        let new_first = host.create_element("slot");
        let new_second = host.create_element("slot");
        for slot in [old_first, old_second] {
            assert!(host.set_attribute(slot, "name", "old"));
            assert!(host.append_child(shadow_root, slot));
        }
        for slot in [new_first, new_second] {
            assert!(host.set_attribute(slot, "name", "new"));
            assert!(host.append_child(shadow_root, slot));
        }
        let child = host.create_element("span");
        assert!(host.set_attribute(child, "slot", "old"));
        assert!(host.append_child(shadow_host, child));

        let changed = host.set_attribute_effects(child, "slot", "new");
        assert_eq!(
            changed.slots().changed_slots(),
            &[old_first, new_first, old_second, new_second]
        );
        assert_eq!(changed.slots().assignment_changes().len(), 2);
        assert_eq!(changed.slots().assignment_changes()[0].slot(), old_first);
        assert_eq!(changed.slots().assignment_changes()[1].slot(), new_first);
    }

    #[test]
    fn shadow_slot_name_index_reuses_light_mutations_and_tracks_shadow_tree_order() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let shadow_host = host.create_element("section");
        let shadow_root = host
            .attach_shadow_root(shadow_host, "open")
            .expect("shadow root");
        let slot_a = host.create_element("slot");
        let slot_b = host.create_element("slot");
        assert!(host.set_attribute(slot_a, "name", "a"));
        assert!(host.set_attribute(slot_b, "name", "b"));
        assert!(host.append_child(shadow_root, slot_a));
        assert!(host.append_child(shadow_root, slot_b));

        let child = host.create_element("span");
        assert!(host.set_attribute(child, "slot", "a"));
        let builds_after_shadow_setup = host.shadow_slot_name_index_build_count_for_test();
        assert!(builds_after_shadow_setup > 0);

        assert!(host.append_child(shadow_host, child));
        assert!(host.set_attribute(child, "slot", "b"));
        assert!(host.remove_child(shadow_host, child));
        assert!(host.append_child(shadow_host, child));
        assert_eq!(
            host.shadow_slot_name_index_build_count_for_test(),
            builds_after_shadow_setup,
            "light-tree assignment mutations must reuse the shadow slot index"
        );
        assert_eq!(host.assigned_slot_for_node(child), Some(slot_b));

        let wrapper = host.create_element("div");
        assert!(host.append_child(shadow_root, wrapper));
        assert_eq!(
            host.shadow_slot_name_index_build_count_for_test(),
            builds_after_shadow_setup,
            "invalidation stays lazy until the index is queried again"
        );
        assert_eq!(host.assigned_slot_for_node(child), Some(slot_b));
        let builds_after_shadow_insertion = host.shadow_slot_name_index_build_count_for_test();
        assert_eq!(builds_after_shadow_insertion, builds_after_shadow_setup + 1);

        assert!(host.set_attribute(slot_a, "name", "b"));
        assert_eq!(host.assigned_slot_for_node(child), Some(slot_a));
        let builds_after_name_change = host.shadow_slot_name_index_build_count_for_test();
        assert_eq!(builds_after_name_change, builds_after_shadow_insertion + 1);

        assert!(host.insert_before(shadow_root, slot_b, Some(slot_a)));
        assert_eq!(host.assigned_slot_for_node(child), Some(slot_b));
        assert_eq!(
            host.shadow_slot_name_index_build_count_for_test(),
            builds_after_name_change + 1
        );
    }

    #[test]
    fn shadow_slot_name_indexes_are_isolated_between_nested_shadow_roots() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let outer_host = host.create_element("section");
        let outer_root = host
            .attach_shadow_root(outer_host, "open")
            .expect("outer shadow root");
        let outer_slot = host.create_element("slot");
        assert!(host.set_attribute(outer_slot, "name", "content"));
        assert!(host.append_child(outer_root, outer_slot));

        let inner_host = host.create_element("article");
        let inner_root = host
            .attach_shadow_root(inner_host, "open")
            .expect("inner shadow root");
        let inner_slot = host.create_element("slot");
        assert!(host.set_attribute(inner_slot, "name", "content"));
        assert!(host.append_child(inner_root, inner_slot));
        assert!(host.append_child(outer_root, inner_host));

        let outer_child = host.create_element("span");
        assert!(host.set_attribute(outer_child, "slot", "content"));
        assert!(host.append_child(outer_host, outer_child));
        let inner_child = host.create_element("span");
        assert!(host.set_attribute(inner_child, "slot", "content"));
        assert!(host.append_child(inner_host, inner_child));

        assert_eq!(host.assigned_slot_for_node(outer_child), Some(outer_slot));
        assert_eq!(host.assigned_slot_for_node(inner_child), Some(inner_slot));
        assert_eq!(
            host.assigned_nodes_for_slot_with_options(outer_slot, false),
            vec![outer_child]
        );
        assert_eq!(
            host.assigned_nodes_for_slot_with_options(inner_slot, false),
            vec![inner_child]
        );
    }

    #[test]
    fn shadow_slot_tree_mutations_report_retargeted_assignment_snapshots() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let shadow_host = host.create_element("section");
        let shadow_root = host
            .attach_shadow_root(shadow_host, "open")
            .expect("shadow root");
        let old_slot = host.create_element("slot");
        let new_slot = host.create_element("slot");
        let child = host.create_element("span");

        assert!(host.set_attribute(old_slot, "name", "content"));
        assert!(host.set_attribute(new_slot, "name", "content"));
        assert!(host.set_attribute(child, "slot", "content"));
        assert!(host.append_child(host.document_node_id(), shadow_host));
        assert!(host.append_child(shadow_root, old_slot));
        assert!(host.append_child(shadow_host, child));
        assert_eq!(host.assigned_slot_for_node(child), Some(old_slot));

        let inserted = host.insert_before_effects(shadow_root, new_slot, Some(old_slot));
        assert_eq!(inserted.slots().assignment_changes().len(), 2);
        let old_slot_change = inserted
            .slots()
            .assignment_changes()
            .iter()
            .find(|change| change.slot() == old_slot)
            .expect("old slot assignment change");
        assert_eq!(old_slot_change.previous_assigned_nodes(), &[child]);
        assert_eq!(old_slot_change.assigned_nodes(), &[]);
        let new_slot_change = inserted
            .slots()
            .assignment_changes()
            .iter()
            .find(|change| change.slot() == new_slot)
            .expect("new slot assignment change");
        assert_eq!(new_slot_change.previous_assigned_nodes(), &[]);
        assert_eq!(new_slot_change.assigned_nodes(), &[child]);
        assert_eq!(host.assigned_slot_for_node(child), Some(new_slot));

        let removed = host.remove_child_effects(shadow_root, new_slot);
        assert_eq!(removed.slots().assignment_changes().len(), 2);
        let removed_new_slot_change = removed
            .slots()
            .assignment_changes()
            .iter()
            .find(|change| change.slot() == new_slot)
            .expect("removed slot assignment change");
        assert_eq!(removed_new_slot_change.previous_assigned_nodes(), &[child]);
        assert_eq!(removed_new_slot_change.assigned_nodes(), &[]);
        let restored_old_slot_change = removed
            .slots()
            .assignment_changes()
            .iter()
            .find(|change| change.slot() == old_slot)
            .expect("restored slot assignment change");
        assert_eq!(restored_old_slot_change.previous_assigned_nodes(), &[]);
        assert_eq!(restored_old_slot_change.assigned_nodes(), &[child]);
        assert_eq!(host.assigned_slot_for_node(child), Some(old_slot));
    }

    #[test]
    fn connected_shadow_roots_snapshot_tracks_attachment_and_connection_changes() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.document_node_id();
        let connected_host = host.create_element("section");
        assert!(host.append_child(document, connected_host));

        assert!(host.snapshot_connected_shadow_roots().is_empty());
        assert!(host.snapshot_connected_shadow_root_bindings().is_empty());
        let connected_root = host
            .attach_shadow_root(connected_host, "open")
            .expect("connected shadow root");
        assert_eq!(host.snapshot_connected_shadow_roots(), vec![connected_root]);
        assert_eq!(
            host.snapshot_connected_shadow_root_bindings_for_test(),
            vec![ConnectedShadowRootSnapshot {
                host: connected_host,
                root: connected_root
            }]
        );

        let detached_host = host.create_element("article");
        let detached_root = host
            .attach_shadow_root(detached_host, "open")
            .expect("detached shadow root");
        assert_eq!(host.snapshot_connected_shadow_roots(), vec![connected_root]);
        assert_eq!(
            host.snapshot_connected_shadow_root_bindings_for_test(),
            vec![ConnectedShadowRootSnapshot {
                host: connected_host,
                root: connected_root
            }]
        );

        assert!(host.append_child(document, detached_host));
        let roots = host.snapshot_connected_shadow_roots_for_test();
        assert_eq!(roots.len(), 2);
        assert!(roots.contains(&connected_root));
        assert!(roots.contains(&detached_root));
        assert_eq!(
            host.snapshot_connected_shadow_root_bindings_for_test(),
            vec![
                ConnectedShadowRootSnapshot {
                    host: connected_host,
                    root: connected_root
                },
                ConnectedShadowRootSnapshot {
                    host: detached_host,
                    root: detached_root
                }
            ]
        );

        assert!(host.remove_child(document, connected_host));
        assert_eq!(host.snapshot_connected_shadow_roots(), vec![detached_root]);
        assert_eq!(
            host.snapshot_connected_shadow_root_bindings_for_test(),
            vec![ConnectedShadowRootSnapshot {
                host: detached_host,
                root: detached_root
            }]
        );
    }

    #[test]
    fn tree_scope_versions_are_isolated_per_document() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let parent_document = host.document_node_id();
        let child_document = host.create_detached_html_document();
        let child_host = host.create_parser_element_without_attributes_for_document(
            child_document,
            "section".to_owned(),
            "http://www.w3.org/1999/xhtml".to_owned(),
            None,
        );
        assert!(host.append_child(child_document, child_host));
        host.attach_shadow_root(child_host, "open")
            .expect("detached child-document ShadowRoot");
        assert_eq!(host.document_tree_scope_version(parent_document), 0);
        assert_eq!(host.document_tree_scope_version(child_document), 0);

        host.mark_subtree_connected_preserving_owner_document(child_document);
        assert_eq!(
            host.document_tree_scope_version(child_document),
            1,
            "connecting the child Document must advance only its TreeScope universe"
        );
        assert_eq!(host.document_tree_scope_version(parent_document), 0);

        let parent_host = host.create_element("article");
        assert!(host.append_child(parent_document, parent_host));
        host.attach_shadow_root(parent_host, "open")
            .expect("connected parent-document ShadowRoot");
        assert_eq!(host.document_tree_scope_version(parent_document), 1);
        assert_eq!(
            host.document_tree_scope_version(child_document),
            1,
            "a parent-document binding must not invalidate the child Document"
        );
    }

    #[test]
    fn layout_versions_follow_connected_nodes_across_document_moves() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.document_node_id();
        let parent = host.create_element("main");
        let child = host.create_element("div");
        assert!(host.append_child(document, parent));
        assert!(host.append_child(parent, child));

        let frame_document = host.create_detached_html_document();
        let frame_parent = host.create_element("main");
        assert!(host.append_child(frame_document, frame_parent));
        host.mark_subtree_connected_preserving_owner_document(frame_document);

        let document_version = host.document_layout_version(document);
        let frame_version = host.document_layout_version(frame_document);
        assert!(host.set_attribute(frame_parent, "style", "width:120px"));
        assert_eq!(host.document_layout_version(document), document_version);
        assert!(host.document_layout_version(frame_document) > frame_version);

        let frame_version = host.document_layout_version(frame_document);
        assert!(host.append_child(frame_parent, child));
        assert_eq!(host.owner_document_handle(child), Some(frame_document));
        assert!(host.document_layout_version(document) > document_version);
        assert!(host.document_layout_version(frame_document) > frame_version);
    }

    #[test]
    fn implicit_move_to_detached_parent_invalidates_old_document_tree_scopes() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.document_node_id();
        let shadow_host = host.create_element("section");
        assert!(host.append_child(document, shadow_host));
        let shadow_root = host
            .attach_shadow_root(shadow_host, "open")
            .expect("connected shadow root");
        let version_before_move = host.document_tree_scope_version(document);
        assert_eq!(host.snapshot_connected_shadow_roots(), vec![shadow_root]);

        let detached_parent = host.create_element("main");
        assert!(host.append_child(detached_parent, shadow_host));

        assert_eq!(
            host.document_tree_scope_version(document),
            version_before_move + 1,
            "the implicit removal must invalidate the old Document TreeScope universe",
        );
        assert_eq!(host.connected_shadow_roots_cache_versions_for_test(), None);
        assert!(host.snapshot_connected_shadow_roots().is_empty());
    }

    #[test]
    fn implicit_move_of_nested_shadow_tree_invalidates_old_document_once() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.document_node_id();
        let outer_host = host.create_element("section");
        assert!(host.append_child(document, outer_host));
        let outer_root = host
            .attach_shadow_root(outer_host, "open")
            .expect("outer connected shadow root");
        let inner_host = host.create_element("article");
        assert!(host.append_child(outer_root, inner_host));
        let inner_root = host
            .attach_shadow_root(inner_host, "open")
            .expect("nested connected shadow root");
        let version_before_move = host.document_tree_scope_version(document);
        let roots = host.snapshot_connected_shadow_roots();
        assert!(roots.contains(&outer_root));
        assert!(roots.contains(&inner_root));

        let detached_parent = host.create_element("main");
        assert!(host.append_child(detached_parent, outer_host));

        assert_eq!(
            host.document_tree_scope_version(document),
            version_before_move + 1,
            "one subtree move must advance the old Document only once",
        );
        assert!(!host.is_connected(outer_root));
        assert!(!host.is_connected(inner_root));
        assert!(host.snapshot_connected_shadow_roots().is_empty());
    }

    #[test]
    fn implicit_cross_document_move_invalidates_both_tree_scope_universes() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let old_document = host.document_node_id();
        let new_document = host.create_detached_html_document();
        let new_parent = host.create_parser_element_without_attributes_for_document(
            new_document,
            "main".to_owned(),
            "http://www.w3.org/1999/xhtml".to_owned(),
            None,
        );
        assert!(host.append_child(new_document, new_parent));
        host.mark_subtree_connected_preserving_owner_document(new_document);

        let shadow_host = host.create_element("section");
        assert!(host.append_child(old_document, shadow_host));
        let shadow_root = host
            .attach_shadow_root(shadow_host, "open")
            .expect("old-document shadow root");
        let old_version_before_move = host.document_tree_scope_version(old_document);
        let new_version_before_move = host.document_tree_scope_version(new_document);

        assert!(host.append_child(new_parent, shadow_host));

        assert_eq!(host.owner_document_handle(shadow_host), Some(new_document));
        assert!(host.is_connected(shadow_root));
        assert_eq!(
            host.document_tree_scope_version(old_document),
            old_version_before_move + 1,
            "the implicit removal must invalidate the departed Document",
        );
        assert_eq!(
            host.document_tree_scope_version(new_document),
            new_version_before_move + 1,
            "the insertion must invalidate the destination Document",
        );
    }

    #[test]
    fn containing_shadow_root_follows_light_and_shadow_tree_moves() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let light = host.create_element("main");
        assert!(host.append_child(host.document_handle(), light));
        let child = host.create_element("section");
        assert!(host.append_child(light, child));
        assert_eq!(host.containing_shadow_root(child), None);

        let shadow_host = host.create_element("div");
        assert!(host.append_child(light, shadow_host));
        let root = host.attach_shadow_root(shadow_host, "closed").unwrap();
        for _ in 0..2 {
            assert_eq!(host.containing_shadow_root(child), None);
            assert!(host.append_child(root, child));
            assert_eq!(host.containing_shadow_root(child), Some(root));
            assert!(host.remove_child(light, shadow_host));
            assert_eq!(host.containing_shadow_root(child), Some(root));
            assert!(host.append_child(light, shadow_host));
            assert_eq!(host.containing_shadow_root(child), Some(root));
            assert!(host.append_child(light, child));
        }
        assert_eq!(host.containing_shadow_root(child), None);
    }

    #[test]
    fn detached_shadow_bindings_preserve_the_connected_snapshot_until_insertion() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.document_node_id();
        let parent = host.create_element("section");
        assert!(host.append_child(document, parent));
        let active_root = host.attach_shadow_root(parent, "open").unwrap();
        assert_eq!(host.snapshot_connected_shadow_roots(), vec![active_root]);

        let child = host.create_element("article");
        let version = host.shadow_root_binding_version();
        let connected = host.connected_shadow_roots_version();
        let root = host.attach_shadow_root(child, "open").unwrap();
        assert_eq!(
            host.connected_shadow_roots_cache_versions_for_test(),
            Some((version + 1, connected))
        );
        assert!(host.set_shadow_root_available_to_element_internals(root, true));
        assert_eq!(
            host.connected_shadow_roots_cache_versions_for_test(),
            Some((version + 2, connected))
        );
        assert_eq!(host.snapshot_connected_shadow_roots(), vec![active_root]);

        assert!(host.append_child(parent, child));
        assert_eq!(host.connected_shadow_roots_cache_versions_for_test(), None);
        assert_eq!(
            host.snapshot_connected_shadow_roots_for_test(),
            vec![active_root, root]
        );
    }

    #[test]
    fn connected_shadow_roots_snapshot_cache_uses_shadow_connection_version() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.document_node_id();
        let connected_host = host.create_element("section");
        assert!(host.append_child(document, connected_host));
        let connected_root = host
            .attach_shadow_root(connected_host, "open")
            .expect("connected shadow root");
        let detached_host = host.create_element("article");
        let detached_root = host
            .attach_shadow_root(detached_host, "open")
            .expect("detached shadow root");

        assert_eq!(
            host.snapshot_connected_shadow_root_bindings(),
            vec![ConnectedShadowRootSnapshot {
                host: connected_host,
                root: connected_root
            }]
        );
        let cached_versions = host
            .connected_shadow_roots_cache_versions_for_test()
            .expect("connected shadow root snapshot cache should be populated");

        let plain = host.create_element("main");
        assert!(host.append_child(document, plain));
        assert!(host.set_attribute(plain, "data-state", "active"));
        assert_eq!(
            host.connected_shadow_roots_cache_versions_for_test(),
            Some(cached_versions)
        );
        assert_eq!(host.snapshot_connected_shadow_roots(), vec![connected_root]);
        assert_eq!(
            host.snapshot_connected_shadow_root_bindings(),
            vec![ConnectedShadowRootSnapshot {
                host: connected_host,
                root: connected_root
            }]
        );
        assert_eq!(
            host.connected_shadow_roots_cache_versions_for_test(),
            Some(cached_versions)
        );

        assert!(host.append_child(document, detached_host));
        assert_eq!(host.connected_shadow_roots_cache_versions_for_test(), None);
        let roots = host.snapshot_connected_shadow_roots_for_test();
        assert_eq!(roots.len(), 2);
        assert!(roots.contains(&connected_root));
        assert!(roots.contains(&detached_root));
        assert_eq!(
            host.snapshot_connected_shadow_root_bindings_for_test(),
            vec![
                ConnectedShadowRootSnapshot {
                    host: connected_host,
                    root: connected_root
                },
                ConnectedShadowRootSnapshot {
                    host: detached_host,
                    root: detached_root
                }
            ]
        );
        assert_ne!(
            host.connected_shadow_roots_cache_versions_for_test(),
            Some(cached_versions)
        );
    }

    #[test]
    fn preserving_owner_document_connection_updates_connected_shadow_roots_snapshot() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.document_node_id();
        let active_host = host.create_element("section");
        assert!(host.append_child(document, active_host));
        let active_root = host
            .attach_shadow_root(active_host, "open")
            .expect("active shadow root");

        assert_eq!(host.snapshot_connected_shadow_roots(), vec![active_root]);
        assert!(
            host.connected_shadow_roots_cache_versions_for_test()
                .is_some()
        );

        let child_document = host.create_detached_html_document();
        let child_host = host.create_parser_element_without_attributes_for_document(
            child_document,
            "article".to_owned(),
            "http://www.w3.org/1999/xhtml".to_owned(),
            None,
        );
        assert!(host.append_child(child_document, child_host));
        let child_root = host
            .attach_shadow_root(child_host, "open")
            .expect("child shadow root");

        assert_eq!(
            host.snapshot_connected_shadow_roots(),
            vec![active_root],
            "disconnected child-document shadow roots must not enter the snapshot"
        );
        assert!(
            host.connected_shadow_roots_cache_versions_for_test()
                .is_some()
        );
        host.mark_subtree_connected_preserving_owner_document(child_document);
        assert_eq!(host.connected_shadow_roots_cache_versions_for_test(), None);
        assert!(host.is_connected(child_root));
        let roots = host.snapshot_connected_shadow_roots_for_test();
        assert_eq!(roots.len(), 2);
        assert!(roots.contains(&active_root));
        assert!(roots.contains(&child_root));

        host.mark_subtree_disconnected_preserving_owner_document(child_document);
        assert_eq!(host.connected_shadow_roots_cache_versions_for_test(), None);
        assert!(!host.is_connected(child_root));
        assert_eq!(host.snapshot_connected_shadow_roots(), vec![active_root]);
    }

    #[test]
    fn connected_shadow_roots_related_lookup_is_empty_without_shadow_roots() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.document_node_id();
        let root = host.create_element("main");
        let child = host.create_element("span");
        assert!(host.append_child(document, root));
        assert!(host.append_child(root, child));

        assert!(
            host.snapshot_connected_shadow_root_bindings_related_to_light_tree_handle_for_test(
                root,
            )
            .is_empty()
        );
        assert_eq!(
            host.connected_shadow_roots_cache_versions_for_test(),
            None,
            "the no-shadow fast path must not materialize a document-wide snapshot"
        );
    }

    #[test]
    fn connected_shadow_roots_related_to_light_tree_handle_use_dom_membership() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.document_node_id();
        let ancestor = host.create_element("section");
        let descendant_host = host.create_element("article");
        let light_child = host.create_element("span");
        let sibling_host = host.create_element("aside");
        let detached_host = host.create_element("nav");

        let ancestor_root = host
            .attach_shadow_root(ancestor, "open")
            .expect("ancestor shadow root");
        let descendant_root = host
            .attach_shadow_root(descendant_host, "open")
            .expect("descendant shadow root");
        let sibling_root = host
            .attach_shadow_root(sibling_host, "open")
            .expect("sibling shadow root");
        let detached_root = host
            .attach_shadow_root(detached_host, "open")
            .expect("detached shadow root");
        let shadow_child = host.create_element("b");

        assert!(host.append_child(document, ancestor));
        assert!(host.append_child(ancestor, descendant_host));
        assert!(host.append_child(descendant_host, light_child));
        assert!(host.append_child(document, sibling_host));
        assert!(host.append_child(ancestor_root, shadow_child));

        let document_bindings = host
            .snapshot_connected_shadow_root_bindings_related_to_light_tree_handle_for_test(
                document,
            );
        assert_eq!(
            document_bindings,
            vec![
                ConnectedShadowRootSnapshot {
                    host: ancestor,
                    root: ancestor_root
                },
                ConnectedShadowRootSnapshot {
                    host: descendant_host,
                    root: descendant_root
                },
                ConnectedShadowRootSnapshot {
                    host: sibling_host,
                    root: sibling_root
                }
            ]
        );

        assert_eq!(
            host.snapshot_connected_shadow_root_bindings_related_to_light_tree_handle_for_test(
                light_child,
            ),
            vec![
                ConnectedShadowRootSnapshot {
                    host: ancestor,
                    root: ancestor_root
                },
                ConnectedShadowRootSnapshot {
                    host: descendant_host,
                    root: descendant_root
                }
            ]
        );
        assert_eq!(
            host.snapshot_connected_shadow_root_bindings_related_to_light_tree_handle_for_test(
                ancestor,
            ),
            vec![
                ConnectedShadowRootSnapshot {
                    host: ancestor,
                    root: ancestor_root
                },
                ConnectedShadowRootSnapshot {
                    host: descendant_host,
                    root: descendant_root
                }
            ]
        );
        assert_eq!(
            host.snapshot_connected_shadow_root_bindings_related_to_light_tree_handle_for_test(
                shadow_child,
            ),
            Vec::<ConnectedShadowRootSnapshot>::new()
        );
        assert!(
            !host
                .snapshot_connected_shadow_root_bindings_related_to_light_tree_handle_for_test(
                    light_child,
                )
                .contains(&ConnectedShadowRootSnapshot {
                    host: sibling_host,
                    root: sibling_root
                })
        );
        assert!(
            !host
                .snapshot_connected_shadow_root_bindings_related_to_light_tree_handle_for_test(
                    light_child,
                )
                .contains(&ConnectedShadowRootSnapshot {
                    host: detached_host,
                    root: detached_root
                })
        );
    }

    #[test]
    fn connected_shadow_roots_related_lookup_uses_indexed_cache_without_forcing_snapshot() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.document_node_id();
        let shadow_host = host.create_element("section");
        let light_child = host.create_element("span");
        let shadow_root = host
            .attach_shadow_root(shadow_host, "open")
            .expect("shadow root");

        assert!(host.append_child(document, shadow_host));
        assert!(host.append_child(shadow_host, light_child));
        assert_eq!(host.connected_shadow_roots_cache_versions_for_test(), None);

        assert_eq!(
            host.snapshot_connected_shadow_root_bindings_related_to_light_tree_handle_for_test(
                light_child,
            ),
            vec![ConnectedShadowRootSnapshot {
                host: shadow_host,
                root: shadow_root
            }]
        );
        assert_eq!(
            host.connected_shadow_roots_cache_versions_for_test(),
            None,
            "per-handle related lookup should not force a full connected-shadow snapshot"
        );

        assert_eq!(
            host.snapshot_connected_shadow_root_bindings(),
            vec![ConnectedShadowRootSnapshot {
                host: shadow_host,
                root: shadow_root
            }]
        );
        assert_eq!(
            host.connected_shadow_roots_cache_binding_counts_for_test(),
            Some((1, 1)),
            "document-wide snapshot cache should index connected shadow bindings by host"
        );
        assert_eq!(
            host.snapshot_connected_shadow_root_bindings_related_to_light_tree_handle_for_test(
                light_child,
            ),
            vec![ConnectedShadowRootSnapshot {
                host: shadow_host,
                root: shadow_root
            }]
        );
    }

    #[test]
    fn template_content_uses_separate_owner_document_for_adoption() {
        let mut dom = NativeDom::new_html(test_url());
        let template = dom.create_element("template");
        let content = dom
            .node(template)
            .and_then(Node::as_element)
            .and_then(Element::template_contents)
            .expect("template content");
        let content_owner = dom
            .node(content)
            .and_then(Node::owner_document)
            .expect("template content owner document");
        assert_ne!(content_owner, dom.document_node_id());
        assert_eq!(
            dom.node(content_owner)
                .and_then(Node::as_document)
                .map(Document::scripting_enabled),
            Some(false)
        );

        let child = dom.create_element("span");
        assert_eq!(
            dom.node(child).and_then(Node::owner_document),
            Some(dom.document_node_id())
        );

        assert!(dom.append_child(content, child));
        assert_eq!(
            dom.node(child).and_then(Node::owner_document),
            Some(content_owner)
        );

        let body = dom.create_element("body");
        assert!(dom.append_child(dom.document_node_id(), body));
        assert!(dom.append_child(body, child));
        assert_eq!(
            dom.node(child).and_then(Node::owner_document),
            Some(dom.document_node_id())
        );
    }

    #[test]
    fn template_content_host_participates_in_hierarchy_checks() {
        let mut dom = NativeDom::new_html(test_url());
        let document = dom.document_node_id();
        let parent = dom.create_element("div");
        let template = dom.create_element("template");
        let content = dom
            .node(template)
            .and_then(Node::as_element)
            .and_then(Element::template_contents)
            .expect("template content");
        let span = dom.create_element("span");

        assert!(dom.append_child(document, parent));
        assert!(dom.append_child(parent, template));
        assert!(dom.append_child(content, span));
        assert_eq!(
            dom.node(content)
                .map(Node::data)
                .and_then(NodeData::as_document_fragment)
                .and_then(DocumentFragment::host),
            Some(template)
        );
        assert!(dom.is_host_including_inclusive_ancestor(template, span));
        assert!(dom.is_host_including_inclusive_ancestor(parent, span));

        for (insertion_parent, child) in [
            (content, parent),
            (content, template),
            (span, parent),
            (span, template),
        ] {
            assert!(!dom.append_child(insertion_parent, child));
        }

        assert_eq!(dom.parent_node(parent), Some(document));
        assert_eq!(dom.parent_node(template), Some(parent));
        assert_eq!(dom.parent_node(span), Some(content));
    }

    #[test]
    fn cloned_template_content_keeps_template_owner_document() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let template = host.create_element("template");
        let content = host
            .node(template)
            .and_then(Node::as_element)
            .and_then(Element::template_contents)
            .expect("template content");
        let child = host.create_element("span");
        assert!(host.append_child(content, child));

        let clone = host.clone_node(template, true).expect("template clone");
        let cloned_content = host
            .node(clone)
            .and_then(Node::as_element)
            .and_then(Element::template_contents)
            .expect("cloned template content");
        let cloned_content_owner = host
            .node(cloned_content)
            .and_then(Node::owner_document)
            .expect("cloned template content owner document");
        let cloned_child = host
            .node(cloned_content)
            .and_then(Node::first_child)
            .expect("cloned template content child");

        assert_eq!(
            host.node(cloned_content)
                .map(Node::data)
                .and_then(NodeData::as_document_fragment)
                .and_then(DocumentFragment::host),
            Some(clone)
        );
        assert!(host.is_host_including_inclusive_ancestor(clone, cloned_child));
        assert!(!host.is_host_including_inclusive_ancestor(template, cloned_child));
        assert!(!host.append_child(cloned_child, clone));

        assert_ne!(cloned_content_owner, host.document_handle());
        assert_eq!(
            host.node(cloned_child).and_then(Node::owner_document),
            Some(cloned_content_owner)
        );
    }

    #[test]
    fn cloned_element_preserves_cryptographic_nonce_separately_from_content_attribute() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let element = host.create_element("div");
        assert!(host.set_attribute(element, "nonce", ""));
        assert!(host.set_cryptographic_nonce(element, Some("secret".to_owned())));

        let clone = host.clone_node(element, false).expect("element clone");
        let cloned_element = host
            .node(clone)
            .and_then(Node::as_element)
            .expect("cloned element");

        assert_eq!(cloned_element.attribute("nonce"), Some(""));
        assert_eq!(cloned_element.cryptographic_nonce(), Some("secret"));
    }

    #[test]
    fn deep_cloned_document_owns_its_cloned_descendants() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.document_handle();
        let html = host.create_element("html");
        let body = host.create_element("body");
        assert!(host.append_child(document, html));
        assert!(host.append_child(html, body));

        let cloned_document = host.clone_node(document, true).expect("document clone");
        let cloned_html = host
            .node(cloned_document)
            .and_then(Node::first_child)
            .expect("cloned document element");
        let cloned_body = host
            .node(cloned_html)
            .and_then(Node::first_child)
            .expect("cloned body");

        assert_eq!(
            host.node(cloned_document).and_then(Node::owner_document),
            None
        );
        assert_eq!(
            host.node(cloned_html).and_then(Node::owner_document),
            Some(cloned_document)
        );
        assert_eq!(
            host.node(cloned_body).and_then(Node::owner_document),
            Some(cloned_document)
        );
        assert_eq!(host.root_node_handle(cloned_body), Some(cloned_document));
        assert_eq!(
            host.cached_elements_by_tag_name_in_html_document(
                cloned_document,
                "body",
                false,
                true,
            ),
            vec![cloned_body]
        );
    }

    #[test]
    fn cloned_document_does_not_inherit_an_aborted_parser() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.document_handle();
        host.node_mut(document)
            .unwrap()
            .data_mut()
            .as_document_mut()
            .unwrap()
            .mark_active_parser_aborted();

        for deep in [false, true] {
            let cloned = host.clone_node(document, deep).unwrap();
            assert!(
                !host
                    .node(cloned)
                    .unwrap()
                    .as_document()
                    .unwrap()
                    .active_parser_was_aborted()
            );
        }
        assert!(
            host.node(document)
                .unwrap()
                .as_document()
                .unwrap()
                .active_parser_was_aborted()
        );
    }

    #[test]
    fn shallow_cloned_template_content_is_empty() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let template = host.create_element("template");
        let content = host
            .node(template)
            .and_then(Node::as_element)
            .and_then(Element::template_contents)
            .expect("template content");
        let child = host.create_element("span");
        assert!(host.append_child(content, child));

        let clone = host.clone_node(template, false).expect("template clone");
        let cloned_content = host
            .node(clone)
            .and_then(Node::as_element)
            .and_then(Element::template_contents)
            .expect("cloned template content");

        assert_eq!(host.node(cloned_content).and_then(Node::first_child), None);
    }

    #[test]
    fn import_foreign_node_with_shadow_roots_records_cloned_handles() {
        let mut source = DomHost::from_dom(NativeDom::new_html(test_url()));
        source.reset_html_document_shell();
        let body = source.document_body_handle().expect("source body");
        let wrapper = source.create_element("div");
        let script = source.create_element("script");
        assert!(source.append_child(wrapper, script));
        assert!(source.append_child(body, wrapper));

        let mut target = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://target.test/").expect("target url"),
        ));
        let target_document = target.document_handle();
        let mut cloned_handles = std::collections::HashMap::new();
        let cloned_wrapper = target
            .import_foreign_node_with_shadow_roots_and_handle_map(
                target_document,
                &source,
                wrapper,
                true,
                &mut cloned_handles,
            )
            .expect("foreign wrapper should import");
        let cloned_script = cloned_handles
            .get(&script)
            .copied()
            .expect("script handle should be mapped");

        assert_eq!(cloned_handles.get(&wrapper).copied(), Some(cloned_wrapper));
        assert!(target.is_html_element_named(cloned_script, "script"));
        assert_eq!(
            target.node(cloned_script).and_then(Node::owner_document),
            Some(target_document)
        );
    }

    #[test]
    fn option_text_preserves_utf16_and_skips_html_image_descendants() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let option = host.create_element("option");
        let first = host.create_text_node(DomStringValue::from_utf16(&[0x20, 0x09, 0xd83d]));
        assert!(host.append_child(option, first));
        let span = host.create_element("span");
        let cdata =
            host.create_cdata_section(DomStringValue::from_utf16(&[0xde00, 0xd800, 0x0b, 0, 0x20]));
        assert!(host.append_child(span, cdata));
        assert!(host.append_child(option, span));
        for (namespace, name) in [
            ("http://www.w3.org/1999/xhtml", "script"),
            ("http://www.w3.org/2000/svg", "script"),
            ("http://www.w3.org/1999/xhtml", "img"),
        ] {
            let ignored = host.create_element_ns(Some(namespace), name).unwrap();
            let text = host.create_text_node("ignored");
            assert!(host.append_child(ignored, text));
            assert!(host.append_child(option, ignored));
        }
        let tail = host.create_text_node(DomStringValue::from_utf16(&[
            0x0d, 0x0a, 0x0c, 0xdc00, 0xa0, 0x20,
        ]));
        assert!(host.append_child(option, tail));
        let expected =
            DomStringValue::from_utf16(&[0xd83d, 0xde00, 0xd800, 0x0b, 0, 0x20, 0xdc00, 0xa0]);
        for (name, namespace, units) in [
            ("value", "urn:value", [0xd801]),
            ("label", "urn:label", [0xdc01]),
        ] {
            let value = DomStringValue::from_utf16(&units);
            assert!(
                host.set_attribute_ns_utf16_units_mutation_outcome(
                    option,
                    Some(namespace),
                    None,
                    name,
                    value.as_str_lossy(),
                    units.to_vec()
                )
                .effects()
                .did_change()
            );
        }
        let element = host.node(option).and_then(Node::as_element).unwrap();
        assert_eq!(element.option_text_dom_string(host.dom(), option), expected);
        assert_eq!(
            element.option_value_dom_string(host.dom(), option),
            expected
        );
        assert_eq!(
            element.option_label_dom_string(host.dom(), option),
            expected
        );
        assert_eq!(
            element.option_value(host.dom(), option),
            expected.as_str_lossy()
        );
        assert_eq!(
            element.attribute_ns_dom_string("urn:value", "value"),
            Some(DomStringValue::from_utf16(&[0xd801]))
        );
        assert_eq!(
            element.attribute_ns_dom_string("urn:label", "label"),
            Some(DomStringValue::from_utf16(&[0xdc01]))
        );
        for (name, units) in [("value", [0xd800]), ("label", [0xdc00])] {
            let value = DomStringValue::from_utf16(&units);
            assert!(
                host.set_attribute_ns_utf16_units_mutation_outcome(
                    option,
                    None,
                    None,
                    name,
                    value.as_str_lossy(),
                    units.to_vec()
                )
                .effects()
                .did_change()
            );
        }
        let element = host.node(option).and_then(Node::as_element).unwrap();
        assert_eq!(
            element.option_value_dom_string(host.dom(), option),
            DomStringValue::from_utf16(&[0xd800])
        );
        assert_eq!(
            element.option_label_dom_string(host.dom(), option),
            DomStringValue::from_utf16(&[0xdc00])
        );
        assert_eq!(
            element.attribute_ns_dom_string("urn:value", "value"),
            Some(DomStringValue::from_utf16(&[0xd801]))
        );
        assert_eq!(
            element.attribute_ns_dom_string("urn:label", "label"),
            Some(DomStringValue::from_utf16(&[0xdc01]))
        );
    }

    #[test]
    fn select_value_matches_original_utf16_units_and_only_the_first_duplicate() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let select = host.create_element("select");
        let values = [[0xd800], [0xdc00], [0xfffd], [0xd800]];
        let mut options = Vec::new();
        for (index, units) in values.iter().enumerate() {
            let option = host.create_element("option");
            let value = DomStringValue::from_utf16(units);
            if index < 2 {
                assert!(host.set_attribute_utf16_units(
                    option,
                    "value",
                    value.as_str_lossy(),
                    units.to_vec()
                ));
            } else {
                let text = host.create_text_node(value);
                assert!(host.append_child(option, text));
            }
            assert!(host.append_child(select, option));
            options.push(option);
        }
        for units in &values[..3] {
            let value = DomStringValue::from_utf16(units);
            host.set_select_value(select, value.clone());
            let expected_index = values
                .iter()
                .position(|candidate| candidate == units)
                .unwrap();
            assert_eq!(
                host.select_selected_option_elements(select),
                vec![options[expected_index]]
            );
            assert_eq!(
                host.option_value_dom_string(options[expected_index]),
                Some(value)
            );
        }
        host.set_select_value(select, DomStringValue::from_utf16(&[0xd801]));
        assert!(host.select_selected_option_elements(select).is_empty());
    }

    #[test]
    fn option_text_streams_ascii_whitespace_across_descendant_boundaries() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let empty_option = host.create_element("option");
        let whitespace_option = host.create_element("option");
        let whitespace = host.create_text_node(" \t\n\u{000c}\r");
        assert!(host.append_child(whitespace_option, whitespace));
        for option in [empty_option, whitespace_option] {
            let element = host
                .node(option)
                .and_then(Node::as_element)
                .expect("option element");
            assert_eq!(element.option_text(host.dom(), option), "");
        }

        let option = host.create_element("option");
        let prefix = host.create_text_node(" \tbe");
        assert!(host.append_child(option, prefix));

        let span = host.create_element("span");
        let suffix = host.create_text_node("fore");
        assert!(host.append_child(span, suffix));
        assert!(host.append_child(option, span));

        let comment = host.create_comment(" ignored ");
        assert!(host.append_child(option, comment));
        let image = host.create_element("img");
        let image_text = host.create_text_node(" ignored ");
        assert!(host.append_child(image, image_text));
        assert!(host.append_child(option, image));
        for namespace in ["http://www.w3.org/1999/xhtml", "http://www.w3.org/2000/svg"] {
            let script = host
                .create_element_ns(Some(namespace), "script")
                .expect("script element");
            let ignored = host.create_text_node(" ignored ");
            assert!(host.append_child(script, ignored));
            assert!(host.append_child(option, script));
        }

        let math_script = host
            .create_element_ns(Some("http://www.w3.org/1998/Math/MathML"), "script")
            .expect("MathML script element");
        let math_text = host.create_text_node(" \nmath ");
        assert!(host.append_child(math_script, math_text));
        assert!(host.append_child(option, math_script));
        let cdata = host.create_cdata_section("\u{a0}tail \r");
        assert!(host.append_child(option, cdata));

        let option_element = host
            .node(option)
            .and_then(Node::as_element)
            .expect("option element");
        assert_eq!(
            option_element.option_text(host.dom(), option),
            "before math \u{a0}tail"
        );
        assert_eq!(
            option_element.option_value(host.dom(), option),
            "before math \u{a0}tail"
        );
        assert_eq!(
            option_element.option_label(host.dom(), option),
            "before math \u{a0}tail"
        );
    }

    #[test]
    fn document_base_url_uses_first_supported_base_href() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/path/page.html").unwrap(),
        ));
        host.reset_html_document_shell();
        let head = host.document_head_handle().expect("document head");

        let blocked = host.create_element("base");
        host.set_attribute(blocked, "href", "data:/,ignored");
        host.append_child(head, blocked);
        let second = host.create_element("base");
        host.set_attribute(second, "href", "https://cdn.example/assets/");
        host.append_child(head, second);

        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/path/page.html"
        );

        host.remove_child(head, blocked);
        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://cdn.example/assets/"
        );
    }

    #[test]
    fn document_base_url_treats_empty_base_href_as_document_url() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/path/page.html").unwrap(),
        ));
        host.reset_html_document_shell();
        let head = host.document_head_handle().expect("document head");

        let empty = host.create_element("base");
        host.set_attribute(empty, "href", "");
        host.append_child(head, empty);
        let second = host.create_element("base");
        host.set_attribute(second, "href", "https://cdn.example/assets/");
        host.append_child(head, second);

        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/path/page.html"
        );
    }

    #[test]
    fn rejected_base_url_remains_frozen_until_the_first_base_input_changes() {
        let document_url = url::Url::parse("https://base.test/page.html").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(document_url.clone()));
        host.reset_html_document_shell();
        let head = host.document_head_handle().unwrap();
        let first = host.create_element("base");
        host.set_attribute(first, "href", "/one/");
        host.append_child(head, first);
        let checks = host.take_base_url_policy_checks();
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].element, first);
        host.reject_base_url_policy_check(&checks[0]);
        assert_eq!(host.document_base_url(), Some(document_url.clone()));

        let second = host.create_element("base");
        host.set_attribute(second, "href", "/one/");
        host.append_child(head, second);
        host.set_attribute(first, "target", "_blank");
        assert!(host.take_base_url_policy_checks().is_empty());
        assert_eq!(host.document_base_url(), Some(document_url.clone()));

        host.remove_child(head, first);
        let checks = host.take_base_url_policy_checks();
        assert_eq!(
            checks.len(),
            1,
            "a different first base must be checked even for the same URL"
        );
        assert_eq!(checks[0].element, second);
        assert_eq!(host.document_base_url(), Some(checks[0].url.clone()));
        host.reject_base_url_policy_check(&checks[0]);
        assert_eq!(host.document_base_url(), Some(document_url));
    }

    #[test]
    fn empty_base_href_takes_precedence_over_a_document_base_url_override() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/path/page.html").unwrap(),
        ));
        host.reset_html_document_shell();
        let head = host.document_head_handle().expect("document head");
        host.node_mut(host.document_handle())
            .and_then(|node| node.data_mut().as_document_mut())
            .expect("document")
            .set_base_url_override(Some(
                url::Url::parse("https://override.test/root/").unwrap(),
            ));

        let base = host.create_element("base");
        assert!(host.set_attribute(base, "href", " \n\t "));
        assert!(host.append_child(head, base));

        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/path/page.html"
        );
        assert!(host.remove_child(head, base));
        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://override.test/root/"
        );
    }

    #[test]
    fn srcdoc_document_keeps_url_separate_from_fallback_base_url() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("about:srcdoc").unwrap(),
        ));
        let document = host.document_handle();
        assert!(host.set_document_fallback_base_url_for_handle(
            document,
            Some(url::Url::parse("https://parent.test/path/page.html").unwrap()),
        ));
        host.reset_html_document_shell();

        assert_eq!(
            host.document_url().expect("document URL").as_str(),
            "about:srcdoc"
        );
        assert_eq!(
            host.document_base_url()
                .expect("fallback base URL")
                .as_str(),
            "https://parent.test/path/page.html"
        );

        let head = host.document_head_handle().expect("document head");
        let base = host.create_element("base");
        host.set_attribute(base, "href", "assets/");
        host.append_child(head, base);
        assert_eq!(
            host.document_base_url().expect("element base URL").as_str(),
            "https://parent.test/path/assets/"
        );
    }

    #[test]
    fn inherited_about_base_url_survives_document_url_updates() {
        for initial in ["about:blank", "about:blank?query", "about:srcdoc"] {
            for inherited in ["https://parent.test/path/page.html", initial] {
                let initial_url = url::Url::parse(initial).unwrap();
                let inherited_url = url::Url::parse(inherited).unwrap();
                let mut host = DomHost::from_dom(NativeDom::new_html(initial_url.clone()));
                let document = host.document_handle();
                host.set_document_fallback_base_url_for_handle(
                    document,
                    Some(inherited_url.clone()),
                );
                host.reset_html_document_shell();

                let mut updated = initial_url.clone();
                updated.set_fragment(Some("updated"));
                assert!(host.set_document_url(updated.clone()));
                assert_eq!(host.document_url(), Some(&updated));
                assert_eq!(host.document_base_url(), Some(inherited_url.clone()));

                let head = host.document_head_handle().unwrap();
                let base = host.create_element("base");
                host.set_attribute(base, "href", "https://explicit.test/assets/");
                host.append_child(head, base);
                updated.set_fragment(Some("again"));
                assert!(host.set_document_url(updated.clone()));
                assert_eq!(
                    host.document_base_url().unwrap().as_str(),
                    "https://explicit.test/assets/"
                );
                host.remove_child(head, base);
                assert_eq!(host.document_base_url(), Some(inherited_url));

                // Clearing inheritance restores the current URL, including its fragment.
                assert!(host.set_document_fallback_base_url_for_handle(document, None));
                assert_eq!(host.document_base_url(), Some(updated));
            }
        }
    }

    #[test]
    fn document_without_inherited_base_tracks_its_url() {
        for initial in [
            "about:blank",
            "about:srcdoc",
            "https://ordinary.test/path/page.html",
        ] {
            let mut url = url::Url::parse(initial).unwrap();
            let mut host = DomHost::from_dom(NativeDom::new_html(url.clone()));
            host.reset_html_document_shell();
            url.set_fragment(Some("updated"));
            assert!(host.set_document_url(url.clone()));
            assert_eq!(host.document_base_url(), Some(url));
        }
    }

    #[test]
    fn document_base_url_uses_body_base_href_in_tree_order() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/path/page.html").unwrap(),
        ));
        host.reset_html_document_shell();
        let body = host.document_body_handle().expect("document body");

        let base = host.create_element("base");
        host.set_attribute(base, "href", "scripts/foo/");
        host.append_child(body, base);

        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/path/scripts/foo/"
        );
    }

    #[test]
    fn document_base_href_and_target_have_independent_tree_order_winners() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/path/page.html").unwrap(),
        ));
        host.reset_html_document_shell();
        let head = host.document_head_handle().expect("document head");

        let href_base = host.create_element("base");
        assert!(host.set_attribute(href_base, "href", "assets/"));
        assert!(host.append_child(head, href_base));

        let target_base = host.create_element("base");
        assert!(host.set_attribute(target_base, "target", "_blank"));
        let insertion = host.append_child_effects(head, target_base);

        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/path/assets/"
        );
        assert_eq!(host.document_base_target(), Some("_blank"));
        assert!(insertion.did_change());

        let target_change = host.set_attribute_effects(href_base, "target", "_self");
        assert_eq!(host.document_base_target(), Some("_self"));
        assert!(target_change.did_change());
    }

    #[test]
    fn base_processing_tracks_tree_order_reparenting_and_attribute_removal() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/path/page.html").unwrap(),
        ));
        host.reset_html_document_shell();
        let head = host.document_head_handle().expect("document head");

        let first = host.create_element("base");
        assert!(host.set_attribute(first, "href", "first/"));
        assert!(host.set_attribute(first, "target", "first"));
        assert!(host.append_child(head, first));
        let second = host.create_element("base");
        assert!(host.set_attribute(second, "href", "second/"));
        assert!(host.set_attribute(second, "target", "second"));
        assert!(host.append_child(head, second));

        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/path/first/"
        );
        assert_eq!(host.document_base_target(), Some("first"));

        assert!(host.insert_before(head, second, Some(first)));
        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/path/second/"
        );
        assert_eq!(host.document_base_target(), Some("second"));

        assert!(host.remove_attribute(second, "href"));
        assert!(host.remove_attribute(second, "target"));
        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/path/first/"
        );
        assert_eq!(host.document_base_target(), Some("first"));
    }

    #[test]
    fn base_state_is_isolated_from_shadow_trees_and_between_documents() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://main.test/page.html").unwrap(),
        ));
        host.reset_html_document_shell();
        let body = host.document_body_handle().expect("document body");

        let shadow_host = host.create_element("section");
        assert!(host.append_child(body, shadow_host));
        let shadow_root = host
            .attach_shadow_root(shadow_host, "open")
            .expect("shadow root");
        let shadow_base = host.create_element("base");
        assert!(host.set_attribute(shadow_base, "href", "https://shadow.test/"));
        let shadow_insertion = host.append_child_effects(shadow_root, shadow_base);
        assert!(shadow_insertion.did_change());
        assert_eq!(
            host.document_base_url().expect("main base URL").as_str(),
            "https://main.test/page.html"
        );

        let detached_document = host.create_detached_html_document_with_url(
            url::Url::parse("https://detached.test/path/page.html").unwrap(),
        );
        let detached_base = host.create_element("base");
        assert!(host.set_attribute(detached_base, "href", "assets/"));
        let detached_insertion = host.append_child_effects(detached_document, detached_base);
        assert!(detached_insertion.did_change());
        assert_eq!(
            host.document_base_url_for_handle(detached_document)
                .expect("detached base URL")
                .as_str(),
            "https://detached.test/path/assets/"
        );
        assert_eq!(
            host.document_base_url().expect("main base URL").as_str(),
            "https://main.test/page.html"
        );
    }

    #[test]
    fn namespaced_href_does_not_participate_in_document_base_state() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/page.html").unwrap(),
        ));
        let base = host.create_element("base");
        assert!(host.set_attribute(base, "href", "/accepted/"));
        assert!(host.append_child(host.document_handle(), base));

        let effects = host.set_attribute_ns_effects(
            base,
            Some("urn:test"),
            None,
            "href",
            "href",
            "/ignored/",
        );

        assert!(effects.did_change());
        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/accepted/"
        );
    }

    #[test]
    fn document_base_url_is_synchronous_without_cross_owner_followup() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/path/page.html").unwrap(),
        ));
        host.reset_html_document_shell();
        let head = host.document_head_handle().expect("document head");
        let body = host.document_body_handle().expect("document body");
        let base = host.create_element("base");
        host.set_attribute(base, "href", "scripts/");
        let insertion = host.append_child_effects(head, base);

        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/path/scripts/"
        );
        assert!(insertion.did_change());

        let unrelated_attribute = host.set_attribute_effects(body, "class", "updated");
        assert!(unrelated_attribute.did_change());

        let unrelated = host.create_element("section");
        let unrelated_insertion = host.append_child_effects(body, unrelated);
        assert!(unrelated_insertion.did_change());
        let unrelated_removal = host.remove_child_effects(body, unrelated);
        assert!(unrelated_removal.did_change());
        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/path/scripts/"
        );

        let href_change = host.set_attribute_effects(base, "href", "assets/");
        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/path/assets/"
        );
        assert!(href_change.did_change());
    }

    #[test]
    fn document_base_url_processes_base_in_inserted_wrapper_subtree() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/path/page.html").unwrap(),
        ));
        host.reset_html_document_shell();
        let body = host.document_body_handle().expect("document body");
        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/path/page.html"
        );

        let wrapper = host.create_element("section");
        let base = host.create_element("base");
        assert!(host.set_attribute(base, "href", "assets/"));
        assert!(host.append_child(wrapper, base));
        let effects = host.append_child_effects(body, wrapper);

        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/path/assets/"
        );
        assert!(effects.did_change());
    }

    #[test]
    fn document_fragment_base_owner_lifecycle_updates_on_insert_and_removal() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/path/page.html").unwrap(),
        ));
        host.reset_html_document_shell();
        let body = host.document_body_handle().expect("document body");
        let fragment = host.create_document_fragment();
        let ordinary = host.create_element("section");
        let wrapper = host.create_element("section");
        let base = host.create_element("base");
        assert!(host.set_attribute(base, "href", "assets/"));
        assert!(host.append_child(wrapper, base));
        assert!(host.append_child(fragment, ordinary));
        assert!(host.append_child(fragment, wrapper));

        assert!(host.append_child(body, fragment));
        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/path/assets/"
        );

        assert!(host.remove_child(body, wrapper));
        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/path/page.html"
        );
    }

    #[test]
    fn document_url_changes_preserve_base_until_href_changes() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/first/page.html").unwrap(),
        ));
        host.reset_html_document_shell();
        let body = host.document_body_handle().expect("document body");
        let base = host.create_element("base");
        host.set_attribute(base, "href", "assets/");
        host.append_child(body, base);

        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/first/assets/"
        );
        assert!(
            host.set_document_url(
                url::Url::parse("https://example.test/second/page.html").unwrap()
            )
        );
        assert_eq!(
            host.document_base_url().expect("base URL").as_str(),
            "https://example.test/first/assets/"
        );
        assert!(host.set_attribute(base, "href", "next/"));
        assert_eq!(
            host.document_base_url().expect("updated base URL").as_str(),
            "https://example.test/second/next/"
        );
        assert!(host.remove_child(body, base));
        assert_eq!(
            host.document_base_url()
                .expect("fallback base URL")
                .as_str(),
            "https://example.test/second/page.html"
        );
    }

    #[test]
    fn detached_document_base_url_cache_tracks_base_tree_mutations() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.create_detached_html_document_with_url(
            url::Url::parse("about:blank").expect("valid synthetic document URL"),
        );
        let html = host.create_parser_element_without_attributes_for_document(
            document,
            "html".to_owned(),
            "http://www.w3.org/1999/xhtml".to_owned(),
            None,
        );
        let head = host.create_parser_element_without_attributes_for_document(
            document,
            "head".to_owned(),
            "http://www.w3.org/1999/xhtml".to_owned(),
            None,
        );
        assert!(host.append_child(document, html));
        assert!(host.append_child(html, head));
        assert_eq!(
            host.document_base_url_for_handle(document)
                .expect("synthetic document base URL")
                .as_str(),
            "about:blank"
        );

        let base = host.create_parser_element_without_attributes_for_document(
            document,
            "base".to_owned(),
            "http://www.w3.org/1999/xhtml".to_owned(),
            None,
        );
        assert!(host.set_attribute(base, "href", "https://first.example/"));
        assert!(host.append_child(head, base));
        assert_eq!(
            host.document_base_url_for_handle(document)
                .expect("inserted base URL")
                .as_str(),
            "https://first.example/"
        );

        assert!(host.set_attribute(base, "href", "https://second.example/"));
        assert_eq!(
            host.document_base_url_for_handle(document)
                .expect("mutated base URL")
                .as_str(),
            "https://second.example/"
        );

        assert!(host.remove_child(head, base));
        assert_eq!(
            host.document_base_url_for_handle(document)
                .expect("removed base URL")
                .as_str(),
            "about:blank"
        );
    }

    #[test]
    fn ensure_html_document_body_synthesizes_missing_body_without_replacing_frameset() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let html = host
            .create_element_ns(Some("http://www.w3.org/1999/xhtml"), "html")
            .expect("valid HTML element");
        assert!(host.append_child(host.document_handle(), html));

        let body = host
            .ensure_html_document_body()
            .expect("missing body should be synthesized");
        assert!(host.is_html_element_named(body, "body"));
        assert_eq!(host.node(body).and_then(Node::parent_node), Some(html));
        assert!(
            host.node(body)
                .is_some_and(|node| !node.flags().parser_created()),
            "synthesizing a missing body is ordinary DOM construction"
        );
        assert_eq!(host.ensure_html_document_body(), Some(body));

        let mut frameset_host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let frameset_html = frameset_host
            .create_element_ns(Some("http://www.w3.org/1999/xhtml"), "html")
            .expect("valid HTML element");
        let frameset = frameset_host
            .create_element_ns(Some("http://www.w3.org/1999/xhtml"), "frameset")
            .expect("valid HTML element");
        assert!(frameset_host.append_child(frameset_host.document_handle(), frameset_html));
        assert!(frameset_host.append_child(frameset_html, frameset));

        assert_eq!(frameset_host.ensure_html_document_body(), None);
    }

    #[test]
    fn ensure_html_document_shell_synthesizes_missing_html_head_and_body() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let doctype = host.create_document_type("html", "", "");
        assert!(host.append_child(host.document_handle(), doctype));

        let body = host
            .ensure_html_document_shell()
            .expect("missing HTML shell should be synthesized");
        let html = host
            .document_element_handle()
            .expect("document element should be synthesized");
        let head = host
            .document_head_handle()
            .expect("document head should be synthesized");

        assert!(host.is_html_element_named(html, "html"));
        assert!(host.is_html_element_named(head, "head"));
        assert!(host.is_html_element_named(body, "body"));
        for generated in [html, head, body] {
            assert!(
                !host.node(generated).unwrap().flags().parser_created(),
                "generated document shells do not enter parser construction"
            );
        }
        assert_eq!(
            host.node(doctype).and_then(Node::parent_node),
            Some(host.document_handle())
        );
        assert_eq!(
            host.node(html).and_then(Node::parent_node),
            Some(host.document_handle())
        );
        assert_eq!(host.node(head).and_then(Node::parent_node), Some(html));
        assert_eq!(host.node(body).and_then(Node::parent_node), Some(html));
        assert_eq!(host.nth_child(host.document_handle(), 0), Some(doctype));
        assert_eq!(host.nth_child(host.document_handle(), 1), Some(html));
    }

    #[test]
    fn ensure_html_document_shell_inserts_missing_head_before_body() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let html = host
            .create_element_ns(Some("http://www.w3.org/1999/xhtml"), "html")
            .expect("valid HTML element");
        let body = host
            .create_element_ns(Some("http://www.w3.org/1999/xhtml"), "body")
            .expect("valid HTML element");
        assert!(host.append_child(host.document_handle(), html));
        assert!(host.append_child(html, body));

        assert_eq!(host.ensure_html_document_shell(), Some(body));
        let head = host
            .document_head_handle()
            .expect("head should be synthesized");
        assert_eq!(host.nth_child(html, 0), Some(head));
        assert_eq!(host.nth_child(html, 1), Some(body));
    }

    #[test]
    fn moving_subtree_root_preserves_children() {
        let mut dom = NativeDom::new_html(test_url());
        let old_parent = dom.create_element("div");
        let new_parent = dom.create_element("section");
        let root = dom.create_element("article");
        let child = dom.create_element("span");
        let text = dom.create_text_node("nested");

        assert!(dom.append_child(old_parent, root));
        assert!(dom.append_child(root, child));
        assert!(dom.append_child(child, text));

        assert!(dom.append_child(new_parent, root));

        assert_eq!(dom.parent_node(root), Some(new_parent));
        assert_eq!(dom.child_ids(root).collect::<Vec<_>>(), vec![child]);
        assert_eq!(dom.child_ids(child).collect::<Vec<_>>(), vec![text]);
        assert_eq!(dom.text_content(root).as_deref(), Some("nested"));
    }

    #[test]
    fn child_index_and_nth_child_follow_sibling_links() {
        let mut dom = NativeDom::new_html(test_url());
        let parent = dom.create_element("section");
        let first = dom.create_element("div");
        let second = dom.create_element("span");
        let third = dom.create_element("button");
        let unrelated_parent = dom.create_element("article");

        assert!(dom.append_child(parent, first));
        assert!(dom.append_child(parent, second));
        assert!(dom.append_child(parent, third));

        assert_eq!(dom.nth_child(parent, 0), Some(first));
        assert_eq!(dom.nth_child(parent, 1), Some(second));
        assert_eq!(dom.nth_child(parent, 2), Some(third));
        assert_eq!(dom.nth_child(parent, 3), None);
        assert_eq!(
            dom.child_ids(parent).collect::<Vec<_>>(),
            vec![first, second, third]
        );
        assert_eq!(
            dom.find_child(parent, |child| child == second),
            Some(second)
        );
        assert_eq!(dom.child_index(parent, first), Some(0));
        assert_eq!(dom.child_index(parent, second), Some(1));
        assert_eq!(dom.child_index(parent, third), Some(2));
        assert_eq!(dom.child_index(unrelated_parent, second), None);
    }

    #[test]
    fn removing_node_preserves_its_descendant_links() {
        let mut dom = NativeDom::new_html(test_url());
        let parent = dom.create_element("section");
        let child = dom.create_element("div");
        let grandchild = dom.create_text_node("kept");

        assert!(dom.append_child(parent, child));
        assert!(dom.append_child(child, grandchild));
        assert!(dom.remove_child(parent, child));

        assert_eq!(dom.parent_node(child), None);
        assert_eq!(dom.first_child(child), Some(grandchild));
        assert_eq!(dom.parent_node(grandchild), Some(child));
        assert_eq!(dom.text_content(child).as_deref(), Some("kept"));
    }

    #[test]
    fn native_dom_text_html_and_script_walks_handle_deep_trees_iteratively() {
        const DEPTH: usize = 4096;

        let mut dom = NativeDom::new_html(test_url());
        let root = dom.create_element("div");
        assert!(dom.append_child(dom.document_node_id(), root));

        let mut parent = root;
        for _ in 0..DEPTH {
            let child = dom.create_element("div");
            assert!(dom.append_child(parent, child));
            parent = child;
        }

        let text = dom.create_text_node("leaf");
        let script = dom.create_element("script");
        let script_text = dom.create_text_node("code");
        assert!(dom.append_child(parent, text));
        assert!(dom.append_child(parent, script));
        assert!(dom.append_child(script, script_text));

        assert_eq!(dom.text_content(root).as_deref(), Some("leafcode"));
        assert_eq!(dom.document_order_script_handles(), vec![script]);
        assert_eq!(
            dom.connected_script_handles(dom.document_node_id()),
            vec![script]
        );

        let outer = dom.outer_html(root).expect("root outerHTML");
        assert_eq!(outer.matches("<div").count(), DEPTH + 1);
        assert!(outer.contains("leaf<script>code</script></div>"));
        assert!(outer.ends_with("</div>"));

        assert_eq!(
            dom.inner_html(parent).as_deref(),
            Some("leaf<script>code</script>")
        );
        assert!(dom.serialize_document().contains("<script>code</script>"));
    }

    #[test]
    fn dom_host_html_and_script_walks_handle_deep_shadow_including_trees_iteratively() {
        const DEPTH: usize = 4096;

        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let root = host.create_element("section");
        assert!(host.append_child(host.document_node_id(), root));

        let mut parent = root;
        for _ in 0..DEPTH {
            let child = host.create_element("div");
            assert!(host.append_child(parent, child));
            parent = child;
        }

        let shadow_host = host.create_element("article");
        assert!(host.append_child(parent, shadow_host));
        let shadow_root = host
            .attach_shadow_root(shadow_host, "open")
            .expect("shadow root");
        let mut shadow_parent = shadow_root;
        for _ in 0..DEPTH {
            let child = host.create_element("span");
            assert!(host.append_child(shadow_parent, child));
            shadow_parent = child;
        }

        let shadow_script = host.create_element("script");
        let light_script = host.create_element("script");
        assert!(host.append_child(shadow_parent, shadow_script));
        assert!(host.append_child(parent, light_script));

        assert_eq!(
            host.script_handles_in_subtree(root),
            vec![shadow_script, light_script]
        );
        assert_eq!(
            host.connected_script_handles(root),
            vec![shadow_script, light_script]
        );

        let html = host
            .get_html(root, &|_| true, false, &[shadow_root])
            .expect("shadow-including HTML");
        assert!(html.contains("<template shadowrootmode=\"open\">"));
        assert!(html.contains("</template></article><script></script>"));
    }

    #[test]
    fn same_document_adoption_keeps_connected_nodes_connected() {
        let mut host = DomHost::from_dom(NativeDom::new_html(test_url()));
        let document = host.document_handle();
        let element = host.create_element("div");
        let text = host.create_text_node("text");
        assert!(host.append_child(document, element));
        assert!(host.append_child(element, text));
        let (_, stylesheet_changes) = host
            .adopt_node_with_stylesheet_owner_changes(document, element)
            .unwrap();
        assert!(stylesheet_changes.is_empty());
        assert_eq!(host.owner_document_handle(text), Some(document));
        assert!(host.is_connected(element));
        assert!(host.is_connected(text));
    }

    #[test]
    fn cloned_dom_detaches_only_the_mutated_node_chunk() {
        let mut dom = NativeDom::new_html(test_url());
        let mut handles = Vec::new();
        for index in 0..(NATIVE_DOM_NODE_CHUNK_CAPACITY * 2) {
            handles.push(dom.create_element(&format!("x-{index}")));
        }
        let snapshot = dom.clone();
        assert!(Arc::ptr_eq(&dom.nodes.chunks, &snapshot.nodes.chunks));

        let changed = handles[NATIVE_DOM_NODE_CHUNK_CAPACITY + 7];
        let changed_chunk = changed.index() / NATIVE_DOM_NODE_CHUNK_CAPACITY;
        assert!(dom.set_attribute(changed, "data-state", "changed"));

        assert!(!Arc::ptr_eq(&dom.nodes.chunks, &snapshot.nodes.chunks));
        for (index, (live, frozen)) in dom
            .nodes
            .chunks
            .iter()
            .zip(snapshot.nodes.chunks.iter())
            .enumerate()
        {
            assert_eq!(
                Arc::ptr_eq(live.as_ref().unwrap(), frozen.as_ref().unwrap()),
                index != changed_chunk,
                "only the chunk containing the changed node should detach"
            );
        }
        assert_eq!(
            dom.get_attribute(changed, "data-state").as_deref(),
            Some("changed")
        );
        assert_eq!(snapshot.get_attribute(changed, "data-state"), None);
    }
}
