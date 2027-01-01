use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    hash::{Hash, Hasher},
    num::NonZeroU64,
    rc::{Rc, Weak},
    sync::Arc,
};

use indexmap::IndexMap;
use moli_selector::GetComputedStylePseudoElement;

use super::super::document_runtime::DomHandle;
use super::context_host::IsolatedWindowWorldId;
use super::element::{
    control_label_handles, form_control_elements, form_named_control_matches,
    form_named_image_matches,
};
use super::{PageScriptHost, RuntimeObservableContextToken};
use crate::util::RealmObjectHandle;
use child_cursor::ChildCursor;
use dense_reflector_map::DenseReflectorMap;

mod child_cursor;
mod dense_reflector_map;
mod oilpan;
mod view_reflectors;
pub(super) use oilpan::PositionOwner;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct ReflectorId(u64);

impl ReflectorId {
    // A Node's 32-bit ID occupies the range with high word 1. Views
    // use even high words so their slots can be safely reused.
    const NODE_BASE: u64 = 1 << 32;

    fn node(id: DomHandle) -> Self {
        Self(Self::NODE_BASE + u64::from(id.encoded()))
    }

    pub(super) fn is_node(self) -> bool {
        self.0 >> 32 == 1
    }

    fn node_id(self) -> Option<DomHandle> {
        let encoded = u32::try_from(self.0.checked_sub(Self::NODE_BASE)?).ok()?;
        Some(DomHandle::new(encoded.checked_sub(1)? as usize))
    }

    pub(super) fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    pub(super) fn raw(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
pub(crate) fn numeric_node_reflector_for_test(id: DomHandle) -> u64 {
    ReflectorId::node(id).raw()
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum BridgeHandle {
    Window,
    Node(DomHandle),
    ClassList(DomHandle, DomTokenListKind),
    Dataset(DomHandle),
    Style(DomHandle),
    ComputedStyle(DomHandle, Rc<ComputedStyleDescriptor>),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ComputedStyleDescriptor {
    pub(crate) pseudo: GetComputedStylePseudoElement,
    pub(crate) target: ComputedStyleTargetKey,
}

impl ComputedStyleDescriptor {
    pub(crate) fn new(
        pseudo: GetComputedStylePseudoElement,
        target: ComputedStyleTargetKey,
    ) -> Self {
        Self { pseudo, target }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ComputedStyleTargetKey {
    Dynamic,
    ChildFrame(DomHandle),
    PopupDocument(DomHandle),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum DomTokenListKind {
    Class,
    Part,
    Rel,
    HtmlFor,
    Sizes,
    Sandbox,
    Controls,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum CollectionKind {
    NodeList,
    HtmlCollection,
    HtmlAllCollection,
    FormControlsCollection,
    OptionsCollection,
    RadioNodeList,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum LiveCollectionQueryKind {
    ChildNodes,
    Children,
    FormControls,
    Options,
    SelectedOptions,
    TagName,
    TagNameNs,
    ClassName,
    Name,
    WindowNamedItems,
    DocumentNamedItems,
    DocumentAllNamedItems,
    FormControlsByName,
    FormImagesByName,
    Forms,
    Images,
    Scripts,
    Links,
    Anchors,
    Embeds,
    Applets,
    Labels,
    TableRows,
    TableBodies,
    TableSectionRows,
    TableRowCells,
}

impl LiveCollectionQueryKind {
    pub(super) fn as_dom_host_kind(self) -> &'static str {
        match self {
            Self::ChildNodes => "childNodes",
            Self::Children => "children",
            Self::FormControls => "formControls",
            Self::Options => "options",
            Self::SelectedOptions => "selectedOptions",
            Self::TagName => "tagName",
            Self::TagNameNs => "tagNameNs",
            Self::ClassName => "className",
            Self::Name => "name",
            Self::WindowNamedItems => "windowNamedItems",
            Self::DocumentNamedItems => "documentNamedItems",
            Self::DocumentAllNamedItems => "documentAllNamedItems",
            Self::FormControlsByName => "formControlsByName",
            Self::FormImagesByName => "formImagesByName",
            Self::Forms => "forms",
            Self::Images => "images",
            Self::Scripts => "scripts",
            Self::Links => "links",
            Self::Anchors => "anchors",
            Self::Embeds => "embeds",
            Self::Applets => "applets",
            Self::Labels => "labels",
            Self::TableRows => "tableRows",
            Self::TableBodies => "tableBodies",
            Self::TableSectionRows => "tableSectionRows",
            Self::TableRowCells => "tableRowCells",
        }
    }
}

// SameObject lookup keys can live on the stack. The shared state also
// supports release by a concurrent cppgc sweeper, so it contains no
// isolate-bound handles or thread-local reference counts.
#[derive(Debug)]
pub(super) struct LiveCollectionDescriptor {
    pub(super) collection_kind: CollectionKind,
    pub(super) query_kind: LiveCollectionQueryKind,
    pub(super) root: DomHandle,
    pub(super) query: Option<String>,
    pub(super) include_root: bool,
    pub(super) tag_name_html_document: Option<bool>,
    pub(super) resolution_cache: LiveCollectionResolutionCache,
}

#[derive(Debug, Default)]
pub(super) struct LiveCollectionResolutionCache(
    parking_lot::Mutex<Option<LiveCollectionResolutionCacheEntry>>,
);

#[derive(Debug)]
struct LiveCollectionResolutionCacheEntry {
    query_version: u64,
    items: LiveCollectionItems,
}

#[derive(Debug)]
enum LiveCollectionItems {
    One(u32, Option<DomHandle>),
    Children(ChildCursor),
    All(Arc<[DomHandle]>),
}

impl PartialEq for LiveCollectionDescriptor {
    fn eq(&self, other: &Self) -> bool {
        self.collection_kind == other.collection_kind
            && self.query_kind == other.query_kind
            && self.root == other.root
            && self.query == other.query
            && self.include_root == other.include_root
            && self.tag_name_html_document == other.tag_name_html_document
    }
}

impl Eq for LiveCollectionDescriptor {}

impl Hash for LiveCollectionDescriptor {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Fixed views (children, childNodes, etc.) need a single hash
        // input. Keep the HTML document mode distinct for tag queries.
        let mode = self
            .tag_name_html_document
            .map_or(0, |html| 1 + u64::from(html));
        let key = u64::from(self.root.encoded())
            | (self.collection_kind as u64) << 32
            | (self.query_kind as u64) << 40
            | u64::from(self.include_root) << 48
            | mode << 49;
        key.hash(state);
        if let Some(query) = &self.query {
            query.hash(state);
        }
    }
}

impl LiveCollectionDescriptor {
    /// Read the first item through the traced owner. For subsequent
    /// positions reuse the bidirectional cursor until the DOM changes.
    pub(super) fn item(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        object: v8::Local<'_, v8::Object>,
        host: &PageScriptHost,
        index: usize,
    ) -> Option<DomHandle> {
        if !matches!(
            self.query_kind,
            LiveCollectionQueryKind::Children | LiveCollectionQueryKind::ChildNodes
        ) {
            return self.resolve(host).get(index).copied();
        }
        let index = u32::try_from(index).ok()?;
        let query_version = host.dom_host().query_version();
        let mut cache = self.resolution_cache.0.lock();
        if let Some(entry) = cache
            .as_mut()
            .filter(|entry| entry.query_version == query_version)
        {
            match &mut entry.items {
                LiveCollectionItems::All(handles) => return handles.get(index as usize).copied(),
                LiveCollectionItems::One(previous, handle) if index == *previous => return *handle,
                LiveCollectionItems::Children(cursor) => {
                    return cursor.item(host.dom_host(), index);
                }
                LiveCollectionItems::One(previous, handle) => {
                    let mut cursor = self.child_cursor();
                    cursor.resume(*previous, *handle);
                    let result = cursor.item(host.dom_host(), index);
                    entry.items = LiveCollectionItems::Children(cursor);
                    return result;
                }
            }
        }
        let handle = self.child_at(scope, object, host, index as usize);
        *cache = Some(LiveCollectionResolutionCacheEntry {
            query_version,
            items: LiveCollectionItems::One(index, handle),
        });
        handle
    }

    fn child_cursor(&self) -> ChildCursor {
        ChildCursor::new(
            self.root,
            self.query_kind == LiveCollectionQueryKind::Children,
        )
    }

    pub(super) fn len(&self, host: &PageScriptHost) -> usize {
        if !matches!(
            self.query_kind,
            LiveCollectionQueryKind::Children | LiveCollectionQueryKind::ChildNodes
        ) {
            return self.resolve(host).len();
        }
        let query_version = host.dom_host().query_version();
        let mut cache = self.resolution_cache.0.lock();
        let mut cursor = self.child_cursor();
        if let Some(entry) = cache
            .as_mut()
            .filter(|entry| entry.query_version == query_version)
        {
            match &mut entry.items {
                LiveCollectionItems::All(handles) => return handles.len(),
                LiveCollectionItems::Children(cursor) => return cursor.len(host.dom_host()),
                LiveCollectionItems::One(previous, handle) => cursor.resume(*previous, *handle),
            }
        }
        let len = cursor.len(host.dom_host());
        *cache = Some(LiveCollectionResolutionCacheEntry {
            query_version,
            items: LiveCollectionItems::Children(cursor),
        });
        len
    }

    pub(super) fn resolve(&self, host: &PageScriptHost) -> Arc<[DomHandle]> {
        let query_version = host.dom_host().query_version();
        if let Some(entry) = self.resolution_cache.0.lock().as_ref()
            && entry.query_version == query_version
            && let LiveCollectionItems::All(handles) = &entry.items
        {
            return handles.clone();
        }
        let handles = if matches!(
            self.query_kind,
            LiveCollectionQueryKind::Children | LiveCollectionQueryKind::ChildNodes
        ) {
            // The descriptor already caches by DOM version. Avoid a second
            // vector and a per-child ID lookup in the host's query cache.
            let elements_only = self.query_kind == LiveCollectionQueryKind::Children;
            host.dom_host()
                .dom()
                .node_ref(self.root)
                .into_iter()
                .flat_map(|root| root.children())
                .filter(|child| !elements_only || child.is_element())
                .map(|child| child.id())
                .collect()
        } else if self.query_kind == LiveCollectionQueryKind::TagName {
            let query = self.query.as_deref().unwrap_or("*");
            match self.tag_name_html_document {
                // HTML tag-name collections are often resolved repeatedly through
                // bridge wrappers. Cache the DOM-order handle list by query_version
                // so repeated reads do not rescan the document.
                Some(is_html_document) => host
                    .dom_host()
                    .cached_elements_by_tag_name_in_html_document(
                        self.root,
                        query,
                        self.include_root,
                        is_html_document,
                    ),
                None => host
                    .dom_host()
                    .elements_by_tag_name(self.root, query, self.include_root),
            }
        } else if self.query_kind == LiveCollectionQueryKind::Labels {
            control_label_handles(host, self.root)
        } else if self.query_kind == LiveCollectionQueryKind::FormControls {
            form_control_elements(host, self.root)
        } else if self.query_kind == LiveCollectionQueryKind::FormControlsByName {
            form_named_control_matches(host, self.root, self.query.as_deref().unwrap_or_default())
        } else if self.query_kind == LiveCollectionQueryKind::FormImagesByName {
            // A retained image list keeps this filter even if a later form[name]
            // lookup finds controls. Query kind also distinguishes wrapper caches.
            form_named_image_matches(host, self.root, self.query.as_deref().unwrap_or_default())
        } else if self.query_kind == LiveCollectionQueryKind::WindowNamedItems {
            crate::native_bridge::named_access::window_named_item_handles(
                host.dom_host(),
                self.root,
                self.query.as_deref().unwrap_or_default(),
            )
        } else if self.query_kind == LiveCollectionQueryKind::DocumentNamedItems {
            crate::native_bridge::named_access::document_named_item_handles(
                host.dom_host(),
                self.root,
                self.query.as_deref().unwrap_or_default(),
            )
        } else if self.query_kind == LiveCollectionQueryKind::DocumentAllNamedItems {
            crate::native_bridge::named_access::document_all_named_item_handles(
                host.dom_host(),
                self.root,
                self.query.as_deref().unwrap_or_default(),
            )
        } else {
            host.dom_host()
                .resolve_live_collection(
                    self.root,
                    self.query_kind.as_dom_host_kind(),
                    self.query.as_deref(),
                    self.include_root,
                )
                .unwrap_or_default()
        };
        let handles = Arc::<[DomHandle]>::from(handles);
        *self.resolution_cache.0.lock() = Some(LiveCollectionResolutionCacheEntry {
            query_version,
            items: LiveCollectionItems::All(handles.clone()),
        });
        handles
    }
}

// Cached wrappers already have a weak entry in their world's cache.
// Fresh named results and untraced wrappers need their own
// observers, since several wrappers can share a single native query.
#[derive(Debug)]
struct CollectionObserver {
    id: u32,
    wrapper: v8::Weak<v8::Object>,
    traced: bool,
    cached: bool,
}

#[derive(Debug, Default)]
struct LiveCollectionStore {
    descriptors: IndexMap<Arc<LiveCollectionDescriptor>, u32>,
    positions: Vec<usize>,
    available: Vec<u32>,
    // A transfer walks a subtree. Only visit observers of the current node.
    observers: HashMap<DomHandle, smallvec::SmallVec<[CollectionObserver; 1]>>,
}

impl LiveCollectionStore {
    fn register(&mut self, descriptor: impl Into<Arc<LiveCollectionDescriptor>>) -> u32 {
        let position = self.descriptors.len();
        *self
            .descriptors
            .entry(descriptor.into())
            .or_insert_with(|| {
                if let Some(id) = self.available.pop() {
                    self.positions[id as usize - 1] = position;
                    id
                } else {
                    self.positions.push(position);
                    u32::try_from(self.positions.len()).expect("live collection id overflow")
                }
            })
    }

    fn descriptor(&self, id: u32) -> Option<&Arc<LiveCollectionDescriptor>> {
        let position = *self.positions.get(id.checked_sub(1)? as usize)?;
        let (descriptor, current) = self.descriptors.get_index(position)?;
        (*current == id).then_some(descriptor)
    }

    fn extend_untraced_roots(&self, roots: &mut std::collections::HashSet<DomHandle>) {
        for (&root, views) in &self.observers {
            if views
                .iter()
                .any(|view| !view.traced && !view.wrapper.is_empty())
            {
                roots.insert(root);
            }
        }
    }

    fn reap(
        &mut self,
        cache: &mut BridgeContextWrapperCache,
        mut observed: std::collections::HashSet<u32>,
    ) {
        cache.retain_live_collections(|_, entry| !entry.collected());
        self.observers.retain(|_, views| {
            views.retain(|view| !view.wrapper.is_empty());
            !views.is_empty()
        });
        if self.observers.len() * 4 < self.observers.capacity() {
            self.observers.shrink_to_fit();
        }
        if cache.live_collection_wrappers.len() == self.descriptors.len() {
            return;
        }

        // Preserve an ID until the last wrapper in *any* realm disappears.
        // Compaction only changes its position in the dense query table.
        observed.extend(self.observers.values().flatten().map(|view| view.id));
        let mut position = 0;
        self.descriptors.retain(|descriptor, id| {
            if cache.live_collection_wrappers.contains_key(descriptor) || observed.contains(id) {
                self.positions[*id as usize - 1] = position;
                position += 1;
                true
            } else {
                self.available.push(*id);
                false
            }
        });
        if self.descriptors.len() * 4 < self.descriptors.capacity() {
            self.descriptors.shrink_to_fit();
            cache.live_collection_wrappers.shrink_to_fit();
        }
    }
}

#[derive(Debug)]
pub(in crate::native_bridge) struct StaticHandleCollectionStore {
    next_id: u32,
    handles: HashMap<u32, Arc<[DomHandle]>>,
    untraced: std::collections::HashSet<u32>,
}

impl Default for StaticHandleCollectionStore {
    fn default() -> Self {
        Self {
            next_id: 1,
            handles: HashMap::new(),
            untraced: Default::default(),
        }
    }
}

impl StaticHandleCollectionStore {
    pub(in crate::native_bridge) fn register(
        &mut self,
        handles: Arc<[DomHandle]>,
        traced: bool,
    ) -> u32 {
        let collection_id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .expect("static handle collection id overflow");
        if !traced {
            self.untraced.insert(collection_id);
        }
        let replaced = self.handles.insert(collection_id, handles);
        assert!(
            replaced.is_none(),
            "static handle collection ids must never be reused"
        );
        collection_id
    }

    pub(in crate::native_bridge) fn remove(&mut self, collection_id: u32) {
        self.untraced.remove(&collection_id);
        self.handles.remove(&collection_id);
    }

    fn untraced_lists(&self) -> impl Iterator<Item = &Arc<[DomHandle]>> {
        self.untraced.iter().filter_map(|id| self.handles.get(id))
    }

    pub(in crate::native_bridge) fn handles(
        &self,
        collection_id: u32,
    ) -> Option<&Arc<[DomHandle]>> {
        self.handles.get(&collection_id)
    }
}

#[derive(Debug, Default)]
struct BridgeContextWrapperCache {
    inline: oilpan::InlineWrappers,
    wrappers: DenseReflectorMap<BridgeCachedWrapper>,
    live_collection_wrappers: HashMap<Arc<LiveCollectionDescriptor>, BridgeCachedWrapper>,
    transfer_views: OnceCell<HashMap<DomHandle, ViewDescriptors>>,
}

type ViewDescriptors = smallvec::SmallVec<[Arc<LiveCollectionDescriptor>; 1]>;

impl BridgeContextWrapperCache {
    // Group non-inline descriptors once per source world, only when a
    // transfer needs them. Look up each wrapper at transfer time so that
    // the index itself never keeps JS objects or native nodes alive.
    fn views_for_root(&self, root: DomHandle) -> &[Arc<LiveCollectionDescriptor>] {
        self.transfer_views
            .get_or_init(|| {
                let mut by_root = HashMap::<_, ViewDescriptors>::new();
                for descriptor in self.live_collection_wrappers.keys() {
                    by_root
                        .entry(descriptor.root)
                        .or_default()
                        .push(descriptor.clone());
                }
                by_root
            })
            .get(&root)
            .map_or(&[], |views| views.as_slice())
    }

    fn cache_live_collection(
        &mut self,
        descriptor: Arc<LiveCollectionDescriptor>,
        wrapper: BridgeCachedWrapper,
    ) {
        // Walking the source tree can itself materialize additional views.
        let entry = self.live_collection_wrappers.entry(descriptor);
        if let std::collections::hash_map::Entry::Vacant(slot) = &entry
            && let Some(index) = self.transfer_views.get_mut()
        {
            index
                .entry(slot.key().root)
                .or_default()
                .push(slot.key().clone());
        }
        entry.insert_entry(wrapper);
    }

    fn retain_live_collections(
        &mut self,
        keep: impl FnMut(&Arc<LiveCollectionDescriptor>, &mut BridgeCachedWrapper) -> bool,
    ) {
        self.transfer_views.take();
        self.live_collection_wrappers.retain(keep);
    }
}

#[derive(Debug)]
struct SharedWorldWrapperCache;

type IsolatedWorldWrapperCaches =
    HashMap<IsolatedWindowWorldId, Weak<RefCell<BridgeContextWrapperCache>>>;

pub(crate) fn contexts_share_wrapper_world(
    left: v8::Local<'_, v8::Context>,
    right: v8::Local<'_, v8::Context>,
) -> bool {
    if left == right {
        return true;
    }
    match (
        crate::native_bridge::isolated_window_world_for_context(left),
        crate::native_bridge::isolated_window_world_for_context(right),
    ) {
        (Some(left), Some(right)) => left == right,
        (None, None) => match (
            left.get_slot::<RefCell<BridgeContextWrapperCache>>(),
            right.get_slot::<RefCell<BridgeContextWrapperCache>>(),
        ) {
            (Some(left), Some(right)) => Rc::ptr_eq(&left, &right),
            _ => false,
        },
        _ => false,
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum WrapperLifetime {
    #[default]
    Realm,
    Detachable,
}

#[derive(Debug)]
struct BridgeCachedWrapper {
    wrapper: RealmObjectHandle<WrapperLifetime>,
    creation_realm: Option<NonZeroU64>,
}

impl BridgeCachedWrapper {
    fn new(
        scope: &mut v8::PinScope<'_, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        traced: bool,
    ) -> Self {
        let context = scope.get_current_context();
        // Teardown already retained the wrappers that existed at that point.
        // New wrappers should be reusable while JS holds them, without growing
        // the retired realm's root set on every lookup.
        let wrapper = if traced {
            RealmObjectHandle::Traced(v8::Weak::new(scope, wrapper), WrapperLifetime::Detachable)
        } else if crate::util::page_context_is_detached_document(context) {
            RealmObjectHandle::weak(scope, wrapper)
        } else {
            RealmObjectHandle::Strong(v8::Global::new(scope, wrapper), WrapperLifetime::Realm)
        };
        Self {
            wrapper,
            creation_realm: context
                .get_slot::<RuntimeObservableContextToken>()
                .as_deref()
                .copied()
                .and_then(|token| NonZeroU64::new(token.as_u64())),
        }
    }

    fn is_detachable(&self) -> bool {
        matches!(
            self.wrapper,
            RealmObjectHandle::Strong(_, WrapperLifetime::Detachable)
                | RealmObjectHandle::Traced(_, WrapperLifetime::Detachable)
        )
    }

    fn collected(&self) -> bool {
        matches!(&self.wrapper, RealmObjectHandle::Traced(weak, _) if weak.is_empty())
    }

    fn restore_root(&mut self, isolate: &mut v8::Isolate) {
        if let RealmObjectHandle::Traced(weak, lifetime) = &self.wrapper
            && let Some(root) = weak.to_global(isolate)
        {
            self.wrapper = RealmObjectHandle::Strong(root, *lifetime);
        }
    }
}

#[derive(Debug)]
struct BridgeContextWindowWrapper {
    wrapper: RefCell<RealmObjectHandle>,
}

fn context_window_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    scope
        .get_current_context()
        .get_slot::<BridgeContextWindowWrapper>()
        .and_then(|entry| entry.wrapper.borrow().to_local(scope))
}

fn set_context_window_wrapper(
    scope: &mut v8::PinScope<'_, '_>,
    wrapper: v8::Local<'_, v8::Object>,
) {
    let _ = scope
        .get_current_context()
        .set_slot(Rc::new(BridgeContextWindowWrapper {
            wrapper: RefCell::new(RealmObjectHandle::new(scope, wrapper)),
        }));
}

fn context_wrapper_cache(
    scope: &mut v8::PinScope<'_, '_>,
) -> Rc<RefCell<BridgeContextWrapperCache>> {
    let context = scope.get_current_context();
    if let Some(cache) = context.get_slot::<RefCell<BridgeContextWrapperCache>>() {
        return cache;
    }
    let cache = Rc::new(RefCell::new(BridgeContextWrapperCache::default()));
    let _ = context.set_slot(cache.clone());
    cache
}

pub(super) struct LiveViewForTransfer<'s> {
    pub(super) wrapper: v8::Local<'s, v8::Object>,
    pub(super) descriptor: LiveCollectionDescriptor,
    pub(super) cached: bool,
}

/// Capture existing wrappers in one source world before its node starts
/// forwarding. No graph or cache borrow survives into destination allocation.
pub(super) fn live_views_for_transfer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'_, v8::Context>,
    root: DomHandle,
) -> Vec<LiveViewForTransfer<'s>> {
    let Some(cache) = context.get_slot::<RefCell<BridgeContextWrapperCache>>() else {
        return Vec::new();
    };
    let cache = cache.borrow();
    let mut views = Vec::new();
    let mut capture = |wrapper, descriptor: &LiveCollectionDescriptor, cached| {
        views.push(LiveViewForTransfer {
            wrapper,
            descriptor: LiveCollectionDescriptor {
                root,
                collection_kind: descriptor.collection_kind,
                query_kind: descriptor.query_kind,
                query: descriptor.query.clone(),
                include_root: descriptor.include_root,
                tag_name_html_document: None,
                resolution_cache: Default::default(),
            },
            cached,
        });
    };
    for (collection_kind, query_kind) in [
        (
            CollectionKind::HtmlCollection,
            LiveCollectionQueryKind::Children,
        ),
        (
            CollectionKind::NodeList,
            LiveCollectionQueryKind::ChildNodes,
        ),
    ] {
        let descriptor = LiveCollectionDescriptor {
            root,
            collection_kind,
            query_kind,
            query: None,
            include_root: false,
            tag_name_html_document: None,
            resolution_cache: Default::default(),
        };
        if let Some(wrapper) = cache.inline.child(scope, &descriptor) {
            capture(wrapper, &descriptor, true);
        }
    }
    for descriptor in cache.views_for_root(root) {
        let entry = &cache.live_collection_wrappers[descriptor];
        if let Some(wrapper) = entry.wrapper.to_local(scope) {
            capture(wrapper, descriptor, true);
        }
    }
    drop(cache);
    // Several fresh namedItem results can share a query with a cached
    // form property. Preserve each live object in its own wrapper world.
    if let Some(host) = crate::util::context_host_ptr_from_context_slot(context) {
        // SAFETY: The source context retains the host. Only open weak handles
        // and inspect their creation contexts before releasing this borrow.
        let host = unsafe { &*host };
        let store = &host.native_bridge().identity.live_collections;
        for view in store.observers.get(&root).into_iter().flatten() {
            if !view.cached
                && let Some(wrapper) = view.wrapper.to_local(scope)
                && let Some(creation) = wrapper.get_creation_context(scope)
                && contexts_share_wrapper_world(creation, context)
                && let Some(descriptor) = store.descriptor(view.id)
            {
                capture(wrapper, descriptor, false);
            }
        }
    }
    views
}

#[cfg(test)]
pub(crate) struct BridgeContextWrapperCacheRetainForTest {
    cache: Rc<RefCell<BridgeContextWrapperCache>>,
}

#[cfg(test)]
impl BridgeContextWrapperCacheRetainForTest {
    pub(crate) fn inline_node_count(&self) -> usize {
        self.cache.borrow().inline.len()
    }

    pub(crate) fn wrapper_entry_count(&self) -> usize {
        let cache = self.cache.borrow();
        cache.wrappers.len() + cache.inline.len()
    }

    pub(crate) fn strong_wrapper_entry_count(&self) -> usize {
        self.cache
            .borrow()
            .wrappers
            .values()
            .filter(|entry| entry.wrapper.is_strong())
            .count()
    }

    pub(crate) fn live_wrapper_entry_count_for_realm(
        &self,
        realm_token: RuntimeObservableContextToken,
    ) -> usize {
        let cache = self.cache.borrow();
        cache
            .wrappers
            .values()
            .filter(|entry| {
                !entry.collected()
                    && entry.creation_realm.map(NonZeroU64::get) == Some(realm_token.as_u64())
            })
            .count()
            + cache.inline.len_for_realm(realm_token)
    }

    pub(crate) fn strong_wrapper_entry_count_for_realm(
        &self,
        realm_token: RuntimeObservableContextToken,
    ) -> usize {
        self.cache
            .borrow()
            .wrappers
            .values()
            .filter(|entry| {
                entry.wrapper.is_strong()
                    && entry.creation_realm.map(NonZeroU64::get) == Some(realm_token.as_u64())
            })
            .count()
    }
}

#[cfg(test)]
pub(crate) fn retain_context_wrapper_cache_for_test(
    scope: &mut v8::PinScope<'_, '_>,
) -> BridgeContextWrapperCacheRetainForTest {
    BridgeContextWrapperCacheRetainForTest {
        cache: context_wrapper_cache(scope),
    }
}

pub(crate) fn clear_context_wrapper_cache_for_teardown(
    scope: &mut v8::PinScope<'_, '_>,
    include_shared_default_world: bool,
) {
    let context = scope.get_current_context();
    let _ = crate::context_bootstrap::retain_window_document_in_retired_realm(scope);
    crate::context_bootstrap::retire_idle_detectors_in_current_context(scope);
    crate::util::detach_document_page_context(context);
    if let Some(host) = crate::util::context_host_ptr_from_context_slot(context) {
        unsafe { &mut *host }
            .native_bridge_mut()
            .abort
            .retire_context(scope, context);
    }
    let all_entries =
        include_shared_default_world || context.get_slot::<SharedWorldWrapperCache>().is_none();
    let realm = context
        .get_slot::<RuntimeObservableContextToken>()
        .as_deref()
        .map(|token| token.as_u64());
    if let Some(cache) = context.get_slot::<RefCell<BridgeContextWrapperCache>>() {
        let mut entries = cache.borrow_mut();
        entries.retire_inline_wrappers(scope, all_entries, realm);
        if !all_entries
            && let Some(token) = realm.and_then(NonZeroU64::new)
            && let Some(host) = crate::util::context_host_ptr_from_context_slot(context)
        {
            unsafe { &mut *host }.retire_realm_views(scope, token, &mut entries);
        } else {
            // Recover the entire retiring page before clearing any edge.
            // Transferring a root into JS can itself allocate and trigger GC.
            for entry in entries.wrappers.values_mut() {
                if entry.is_detachable()
                    && (all_entries || entry.creation_realm.map(NonZeroU64::get) == realm)
                {
                    entry.restore_root(scope);
                }
            }
        }
        for entry in entries.wrappers.values_mut() {
            if all_entries || entry.creation_realm.map(NonZeroU64::get) == realm {
                entry.wrapper.retain_in_realm(scope);
            }
        }
        for entry in entries.live_collection_wrappers.values_mut() {
            if all_entries || entry.creation_realm.map(NonZeroU64::get) == realm {
                entry.wrapper.retain_in_realm(scope);
            }
        }
        drop(entries);
        crate::util::retain_context_v8_handle_state_for_safe_release(context, cache);
    }
    if let Some(wrapper) = context.get_slot::<BridgeContextWindowWrapper>() {
        wrapper.wrapper.borrow_mut().retain_in_realm(scope);
        crate::util::retain_context_v8_handle_state_for_safe_release(context, wrapper);
    }
    crate::context_bootstrap::retain_indexed_db_state_in_retired_realm(scope);
    crate::network_host::retain_pending_network_body_state_in_retired_realm(
        scope,
        include_shared_default_world,
    );
}

#[derive(Debug, Default)]
pub(super) struct BridgeIdentityStore {
    oilpan: Option<Box<oilpan::Graph>>,
    singleton_lists: Vec<(DomHandle, v8::Weak<v8::Object>)>,
    external_nodes: std::collections::HashSet<DomHandle>,
    // Eligibility only. These IDs are never published as GC roots.
    inert_html_documents: std::collections::HashSet<DomHandle>,
    // IDs reserved for snapshots and numeric wrappers. While the graph
    // owns an inline wrapper, its own wrapped bit is the registration.
    // Neither source can manufacture an ID in a different host.
    node_reflectors: Vec<u64>,
    view_reflectors: view_reflectors::ViewReflectors,
    live_collections: LiveCollectionStore,
    static_handle_collections: Rc<RefCell<StaticHandleCollectionStore>>,
    default_world_wrapper_cache: Rc<RefCell<BridgeContextWrapperCache>>,
    // Reflector IDs belong to this bridge. The same isolated world may span
    // several Hosts, but only its Contexts in this Host share this cache.
    // Context slots own the caches; this optional index never roots a Realm.
    isolated_world_wrapper_caches: Option<Box<IsolatedWorldWrapperCaches>>,
}

impl BridgeIdentityStore {
    pub(super) fn install_default_world_wrapper_cache(&self, context: v8::Local<'_, v8::Context>) {
        let _ = context.set_slot(self.default_world_wrapper_cache.clone());
        let _ = context.set_slot(Rc::new(SharedWorldWrapperCache));
    }

    pub(super) fn install_isolated_world_wrapper_cache(
        &mut self,
        context: v8::Local<'_, v8::Context>,
    ) {
        let world = crate::native_bridge::isolated_window_world_for_context(context)
            .expect("isolated wrapper cache requires an installed world definition");
        self.prune_collected_isolated_world_wrapper_caches();
        let caches = self
            .isolated_world_wrapper_caches
            .get_or_insert_with(Default::default);
        let cache = match caches.get(&world).and_then(Weak::upgrade) {
            Some(cache) => cache,
            None => {
                let cache = Rc::new(RefCell::new(BridgeContextWrapperCache::default()));
                caches.insert(world, Rc::downgrade(&cache));
                cache
            }
        };
        let _ = context.set_slot(cache);
        // Retirement releases only roots created in this concrete Realm.
        // Sibling Contexts still own their objects in the shared world cache.
        let _ = context.set_slot(Rc::new(SharedWorldWrapperCache));
    }

    pub(super) fn prune_collected_isolated_world_wrapper_caches(&mut self) {
        let Some(caches) = self.isolated_world_wrapper_caches.as_mut() else {
            return;
        };
        caches.retain(|_, cache| cache.strong_count() != 0);
        if caches.is_empty() {
            self.isolated_world_wrapper_caches = None;
        } else if caches.capacity() > caches.len().saturating_mul(4).max(16) {
            caches.shrink_to_fit();
        }
    }

    #[cfg(test)]
    pub(super) fn isolated_world_wrapper_cache_state_for_test(&self) -> Option<(usize, usize)> {
        self.isolated_world_wrapper_caches
            .as_ref()
            .map(|caches| (caches.len(), caches.capacity()))
    }

    /// Return the stable ID and whether this handle is new to the entire bridge.
    /// Existing reflectors can still be uncached in the current world.
    pub(super) fn intern_reflector(&mut self, handle: &BridgeHandle) -> (ReflectorId, bool) {
        if let BridgeHandle::Node(id) = *handle {
            let word = id.index() / 64;
            if word >= self.node_reflectors.len() {
                self.node_reflectors.resize(word + 1, 0);
            }
            let mask = 1 << (id.index() % 64);
            let slot = &mut self.node_reflectors[word];
            let inserted = *slot & mask == 0;
            *slot |= mask;
            // Related child contexts share the default cache. The first
            // numeric request can already have an inline wrapper there.
            return (
                ReflectorId::node(id),
                inserted && !self.has_inline_reflector(id),
            );
        }
        self.view_reflectors.intern(handle)
    }

    pub(in crate::native_bridge) fn has_inert_html_documents(&self) -> bool {
        !self.inert_html_documents.is_empty()
    }

    pub(in crate::native_bridge) fn forget_inert_html_document(&mut self, id: DomHandle) -> bool {
        self.inert_html_documents.remove(&id)
    }

    pub(super) fn retire_node_reflectors(&mut self, dead: &moli_dom::native::oilpan::RetiredNodes) {
        dead.clear_bits(&mut self.node_reflectors);
        self.view_reflectors.retire(dead);
    }

    fn has_numeric_reflector(&self, id: DomHandle) -> bool {
        self.node_reflectors
            .get(id.index() / 64)
            .is_some_and(|word| word & (1 << (id.index() % 64)) != 0)
    }

    pub(super) fn existing_reflector_id(&self, handle: &BridgeHandle) -> Option<ReflectorId> {
        if let BridgeHandle::Node(id) = *handle {
            return (self.has_numeric_reflector(id) || self.has_inline_reflector(id))
                .then(|| ReflectorId::node(id));
        }
        self.view_reflectors.id(handle)
    }

    pub(super) fn bridge_handle(&self, reflector_id: ReflectorId) -> Option<BridgeHandle> {
        if reflector_id.is_node() {
            let handle = BridgeHandle::Node(reflector_id.node_id()?);
            self.existing_reflector_id(&handle)?;
            return Some(handle);
        }
        self.view_reflectors.handle(reflector_id)
    }

    /// A canonical node wrapper and its HeapNode trace one another. An
    /// adopted facade that retains this wrapper via a private JS property
    /// therefore needs no additional external root. Require the exact host
    /// and world registration, including the creating realm's retirement gate.
    pub(in crate::native_bridge) fn traces_adoption_delegate(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: DomHandle,
        delegate: v8::Local<'_, v8::Object>,
    ) -> bool {
        if !delegate.is_api_wrapper() || self.oilpan.is_none() {
            return false;
        }
        if delegate.internal_field_count() == 2 && self.inline_node_id(scope, delegate) == Some(id)
        {
            return true;
        }
        let Some(context) = delegate.get_creation_context(scope) else {
            return false;
        };
        self.traced_realm_wrapper(scope, context, id) == Some(delegate)
    }

    // Numeric receivers and cached views may escape to native code during
    // a script turn. Keep their owner pinned until native roots are published.
    pub(in crate::native_bridge) fn retain_node_wrapper(&self, id: ReflectorId) {
        if let Some(graph) = &self.oilpan
            && let Some(
                BridgeHandle::Node(node)
                | BridgeHandle::ClassList(node, _)
                | BridgeHandle::Dataset(node),
            ) = self.bridge_handle(id)
        {
            graph.pin_member(node);
        }
    }

    // Snapshots without a traced JS owner can expose a numeric handle
    // before the node has a wrapper. Register the ID and keep the node alive.
    pub(in crate::native_bridge) fn retain_snapshot_nodes(&mut self, handles: &[DomHandle]) {
        self.external_nodes.extend(handles.iter().copied());
        for &node in handles {
            if let Some(graph) = &self.oilpan {
                graph.pin_member(node);
            }
            self.intern_reflector(&BridgeHandle::Node(node));
        }
    }

    pub(super) fn cached_wrapper<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        reflector_id: ReflectorId,
    ) -> Option<v8::Local<'s, v8::Object>> {
        if matches!(self.bridge_handle(reflector_id), Some(BridgeHandle::Window)) {
            return context_window_wrapper(scope);
        }
        self.retain_node_wrapper(reflector_id);
        context_wrapper_cache(scope)
            .borrow()
            .lookup(scope, reflector_id)
    }

    /// Take local handles so callers can enter each Realm without holding a cache borrow.
    pub(super) fn cached_node_wrappers_in_worlds<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        reflector_id: ReflectorId,
    ) -> Vec<v8::Local<'s, v8::Object>> {
        self.retain_node_wrapper(reflector_id);
        let isolated_caches = self
            .isolated_world_wrapper_caches
            .iter()
            .flat_map(|caches| caches.values())
            .filter_map(Weak::upgrade);
        std::iter::once(self.default_world_wrapper_cache.clone())
            .chain(isolated_caches)
            .filter_map(|cache| cache.borrow().lookup(scope, reflector_id))
            .collect()
    }

    pub(super) fn cache_wrapper(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        reflector_id: ReflectorId,
        wrapper: v8::Local<'_, v8::Object>,
        main_realm: bool,
    ) {
        if matches!(self.bridge_handle(reflector_id), Some(BridgeHandle::Window)) {
            set_context_window_wrapper(scope, wrapper);
            return;
        }
        let cache = context_wrapper_cache(scope);
        // Set up the traced edge before publishing the weak cache entry.
        // A foreign DOM must not trace a new wrapper into a retired realm.
        let traced = if let Some(graph) = &self.oilpan
            && let Some(handle) = self.bridge_handle(reflector_id)
        {
            if main_realm
                && Rc::ptr_eq(&cache, &self.default_world_wrapper_cache)
                && !crate::util::page_context_is_detached_document(scope.get_current_context())
            {
                let traced = graph.bind(self, scope, handle, wrapper);
                if traced
                    && wrapper.internal_field_count() == 2
                    && let Some(id) = reflector_id.node_id()
                {
                    graph.publish_wrapper(scope, wrapper, id, &cache);
                    return;
                }
                traced
            } else if self.is_active_secondary_cache(scope.get_current_context(), &cache)
                && graph.bind_realm_wrapper(scope, &handle, wrapper)
            {
                true
            } else {
                graph.bind_in_other_realm(scope, handle, wrapper);
                false
            }
        } else {
            false
        };
        let entry = BridgeCachedWrapper::new(scope, wrapper, traced);
        cache.borrow_mut().wrappers.insert(reflector_id, entry);
    }

    pub(super) fn register_live_collection<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        descriptor: LiveCollectionDescriptor,
        wrapper: v8::Local<'_, v8::Object>,
        cached: bool,
        main_realm: bool,
    ) -> v8::Local<'s, v8::Data> {
        let cache = context_wrapper_cache(scope);
        let descriptor = Arc::new(descriptor);
        let traced = if let Some(graph) = &self.oilpan {
            graph.pin_member(descriptor.root);
            let context = scope.get_current_context();
            if main_realm
                && Rc::ptr_eq(&cache, &self.default_world_wrapper_cache)
                && !crate::util::page_context_is_detached_document(context)
            {
                graph.bind_node_view(scope, descriptor.root, wrapper, cached)
            } else if self.is_active_secondary_cache(context, &cache) {
                if cached {
                    graph.bind_realm_view(scope, descriptor.root, wrapper)
                } else {
                    graph.bind_node_view(scope, descriptor.root, wrapper, false)
                }
            } else {
                false
            }
        } else {
            false
        };
        let root = descriptor.root;
        let id = self.live_collections.register(descriptor);
        if !traced || !cached {
            self.live_collections
                .observers
                .entry(root)
                .or_default()
                .push(CollectionObserver {
                    id,
                    wrapper: v8::Weak::new(scope, wrapper),
                    traced,
                    cached,
                });
        }
        if cached {
            let descriptor = self
                .live_collections
                .descriptor(id)
                .expect("registered collection has a descriptor")
                .clone();
            let entry = BridgeCachedWrapper::new(scope, wrapper, traced);
            cache.borrow_mut().cache_live_collection(descriptor, entry);
        }
        v8::Integer::new_from_unsigned(scope, id).into()
    }

    fn reap_live_collections(&mut self) {
        // An isolated world can be the only remaining user of a query.
        // Reap its weak cache before compacting the shared descriptor table.
        let mut observed = std::collections::HashSet::new();
        if let Some(worlds) = &self.isolated_world_wrapper_caches {
            for cache in worlds.values().filter_map(Weak::upgrade) {
                let mut cache = cache.borrow_mut();
                cache.wrappers.retain(|_, entry| !entry.collected());
                cache.wrappers.release_unused_capacity();
                cache.retain_live_collections(|descriptor, entry| {
                    if entry.collected() {
                        return false;
                    }
                    if let Some(id) = self.live_collections.descriptors.get(descriptor) {
                        observed.insert(*id);
                    }
                    true
                });
                if cache.live_collection_wrappers.len() * 4
                    < cache.live_collection_wrappers.capacity()
                {
                    cache.live_collection_wrappers.shrink_to_fit();
                }
            }
        }
        self.live_collections
            .reap(&mut self.default_world_wrapper_cache.borrow_mut(), observed);
    }

    pub(super) fn live_collection_descriptor(
        &self,
        collection_id: u32,
    ) -> Option<&Arc<LiveCollectionDescriptor>> {
        self.live_collections.descriptor(collection_id)
    }

    pub(super) fn cached_live_collection_wrapper<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        descriptor: &LiveCollectionDescriptor,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let cache = context_wrapper_cache(scope);
        let cache = cache.borrow();
        cache.inline.child(scope, descriptor).or_else(|| {
            cache
                .live_collection_wrappers
                .get(descriptor)
                .and_then(|entry| entry.wrapper.to_local(scope))
        })
    }

    pub(super) fn retire_default_world_wrappers_for_realm(
        &self,
        realm_token: RuntimeObservableContextToken,
    ) {
        let mut cache = self.default_world_wrapper_cache.borrow_mut();
        cache.wrappers.retain(|_, entry| {
            entry.creation_realm.map(NonZeroU64::get) != Some(realm_token.as_u64())
                || !entry.wrapper.is_strong()
        });
        cache.retain_live_collections(|_, entry| {
            entry.creation_realm.map(NonZeroU64::get) != Some(realm_token.as_u64())
                || !entry.wrapper.is_strong()
        });
    }

    pub(super) fn static_handle_collection_store(
        &self,
    ) -> Rc<RefCell<StaticHandleCollectionStore>> {
        self.static_handle_collections.clone()
    }
}

/// Scheduled document maintenance can run between two inspector requests.
#[derive(Clone, Copy)]
pub(crate) enum DomGcTrigger {
    Explicit,
    Scheduled,
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, mem::size_of, rc::Rc, sync::Arc};

    use super::{BridgeCachedWrapper, BridgeHandle, BridgeIdentityStore, ReflectorId};

    #[test]
    fn live_collection_ids_are_shared_by_query_and_stable_across_new_wrappers() {
        use super::{
            CollectionKind, DomHandle, LiveCollectionDescriptor, LiveCollectionQueryKind,
            LiveCollectionStore,
        };

        let mut store = LiveCollectionStore::default();
        let group = |root, name: &str| LiveCollectionDescriptor {
            root: DomHandle::new(root),
            collection_kind: CollectionKind::RadioNodeList,
            query_kind: LiveCollectionQueryKind::FormControlsByName,
            query: Some(name.to_owned()),
            include_root: false,
            tag_name_html_document: None,
            resolution_cache: Default::default(),
        };
        let first = store.register(group(1, "pair"));
        assert_eq!(first, 1);
        assert_ne!(store.register(group(2, "pair")), first);
        assert_ne!(store.register(group(1, "other")), first);
        let original = store.descriptor(first).unwrap().clone();
        assert_eq!(store.register(group(1, "pair")), first);
        assert_eq!(store.descriptors.len(), 3);
        assert!(Arc::ptr_eq(store.descriptor(first).unwrap(), &original));
        assert_eq!(original.as_ref(), &group(1, "pair"));
        assert!(store.descriptor(0).is_none());
        assert!(store.descriptor(4).is_none());
    }

    #[test]
    fn static_handle_collection_releases_its_snapshot_on_wrapper_gc() {
        crate::ensure_v8_for_test();
        let store = Rc::new(RefCell::new(super::StaticHandleCollectionStore::default()));
        let mut isolate = v8::Isolate::new(Default::default());
        let (wrapper, finalizer, id) = {
            let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
            let scope = &mut scope.init();
            let context = v8::Context::new(scope, Default::default());
            let scope = &mut v8::ContextScope::new(scope, context);
            let wrapper = v8::Object::new(scope);
            let id = store.borrow_mut().register(
                [super::DomHandle::new(0), super::DomHandle::new(1)].into(),
                false,
            );
            let finalizer_store = store.clone();
            let finalizer = v8::Weak::with_guaranteed_finalizer(
                scope,
                wrapper,
                Box::new(move || finalizer_store.borrow_mut().remove(id)),
            );
            (v8::Global::new(scope, wrapper), finalizer, id)
        };
        isolate.low_memory_notification();
        assert_eq!(
            store.borrow().handles(id).unwrap().as_ref(),
            &[super::DomHandle::new(0), super::DomHandle::new(1)],
            "live wrapper retains its snapshot"
        );
        drop(wrapper);
        isolate.low_memory_notification();
        assert!(store.borrow().handles(id).is_none());
        assert!(store.borrow().handles.is_empty());
        drop(finalizer);
    }

    #[test]
    fn bridge_handle_stays_compact_for_per_wrapper_identity_tables() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(size_of::<BridgeHandle>(), 16);
        #[cfg(target_pointer_width = "32")]
        assert!(size_of::<BridgeHandle>() <= 3 * size_of::<usize>());
    }

    #[test]
    fn cached_wrapper_entry_bounds_the_handle_and_realm_metadata() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(size_of::<BridgeCachedWrapper>(), 32);
    }

    #[test]
    fn untraced_snapshots_reserve_numeric_ids_before_wrapper_creation() {
        let mut store = BridgeIdentityStore::default();
        let nodes = [super::DomHandle::new(1), super::DomHandle::new(256)];
        store.retain_snapshot_nodes(&nodes);
        store.retain_snapshot_nodes(&nodes[1..]);
        assert_eq!(store.external_nodes.len(), nodes.len());
        for node in nodes {
            assert!(store.external_nodes.contains(&node));
            let id = ReflectorId::node(node);
            let handle = BridgeHandle::Node(node);
            assert_eq!(store.intern_reflector(&handle), (id, false));
            assert_eq!(store.bridge_handle(id), Some(handle));
        }
    }

    #[test]
    fn node_reflectors_are_lazy_host_local_and_disjoint_from_views() {
        use super::DomHandle;
        let mut store = BridgeIdentityStore::default();
        let second = BridgeIdentityStore::default();
        for index in [0, 1, 63, 64, 255, 256, 4096] {
            let node = DomHandle::new(index);
            let handle = BridgeHandle::Node(node);
            assert!(store.existing_reflector_id(&handle).is_none());
            let (id, inserted) = store.intern_reflector(&handle);
            assert!(inserted);
            assert_eq!(id.raw() as f64 as u64, id.raw());
            assert_eq!(store.intern_reflector(&handle), (id, false));
            assert_eq!(store.bridge_handle(id), Some(handle));
            assert_eq!(second.bridge_handle(id), None);
            let view = BridgeHandle::Dataset(node);
            let (view_id, _) = store.intern_reflector(&view);
            assert!(!view_id.is_node());
            assert_eq!(store.bridge_handle(view_id), Some(view.clone()));
            store
                .retire_node_reflectors(&moli_dom::native::oilpan::RetiredNodes::from_ids(&[node]));
            assert_eq!(store.bridge_handle(id), None);
            assert_eq!(store.bridge_handle(view_id), None);
            assert_eq!(store.existing_reflector_id(&view), None);
        }
        assert_eq!(store.bridge_handle(ReflectorId::from_raw(u64::MAX)), None);
    }

    #[test]
    fn bridge_identity_store_reuses_and_resolves_reflector_ids() {
        let mut identities = BridgeIdentityStore::default();

        let (first, created) = identities.intern_reflector(&BridgeHandle::Window);
        assert!(created);
        let (second, created) = identities.intern_reflector(&BridgeHandle::Window);
        assert!(!created);

        assert_eq!(first, second);
        assert_eq!(first.raw(), 1);
        assert_eq!(identities.bridge_handle(first), Some(BridgeHandle::Window));
        assert_eq!(identities.bridge_handle(ReflectorId::from_raw(0)), None);
    }
}
