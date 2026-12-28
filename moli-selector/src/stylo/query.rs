use std::{
    fmt,
    hash::{Hash, Hasher},
    ptr::NonNull,
};

// `element` is the Stylo/Selectors adapter for element-shaped DOM queries.
// It implements the external traits (`TElement`, `selectors::Element`, and
// attribute access) that Stylo calls while matching selectors or traversing
// style. Keep generic tree/attribute/trait glue here so callers can reason
// about how a Moli `DomHost` node is exposed to Stylo without digging
// through pseudo-class state machines.
mod element;

// `pseudo` contains the browser-facing state derivation behind selector
// pseudo-classes and `ElementState`: form validity, disabled/required/default
// controls, focus/target state, `:dir()`, `:lang()`, and related subtree walks.
// This logic is intentionally split from `element` because it changes with web
// platform semantics, while the element adapter should stay mostly structural.
mod pseudo;

use style::{
    context::QuirksMode,
    dom::{NodeInfo, OpaqueNode, TDocument, TNode, TShadowRoot},
    shared_lock::SharedRwLock,
};

use crate::{
    dom::{
        NodeId,
        native::{DomHost, NodeRef},
    },
    stylo::{StyloElementDataStore, atoms::QueryAtomCache},
};

/// A query keeps a borrowed cursor in the current light tree. Only the
/// initial root and associations outside that tree need a handle lookup.
/// Neither the adapter nor its cursors outlive the read-only query.
#[derive(Clone, Copy)]
pub(in crate::stylo) struct QueryNode<'a> {
    host: &'a DomHost,
    position: NodeRef<'a>,
    shared_lock: &'a SharedRwLock,
    style_data: Option<&'a StyloElementDataStore>,
    atom_cache: &'a QueryAtomCache,
}

impl fmt::Debug for QueryNode<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.position.existing_id() {
            Some(id) => write!(f, "QueryNode({})", id.index()),
            None => f.write_str("QueryNode(unissued)"),
        }
    }
}

impl PartialEq for QueryNode<'_> {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.host, other.host) && self.position.same_node(other.position)
    }
}

impl Eq for QueryNode<'_> {}

impl Hash for QueryNode<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::ptr::hash(self.host, state);
        self.opaque_ptr().hash(state);
    }
}

impl<'a> QueryNode<'a> {
    pub(super) fn new(
        host: &'a DomHost,
        position: NodeRef<'a>,
        shared_lock: &'a SharedRwLock,
        style_data: Option<&'a StyloElementDataStore>,
        atom_cache: &'a QueryAtomCache,
    ) -> Self {
        Self {
            host,
            position,
            shared_lock,
            style_data,
            atom_cache,
        }
    }

    #[inline]
    fn at(self, position: NodeRef<'a>) -> Self {
        Self { position, ..self }
    }

    fn lookup(self, handle: NodeId) -> Option<Self> {
        Some(self.at(self.host.dom().node_ref(handle)?))
    }

    fn handle(self) -> NodeId {
        self.position.id()
    }

    pub(super) fn as_element(self) -> Option<QueryElement<'a>> {
        self.position.is_element().then_some(QueryElement(self))
    }

    fn opaque_ptr(self) -> NonNull<()> {
        // Both adapters must use this same key for :scope and sibling caches.
        // QueryNode equality and hashing also account for the owning host.
        self.position.opaque_identity()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::stylo) struct QueryElement<'a>(QueryNode<'a>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::stylo) struct QueryDocument<'a>(QueryNode<'a>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::stylo) struct QueryShadowRoot<'a>(QueryNode<'a>);

impl NodeInfo for QueryNode<'_> {
    fn is_element(&self) -> bool {
        self.position.is_element()
    }

    fn is_text_node(&self) -> bool {
        self.position.is_text()
    }
}

impl<'a> TDocument for QueryDocument<'a> {
    type ConcreteNode = QueryNode<'a>;

    fn as_node(&self) -> Self::ConcreteNode {
        self.0
    }

    fn is_html_document(&self) -> bool {
        self.0
            .position
            .data()
            .as_document()
            .is_some_and(|document| document.is_html_document())
    }

    fn quirks_mode(&self) -> QuirksMode {
        self.0
            .position
            .data()
            .as_document()
            .map(|document| document.quirks_mode())
            .unwrap_or(QuirksMode::NoQuirks)
    }

    fn shared_lock(&self) -> &SharedRwLock {
        self.0.shared_lock
    }
}

impl<'a> TNode for QueryNode<'a> {
    type ConcreteElement = QueryElement<'a>;
    type ConcreteDocument = QueryDocument<'a>;
    type ConcreteShadowRoot = QueryShadowRoot<'a>;

    fn parent_node(&self) -> Option<Self> {
        Some(self.at(self.position.parent()?))
    }

    fn first_child(&self) -> Option<Self> {
        Some(self.at(self.position.first_child()?))
    }

    fn last_child(&self) -> Option<Self> {
        Some(self.at(self.position.last_child()?))
    }

    fn prev_sibling(&self) -> Option<Self> {
        Some(self.at(self.position.previous_sibling()?))
    }

    fn next_sibling(&self) -> Option<Self> {
        Some(self.at(self.position.next_sibling()?))
    }

    fn owner_doc(&self) -> Self::ConcreteDocument {
        if let Some(document) = self.as_document() {
            return document;
        }
        let document = self
            .position
            .owner_document()
            .expect("query nodes must retain an owner document");
        QueryDocument(self.at(document))
    }

    fn is_in_document(&self) -> bool {
        self.position.flags().in_document_tree()
    }

    fn traversal_parent(&self) -> Option<Self::ConcreteElement> {
        let parent = self.parent_node()?;
        if let Some(element) = parent.as_element() {
            return Some(element);
        }
        parent.as_shadow_root().map(|root| root.host())
    }

    fn opaque(&self) -> OpaqueNode {
        OpaqueNode(self.opaque_ptr().as_ptr() as usize)
    }

    fn debug_id(self) -> usize {
        self.handle().index()
    }

    fn as_element(&self) -> Option<Self::ConcreteElement> {
        QueryNode::as_element(*self)
    }

    fn as_document(&self) -> Option<Self::ConcreteDocument> {
        self.position
            .data()
            .as_document()
            .map(|_| QueryDocument(*self))
    }

    fn as_shadow_root(&self) -> Option<Self::ConcreteShadowRoot> {
        // Registered roots and their hosts already have stable IDs.
        self.host
            .is_shadow_root(self.position.existing_id()?)
            .then_some(QueryShadowRoot(*self))
    }
}

impl<'a> TShadowRoot for QueryShadowRoot<'a> {
    type ConcreteNode = QueryNode<'a>;

    fn as_node(&self) -> Self::ConcreteNode {
        self.0
    }

    fn host(&self) -> <Self::ConcreteNode as TNode>::ConcreteElement {
        self.0
            .host
            .shadow_root_host(self.0.handle())
            .and_then(|host| self.0.lookup(host))
            .and_then(QueryNode::as_element)
            .expect("shadow root should have host")
    }

    fn style_data<'b>(&self) -> Option<&'b style::stylist::CascadeData>
    where
        Self: 'b,
    {
        None
    }
}
