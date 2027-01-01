//! Web-visible observer state and callback bindings.

use moli_webapi::intersection_observer_entry::IntersectionObserverEntryDeclaration;
pub(crate) use moli_webapi::intersection_observer_entry::intersection_observer_entry_constructor_callback;
use moli_webapi::intersection_observer_entry::options::IntersectionObserverInitMembers;
use moli_webapi::mutation_record::{MutationObserverInit, MutationObserverOptions};

mod callback;
mod child_list;
mod dom_access;
mod intersection;
mod mutation_record;
mod schedule;

pub(crate) use dom_access::{
    deliver_realtime_intersection_observer, has_active_realtime_intersection_observers,
    next_realtime_intersection_deadline, realtime_intersection_observer_ids,
    sample_realtime_intersections,
};

pub(crate) use mutation_record::install_template_bindings as install_mutation_record_template_bindings;

pub(crate) use dom_access::{
    ObserverStoreAccessToken, flush_slotchange_microtask, observes_attribute_old_value,
    queue_intersection_checks, queue_mutation_records, retire_context_token,
    retire_execution_context_owner, sync_observed_documents_after_adoption, with_child_list_scope,
};
pub(crate) use dom_access::{
    activate_resize_observer, begin_realtime_resize_observer_sampling, deactivate_resize_observer,
    did_publish_realtime_resize_observer_layout, discard_realtime_resize_observer_document_boxes,
    discard_realtime_resize_observer_tree_boxes, ensure_realtime_resize_observer_controller,
    has_active_realtime_resize_observers, has_pending_realtime_resize_observers,
    prune_realtime_resize_observers, realtime_resize_observer_box_was_removed,
    rebind_resize_observer_document, register_realtime_resize_observer,
    request_realtime_resize_observer_checks, request_realtime_resize_observer_document,
    resize_observer_sampling_sources, retire_realtime_resize_observer_controller,
    retire_resize_observer_document, take_realtime_resize_observers,
};

use crate::web_api_interfaces;
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    mem,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::css_style::CssomStyleAttribute;
use crate::dom::native::{
    DomHost, DomMutationEffects, DomMutationRecord, DomMutationRecordKind, NativeNodeId,
};
use crate::webidl;
use indexmap::IndexSet;
use moli_css_parse::ObserverMargin;
use moli_webapi_declare::WebApiFunctionTemplate;

use super::{
    context_bootstrap::{build_dom_rect_object, throw_dom_exception_value},
    native_bridge::document::detached_native_handle_for_runtime,
    native_bridge::{PageScriptHost, callback_value_dom_handle, wrapped_handle_value},
    native_bridge::{
        compute_mock_intersection_client_rect, compute_mock_intersection_scrollport_client_rect,
    },
    util::{
        callback_data_index_value, callback_data_item, context_host_ptr_from_global_bridge,
        get_private_value, serialize_v8_array, serialize_v8_iter_array, set_private_value,
        throw_range_error, throw_type_error, v8_string,
    },
    webidl_callback_execution::PreparedWebIdlCallbackExecution,
};

const MUTATION_OBSERVER_ID_SLOT: &str = "__lmMutationObserverId";
const INTERSECTION_OBSERVER_ID_SLOT: &str = "__lmIntersectionObserverId";
const INTERSECTION_OBSERVER_ROOT_SLOT: &str = "__lmIntersectionObserverRoot";
const INTERSECTION_OBSERVER_ROOT_MARGIN_SLOT: &str = "__lmIntersectionObserverRootMargin";
const INTERSECTION_OBSERVER_SCROLL_MARGIN_SLOT: &str = "__lmIntersectionObserverScrollMargin";
const INTERSECTION_OBSERVER_THRESHOLDS_SLOT: &str = "__lmIntersectionObserverThresholds";
const INTERSECTION_OBSERVER_DELAY_SLOT: &str = "__lmIntersectionObserverDelay";
const INTERSECTION_OBSERVER_TRACK_VISIBILITY_SLOT: &str = "__lmIntersectionObserverTrackVisibility";
const ROOTLESS_IO_CONTENT_FLOW_STEP_PX: f64 = 80.0;
const ROOTLESS_IO_FLOW_COUNT_LIMIT: usize = 4096;
const ROOTLESS_IO_SUBTREE_SCAN_LIMIT: usize = 256;
#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::IntersectionObserver, enumerable, signature)]
struct IntersectionObserverPrototypeAccessorsDeclaration {
    #[webapi(accessor_property, resolved_getter = intersection_observer_attribute_getter_callback, data = callback_data_index_value(scope, 0))]
    root: (),
    #[webapi(accessor_property, resolved_getter = intersection_observer_attribute_getter_callback, data = callback_data_index_value(scope, 1))]
    root_margin: (),
    #[webapi(accessor_property, resolved_getter = intersection_observer_attribute_getter_callback, data = callback_data_index_value(scope, 2))]
    scroll_margin: (),
    #[webapi(accessor_property, resolved_getter = intersection_observer_attribute_getter_callback, data = callback_data_index_value(scope, 3))]
    thresholds: (),
    #[webapi(accessor_property, resolved_getter = intersection_observer_attribute_getter_callback, data = callback_data_index_value(scope, 4))]
    delay: (),
    #[webapi(accessor_property, resolved_getter = intersection_observer_attribute_getter_callback, data = callback_data_index_value(scope, 5))]
    track_visibility: (),
}

#[derive(Default)]
pub(super) struct ObserverStore {
    next_mutation_observer_id: u32,
    mutation_observers: HashMap<u32, MutationObserverState>,
    mutation_delivery_scheduled: bool,
    observed_child_list: bool,
    child_list_scopes: Vec<child_list::ChildListScope>,
    next_intersection_observer_id: u32,
    intersection_observers: HashMap<u32, IntersectionObserverState>,
    intersection_check_scheduled: bool,
    intersection_delivery_scheduled: bool,
    // Geometry facts are derived from the current DOM and shared by every
    // observation in one mutation generation. `queue_mutation_records` owns
    // invalidation, matching the observer controller's update lifecycle.
    rootless_geometry_cache: RootlessIntersectionGeometryCache,
}

#[derive(Clone, Copy, Default)]
struct RootlessInlineStyleFacts {
    overflow_clips: bool,
    has_vertical_geometry_hint: bool,
}

impl RootlessInlineStyleFacts {
    fn from_block(block: &moli_css_parse::CssDeclarationBlock) -> Self {
        use style::properties::{
            LonghandId as Id, PropertyDeclaration as Decl, PropertyDeclarationId::Longhand,
        };
        use style::values::specified::OverflowValue;

        block.with_declarations(|block| {
            let mut facts = Self::default();
            // Shorthands have already expanded and declaration priority has
            // been applied. Only the winning value on each axis can clip.
            for declaration in block.declarations() {
                if let Decl::OverflowX(value) | Decl::OverflowY(value) = declaration {
                    facts.overflow_clips |= *value != OverflowValue::Visible;
                }
                facts.has_vertical_geometry_hint |= matches!(
                    declaration.id(),
                    Longhand(
                        Id::Position
                            | Id::Top
                            | Id::Bottom
                            | Id::InsetBlockStart
                            | Id::InsetBlockEnd
                            | Id::MarginTop
                            | Id::MarginBottom
                            | Id::MarginBlockStart
                            | Id::MarginBlockEnd
                            | Id::Height
                            | Id::MinHeight
                            | Id::MaxHeight
                            | Id::Transform
                            | Id::Translate
                    )
                );
            }
            facts
        })
    }
}

struct CachedRootlessInlineStyleFacts {
    // CSSOM edits copy a shared attribute before modifying it.
    source: Arc<CssomStyleAttribute>,
    facts: RootlessInlineStyleFacts,
}

#[derive(Default)]
struct RootlessIntersectionGeometryCache {
    inline_style_facts: HashMap<NativeNodeId, CachedRootlessInlineStyleFacts>,
    subtree_has_flow_content: HashMap<NativeNodeId, bool>,
    preceding_flow_counts: HashMap<NativeNodeId, usize>,
    prefix_cursors: HashMap<NativeNodeId, (Option<NativeNodeId>, usize)>,
    #[cfg(test)]
    inline_style_read_count: usize,
}

impl RootlessIntersectionGeometryCache {
    fn clear(&mut self) {
        self.inline_style_facts.clear();
        self.subtree_has_flow_content.clear();
        self.preceding_flow_counts.clear();
        self.prefix_cursors.clear();
    }

    fn inline_style_facts(
        &mut self,
        dom_host: &DomHost,
        handle: NativeNodeId,
    ) -> RootlessInlineStyleFacts {
        let Some(source) = dom_host
            .node(handle)
            .and_then(|node| node.as_element())
            .and_then(|element| element.find_attribute("style"))
            .and_then(|attribute| attribute.shared_style_value())
        else {
            self.inline_style_facts.remove(&handle);
            return RootlessInlineStyleFacts::default();
        };
        if let Some(cached) = self.inline_style_facts.get(&handle)
            && Arc::ptr_eq(&cached.source, &source)
        {
            return cached.facts;
        }

        let facts = source.with_detached_declarations(RootlessInlineStyleFacts::from_block);
        #[cfg(test)]
        {
            self.inline_style_read_count += 1;
        }
        self.inline_style_facts
            .insert(handle, CachedRootlessInlineStyleFacts { source, facts });
        facts
    }
}

struct MutationObserverState {
    // Oilpan targets own their registration. Only hosts without a live
    // graph need a fallback root. The pending set also owns an observer
    // until it is copied into the delivery snapshot.
    registration_root: Option<v8::Global<v8::Object>>,
    pending_root: Option<v8::Global<v8::Object>>,
    callback: callback::ObserverCallback,
    registrations: Vec<MutationObserverRegistration>,
    queued_records: Vec<QueuedMutationRecord>,
    pending: bool,
}

#[derive(Clone)]
struct MutationObserverRegistration {
    target: NativeNodeId,
    traced: bool,
    options: MutationObserverOptions,
    // One subtree registration may follow several removed roots until
    // its observer's next turn. Empty sets have no heap allocation.
    transient_roots: HashSet<NativeNodeId>,
}

#[derive(Clone)]
struct QueuedMutationRecord {
    target: NativeNodeId,
    kind: QueuedMutationRecordKind,
}

#[derive(Clone, Copy)]
struct ObserverMutationPlan {
    queue_mutation_delivery: bool,
    intersection: IntersectionMutationPlan,
}

#[derive(Clone, Copy)]
enum IntersectionMutationPlan {
    None,
    CheckNow,
    ScheduleCheck,
}

#[derive(Clone)]
enum QueuedMutationRecordKind {
    Attributes {
        attribute_name: String,
        attribute_namespace: Option<String>,
        old_value: Option<String>,
    },
    CharacterData {
        old_value: Option<String>,
    },
    ChildList {
        added_nodes: Arc<[NativeNodeId]>,
        removed_nodes: Arc<[NativeNodeId]>,
        previous_sibling: Option<NativeNodeId>,
        next_sibling: Option<NativeNodeId>,
    },
}

struct IntersectionObserverState {
    // The observer's private slots trace its callback and explicit root.
    // Native scheduling needs a strong handle only while there is work.
    active: Option<v8::Global<v8::Object>>,
    callback: callback::ObserverCallback,
    // Preserve observation order; duplicate observe() leaves the position unchanged.
    observed_targets: IndexSet<NativeNodeId>,
    queued_entries: Vec<QueuedIntersectionEntry>,
    last_reported_entries: HashMap<NativeNodeId, LastReportedIntersection>,
    options: IntersectionObserverOptions,
    realtime_timing: Option<Box<intersection::RealtimeIntersectionTiming>>,
}

impl IntersectionObserverState {
    fn release_if_idle(&mut self) {
        if self.observed_targets.is_empty() && self.queued_entries.is_empty() {
            self.active = None;
        }
    }

    fn take_entries(&mut self) -> Vec<QueuedIntersectionEntry> {
        let entries = mem::take(&mut self.queued_entries);
        self.release_if_idle();
        entries
    }
}

#[derive(Clone)]
pub(super) struct IntersectionObserverOptions {
    root: Option<NativeNodeId>,
    root_margin: ObserverMargin,
    scroll_margin: ObserverMargin,
    thresholds: Vec<f64>,
    delay: i32,
    track_visibility: bool,
}

#[derive(Clone, Copy)]
struct QueuedIntersectionEntry {
    target: NativeNodeId,
    metrics: IntersectionEntryMetrics,
    time: f64,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "IntersectionObserver")]
struct IntersectionObserverConstructorArgs<'s> {
    #[webidl(
        required,
        converter = "callback_function",
        missing_message = "Failed to construct 'IntersectionObserver': parameter 1 is not a function."
    )]
    callback: webidl::WebIdlCallbackFunction,
    #[webidl(index = 1, converter = "raw")]
    options: Option<v8::Local<'s, v8::Value>>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "MutationObserver")]
struct MutationObserverConstructorArgs {
    #[webidl(
        required,
        converter = "callback_function",
        missing_message = "Failed to construct 'MutationObserver': parameter 1 is not a function."
    )]
    callback: webidl::WebIdlCallbackFunction,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "MutationObserver.observe")]
struct MutationObserverObserveArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::Node)]
    target: v8::Local<'s, v8::Object>,
    #[webidl(dictionary, default = MutationObserverInit::default())]
    options: MutationObserverInit,
}

impl Default for IntersectionObserverOptions {
    fn default() -> Self {
        Self {
            root: None,
            root_margin: ObserverMargin::default(),
            scroll_margin: ObserverMargin::default(),
            thresholds: vec![0.0],
            delay: 0,
            track_visibility: false,
        }
    }
}

pub(crate) fn install_intersection_observer_template_accessors<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    // Keep both observer objects and delivered entry objects shaped like the
    // WebIDL surface: sites feature-detect with `"intersectionRatio" in
    // IntersectionObserverEntry.prototype`, while the actual values live on
    // each immutable entry instance.
    let prototype = template.prototype_template(scope);
    match interface_name {
        "IntersectionObserver" => {
            IntersectionObserverPrototypeAccessorsDeclaration::initialize_prototype_template(
                scope, prototype,
            );
        }
        "IntersectionObserverEntry" => {
            moli_webapi::intersection_observer_entry::install(scope, template);
        }
        _ => {}
    }
}

impl ObserverStore {
    pub(crate) fn extend_detached_node_roots(
        &self,
        roots: &mut std::collections::HashSet<NativeNodeId>,
    ) {
        for observer in self.mutation_observers.values() {
            for registration in &observer.registrations {
                if !registration.traced {
                    roots.insert(registration.target);
                }
                roots.extend(registration.transient_roots.iter().copied());
            }
            for record in &observer.queued_records {
                roots.insert(record.target);
                if let QueuedMutationRecordKind::ChildList {
                    added_nodes,
                    removed_nodes,
                    previous_sibling,
                    next_sibling,
                } = &record.kind
                {
                    roots.extend(added_nodes.iter().chain(removed_nodes.iter()).copied());
                    roots.extend(*previous_sibling);
                    roots.extend(*next_sibling);
                }
            }
        }
        for scope in &self.child_list_scopes {
            scope.extend_detached_node_roots(roots);
        }
        for observer in self.intersection_observers.values() {
            if observer.active.is_none() {
                continue;
            }
            roots.extend(observer.options.root);
            roots.extend(observer.observed_targets.iter().copied());
            roots.extend(observer.queued_entries.iter().map(|entry| entry.target));
        }
    }

    fn init_mutation_observer(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        observer: v8::Local<'_, v8::Object>,
        callback: callback::ObserverCallback,
    ) {
        // Sweep cleared handles before growing the table. This is
        // amortized over all creations, never a scan per observation.
        if self.mutation_observers.len() == self.mutation_observers.capacity() {
            self.mutation_observers
                .retain(|_, state| !state.callback.is_dead());
        }
        let id = self.alloc_mutation_observer_id();
        self.mutation_observers.insert(
            id,
            MutationObserverState {
                registration_root: None,
                pending_root: None,
                callback,
                registrations: Vec::new(),
                queued_records: Vec::new(),
                pending: false,
            },
        );
        set_private_value(
            scope,
            observer,
            MUTATION_OBSERVER_ID_SLOT,
            v8::Number::new(scope, id as f64).into(),
        );
    }

    /// Drop weak references to retired targets. Report a registration
    /// change so the caller only refreshes mutation recording when needed.
    pub(crate) fn prune_observations(
        &mut self,
        dead: &moli_dom::native::oilpan::RetiredNodes,
    ) -> bool {
        self.intersection_observers
            .retain(|_, state| !state.callback.is_dead());
        let mut changed = false;
        self.mutation_observers.retain(|_, state| {
            let count = state.registrations.len();
            if state.callback.is_dead() {
                changed |= count != 0;
                return false;
            }
            state
                .registrations
                .retain(|item| !dead.contains(item.target));
            if count != state.registrations.len() {
                changed = true;
                if state.registrations.iter().all(|item| item.traced) {
                    state.registration_root = None;
                }
            }
            true
        });
        changed
    }

    fn retain_pending_observers(&mut self, scope: &mut v8::PinScope<'_, '_>) {
        for state in self.mutation_observers.values_mut() {
            if state.pending
                && state.pending_root.is_none()
                && let Some(observer) = state.callback.owner(scope)
            {
                state.pending_root = Some(v8::Global::new(scope, observer));
            }
        }
    }

    pub(super) fn observe_mutation_target(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        id: u32,
        target: NativeNodeId,
        options: MutationObserverOptions,
        traced: bool,
    ) -> bool {
        let Some(state) = self.mutation_observers.get_mut(&id) else {
            return false;
        };
        if let Some(existing) = state
            .registrations
            .iter_mut()
            .find(|registration| registration.target == target)
        {
            existing.transient_roots = HashSet::new();
            existing.options = options;
        } else {
            if !traced && state.registration_root.is_none() {
                let Some(owner) = state.callback.owner(scope) else {
                    return false;
                };
                state.registration_root = Some(v8::Global::new(scope, owner));
            }
            state.registrations.push(MutationObserverRegistration {
                target,
                traced,
                options,
                transient_roots: HashSet::new(),
            });
        }
        true
    }

    pub(crate) fn has_active_mutation_observation(&self) -> bool {
        // A reentrant disconnect clears registrations and previously queued
        // records, but an open accumulator keeps its original recipients.
        self.child_list_scopes
            .iter()
            .any(child_list::ChildListScope::has_recipients)
            || self
                .mutation_observers
                .values()
                .any(|state| !state.registrations.is_empty())
    }

    fn observes_attribute_old_value(
        &self,
        dom_host: &DomHost,
        target: NativeNodeId,
        name: &str,
    ) -> bool {
        self.mutation_observers.values().any(|state| {
            state.registrations.iter().any(|registration| {
                registration.options.attribute_old_value
                    && registration.matches_attribute(None, name)
                    && registration.matches_target(dom_host, target)
            })
        })
    }

    pub(crate) fn has_scheduled_mutation_delivery(&self) -> bool {
        self.mutation_delivery_scheduled
    }

    pub(super) fn disconnect_mutation_observer(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        observer: v8::Local<'_, v8::Object>,
    ) -> Vec<(NativeNodeId, u32)> {
        let Some(id) = mutation_observer_id_from_object(scope, observer) else {
            return Vec::new();
        };
        let Some(state) = self.mutation_observers.get_mut(&id) else {
            return Vec::new();
        };

        state.queued_records.clear();
        state.registration_root = None;
        state
            .registrations
            .drain(..)
            .filter(|r| r.traced)
            .map(|r| (r.target, id))
            .collect()
    }

    fn take_mutation_records(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        observer: v8::Local<'_, v8::Object>,
    ) -> Option<Vec<QueuedMutationRecord>> {
        let id = mutation_observer_id_from_object(scope, observer)?;
        Some(
            self.mutation_observers
                .get_mut(&id)
                .map(|state| mem::take(&mut state.queued_records))
                .unwrap_or_default(),
        )
    }

    fn queue_mutation_records(
        &mut self,
        dom_host: &DomHost,
        effects: &DomMutationEffects,
    ) -> ObserverMutationPlan {
        if effects.did_change() {
            self.rootless_geometry_cache.clear();
        }
        let records = effects.observer_records().records();
        let mut queued_any = false;
        for record in records {
            // The committed source record carries the old parent even
            // after a move. Preserve its subtree registrations before
            // processing any insertion-time mutations or publishing a
            // destination batch. Attributes-only observers also need a
            // delivery checkpoint to retire these transient registrations.
            if let DomMutationRecordKind::ChildList(change) = record.kind()
                && !change.removed_nodes().is_empty()
            {
                for state in self.mutation_observers.values_mut() {
                    for registration in &mut state.registrations {
                        if registration.options.subtree
                            && registration.matches_target(dom_host, record.target())
                        {
                            registration
                                .transient_roots
                                .extend(change.removed_nodes().iter().copied());
                            state.pending = true;
                            queued_any = true;
                        }
                    }
                }
            }
            if !self.child_list_scopes.is_empty()
                && let Some(queued) = self.accumulate_child_list(record)
            {
                queued_any |= queued;
                continue;
            }
            for state in self.mutation_observers.values_mut() {
                if let Some(queued) = state.matching_record(dom_host, record) {
                    state.enqueue_record(queued);
                    queued_any = true;
                }
            }
        }
        // IntersectionObserver delivery used to piggyback on `!records.is_empty()`
        // as a "DOM was mutated" signal, because the pre-mutation_records_enabled
        // pipeline always pushed a record for every mutation. Now that records
        // are suppressed when no MutationObserver is registered, that proxy is
        // wrong: an IO-only page would never see threshold deliveries.
        //
        // Most mutations only need one browser-style async intersection update
        // before the JS turn ends. Keep synchronous checks for mutations that
        // connect/disconnect an observed target subtree so remove/reinsert pairs
        // still report exit/reentry transitions within the same turn, but avoid
        // re-reading every observed target for each unrelated attribute/text
        // mutation.
        let intersection = if !self.intersection_observers.is_empty() {
            if self.intersection_mutation_needs_sync(dom_host, effects) {
                IntersectionMutationPlan::CheckNow
            } else {
                IntersectionMutationPlan::ScheduleCheck
            }
        } else {
            IntersectionMutationPlan::None
        };
        ObserverMutationPlan {
            queue_mutation_delivery: queued_any,
            intersection,
        }
    }

    fn intersection_mutation_needs_sync(
        &self,
        dom_host: &DomHost,
        effects: &DomMutationEffects,
    ) -> bool {
        if self.intersection_observers.is_empty() {
            return false;
        }
        effects
            .tree()
            .disconnected_roots()
            .iter()
            .any(|removed_root| {
                self.intersection_observers.values().any(|state| {
                    state
                        .observed_targets
                        .iter()
                        .any(|target| is_ancestor_or_self(dom_host, *removed_root, *target))
                })
            })
            || effects
                .tree()
                .connected_roots()
                .iter()
                .any(|connected_root| {
                    self.intersection_observers.values().any(|state| {
                        state
                            .observed_targets
                            .iter()
                            .any(|target| is_ancestor_or_self(dom_host, *connected_root, *target))
                    })
                })
    }

    fn init_intersection_observer(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        observer: v8::Local<'_, v8::Object>,
        callback: callback::ObserverCallback,
        options: IntersectionObserverOptions,
    ) {
        let id = self.alloc_intersection_observer_id();
        if self.intersection_observers.len() == self.intersection_observers.capacity() {
            self.intersection_observers
                .retain(|_, state| !state.callback.is_dead());
        }
        self.intersection_observers.insert(
            id,
            IntersectionObserverState {
                active: None,
                callback,
                observed_targets: IndexSet::new(),
                queued_entries: Vec::new(),
                last_reported_entries: HashMap::new(),
                options,
                realtime_timing: None,
            },
        );
        set_private_value(
            scope,
            observer,
            INTERSECTION_OBSERVER_ID_SLOT,
            v8::Number::new(scope, id as f64).into(),
        );
    }

    pub(super) fn intersection_observe_target(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        observer: v8::Local<'_, v8::Object>,
        target: NativeNodeId,
    ) -> Option<IntersectionObserverOptions> {
        let id = intersection_observer_id_from_object(scope, observer)?;
        let state = self.intersection_observers.get_mut(&id)?;
        if !state.observed_targets.insert(target) {
            return None;
        }
        state
            .active
            .get_or_insert_with(|| v8::Global::new(scope, observer));
        Some(state.options.clone())
    }

    pub(super) fn intersection_unobserve_target(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        observer: v8::Local<'_, v8::Object>,
        target: NativeNodeId,
    ) -> bool {
        let Some(id) = intersection_observer_id_from_object(scope, observer) else {
            return false;
        };
        let Some(state) = self.intersection_observers.get_mut(&id) else {
            return false;
        };
        state.observed_targets.shift_remove(&target);
        state.release_if_idle();
        // Removing a registration does not consume records already sampled.
        // They remain available to takeRecords() or the queued notification.
        state.last_reported_entries.remove(&target);
        let Some(timing) = &mut state.realtime_timing else {
            return false;
        };
        let canceled = timing.remove(target);
        if timing.is_empty() {
            state.realtime_timing = None;
        }
        canceled
    }

    pub(super) fn disconnect_intersection_observer(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        observer: v8::Local<'_, v8::Object>,
    ) -> bool {
        let Some(id) = intersection_observer_id_from_object(scope, observer) else {
            return false;
        };
        let Some(state) = self.intersection_observers.get_mut(&id) else {
            return false;
        };
        state.observed_targets.clear();
        state.release_if_idle();
        state.last_reported_entries.clear();
        state
            .realtime_timing
            .take()
            .is_some_and(|timing| timing.next_deadline().is_some())
    }

    fn take_intersection_records(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        observer: v8::Local<'_, v8::Object>,
    ) -> Option<(Vec<QueuedIntersectionEntry>, IntersectionObserverOptions)> {
        let id = intersection_observer_id_from_object(scope, observer)?;
        self.intersection_observers
            .get_mut(&id)
            .map(|state| (state.take_entries(), state.options.clone()))
    }

    fn alloc_mutation_observer_id(&mut self) -> u32 {
        self.next_mutation_observer_id = self
            .next_mutation_observer_id
            .checked_add(1)
            .expect("MutationObserver id space exhausted");
        self.next_mutation_observer_id
    }

    fn alloc_intersection_observer_id(&mut self) -> u32 {
        self.next_intersection_observer_id = self
            .next_intersection_observer_id
            .checked_add(1)
            .expect("IntersectionObserver id space exhausted");
        self.next_intersection_observer_id
    }

    // Snapshot the observer list, leaving every observer's records and
    // registrations in the store until its turn. Earlier callbacks can
    // enqueue more records, takeRecords() or disconnect a later observer.
    fn pending_mutation_observers<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Vec<(u32, v8::Local<'s, v8::Object>)> {
        let mut pending = Vec::new();
        for (&id, state) in &mut self.mutation_observers {
            if mem::take(&mut state.pending) {
                if let Some(observer) = state.callback.owner(scope) {
                    pending.push((id, observer));
                }
                state.pending_root = None;
            }
        }
        pending.sort_unstable_by_key(|&(id, _)| id);
        pending
    }

    fn take_mutation_delivery<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        host_ptr: *mut PageScriptHost,
        id: u32,
        observer: v8::Local<'s, v8::Object>,
    ) -> Option<MutationObserverDelivery<'s>> {
        let state = self.mutation_observers.get_mut(&id)?;
        // A callback may have discarded the store or replaced the context.
        if !observer.strict_equals(state.callback.owner(scope)?.into()) {
            return None;
        }
        // takeRecords() drains records but cannot shorten this interval.
        // Earlier callbacks can still mutate one of these detached subtrees.
        for registration in &mut state.registrations {
            if !registration.transient_roots.is_empty() {
                registration.transient_roots = HashSet::new();
            }
        }
        if state.queued_records.is_empty() {
            return None;
        }
        let records = mem::take(&mut state.queued_records);
        let callback = state.callback.prepare(scope, host_ptr)?;
        Some(MutationObserverDelivery {
            observer,
            callback,
            records,
        })
    }

    fn collect_intersection_deliveries<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        host_ptr: *mut PageScriptHost,
    ) -> Vec<IntersectionObserverDelivery<'s>> {
        let mut deliveries = Vec::new();
        for state in self.intersection_observers.values_mut() {
            if state.queued_entries.is_empty() {
                continue;
            }
            let observer = state.callback.owner(scope);
            let entries = state.take_entries();
            let Some(observer) = observer else {
                continue;
            };
            let Some(callback) = state.callback.prepare(scope, host_ptr) else {
                continue;
            };
            deliveries.push(IntersectionObserverDelivery {
                observer,
                callback,
                entries,
                options: state.options.clone(),
            });
        }
        deliveries
    }

    fn retire_execution_context_owner(
        &mut self,
        owner: crate::native_bridge::WindowExecutionContextOwner,
        unlinks: &mut Vec<(NativeNodeId, u32)>,
    ) -> usize {
        self.retain_callbacks(|callback| !callback.is_owned_by(owner), unlinks)
    }

    fn retire_context_token(
        &mut self,
        context_token: crate::native_bridge::RuntimeObservableContextToken,
        unlinks: &mut Vec<(NativeNodeId, u32)>,
    ) -> usize {
        self.retain_callbacks(
            |callback| !callback.belongs_to_context_token(context_token),
            unlinks,
        )
    }

    fn retain_callbacks(
        &mut self,
        mut retain: impl FnMut(&callback::ObserverCallback) -> bool,
        unlinks: &mut Vec<(NativeNodeId, u32)>,
    ) -> usize {
        let previous_count = self.mutation_observers.len() + self.intersection_observers.len();
        self.mutation_observers.retain(|&id, state| {
            if retain(&state.callback) {
                return true;
            }
            unlinks.extend(
                state
                    .registrations
                    .iter()
                    .filter(|r| r.traced)
                    .map(|r| (r.target, id)),
            );
            false
        });
        self.intersection_observers
            .retain(|_, state| retain(&state.callback));
        previous_count
            .saturating_sub(self.mutation_observers.len() + self.intersection_observers.len())
    }
}

struct MutationObserverDelivery<'s> {
    observer: v8::Local<'s, v8::Object>,
    callback: PreparedWebIdlCallbackExecution,
    records: Vec<QueuedMutationRecord>,
}

struct IntersectionObserverDelivery<'s> {
    observer: v8::Local<'s, v8::Object>,
    callback: PreparedWebIdlCallbackExecution,
    entries: Vec<QueuedIntersectionEntry>,
    options: IntersectionObserverOptions,
}

fn invoke_mutation_delivery<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    delivery: MutationObserverDelivery<'s>,
) {
    if !delivery.callback.is_current(scope) {
        return;
    }
    let callback_context = delivery.callback.relevant_context(scope);
    let records_array = {
        let scope = &mut v8::ContextScope::new(scope, callback_context);
        build_mutation_records_array(scope, host_ptr, &delivery.records)
    };
    let observer_value: v8::Local<'_, v8::Value> = delivery.observer.into();
    delivery.callback.invoke_and_report(
        scope,
        "mutationobserver",
        "MutationObserver callback",
        observer_value,
        &[records_array.into(), observer_value],
    );
}

fn invoke_intersection_deliveries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    deliveries: Vec<IntersectionObserverDelivery<'s>>,
) {
    for delivery in deliveries {
        if !delivery.callback.is_current(scope) {
            continue;
        }
        let callback_context = delivery.callback.relevant_context(scope);
        // Web IDL argument conversion uses the callback's relevant Realm,
        // which can differ from the observer's creation Realm. Enter it before
        // projecting native targets and binding the entry/rect/array wrappers.
        let entries = {
            let scope = &mut v8::ContextScope::new(scope, callback_context);
            build_intersection_entries_array(scope, host_ptr, &delivery.options, &delivery.entries)
        };
        let observer_value: v8::Local<'_, v8::Value> = delivery.observer.into();
        delivery.callback.invoke_and_report(
            scope,
            "intersectionobserver",
            "IntersectionObserver callback",
            observer_value,
            &[entries.into(), observer_value],
        );
    }
}

impl MutationObserverState {
    fn enqueue_record(&mut self, record: QueuedMutationRecord) {
        self.queued_records.push(record);
        self.pending = true;
    }

    fn matching_record(
        &self,
        dom_host: &DomHost,
        record: &DomMutationRecord,
    ) -> Option<QueuedMutationRecord> {
        // Multiple overlapping registrations of a single observer produce
        // one record. Any matching request for an old value takes precedence.
        let mut candidate = None;
        for registration in &self.registrations {
            if !registration.matches(dom_host, record) {
                continue;
            }
            candidate = Some(registration);
            if match record.kind() {
                DomMutationRecordKind::Attributes(_) => registration.options.attribute_old_value,
                DomMutationRecordKind::CharacterData { .. } => {
                    registration.options.character_data_old_value
                }
                DomMutationRecordKind::ChildList(_) => true,
            } {
                break;
            }
        }
        candidate.map(|registration| registration.project_record(record))
    }
}

impl MutationObserverRegistration {
    fn matches_target(&self, dom_host: &DomHost, target: NativeNodeId) -> bool {
        if self.target == target {
            return true;
        }
        if !self.options.subtree {
            return false;
        }
        // Walk the light-tree lineage once, including the target itself.
        // No node references survive a script callback or a tree edit.
        let mut current = dom_host.dom().node_ref(target);
        while let Some(node) = current {
            let id = node.id();
            if id == self.target || self.transient_roots.contains(&id) {
                return true;
            }
            current = node.parent();
        }
        false
    }

    fn matches_attribute(&self, namespace: Option<&str>, name: &str) -> bool {
        self.options.attributes
            && self
                .options
                .attribute_filter
                .as_ref()
                .is_none_or(|filter| namespace.is_none() && filter.contains(name))
    }

    fn matches(&self, dom_host: &DomHost, record: &DomMutationRecord) -> bool {
        if !self.matches_target(dom_host, record.target()) {
            return false;
        }

        match record.kind() {
            DomMutationRecordKind::Attributes(mutation) => {
                self.matches_attribute(mutation.namespace(), mutation.local_name())
            }
            DomMutationRecordKind::CharacterData { .. } => self.options.character_data,
            DomMutationRecordKind::ChildList(_) => self.options.child_list,
        }
    }

    fn project_record(&self, record: &DomMutationRecord) -> QueuedMutationRecord {
        let kind = match record.kind() {
            DomMutationRecordKind::Attributes(mutation) => QueuedMutationRecordKind::Attributes {
                attribute_name: mutation.local_name().to_owned(),
                attribute_namespace: mutation.namespace().map(str::to_owned),
                old_value: self
                    .options
                    .attribute_old_value
                    .then(|| mutation.old_value().map(str::to_owned))
                    .flatten(),
            },
            DomMutationRecordKind::CharacterData { old_value } => {
                QueuedMutationRecordKind::CharacterData {
                    old_value: self
                        .options
                        .character_data_old_value
                        .then(|| old_value.clone())
                        .flatten(),
                }
            }
            DomMutationRecordKind::ChildList(mutation) => QueuedMutationRecordKind::ChildList {
                added_nodes: mutation.shared_added_nodes(),
                removed_nodes: mutation.shared_removed_nodes(),
                previous_sibling: mutation.previous_sibling(),
                next_sibling: mutation.next_sibling(),
            },
        };
        QueuedMutationRecord {
            target: record.target(),
            kind,
        }
    }
}

pub(super) fn mutation_observer_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'MutationObserver': Please use the 'new' operator.",
        );
        return;
    }
    let Some(parsed) = webidl::parse_args::<MutationObserverConstructorArgs>(scope, &args) else {
        return;
    };
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        rv.set_undefined();
        return;
    };
    dom_access::init_mutation_observer(scope, host_ptr, args.this(), parsed.callback);
    rv.set(args.this().into());
}

pub(super) fn mutation_observer_observe_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<MutationObserverObserveArgs>(scope, &args) else {
        return;
    };
    let options = match MutationObserverOptions::try_from(parsed.options) {
        Ok(options) => options,
        Err(message) => {
            throw_type_error(scope, message);
            return;
        }
    };
    let raw_target = parsed.target.into();
    let Some(target) = callback_value_dom_handle(scope, raw_target)
        .or_else(|| detached_native_target_handle(scope, raw_target))
    else {
        if is_detached_node_value(scope, raw_target) {
            rv.set_undefined();
            return;
        }
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'MutationObserver': parameter 1 is not of type 'Node'.",
        );
        return;
    };
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        rv.set_undefined();
        return;
    };
    dom_access::observe_mutation_target(scope, host_ptr, instance.target(), target, options);
    rv.set_undefined();
}

fn detached_native_target_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<NativeNodeId> {
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    let runtime_ptr = context_host_ptr_from_global_bridge(scope)?;
    detached_native_handle_for_runtime(scope, runtime_ptr, object)
}

fn is_detached_node_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'_, v8::Value>,
) -> bool {
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        return false;
    };
    let object = v8::Global::new(scope, object);
    let object = v8::Local::new(scope, object);
    crate::native_bridge::receiver_has_detached_state(scope, object)
}

pub(super) fn mutation_observer_disconnect_callback(
    scope: &mut v8::PinScope<'_, '_>,
    instance: moli_webapi_declare::WebApiInstance<'_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        rv.set_undefined();
        return;
    };
    dom_access::disconnect_mutation_observer(scope, host_ptr, instance.target());
    rv.set_undefined();
}

pub(super) fn mutation_observer_take_records_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(context) = instance.target().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        rv.set(v8::Array::new(scope, 0).into());
        return;
    };
    let Some(records) = dom_access::take_mutation_records(scope, host_ptr, instance.target())
    else {
        rv.set(v8::Array::new(scope, 0).into());
        return;
    };
    rv.set(records.into());
}

pub(super) fn intersection_observer_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'IntersectionObserver': Please use the 'new' operator.",
        );
        return;
    }
    let Some(parsed) = webidl::parse_args::<IntersectionObserverConstructorArgs>(scope, &args)
    else {
        return;
    };
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        rv.set_undefined();
        return;
    };
    let options = match parse_intersection_observer_options(scope, parsed.options) {
        Ok(options) => options,
        Err(IntersectionObserverOptionsError::Range(message)) => {
            throw_range_error(scope, message);
            return;
        }
        Err(IntersectionObserverOptionsError::Syntax(message)) => {
            throw_dom_exception_value(scope, message, "SyntaxError");
            return;
        }
        Err(IntersectionObserverOptionsError::WebIdl(error)) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    if define_intersection_observer_slots(scope, host_ptr, args.this(), &options).is_none() {
        return;
    }
    dom_access::init_intersection_observer(scope, host_ptr, args.this(), parsed.callback, options);
    rv.set(args.this().into());
}

pub(super) fn intersection_observer_observe_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(target) = crate::native_bridge::branded_node_handle(
        scope,
        args.get(0),
        web_api_interfaces::Element::DESCRIPTOR,
    ) else {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'IntersectionObserver': parameter 1 is not of type 'Element'.",
        );
        return;
    };
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        rv.set_undefined();
        return;
    };
    if !dom_access::observe_intersection_target(scope, host_ptr, instance.target(), target) {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'IntersectionObserver': parameter 1 is not of type 'Element'.",
        );
        return;
    }
    rv.set_undefined();
}

pub(super) fn intersection_observer_unobserve_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(target) = crate::native_bridge::branded_node_handle(
        scope,
        args.get(0),
        web_api_interfaces::Element::DESCRIPTOR,
    ) else {
        throw_type_error(
            scope,
            "Failed to execute 'unobserve' on 'IntersectionObserver': parameter 1 is not of type 'Element'.",
        );
        return;
    };
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        rv.set_undefined();
        return;
    };
    if !dom_access::unobserve_intersection_target(scope, host_ptr, instance.target(), target) {
        throw_type_error(
            scope,
            "Failed to execute 'unobserve' on 'IntersectionObserver': parameter 1 is not of type 'Element'.",
        );
        return;
    }
    rv.set_undefined();
}

pub(super) fn intersection_observer_disconnect_callback(
    scope: &mut v8::PinScope<'_, '_>,
    instance: moli_webapi_declare::WebApiInstance<'_>,
    _args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        rv.set_undefined();
        return;
    };
    dom_access::disconnect_intersection_observer(scope, host_ptr, instance.target());
    rv.set_undefined();
}

pub(super) fn intersection_observer_take_records_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(context) = instance.target().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        rv.set(v8::Array::new(scope, 0).into());
        return;
    };
    let Some(entries) = dom_access::take_intersection_records(scope, host_ptr, instance.target())
    else {
        rv.set(v8::Array::new(scope, 0).into());
        return;
    };
    rv.set(entries.into());
}

fn build_mutation_records_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    records: &[QueuedMutationRecord],
) -> v8::Local<'s, v8::Array> {
    let values = records
        .iter()
        .map(|record| {
            mutation_record::build_object(scope, host_ptr, record)
                .map(v8::Local::<v8::Value>::from)
                .unwrap_or_else(|| v8::null(scope).into())
        })
        .collect::<Vec<_>>();
    serialize_v8_iter_array(scope, values).unwrap_or_else(|| v8::Array::new(scope, 0))
}

fn build_intersection_entries_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    options: &IntersectionObserverOptions,
    entries: &[QueuedIntersectionEntry],
) -> v8::Local<'s, v8::Array> {
    let values = entries
        .iter()
        .copied()
        .map(|entry| {
            build_intersection_entry_object(scope, host_ptr, options, entry)
                .map(v8::Local::<v8::Value>::from)
                .unwrap_or_else(|| v8::null(scope).into())
        })
        .collect::<Vec<_>>();
    serialize_v8_array(scope, values.as_slice()).unwrap_or_else(|| v8::Array::new(scope, 0))
}

fn build_intersection_entry_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    options: &IntersectionObserverOptions,
    entry: QueuedIntersectionEntry,
) -> Option<v8::Local<'s, v8::Object>> {
    let target = entry.target;
    let target_wrapper = wrap_node_handle(scope, host_ptr, target)?;
    let metrics = entry.metrics;
    let ratio = metrics.ratio;
    let is_intersecting = metrics.is_intersecting;
    let target_rect = metrics.target_rect;
    let root_rect = metrics.root_rect;
    let intersection_rect = metrics.intersection_rect;
    let bounding_client_rect = target_rect.to_object(scope);
    let intersection_rect = intersection_rect.to_object(scope);
    let root_bounds = match root_rect {
        Some(rect) => rect.to_object(scope).into(),
        None => v8::null(scope).into(),
    };
    IntersectionObserverEntryDeclaration {
        target: target_wrapper.into(),
        is_intersecting,
        is_visible: options.track_visibility && is_intersecting,
        intersection_ratio: ratio,
        bounding_client_rect: bounding_client_rect.into(),
        intersection_rect: intersection_rect.into(),
        root_bounds,
        time: entry.time,
    }
    .bind(scope)
    .ok()
}

fn create_rect_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> v8::Local<'s, v8::Object> {
    build_dom_rect_object(scope, x, y, width, height)
}

fn wrap_node_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    handle: NativeNodeId,
) -> Option<v8::Local<'s, v8::Object>> {
    wrapped_handle_value(scope, host_ptr, handle)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

enum IntersectionObserverOptionsError {
    Syntax(&'static str),
    WebIdl(webidl::WebIdlError),
    Range(&'static str),
}

struct IntersectionObserverRoot(NativeNodeId);

impl<'s> webidl::WebIdlConverter<'s> for IntersectionObserverRoot {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        _: webidl::Context,
        _: &(),
    ) -> Result<Self, webidl::WebIdlError> {
        let root = crate::native_bridge::branded_node_handle(
            scope,
            value,
            web_api_interfaces::Node::DESCRIPTOR,
        )
        .ok_or_else(|| {
            webidl::WebIdlError::custom_message(
                "Failed to construct 'IntersectionObserver': root is not a Node.",
            )
        })?;
        let valid = context_host_ptr_from_global_bridge(scope)
            .is_some_and(|host_ptr| dom_access::is_intersection_root(host_ptr, root));
        if !valid {
            return Err(webidl::WebIdlError::custom_message(
                "Failed to construct 'IntersectionObserver': root must be an Element or Document.",
            ));
        }
        Ok(Self(root))
    }
}

fn parse_intersection_observer_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: Option<v8::Local<'s, v8::Value>>,
) -> Result<IntersectionObserverOptions, IntersectionObserverOptionsError> {
    let Some(value) = value else {
        return Ok(IntersectionObserverOptions::default());
    };
    let init = match webidl::parse_dictionary::<
        IntersectionObserverInitMembers<IntersectionObserverRoot>,
    >(
        scope,
        value,
        webidl::Context::argument("IntersectionObserver", 2),
    ) {
        Ok(Some(init)) => init,
        Ok(None) => return Ok(IntersectionObserverOptions::default()),
        Err(error) => return Err(IntersectionObserverOptionsError::WebIdl(error)),
    };

    let mut options = IntersectionObserverOptions {
        root: init.root.map(|root| root.0),
        ..IntersectionObserverOptions::default()
    };

    options.root_margin = ObserverMargin::parse(&init.root_margin).ok_or(
        IntersectionObserverOptionsError::Syntax(
            "Failed to construct 'IntersectionObserver': rootMargin must contain 1 to 4 px or percentage values.",
        ),
    )?;
    options.scroll_margin = ObserverMargin::parse(&init.scroll_margin).ok_or(
        IntersectionObserverOptionsError::Syntax(
            "Failed to construct 'IntersectionObserver': scrollMargin must contain 1 to 4 px or percentage values.",
        ),
    )?;

    options.thresholds = normalize_intersection_thresholds(init.threshold)?;
    options.delay = init.delay;
    options.track_visibility = init.track_visibility;
    if options.track_visibility && options.delay < 100 {
        options.delay = 100;
    }

    Ok(options)
}

fn normalize_intersection_thresholds(
    mut thresholds: Vec<f64>,
) -> Result<Vec<f64>, IntersectionObserverOptionsError> {
    // WebIDL conversion has completed; constructor validation follows margins.
    if thresholds
        .iter()
        .any(|number| !(0.0..=1.0).contains(number))
    {
        return Err(IntersectionObserverOptionsError::Range(
            "Failed to construct 'IntersectionObserver': threshold must be between 0 and 1.",
        ));
    }
    thresholds.sort_by(|left, right| left.partial_cmp(right).unwrap_or(Ordering::Equal));
    if thresholds.is_empty() {
        thresholds.push(0.0);
    }
    Ok(thresholds)
}

fn define_intersection_observer_slots(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    observer: v8::Local<'_, v8::Object>,
    options: &IntersectionObserverOptions,
) -> Option<()> {
    let root_value = options
        .root
        .and_then(|handle| wrap_node_handle(scope, host_ptr, handle))
        .map(v8::Local::<v8::Value>::from)
        .unwrap_or_else(|| v8::null(scope).into());
    set_private_value(scope, observer, INTERSECTION_OBSERVER_ROOT_SLOT, root_value);
    if let Some(root_margin) = v8_string(scope, &options.root_margin.to_string()) {
        set_private_value(
            scope,
            observer,
            INTERSECTION_OBSERVER_ROOT_MARGIN_SLOT,
            root_margin.into(),
        );
    }
    if let Some(scroll_margin) = v8_string(scope, &options.scroll_margin.to_string()) {
        set_private_value(
            scope,
            observer,
            INTERSECTION_OBSERVER_SCROLL_MARGIN_SLOT,
            scroll_margin.into(),
        );
    }
    let thresholds = crate::util::serialize_v8_array(scope, options.thresholds.as_slice())?;
    if thresholds.set_integrity_level(scope, v8::IntegrityLevel::Frozen) != Some(true) {
        return None;
    }
    set_private_value(
        scope,
        observer,
        INTERSECTION_OBSERVER_THRESHOLDS_SLOT,
        thresholds.into(),
    );
    set_private_value(
        scope,
        observer,
        INTERSECTION_OBSERVER_DELAY_SLOT,
        v8::Integer::new(scope, options.delay).into(),
    );
    set_private_value(
        scope,
        observer,
        INTERSECTION_OBSERVER_TRACK_VISIBILITY_SLOT,
        v8::Boolean::new(scope, options.track_visibility).into(),
    );
    Some(())
}

#[derive(Clone, Copy, Default, PartialEq)]
struct IntersectionRectData {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[derive(Clone, Copy)]
struct IntersectionEntryMetrics {
    is_intersecting: bool,
    ratio: f64,
    target_rect: IntersectionRectData,
    root_rect: Option<IntersectionRectData>,
    intersection_rect: IntersectionRectData,
}

#[derive(Clone, Copy)]
struct LastReportedIntersection {
    is_intersecting: bool,
    ratio: f64,
}

impl IntersectionRectData {
    fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    fn intersection(self, other: Self) -> Self {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        if right < left || bottom < top {
            Self::default()
        } else {
            Self::new(left, top, right - left, bottom - top)
        }
    }

    fn intersection_bounds(self, other: Self) -> Self {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        if right < left || bottom < top {
            Self::default()
        } else {
            Self::new(left, top, right - left, bottom - top)
        }
    }

    fn intersects_or_touches(self, other: Self) -> bool {
        self.x <= other.x + other.width
            && self.x + self.width >= other.x
            && self.y <= other.y + other.height
            && self.y + self.height >= other.y
    }

    fn expand_by_margin(self, margins: [f64; 4]) -> Self {
        Self::new(
            self.x - margins[3],
            self.y - margins[0],
            (self.width + margins[1] + margins[3]).max(0.0),
            (self.height + margins[0] + margins[2]).max(0.0),
        )
    }

    fn to_object<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
        create_rect_object(scope, self.x, self.y, self.width, self.height)
    }

    fn area(self) -> f64 {
        (self.width.max(0.0)) * (self.height.max(0.0))
    }
}

fn rect_from_intersection_geometry(
    runtime: &PageScriptHost,
    handle: NativeNodeId,
) -> IntersectionRectData {
    let rect = compute_mock_intersection_client_rect(runtime, handle);
    IntersectionRectData::new(rect.left, rect.top, rect.width, rect.height)
}

// The helpers below belong exclusively to the legacy `LayoutPolicy::Mock`
// IntersectionObserver branch and read **only** the inline `style="..."`
// attribute. The default Lazy branch batches real layout queries in
// `observer_runtime::intersection` and never calls them.
//
// The compatibility path intentionally does not consult the cascade: doing so
// on every ancestor of every IO target on every mutation previously produced
// an effective infinite loop on stylesheet-heavy pages (see
// docs/intersection-observer-no-layout-2026-05-12.md).
//
// The observer store keeps the exact inline facts as derived state until the
// next DOM mutation. The trade-off remains that stylesheet-driven `overflow`
// / geometry on ancestors and the IO root is not detected. This is documented
// as a known precision loss.
fn element_attribute_value(
    dom_host: &DomHost,
    handle: NativeNodeId,
    attribute: &str,
) -> Option<String> {
    dom_host
        .node(handle)
        .and_then(|node| node.as_element())
        .and_then(|element| {
            let name = element.normalized_attribute_name(attribute);
            element.attribute(&name).map(str::to_owned)
        })
        .filter(|value| !value.trim().is_empty())
}

fn class_has_token(class: &str, expected: &str) -> bool {
    class
        .split_ascii_whitespace()
        .any(|token| token.eq_ignore_ascii_case(expected))
}

fn rootless_target_has_hidden_class_hint(dom_host: &DomHost, target: NativeNodeId) -> bool {
    element_attribute_value(dom_host, target, "class")
        .as_deref()
        .is_some_and(|class| {
            class_has_token(class, "hidden")
                || class_has_token(class, "hide")
                || class_has_token(class, "invisible")
                || class_has_token(class, "collapsed")
                || class_has_token(class, "sr-only")
        })
}

fn scrollport_rect(runtime: &PageScriptHost, handle: NativeNodeId) -> IntersectionRectData {
    let rect = compute_mock_intersection_scrollport_client_rect(runtime, handle);
    IntersectionRectData::new(rect.left, rect.top, rect.width, rect.height)
}

fn node_establishes_scroll_clip(
    cache: &mut RootlessIntersectionGeometryCache,
    dom_host: &DomHost,
    handle: NativeNodeId,
) -> bool {
    cache.inline_style_facts(dom_host, handle).overflow_clips
}

fn clip_intersection_by_scroll_ancestors(
    cache: &mut RootlessIntersectionGeometryCache,
    runtime: &PageScriptHost,
    dom_host: &DomHost,
    target: NativeNodeId,
    stop_root: Option<NativeNodeId>,
    mut intersection_rect: IntersectionRectData,
    options: &IntersectionObserverOptions,
) -> IntersectionRectData {
    let mut current = dom_host.node(target).and_then(|node| node.parent_node());
    while let Some(ancestor) = current {
        if Some(ancestor) == stop_root {
            break;
        }
        if node_establishes_scroll_clip(cache, dom_host, ancestor) {
            let clip_rect = rect_from_intersection_geometry(runtime, ancestor);
            let clip_rect =
                clip_rect.expand_by_margin(options.scroll_margin.resolve(clip_rect.width));
            intersection_rect = intersection_rect.intersection(clip_rect);
        }
        current = dom_host.node(ancestor).and_then(|node| node.parent_node());
    }
    intersection_rect
}

fn clip_bounds_by_scroll_ancestors(
    cache: &mut RootlessIntersectionGeometryCache,
    runtime: &PageScriptHost,
    dom_host: &DomHost,
    target: NativeNodeId,
    stop_root: Option<NativeNodeId>,
    mut clip_rect: IntersectionRectData,
    options: &IntersectionObserverOptions,
) -> IntersectionRectData {
    let mut current = dom_host.node(target).and_then(|node| node.parent_node());
    while let Some(ancestor) = current {
        if Some(ancestor) == stop_root {
            break;
        }
        if node_establishes_scroll_clip(cache, dom_host, ancestor) {
            let ancestor_rect = rect_from_intersection_geometry(runtime, ancestor);
            let ancestor_rect =
                ancestor_rect.expand_by_margin(options.scroll_margin.resolve(ancestor_rect.width));
            clip_rect = clip_rect.intersection_bounds(ancestor_rect);
        }
        current = dom_host.node(ancestor).and_then(|node| node.parent_node());
    }
    clip_rect
}

fn is_ancestor_or_self(dom_host: &DomHost, ancestor: NativeNodeId, node: NativeNodeId) -> bool {
    let mut current = Some(node);
    while let Some(handle) = current {
        if handle == ancestor {
            return true;
        }
        current = dom_host
            .node(handle)
            .and_then(|candidate| candidate.parent_node());
    }
    false
}

fn target_has_parent(dom_host: &DomHost, target: NativeNodeId) -> bool {
    dom_host
        .node(target)
        .and_then(|node| node.parent_node())
        .is_some()
}

fn root_is_observable(dom_host: &DomHost, root: NativeNodeId, target: NativeNodeId) -> bool {
    dom_host.is_connected(root)
        || target_has_parent(dom_host, root)
        || target == root
        || target_has_parent(dom_host, target)
}

fn node_is_intersection_root(dom_host: &DomHost, node: NativeNodeId) -> bool {
    dom_host
        .node(node)
        .is_some_and(|node| node.is_element() || node.is_document())
}

fn node_is_intersection_target(dom_host: &DomHost, node: NativeNodeId) -> bool {
    dom_host.node(node).is_some_and(|node| node.is_element())
}

fn target_is_intersection_observable(
    dom_host: &DomHost,
    target: NativeNodeId,
    options: &IntersectionObserverOptions,
) -> bool {
    if let Some(root) = options.root {
        return is_ancestor_or_self(dom_host, root, target)
            && root_is_observable(dom_host, root, target);
    }
    dom_host.is_connected(target) || target_has_parent(dom_host, target)
}

fn rootless_target_has_inline_vertical_geometry_hint(
    cache: &mut RootlessIntersectionGeometryCache,
    dom_host: &DomHost,
    target: NativeNodeId,
) -> bool {
    cache
        .inline_style_facts(dom_host, target)
        .has_vertical_geometry_hint
}

fn rootless_node_is_viewport_boundary(dom_host: &DomHost, handle: NativeNodeId) -> bool {
    dom_host.node(handle).is_some_and(|node| {
        node.is_document()
            || matches!(
                node.local_name(),
                Some("html" | "body" | "frameset" | "main")
            )
    })
}

fn rootless_node_is_rendered_element(dom_host: &DomHost, handle: NativeNodeId) -> bool {
    dom_host.node(handle).is_some_and(|node| {
        node.is_element()
            && !matches!(
                node.local_name(),
                Some("head" | "title" | "meta" | "link" | "style" | "script" | "template")
            )
    })
}

fn rootless_element_has_intrinsic_box_hint(dom_host: &DomHost, handle: NativeNodeId) -> bool {
    dom_host.node(handle).is_some_and(|node| {
        matches!(
            node.local_name(),
            Some(
                "audio"
                    | "button"
                    | "canvas"
                    | "embed"
                    | "frame"
                    | "iframe"
                    | "img"
                    | "input"
                    | "object"
                    | "select"
                    | "svg"
                    | "textarea"
                    | "video"
            )
        )
    })
}

fn rootless_subtree_has_flow_content(
    cache: &mut RootlessIntersectionGeometryCache,
    dom_host: &DomHost,
    root: NativeNodeId,
) -> bool {
    if let Some(has_content) = cache.subtree_has_flow_content.get(&root).copied() {
        return has_content;
    }
    let mut stack = vec![root];
    let mut visited = 0;
    let has_content = 'scan: {
        while let Some(handle) = stack.pop() {
            visited += 1;
            if visited > ROOTLESS_IO_SUBTREE_SCAN_LIMIT {
                break 'scan true;
            }
            let Some(node) = dom_host.node(handle) else {
                continue;
            };
            if node
                .as_text()
                .is_some_and(|text| !text.data().trim().is_empty())
            {
                break 'scan true;
            }
            if !node.is_element() {
                continue;
            }
            if rootless_target_has_hidden_class_hint(dom_host, handle) {
                continue;
            }
            if rootless_target_has_inline_vertical_geometry_hint(cache, dom_host, handle)
                || rootless_element_has_intrinsic_box_hint(dom_host, handle)
            {
                break 'scan true;
            }
            stack.extend(node.child_ids(dom_host.dom()));
        }
        false
    };
    cache.subtree_has_flow_content.insert(root, has_content);
    has_content
}

fn rootless_previous_flow_unit_count(
    cache: &mut RootlessIntersectionGeometryCache,
    dom_host: &DomHost,
    handle: NativeNodeId,
    count_limit: usize,
) -> usize {
    if let Some(count) = cache.preceding_flow_counts.get(&handle).copied() {
        return count.min(count_limit);
    }
    let Some(parent) = dom_host.node(handle).and_then(|node| node.parent_node()) else {
        return 0;
    };
    let Some(parent_node) = dom_host.node(parent) else {
        return 0;
    };
    let first_child = parent_node.child_ids(dom_host.dom()).next();
    let (mut sibling, mut count) = cache
        .prefix_cursors
        .get(&parent)
        .copied()
        .unwrap_or((first_child, 0));
    while let Some(current) = sibling {
        cache.preceding_flow_counts.insert(current, count);
        if current == handle {
            break;
        }
        if count < ROOTLESS_IO_FLOW_COUNT_LIMIT
            && rootless_subtree_has_flow_content(cache, dom_host, current)
        {
            count += 1;
        }
        sibling = dom_host.next_sibling(current);
    }
    cache.prefix_cursors.insert(parent, (sibling, count));
    cache
        .preceding_flow_counts
        .get(&handle)
        .copied()
        .unwrap_or(count)
        .min(count_limit)
}

fn rootless_content_flow_top(
    cache: &mut RootlessIntersectionGeometryCache,
    dom_host: &DomHost,
    target: NativeNodeId,
) -> Option<f64> {
    let mut path = Vec::new();
    let mut current = Some(target);
    while let Some(handle) = current {
        if rootless_node_is_viewport_boundary(dom_host, handle) {
            break;
        }
        if !rootless_node_is_rendered_element(dom_host, handle) {
            return None;
        }
        path.push(handle);
        current = dom_host.node(handle).and_then(|node| node.parent_node());
    }

    let mut count = 0;
    for handle in path.into_iter().rev() {
        let remaining = ROOTLESS_IO_FLOW_COUNT_LIMIT.saturating_sub(count);
        if remaining == 0 {
            break;
        }
        count += rootless_previous_flow_unit_count(cache, dom_host, handle, remaining);
    }
    Some((count as f64) * ROOTLESS_IO_CONTENT_FLOW_STEP_PX)
}

fn rootless_intersection_target_rect(
    cache: &mut RootlessIntersectionGeometryCache,
    runtime: &PageScriptHost,
    dom_host: &DomHost,
    target: NativeNodeId,
    root_rect: IntersectionRectData,
) -> IntersectionRectData {
    let mut target_rect = rect_from_intersection_geometry(runtime, target);
    if rootless_target_has_hidden_class_hint(dom_host, target) {
        return IntersectionRectData::new(
            root_rect.x + root_rect.width + 1.0,
            target_rect.y,
            0.0,
            0.0,
        );
    }
    if target_rect.y >= root_rect.y + root_rect.height
        && !rootless_target_has_inline_vertical_geometry_hint(cache, dom_host, target)
        && let Some(content_flow_top) = rootless_content_flow_top(cache, dom_host, target)
        && content_flow_top < target_rect.y
    {
        // Mock geometry counts every preceding element as a fixed-height
        // flow box. Chromium GUI gives empty wrapper trees zero height, and
        // Ctrip's lazy chunks observe exactly those wrapper/sentinel nodes. For
        // rootless IO only, re-estimate vertical flow from preceding sibling
        // subtrees that have text, intrinsic boxes, or inline geometry hints.
        // This stays cascade-free while avoiding the "all empty wrappers are
        // 24px tall" false negative.
        target_rect.y = content_flow_top;
    }
    target_rect
}

fn threshold_adjusted_is_intersecting(
    raw_is_intersecting: bool,
    ratio: f64,
    thresholds: &[f64],
) -> bool {
    if !raw_is_intersecting {
        return false;
    }
    thresholds
        .iter()
        .copied()
        .filter(|threshold| *threshold > 0.0)
        .min_by(|left, right| left.partial_cmp(right).unwrap_or(Ordering::Equal))
        .is_none_or(|threshold| ratio >= threshold)
}

fn queue_intersection_entry(
    state: &mut IntersectionObserverState,
    target: NativeNodeId,
    metrics: IntersectionEntryMetrics,
) {
    state.queued_entries.push(QueuedIntersectionEntry {
        target,
        metrics,
        time: timestamp_millis(),
    });
    state.last_reported_entries.insert(
        target,
        LastReportedIntersection {
            is_intersecting: metrics.is_intersecting,
            ratio: metrics.ratio,
        },
    );
}

fn mock_intersection_entry_metrics(
    runtime: &PageScriptHost,
    dom_host: &DomHost,
    target: NativeNodeId,
    options: &IntersectionObserverOptions,
    rootless_geometry_cache: &mut RootlessIntersectionGeometryCache,
) -> IntersectionEntryMetrics {
    if let Some(root) = options.root {
        let target_rect = rect_from_intersection_geometry(runtime, target);
        let root_clips = node_establishes_scroll_clip(rootless_geometry_cache, dom_host, root);
        let root_rect = if root_clips {
            scrollport_rect(runtime, root)
        } else {
            rect_from_intersection_geometry(runtime, root)
        };
        let root_rect = root_rect.expand_by_margin(options.root_margin.resolve(root_rect.width));
        let root_rect = if root_clips {
            root_rect.expand_by_margin(options.scroll_margin.resolve(root_rect.width))
        } else {
            root_rect
        };
        if !target_is_intersection_observable(dom_host, target, options) {
            return IntersectionEntryMetrics {
                is_intersecting: false,
                ratio: 0.0,
                target_rect,
                root_rect: Some(root_rect),
                intersection_rect: IntersectionRectData::default(),
            };
        }
        let clip_bounds = clip_bounds_by_scroll_ancestors(
            rootless_geometry_cache,
            runtime,
            dom_host,
            target,
            options.root,
            root_rect,
            options,
        );
        let intersection_rect = clip_intersection_by_scroll_ancestors(
            rootless_geometry_cache,
            runtime,
            dom_host,
            target,
            options.root,
            target_rect.intersection(root_rect),
            options,
        );
        let raw_is_intersecting = target_rect.intersects_or_touches(clip_bounds);
        let ratio = if target_rect.area() > 0.0 {
            (intersection_rect.area() / target_rect.area()).clamp(0.0, 1.0)
        } else if raw_is_intersecting {
            1.0
        } else {
            0.0
        };
        let is_intersecting =
            threshold_adjusted_is_intersecting(raw_is_intersecting, ratio, &options.thresholds);
        return IntersectionEntryMetrics {
            is_intersecting,
            ratio,
            target_rect,
            root_rect: Some(root_rect),
            intersection_rect,
        };
    }
    let is_intersecting = dom_host.is_connected(target)
        || dom_host
            .node(target)
            .and_then(|node| node.parent_node())
            .is_some();
    let root_rect = IntersectionRectData::new(0.0, 0.0, 1920.0, 1080.0)
        .expand_by_margin(options.root_margin.resolve(1920.0));
    let target_rect = if dom_host.is_connected(target) {
        // Rootless IO is part of the lazy-load surface. Use bounded mock
        // geometry for connected targets, but avoid trusting deep DOM flow
        // counts when there is no inline vertical geometry hint. Real SPA
        // pages often observe plain wrapper/sentinel nodes that Chromium lays
        // out in the first screen; a false negative prevents lazy chunks from
        // ever loading.
        rootless_intersection_target_rect(
            rootless_geometry_cache,
            runtime,
            dom_host,
            target,
            root_rect,
        )
    } else if is_intersecting {
        IntersectionRectData::new(125.0, 125.0, 5.0, 5.0)
    } else {
        IntersectionRectData::default()
    };
    let clip_bounds = clip_bounds_by_scroll_ancestors(
        rootless_geometry_cache,
        runtime,
        dom_host,
        target,
        None,
        root_rect,
        options,
    );
    let intersection_rect = clip_intersection_by_scroll_ancestors(
        rootless_geometry_cache,
        runtime,
        dom_host,
        target,
        None,
        target_rect.intersection(root_rect),
        options,
    );
    let raw_is_intersecting = is_intersecting && target_rect.intersects_or_touches(clip_bounds);
    let ratio = if target_rect.area() > 0.0 {
        (intersection_rect.area() / target_rect.area()).clamp(0.0, 1.0)
    } else if raw_is_intersecting {
        1.0
    } else {
        0.0
    };
    let is_intersecting =
        threshold_adjusted_is_intersecting(raw_is_intersecting, ratio, &options.thresholds);
    IntersectionEntryMetrics {
        is_intersecting,
        ratio,
        target_rect,
        root_rect: Some(root_rect),
        intersection_rect,
    }
}

fn thresholds_crossed(
    previous: LastReportedIntersection,
    current: LastReportedIntersection,
    thresholds: &[f64],
) -> bool {
    if previous.is_intersecting != current.is_intersecting {
        return true;
    }
    intersection_threshold_index(previous.ratio, thresholds)
        != intersection_threshold_index(current.ratio, thresholds)
}

fn intersection_threshold_index(ratio: f64, thresholds: &[f64]) -> usize {
    thresholds
        .iter()
        .position(|threshold| *threshold > ratio)
        .unwrap_or(thresholds.len())
}

fn mutation_observer_id_from_object(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> Option<u32> {
    let object = v8::Local::new(scope, object);
    let object = moli_webapi_declare::web_api_object_target(scope, object)?;
    observer_id_from_private_slot(scope, object, MUTATION_OBSERVER_ID_SLOT)
}

fn intersection_observer_id_from_object(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> Option<u32> {
    observer_id_from_private_slot(scope, object, INTERSECTION_OBSERVER_ID_SLOT)
}

fn observer_id_from_private_slot(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    key: &str,
) -> Option<u32> {
    let object = v8::Local::new(scope, object);
    get_private_value(scope, object, key)
        .and_then(|value| value.number_value(scope))
        .filter(|value| value.is_finite() && *value >= 1.0)
        .map(|value| value as u32)
}

fn intersection_observer_attribute_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(name) = callback_data_item(
        scope,
        &args,
        INTERSECTION_OBSERVER_ATTRIBUTE_NAMES,
        "IntersectionObserver attribute names",
    ) else {
        rv.set_undefined();
        return;
    };
    let slot = match name {
        "root" => INTERSECTION_OBSERVER_ROOT_SLOT,
        "rootMargin" => INTERSECTION_OBSERVER_ROOT_MARGIN_SLOT,
        "scrollMargin" => INTERSECTION_OBSERVER_SCROLL_MARGIN_SLOT,
        "thresholds" => INTERSECTION_OBSERVER_THRESHOLDS_SLOT,
        "delay" => INTERSECTION_OBSERVER_DELAY_SLOT,
        "trackVisibility" => INTERSECTION_OBSERVER_TRACK_VISIBILITY_SLOT,
        _ => {
            rv.set_undefined();
            return;
        }
    };
    rv.set(
        get_private_value(scope, instance.target(), slot)
            .unwrap_or_else(|| v8::undefined(scope).into()),
    );
}

const INTERSECTION_OBSERVER_ATTRIBUTE_NAMES: &[&str] = &[
    "root",
    "rootMargin",
    "scrollMargin",
    "thresholds",
    "delay",
    "trackVisibility",
];

fn timestamp_millis() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1000.0
}

#[cfg(test)]
mod tests {
    use super::{
        LastReportedIntersection, RootlessIntersectionGeometryCache, intersection_threshold_index,
        rootless_previous_flow_unit_count, thresholds_crossed,
    };
    use crate::dom::native::{DomHost, NativeDom};
    use moli_css_parse::ObserverMargin;

    fn test_host() -> DomHost {
        DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://observer-derived-state.test/").expect("valid test URL"),
        ))
    }

    #[test]
    fn observer_margins_keep_percentages_when_the_root_changes() {
        let margin = ObserverMargin::parse("10px /*comment*/ 5% 0px -2.5px").unwrap();
        assert_eq!(margin.to_string(), "10px 5% 0px -2.5px");
        assert_eq!(margin.resolve(200.0), [10.0, 10.0, 0.0, -2.5]);
        assert_eq!(margin.resolve(400.0), [10.0, 20.0, 0.0, -2.5]);
    }

    #[test]
    fn intersection_threshold_index_uses_first_threshold_greater_than_ratio() {
        let thresholds = [0.0, 0.25, 0.5, 0.75, 1.0];
        assert_eq!(intersection_threshold_index(0.0, &thresholds), 1);
        assert_eq!(intersection_threshold_index(0.24, &thresholds), 1);
        assert_eq!(intersection_threshold_index(0.25, &thresholds), 2);
        assert_eq!(intersection_threshold_index(0.5, &thresholds), 3);
        assert_eq!(intersection_threshold_index(1.0, &thresholds), 5);
    }

    #[test]
    fn threshold_zero_queues_on_intersection_state_change_not_ratio_growth() {
        let edge_adjacent = LastReportedIntersection {
            is_intersecting: true,
            ratio: 0.0,
        };
        let partially_visible = LastReportedIntersection {
            is_intersecting: true,
            ratio: 0.1,
        };
        assert!(
            !thresholds_crossed(edge_adjacent, partially_visible, &[0.0]),
            "threshold 0 should not report again when only the positive ratio changes",
        );

        let outside = LastReportedIntersection {
            is_intersecting: false,
            ratio: 0.0,
        };
        assert!(
            thresholds_crossed(outside, edge_adjacent, &[0.0]),
            "isIntersecting changes must still report even when the ratio stays zero",
        );
    }

    #[test]
    fn nonzero_threshold_reports_only_when_threshold_index_changes() {
        assert!(thresholds_crossed(
            LastReportedIntersection {
                is_intersecting: true,
                ratio: 0.49,
            },
            LastReportedIntersection {
                is_intersecting: true,
                ratio: 0.5,
            },
            &[0.5],
        ));
        assert!(!thresholds_crossed(
            LastReportedIntersection {
                is_intersecting: true,
                ratio: 0.5,
            },
            LastReportedIntersection {
                is_intersecting: true,
                ratio: 0.75,
            },
            &[0.5],
        ));
    }

    #[test]
    fn rootless_inline_style_facts_parse_once_and_track_source_changes() {
        let mut host = test_host();
        let target = host.create_element("div");
        assert!(host.set_attribute(target, "style", "overflow: hidden; top: 10px; color: red",));
        let mut cache = RootlessIntersectionGeometryCache::default();

        let first = cache.inline_style_facts(&host, target);
        let second = cache.inline_style_facts(&host, target);
        assert!(first.overflow_clips);
        assert!(first.has_vertical_geometry_hint);
        assert_eq!(cache.inline_style_facts.len(), 1);
        assert_eq!(cache.inline_style_read_count, 1);
        assert_eq!(first.overflow_clips, second.overflow_clips);

        assert!(host.set_attribute(target, "style", "overflow: visible; color: blue"));
        let changed = cache.inline_style_facts(&host, target);
        assert!(!changed.overflow_clips);
        assert!(!changed.has_vertical_geometry_hint);
        assert_eq!(cache.inline_style_facts.len(), 1);
        assert_eq!(cache.inline_style_read_count, 2);
    }

    #[test]
    fn rootless_style_facts_follow_winning_axes_without_serializing_cssom() {
        use crate::css_style::{CssInlineStyleDeclarationState, CssomStyleAttribute};

        let mut host = test_host();
        let target = host.create_element("div");
        let mut cache = RootlessIntersectionGeometryCache::default();
        let state = CssInlineStyleDeclarationState {
            block: moli_css_parse::parse_declaration_block(
                "overflow: visible hidden; overflow-y: visible !important; inset-block: 1px",
            ),
            ..Default::default()
        };
        host.set_cssom_style_attribute(target, Box::new(CssomStyleAttribute::new(state)), None);
        let first = cache.inline_style_facts(&host, target);
        assert!(!first.overflow_clips);
        assert!(first.has_vertical_geometry_hint);
        assert!(!cache.inline_style_facts[&target].source.is_serialized());

        let parsed = style::moli_declaration_block::with_detached_style_context(|context| {
            crate::css_style::CssPropertyInput::cssom("overflow", "clip visible", false)
                .parse(context, None)
                .unwrap()
        });
        host.edit_cssom_style_attribute(target, |state| {
            state.block.set_parsed_property(parsed)
                == moli_css_parse::CssSetResult::ModifiedExisting
        });
        assert!(cache.inline_style_facts(&host, target).overflow_clips);
        assert!(!cache.inline_style_facts[&target].source.is_serialized());
        assert!(host.set_attribute(
            target,
            "style",
            "overflow: hidden; overflow: visible; top: bogus"
        ));
        let last = cache.inline_style_facts(&host, target);
        assert!(!last.overflow_clips);
        assert!(!last.has_vertical_geometry_hint);
    }

    #[test]
    fn rootless_flow_prefix_state_reuses_sibling_scans_and_clears_on_mutation() {
        let mut host = test_host();
        let parent = host.create_element("section");
        let mut children = Vec::new();
        for index in 0..64 {
            let child = host.create_element("div");
            if index % 2 == 0 {
                let text = host.create_text_node("content");
                assert!(host.append_child(child, text));
            }
            assert!(host.append_child(parent, child));
            children.push(child);
        }
        let mut cache = RootlessIntersectionGeometryCache::default();

        assert_eq!(
            rootless_previous_flow_unit_count(&mut cache, &host, children[63], 4096),
            32,
        );
        let cached_subtrees = cache.subtree_has_flow_content.len();
        assert_eq!(
            rootless_previous_flow_unit_count(&mut cache, &host, children[31], 4096),
            16,
        );
        assert_eq!(cache.subtree_has_flow_content.len(), cached_subtrees);

        let inserted = host.create_element("img");
        assert!(host.insert_before(parent, inserted, Some(children[0])));
        cache.clear();
        assert_eq!(
            rootless_previous_flow_unit_count(&mut cache, &host, children[63], 4096),
            33,
        );
    }
}
