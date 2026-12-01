use moli_page_types::MAX_INSPECTOR_PROTOCOL_VALUE_DEPTH;

use super::{
    DomHandle, PageScriptHost,
    document::AttrReference,
    node::reference::{NativeNodeReference, TreeNodeReference},
};
use crate::{
    dom::native::NodeType,
    frame_owner_model::DocumentId,
    util::{object_property_as_object, v8_string, v8_string_from_utf16_units, v8str},
};

#[derive(Clone, Copy)]
enum ShadowTree {
    None,
    Open,
    All,
}

#[derive(Clone, Copy)]
pub(super) struct NodeSerialization {
    depth: usize,
    shadow_tree: ShadowTree,
}

impl NodeSerialization {
    pub(super) fn read<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        parameters: Option<v8::Local<'s, v8::Object>>,
    ) -> Self {
        let depth = parameters
            .and_then(|parameters| parameters.get(scope, v8str(scope, "maxNodeDepth").into()))
            .filter(|value| value.is_int32())
            .and_then(|value| value.int32_value(scope))
            .and_then(|depth| usize::try_from(depth).ok())
            .unwrap_or_default();
        let shadow_tree = match parameters
            .and_then(|parameters| parameters.get(scope, v8str(scope, "includeShadowTree").into()))
            .and_then(|value| v8::Local::<v8::String>::try_from(value).ok())
            .map(|value| value.to_rust_string_lossy(scope))
            .as_deref()
        {
            Some("open") => ShadowTree::Open,
            Some("all") => ShadowTree::All,
            _ => ShadowTree::None,
        };
        Self { depth, shadow_tree }
    }
}

struct Document<'a> {
    host: &'a PageScriptHost,
    id: DocumentId,
    child_frame: Option<String>,
    detached_document: Option<(DomHandle, DomHandle)>,
}

impl<'a> Document<'a> {
    fn from_handle(host: &'a PageScriptHost, handle: DomHandle) -> Option<Self> {
        let identity_handle = host.dom_host().document_identity_handle(handle)?;
        let owner_document = host.dom_host().owner_document_handle(identity_handle)?;
        let (id, frame_document, detached_document) = match host
            .document_id_for_backend_node_identity_handle(identity_handle)
        {
            Some(id) => (id, owner_document, None),
            None => {
                // An inert factory records its creator at construction.
                // A retired frame has no such creator to borrow an ID from.
                let creator = host.current_creator_document_of_inert_document(owner_document)?;
                let id = host.document_id_for_backend_node_identity_handle(creator)?;
                (id, creator, Some((owner_document, creator)))
            }
        };
        let child_frame = host
            .child_browsing_context_host_for_document_handle(frame_document)
            .and_then(|child| host.child_browsing_context_frame_id_by_owner_node_id(child));
        Some(Self {
            host,
            id,
            child_frame,
            detached_document,
        })
    }

    fn backend_id(&self, handle: DomHandle) -> u32 {
        match self.detached_document {
            Some((tree, creator)) => self
                .host
                .renderer_backend_node_id_for_detached_document(self.id, handle, tree, creator),
            None => self
                .host
                .renderer_backend_node_id_for_document(self.id, handle),
        }
    }
}

fn attribute_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'s, v8::Object>,
) -> Option<Document<'s>> {
    let owner = object_property_as_object(scope, state, "ownerElement")
        .or_else(|| object_property_as_object(scope, state, "ownerDocument"))?;
    let owner = TreeNodeReference::from_object(scope, owner)?;
    let host = unsafe { &*owner.runtime_ptr };
    Document::from_handle(host, owner.handle)
}

#[cfg(feature = "devtools")]
pub(crate) fn resolve_attr<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'s, v8::Object>,
    document: DocumentId,
    context: v8::Local<'s, v8::Context>,
) -> Option<v8::Local<'s, v8::Object>> {
    (attribute_document(scope, state)?.id == document).then_some(())?;
    super::document::attr_wrapper_in_world(scope, state, context)
}

pub(crate) fn serialize_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    parameters: Option<v8::Local<'s, v8::Object>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let node = NativeNodeReference::from_object(scope, object)?;
    let options = NodeSerialization::read(scope, parameters);
    serialize_node_reference(scope, node, options)
}

pub(super) fn serialize_node_with_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    options: NodeSerialization,
) -> Option<v8::Local<'s, v8::Object>> {
    let node = NativeNodeReference::from_object(scope, object)?;
    serialize_node_reference(scope, node, options)
}

fn serialize_node_reference<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: NativeNodeReference<'s>,
    options: NodeSerialization,
) -> Option<v8::Local<'s, v8::Object>> {
    match node {
        NativeNodeReference::Tree { node, .. } => serialize_tree_with_options(scope, node, options),
        NativeNodeReference::Attr(attr) => attribute_value(scope, &attr),
    }
}

pub(super) fn serialize_tree_with_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: TreeNodeReference,
    options: NodeSerialization,
) -> Option<v8::Local<'s, v8::Object>> {
    // A retained wrapper can keep the native tree alive after its
    // browsing context and backend identities have retired.
    let host = unsafe { &*node.runtime_ptr };
    let document = Document::from_handle(host, node.handle);
    // Each DOM edge adds a payload, a remote value and an array or shadowRoot
    // field to the Inspector protocol tree.
    tree_value(
        scope,
        host,
        document.as_ref(),
        node.handle,
        options,
        MAX_INSPECTOR_PROTOCOL_VALUE_DEPTH / 4,
    )
}

fn attribute_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    attr: &AttrReference<'s>,
) -> Option<v8::Local<'s, v8::Object>> {
    let document = attribute_document(scope, attr.state);
    let id = document.as_ref().and_then(|document| {
        document
            .host
            .renderer_backend_node_id_for_object(scope, document.id, attr.state)
    });
    let node_value = attr.value(scope);
    let node_value = v8_string_from_utf16_units(scope, &node_value.utf16_units())?;
    let namespace = match attr.namespace.as_deref() {
        Some(namespace) => v8_string(scope, namespace)?.into(),
        None => v8::null(scope).into(),
    };
    let mut fields = node_fields(scope, document.as_ref(), id, 2, 0);
    fields.extend([
        ("localName", v8_string(scope, &attr.local_name)?.into()),
        ("namespaceURI", namespace),
        ("nodeValue", node_value.into()),
    ]);
    Some(object_from_fields(scope, fields))
}

fn tree_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: &PageScriptHost,
    document: Option<&Document<'_>>,
    handle: DomHandle,
    options: NodeSerialization,
    budget: usize,
) -> Option<v8::Local<'s, v8::Object>> {
    let dom = host.dom_host();
    let node = dom.node(handle)?;
    let node_type = node.node_type();
    let child_count = dom.child_handles(handle).count();
    let id = document.map(|document| document.backend_id(handle));
    let mut fields = node_fields(scope, document, id, node_type as u32, child_count);
    if let Some(value) = node.node_value() {
        fields.push(("nodeValue", v8_string(scope, value)?.into()));
    }

    if let Some(element) = node.as_element() {
        let namespace = if element.namespace().is_empty() {
            v8::null(scope).into()
        } else {
            v8_string(scope, element.namespace())?.into()
        };
        fields.extend([
            ("localName", v8_string(scope, element.local_name())?.into()),
            ("namespaceURI", namespace),
        ]);
        let mut keys = Vec::with_capacity(element.attributes().len());
        let mut values = Vec::with_capacity(element.attributes().len());
        for attribute in element.attributes() {
            keys.push(v8_string(scope, &attribute.name())?.into());
            values.push(v8_string(scope, attribute.value())?.into());
        }
        let attributes = v8::Object::with_prototype_and_properties(
            scope,
            v8::null(scope).into(),
            &keys,
            &values,
        );
        fields.push(("attributes", attributes.into()));
        let mut shadow_root = v8::null(scope).into();
        if budget > 0
            && let Some(handle) = dom.shadow_root_handle(handle)
            && let Some(shadow) = tree_value(scope, host, document, handle, options, budget - 1)
        {
            shadow_root = remote_node(scope, shadow).into();
        }
        fields.push(("shadowRoot", shadow_root));
    }

    let mut include_children = budget > 0 && options.depth > 0;
    if node_type == NodeType::DocumentFragment
        && let Some(mode) = dom.shadow_root_mode(handle)
    {
        include_children &= match options.shadow_tree {
            ShadowTree::None => false,
            ShadowTree::Open => mode == "open",
            ShadowTree::All => true,
        };
        fields.push(("mode", v8_string(scope, &mode)?.into()));
    }
    if include_children {
        let child_options = NodeSerialization {
            depth: options.depth - 1,
            ..options
        };
        let mut children = Vec::with_capacity(child_count);
        for child in dom.child_handles(handle) {
            let child = tree_value(scope, host, document, child, child_options, budget - 1)?;
            children.push(remote_node(scope, child).into());
        }
        fields.push((
            "children",
            v8::Array::new_with_elements(scope, &children).into(),
        ));
    }
    Some(object_from_fields(scope, fields))
}

fn node_fields<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: Option<&Document<'_>>,
    backend_id: Option<u32>,
    node_type: u32,
    child_count: usize,
) -> Vec<(&'static str, v8::Local<'s, v8::Value>)> {
    let mut fields = Vec::with_capacity(10);
    if let Some(backend_id) = backend_id {
        fields.push((
            "backendNodeId",
            v8::Integer::new_from_unsigned(scope, backend_id).into(),
        ));
    }
    fields.extend([
        (
            "nodeType",
            v8::Integer::new_from_unsigned(scope, node_type).into(),
        ),
        (
            "childNodeCount",
            v8::Number::new(scope, child_count as f64).into(),
        ),
    ]);
    if let Some(frame) = backend_id
        .and(document)
        .and_then(|document| document.child_frame.as_deref())
        .and_then(|frame| v8_string(scope, frame))
    {
        fields.push(("ownerFrameId", frame.into()));
    }
    fields
}

pub(super) fn remote_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    v8::Object::with_prototype_and_properties(
        scope,
        v8::null(scope).into(),
        &[v8str(scope, "type").into(), v8str(scope, "value").into()],
        &[v8str(scope, "node").into(), value.into()],
    )
}

fn object_from_fields<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fields: Vec<(&'static str, v8::Local<'s, v8::Value>)>,
) -> v8::Local<'s, v8::Object> {
    let (keys, values): (Vec<v8::Local<v8::Name>>, Vec<_>) = fields
        .into_iter()
        .map(|(key, value)| (v8::Local::<v8::Name>::from(v8str(scope, key)), value))
        .unzip();
    v8::Object::with_prototype_and_properties(scope, v8::null(scope).into(), &keys, &values)
}
