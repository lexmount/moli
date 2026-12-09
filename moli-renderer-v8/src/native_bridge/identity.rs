use std::{
    cell::{Cell, RefCell, RefMut},
    collections::HashMap,
    hash::{Hash, Hasher},
    num::NonZeroU64,
    rc::{Rc, Weak},
    sync::Arc,
    sync::atomic::{AtomicU64, Ordering},
};

use indexmap::IndexSet;
use moli_selector::GetComputedStylePseudoElement;

use super::super::document_runtime::DomHandle;
use super::context_host::IsolatedWindowWorldId;
use super::element::{
    control_label_handles, form_control_elements, form_named_control_matches,
    form_named_image_matches,
};
use super::{PageScriptHost, RuntimeObservableContextToken};
use child_cursor::ChildCursor;
use dense_reflector_map::DenseReflectorMap;

mod child_cursor;
mod dense_reflector_map;
mod node_creation;
mod node_ownership;
mod registry_references;
#[cfg(test)]
mod wrapper_cache_tests;
pub(in crate::native_bridge) use node_ownership::resolve_object_node_ownership;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct ReflectorId(u64);

impl ReflectorId {
    pub(super) fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    fn from_index(index: usize) -> Self {
        let raw = u64::try_from(index)
            .ok()
            .and_then(|index| index.checked_add(1))
            .expect("reflector id overflow");
        Self(raw)
    }

    fn index(self) -> Option<usize> {
        usize::try_from(self.0.checked_sub(1)?).ok()
    }

    pub(super) fn raw(self) -> u64 {
        self.0
    }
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

impl BridgeHandle {
    pub(super) fn node_handle(&self) -> Option<DomHandle> {
        match self {
            Self::Window => None,
            Self::Node(handle)
            | Self::ClassList(handle, _)
            | Self::Dataset(handle)
            | Self::Style(handle)
            | Self::ComputedStyle(handle, _) => Some(*handle),
        }
    }

    pub(super) fn with_node_handle(self, handle: DomHandle) -> Self {
        match self {
            Self::Window => Self::Window,
            Self::Node(_) => Self::Node(handle),
            Self::ClassList(_, kind) => Self::ClassList(handle, kind),
            Self::Dataset(_) => Self::Dataset(handle),
            Self::Style(_) => Self::Style(handle),
            Self::ComputedStyle(_, descriptor) => Self::ComputedStyle(handle, descriptor),
        }
    }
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
    Blocking,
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
    RefCell<Option<LiveCollectionResolutionCacheEntry>>,
);

#[derive(Debug)]
struct LiveCollectionResolutionCacheEntry {
    query_version: u64,
    result: LiveCollectionResolution,
}

#[derive(Clone, Debug)]
enum LiveCollectionResolution {
    Children(ChildCursor),
    Snapshot(Rc<[DomHandle]>),
}

impl LiveCollectionResolution {
    fn item(&mut self, host: &PageScriptHost, index: u32) -> Option<DomHandle> {
        match self {
            Self::Children(cursor) => cursor.item(host.dom_host(), index),
            Self::Snapshot(handles) => handles.get(index as usize).copied(),
        }
    }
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
        self.collection_kind.hash(state);
        self.query_kind.hash(state);
        self.root.hash(state);
        self.query.hash(state);
        self.include_root.hash(state);
        self.tag_name_html_document.hash(state);
    }
}

impl LiveCollectionDescriptor {
    pub(super) fn item(&self, host: &PageScriptHost, index: u32) -> Option<DomHandle> {
        self.resolve(host).item(host, index)
    }

    pub(super) fn len(&self, host: &PageScriptHost) -> usize {
        match &mut *self.resolve(host) {
            LiveCollectionResolution::Children(cursor) => cursor.len(host.dom_host()),
            LiveCollectionResolution::Snapshot(handles) => handles.len(),
        }
    }

    pub(super) fn iter<'a>(
        &self,
        host: &'a PageScriptHost,
    ) -> impl Iterator<Item = DomHandle> + 'a {
        // Named lookups walk independently of the last indexed read.
        let mut members = self.resolve(host).clone();
        (0..).map_while(move |index| members.item(host, index))
    }

    /// Inspector serialization needs stable membership across calls into V8.
    /// Never retain that temporary list in a child collection.
    pub(super) fn snapshot(&self, host: &PageScriptHost) -> Rc<[DomHandle]> {
        match &*self.resolve(host) {
            LiveCollectionResolution::Children(cursor) => cursor.iter(host.dom_host()).collect(),
            LiveCollectionResolution::Snapshot(handles) => handles.clone(),
        }
    }

    fn resolve(&self, host: &PageScriptHost) -> RefMut<'_, LiveCollectionResolution> {
        let query_version = host.dom_host().query_version();
        let mut cache = self.resolution_cache.0.borrow_mut();
        cache.take_if(|entry| entry.query_version != query_version);
        RefMut::map(cache, |slot| {
            let entry = slot.get_or_insert_with(|| LiveCollectionResolutionCacheEntry {
                query_version,
                result: self.resolve_uncached(host),
            });
            &mut entry.result
        })
    }

    fn resolve_uncached(&self, host: &PageScriptHost) -> LiveCollectionResolution {
        use LiveCollectionQueryKind::{ChildNodes, Children};
        match self.query_kind {
            Children | ChildNodes => LiveCollectionResolution::Children(ChildCursor::new(
                self.root,
                self.query_kind == Children,
            )),
            _ => LiveCollectionResolution::Snapshot(self.collect_handles(host).into()),
        }
    }

    fn collect_handles(&self, host: &PageScriptHost) -> Vec<DomHandle> {
        if self.query_kind == LiveCollectionQueryKind::TagName {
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
        }
    }
}

#[derive(Debug, Default)]
struct LiveCollectionStore {
    // Append-only. Identical live queries share a stable, one-based ID even
    // when a named getter must return a new wrapper on every access.
    descriptors: IndexSet<Rc<LiveCollectionDescriptor>>,
}

impl LiveCollectionStore {
    fn register(&mut self, descriptor: LiveCollectionDescriptor) -> u32 {
        // Borrow for lookups. Repeated children/childNodes reads need no allocation.
        let index = self
            .descriptors
            .get_index_of(&descriptor)
            .unwrap_or_else(|| self.descriptors.insert_full(Rc::new(descriptor)).0);
        u32::try_from(index + 1).expect("live collection id overflow")
    }

    fn descriptor(&self, collection_id: u32) -> Option<&Rc<LiveCollectionDescriptor>> {
        self.descriptors
            .get_index(collection_id.checked_sub(1)? as usize)
    }
}

#[derive(Debug)]
pub(in crate::native_bridge) struct StaticHandleCollectionStore {
    next_id: u32,
    handles: HashMap<u32, Arc<[DomHandle]>>,
}

impl Default for StaticHandleCollectionStore {
    fn default() -> Self {
        Self {
            next_id: 1,
            handles: HashMap::new(),
        }
    }
}

impl StaticHandleCollectionStore {
    pub(in crate::native_bridge) fn register(&mut self, handles: Arc<[DomHandle]>) -> u32 {
        let collection_id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .expect("static handle collection id overflow");
        let replaced = self.handles.insert(collection_id, handles);
        assert!(
            replaced.is_none(),
            "static handle collection ids must never be reused"
        );
        collection_id
    }

    pub(in crate::native_bridge) fn remove(&mut self, collection_id: u32) {
        self.handles.remove(&collection_id);
    }

    pub(in crate::native_bridge) fn handles(
        &self,
        collection_id: u32,
    ) -> Option<&Arc<[DomHandle]>> {
        self.handles.get(&collection_id)
    }
}

// A registered query has one allocation for the lifetime of its bridge.
// Use that identity in realm caches. Numeric collection IDs are host-local.
#[derive(Debug, Clone)]
struct LiveCollectionKey(Rc<LiveCollectionDescriptor>);

impl PartialEq for LiveCollectionKey {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for LiveCollectionKey {}

impl Hash for LiveCollectionKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::ptr::hash(Rc::as_ptr(&self.0), state);
    }
}

#[derive(Debug, Default)]
struct BridgeContextWrapperCache {
    wrappers: DenseReflectorMap<BridgeCachedWrapper>,
    live_collection_wrappers: HashMap<LiveCollectionKey, BridgeCachedWrapper>,
    retired_wrappers: HashMap<ReflectorId, v8::Weak<v8::Object>>,
    retired_live_collection_wrappers: HashMap<LiveCollectionKey, v8::Weak<v8::Object>>,
    retired: bool,
}

#[derive(Clone, Copy)]
enum WrapperCacheRetirement {
    All,
    Realm(Option<NonZeroU64>),
}

impl BridgeContextWrapperCache {
    fn wrapper<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        id: ReflectorId,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.wrappers
            .get(&id)
            .and_then(|entry| entry.wrapper.to_local(scope))
            .or_else(|| {
                self.retired_wrappers
                    .get(&id)
                    .and_then(|entry| entry.to_local(scope))
            })
    }

    fn cache_wrapper(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        id: ReflectorId,
        wrapper: v8::Local<'_, v8::Object>,
    ) {
        if self.retired
            || scope
                .get_current_context()
                .get_slot::<RetiredWrapperContext>()
                .is_some()
        {
            self.wrappers.remove(&id);
            self.retired_wrappers
                .insert(id, v8::Weak::new(scope, wrapper));
        } else {
            self.retired_wrappers.remove(&id);
            self.wrappers
                .insert(id, BridgeCachedWrapper::new(scope, wrapper));
        }
    }

    fn cache_live_collection_wrapper(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        descriptor: LiveCollectionKey,
        wrapper: v8::Local<'_, v8::Object>,
    ) {
        if self.retired
            || scope
                .get_current_context()
                .get_slot::<RetiredWrapperContext>()
                .is_some()
        {
            self.live_collection_wrappers.remove(&descriptor);
            self.retired_live_collection_wrappers
                .insert(descriptor, v8::Weak::new(scope, wrapper));
        } else {
            self.retired_live_collection_wrappers.remove(&descriptor);
            self.live_collection_wrappers
                .insert(descriptor, BridgeCachedWrapper::new(scope, wrapper));
        }
    }

    fn retire(&mut self, scope: &mut v8::PinScope<'_, '_>, retirement: WrapperCacheRetirement) {
        if matches!(retirement, WrapperCacheRetirement::All) {
            self.retired = true;
        }
        self.retired_wrappers
            .retain(|_, wrapper| !wrapper.is_empty());
        self.retired_live_collection_wrappers
            .retain(|_, wrapper| !wrapper.is_empty());
        // JS may retain a wrapper after its host or world closes. Preserve its
        // identity without letting a native cache root the retained realm.
        let keep = |entry: &BridgeCachedWrapper| match retirement {
            WrapperCacheRetirement::All => false,
            WrapperCacheRetirement::Realm(realm) => entry.creation_realm != realm,
        };
        let mut retired = Vec::new();
        self.wrappers.retain(|id, entry| {
            if keep(entry) {
                return true;
            }
            if let Some(wrapper) = entry.wrapper.to_local(scope) {
                retired.push((id, v8::Weak::new(scope, wrapper)));
            }
            false
        });
        self.retired_wrappers.extend(retired);
        let mut retired_collections = Vec::new();
        self.live_collection_wrappers.retain(|descriptor, entry| {
            if keep(entry) {
                return true;
            }
            if let Some(wrapper) = entry.wrapper.to_local(scope) {
                retired_collections.push((descriptor.clone(), v8::Weak::new(scope, wrapper)));
            }
            false
        });
        self.retired_live_collection_wrappers
            .extend(retired_collections);
    }
}

/// Reflector IDs and collection roots are dense, host-local IDs. An isolated
/// world therefore needs a separate partition for each native host it visits.
#[derive(Debug, Default)]
struct IsolatedWorldWrapperCaches {
    hosts: RefCell<HashMap<NativeDomHostId, Rc<RefCell<BridgeContextWrapperCache>>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct NativeDomHostId(NonZeroU64);

impl NativeDomHostId {
    pub(crate) fn get(self) -> u64 {
        self.0.get()
    }
}

impl Default for NativeDomHostId {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("wrapper cache host id overflow");
        Self(NonZeroU64::new(id).expect("wrapper cache host ids start at one"))
    }
}

#[derive(Debug)]
struct SharedWorldWrapperCache;

type HostIsolatedWorldWrapperCaches =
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
        (None, None) => {
            // Default-world related Pages share JS wrapper identity while each
            // native host owns its own reflector IDs and canonical cache.
            (left.get_slot::<SharedWorldWrapperCache>().is_some()
                && right.get_slot::<SharedWorldWrapperCache>().is_some())
                || match (
                    left.get_slot::<RefCell<BridgeContextWrapperCache>>(),
                    right.get_slot::<RefCell<BridgeContextWrapperCache>>(),
                ) {
                    (Some(left), Some(right)) => Rc::ptr_eq(&left, &right),
                    _ => false,
                }
        }
        _ => false,
    }
}

#[derive(Debug)]
struct RetiredWrapperContext;

#[derive(Debug)]
struct BridgeCachedWrapper {
    wrapper: crate::util::RealmObjectHandle,
    creation_realm: Option<NonZeroU64>,
}

impl BridgeCachedWrapper {
    fn new(scope: &mut v8::PinScope<'_, '_>, wrapper: v8::Local<'_, v8::Object>) -> Self {
        use crate::util::RealmObjectHandle;

        let context = wrapper
            .get_creation_context(scope)
            .unwrap_or_else(|| scope.get_current_context());
        // Teardown already retained the wrappers that existed at that point.
        // New wrappers should be reusable while JS holds them, without growing
        // the retired realm's root set on every lookup.
        let wrapper = if crate::util::page_context_is_detached_document(context) {
            RealmObjectHandle::weak(scope, wrapper)
        } else {
            RealmObjectHandle::Strong(v8::Global::new(scope, wrapper))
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
}

#[derive(Debug)]
struct BridgeContextWindowWrapper {
    wrapper: RefCell<crate::util::RealmObjectHandle>,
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
            wrapper: RefCell::new(crate::util::RealmObjectHandle::new(scope, wrapper)),
        }));
}

fn isolated_world_wrapper_caches(
    scope: &mut v8::PinScope<'_, '_>,
) -> Rc<IsolatedWorldWrapperCaches> {
    let context = scope.get_current_context();
    isolated_world_wrapper_caches_for_context(scope, context)
}

// Weak isolate-local membership lets concrete Window Contexts in the same
// native world share host partitions without rooting any Realm or host.
#[derive(Default)]
struct IsolatedWrapperWorldRegistry(
    RefCell<HashMap<IsolatedWindowWorldId, Weak<IsolatedWorldWrapperCaches>>>,
);

fn isolated_world_wrapper_caches_for_context(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
) -> Rc<IsolatedWorldWrapperCaches> {
    if let Some(caches) = context.get_slot::<IsolatedWorldWrapperCaches>() {
        return caches;
    }
    let caches =
        if let Some(world) = crate::native_bridge::isolated_window_world_for_context(context) {
            let registry =
                if let Some(registry) = scope.get_slot::<Rc<IsolatedWrapperWorldRegistry>>() {
                    registry.clone()
                } else {
                    let registry = Rc::new(IsolatedWrapperWorldRegistry::default());
                    scope.set_slot(registry.clone());
                    registry
                };
            let mut worlds = registry.0.borrow_mut();
            if let Some(caches) = worlds.get(&world).and_then(Weak::upgrade) {
                caches
            } else {
                worlds.retain(|_, caches| caches.strong_count() != 0);
                let caches = Rc::new(IsolatedWorldWrapperCaches::default());
                worlds.insert(world, Rc::downgrade(&caches));
                caches
            }
        } else {
            Rc::new(IsolatedWorldWrapperCaches::default())
        };
    let _ = context.set_slot(caches.clone());
    caches
}

#[cfg(test)]
pub(crate) struct BridgeContextWrapperCacheRetainForTest {
    cache: Rc<RefCell<BridgeContextWrapperCache>>,
}

#[cfg(test)]
impl BridgeContextWrapperCacheRetainForTest {
    pub(crate) fn wrapper_entry_count(&self) -> usize {
        self.cache.borrow().wrappers.len()
    }

    pub(crate) fn strong_wrapper_entry_count(&self) -> usize {
        self.cache
            .borrow()
            .wrappers
            .values()
            .filter(|entry| entry.wrapper.is_strong())
            .count()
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
        cache: scope
            .get_current_context()
            .get_slot::<RefCell<BridgeContextWrapperCache>>()
            .expect("default world has an installed wrapper cache"),
    }
}

pub(crate) fn clear_context_wrapper_cache_for_teardown(
    scope: &mut v8::PinScope<'_, '_>,
    include_shared_default_world: bool,
) {
    let context = scope.get_current_context();
    if let Some(host) = crate::util::context_host_ptr_from_context_slot(context)
        && let Some(realm_token) = context.get_slot::<RuntimeObservableContextToken>()
    {
        unsafe { &mut *host }.retire_beacon_timings_for_context(scope, *realm_token);
    }
    let _ = context.set_slot(Rc::new(RetiredWrapperContext));
    // Active frame realms are already rooted by the runtime. Install any
    // adoption edges while the retiring context is still in scope.
    if let Some(host) = crate::util::context_host_ptr_from_context_slot(context) {
        unsafe { &mut *host }
            .native_bridge_mut()
            .identity
            .retire_node_creation_realm(scope, host);
    }
    crate::network_host::retire_window_xhrs_in_current_context(scope);
    let _ = crate::context_bootstrap::retain_window_document_in_retired_realm(scope);
    crate::context_bootstrap::retire_idle_detectors_in_current_context(scope);
    if let Some(host_ptr) = crate::util::context_host_ptr_from_context_slot(context) {
        unsafe { &mut *host_ptr }.retire_web_audio_in_current_realm(scope);
    } else {
        crate::context_bootstrap::retire_offline_audio_contexts_in_current_realm(scope);
    }
    crate::util::detach_document_page_context(context);
    if let Some(host) = crate::util::context_host_ptr_from_context_slot(context) {
        let bridge = unsafe { &mut *host }.native_bridge_mut();
        bridge.abort.retire_context(scope, context);
        if include_shared_default_world {
            bridge.identity.retire_host_wrapper_caches(scope);
        }
    }
    let all_entries =
        include_shared_default_world || context.get_slot::<SharedWorldWrapperCache>().is_none();
    let realm = context
        .get_slot::<RuntimeObservableContextToken>()
        .as_deref()
        .and_then(|token| NonZeroU64::new(token.as_u64()));
    if let Some(cache) = context.get_slot::<RefCell<BridgeContextWrapperCache>>() {
        cache.borrow_mut().retire(
            scope,
            if all_entries {
                WrapperCacheRetirement::All
            } else {
                WrapperCacheRetirement::Realm(realm)
            },
        );
        crate::util::retain_context_v8_handle_state_for_safe_release(context, cache);
    }
    if let Some(caches) = context.get_slot::<IsolatedWorldWrapperCaches>() {
        for cache in caches.hosts.borrow().values() {
            cache
                .borrow_mut()
                .retire(scope, WrapperCacheRetirement::Realm(realm));
        }
        crate::util::retain_context_v8_handle_state_for_safe_release(context, caches);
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
    cache_host_id: NativeDomHostId,
    reflector_handles: IndexSet<BridgeHandle>,
    node_ownership: HashMap<DomHandle, Rc<node_ownership::NodeOwnership>>,
    node_creation_realms: Option<Box<node_creation::NodeCreationRealms>>,
    node_owner_realm: Option<v8::Weak<v8::Context>>,
    live_collections: LiveCollectionStore,
    static_handle_collections: Rc<RefCell<StaticHandleCollectionStore>>,
    default_world_wrapper_cache: Rc<RefCell<BridgeContextWrapperCache>>,
    // Reflector IDs belong to this bridge. The same isolated world may span
    // several Hosts, but only its Contexts in this Host share this cache.
    // Context slots own the caches; this optional index never roots a Realm.
    isolated_world_wrapper_caches: Option<Box<HostIsolatedWorldWrapperCaches>>,
    isolated_wrapper_worlds: RefCell<Vec<Weak<IsolatedWorldWrapperCaches>>>,
    retired: Cell<bool>,
}

impl BridgeIdentityStore {
    pub(super) fn native_host_id(&self) -> NativeDomHostId {
        self.cache_host_id
    }

    fn current_wrapper_cache(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Rc<RefCell<BridgeContextWrapperCache>> {
        let context = scope.get_current_context();
        if crate::native_bridge::isolated_window_world_for_context(context).is_none()
            && context.get_slot::<SharedWorldWrapperCache>().is_some()
        {
            // Reflector IDs are local to this native host. A cross-Page call
            // in the same default world must use this store's canonical cache,
            // not the calling Page's cache with potentially colliding IDs.
            self.default_world_wrapper_cache.clone()
        } else {
            let caches = isolated_world_wrapper_caches(scope);
            self.isolated_wrapper_cache(&caches)
        }
    }

    fn isolated_wrapper_cache(
        &self,
        world: &Rc<IsolatedWorldWrapperCaches>,
    ) -> Rc<RefCell<BridgeContextWrapperCache>> {
        let mut hosts = world.hosts.borrow_mut();
        if let Some(cache) = hosts.get(&self.cache_host_id) {
            return cache.clone();
        }
        // Prune closed, unreachable hosts when visiting a new host, rather
        // than scanning every partition on each DOM property access.
        hosts.retain(|_, cache| {
            let mut cache = cache.borrow_mut();
            if !cache.retired {
                return true;
            }
            cache.retired_wrappers.retain(|_, entry| !entry.is_empty());
            cache
                .retired_live_collection_wrappers
                .retain(|_, entry| !entry.is_empty());
            !cache.retired_wrappers.is_empty() || !cache.retired_live_collection_wrappers.is_empty()
        });
        let cache = Rc::new(RefCell::new(BridgeContextWrapperCache {
            retired: self.retired.get(),
            ..Default::default()
        }));
        hosts.insert(self.cache_host_id, cache.clone());
        let mut registered = self.isolated_wrapper_worlds.borrow_mut();
        let weak_world = Rc::downgrade(world);
        registered.retain(|entry| entry.strong_count() != 0 && !entry.ptr_eq(&weak_world));
        registered.push(weak_world);
        cache
    }

    fn retire_host_wrapper_caches(&self, scope: &mut v8::PinScope<'_, '_>) {
        self.retired.set(true);
        self.default_world_wrapper_cache
            .borrow_mut()
            .retire(scope, WrapperCacheRetirement::All);
        // Foreign isolated worlds own these partitions. Keep only weak Rust
        // references here, so neither the host nor the world roots the other.
        self.isolated_wrapper_worlds.borrow_mut().retain(|world| {
            if let Some(world) = world.upgrade() {
                if let Some(cache) = world.hosts.borrow().get(&self.cache_host_id) {
                    cache
                        .borrow_mut()
                        .retire(scope, WrapperCacheRetirement::All);
                }
                true
            } else {
                false
            }
        });
    }

    pub(super) fn install_default_world_wrapper_cache(&self, context: v8::Local<'_, v8::Context>) {
        let _ = context.set_slot(self.default_world_wrapper_cache.clone());
        let _ = context.set_slot(Rc::new(SharedWorldWrapperCache));
    }

    pub(super) fn install_isolated_world_wrapper_cache(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        context: v8::Local<'_, v8::Context>,
    ) {
        let world = crate::native_bridge::isolated_window_world_for_context(context)
            .expect("isolated wrapper cache requires an installed world definition");
        self.prune_collected_isolated_world_wrapper_caches();
        let partitions = isolated_world_wrapper_caches_for_context(scope, context);
        let cache = self.isolated_wrapper_cache(&partitions);
        self.isolated_world_wrapper_caches
            .get_or_insert_with(Default::default)
            .insert(world, Rc::downgrade(&cache));
        let _ = context.set_slot(cache);
        // Retirement releases only roots created in this concrete Realm.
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
        let (index, inserted) = self.reflector_handles.insert_full(handle.clone());
        (ReflectorId::from_index(index), inserted)
    }

    pub(super) fn existing_reflector_id(&self, handle: &BridgeHandle) -> Option<ReflectorId> {
        self.reflector_handles
            .get_index_of(handle)
            .map(ReflectorId::from_index)
    }

    pub(super) fn bridge_handle(&self, reflector_id: ReflectorId) -> Option<BridgeHandle> {
        self.reflector_handles
            .get_index(reflector_id.index()?)
            .cloned()
    }

    pub(super) fn cached_wrapper<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        reflector_id: ReflectorId,
    ) -> Option<v8::Local<'s, v8::Object>> {
        if matches!(self.bridge_handle(reflector_id), Some(BridgeHandle::Window)) {
            return context_window_wrapper(scope);
        }
        self.current_wrapper_cache(scope)
            .borrow()
            .wrapper(scope, reflector_id)
    }

    /// Take local handles so callers can enter each Realm without holding a cache borrow.
    pub(super) fn cached_node_wrappers_in_worlds<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        reflector_id: ReflectorId,
    ) -> Vec<v8::Local<'s, v8::Object>> {
        let isolated_caches = self
            .isolated_world_wrapper_caches
            .iter()
            .flat_map(|caches| caches.values())
            .filter_map(Weak::upgrade);
        std::iter::once(self.default_world_wrapper_cache.clone())
            .chain(isolated_caches)
            .filter_map(|cache| {
                cache
                    .borrow()
                    .wrappers
                    .get(&reflector_id)
                    .and_then(|entry| entry.wrapper.to_local(scope))
            })
            .collect()
    }

    pub(super) fn cache_wrapper(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        reflector_id: ReflectorId,
        wrapper: v8::Local<'_, v8::Object>,
    ) {
        if matches!(self.bridge_handle(reflector_id), Some(BridgeHandle::Window)) {
            set_context_window_wrapper(scope, wrapper);
            return;
        }
        self.current_wrapper_cache(scope)
            .borrow_mut()
            .cache_wrapper(scope, reflector_id, wrapper);
    }

    pub(super) fn register_live_collection(&mut self, descriptor: LiveCollectionDescriptor) -> u32 {
        self.live_collections.register(descriptor)
    }

    pub(super) fn live_collection_descriptor(
        &self,
        collection_id: u32,
    ) -> Option<&Rc<LiveCollectionDescriptor>> {
        self.live_collections.descriptor(collection_id)
    }

    pub(super) fn cached_live_collection_wrapper<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        collection_id: u32,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let key = LiveCollectionKey(self.live_collection_descriptor(collection_id)?.clone());
        let cache = self.current_wrapper_cache(scope);
        let cache = cache.borrow();
        cache
            .live_collection_wrappers
            .get(&key)
            .and_then(|entry| entry.wrapper.to_local(scope))
            .or_else(|| {
                cache
                    .retired_live_collection_wrappers
                    .get(&key)
                    .and_then(|wrapper| wrapper.to_local(scope))
            })
    }

    pub(super) fn cache_live_collection_wrapper(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        collection_id: u32,
        wrapper: v8::Local<'_, v8::Object>,
    ) {
        let descriptor = self
            .live_collection_descriptor(collection_id)
            .expect("registered live collection");
        self.current_wrapper_cache(scope)
            .borrow_mut()
            .cache_live_collection_wrapper(scope, LiveCollectionKey(descriptor.clone()), wrapper);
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
        cache.live_collection_wrappers.retain(|_, entry| {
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

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, mem::size_of, rc::Rc};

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
        assert_eq!(store.register(group(1, "pair")), first);
        assert_eq!(store.descriptors.len(), 3);
        assert_eq!(
            store.descriptor(first).map(Rc::as_ref),
            Some(&group(1, "pair"))
        );
        assert!(store.descriptor(0).is_none());
        assert!(store.descriptor(4).is_none());

        let mut other = LiveCollectionStore::default();
        let other_id = other.register(group(1, "pair"));
        assert_eq!(first, other_id);
        let key = |store: &LiveCollectionStore| {
            super::LiveCollectionKey(store.descriptor(first).unwrap().clone())
        };
        assert_eq!(key(&store), key(&store));
        assert_ne!(key(&store), key(&other));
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
            let id = store
                .borrow_mut()
                .register([super::DomHandle::new(0), super::DomHandle::new(1)].into());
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
