use std::cell::{Cell, RefCell};

use indexmap::IndexMap;

use super::{DomHandle, DomHost, StyleInvalidationScope, state::MAX_PENDING_RESTYLES};

#[derive(Clone, Copy)]
pub(crate) enum AnimationRestyleScope {
    /// A rendering update consumes all work, including nested shadow trees.
    Tick,
    /// getAnimations() observes one ordinary DOM subtree before the next tick.
    Query(DomHandle),
}

#[derive(Default)]
pub(super) struct AnimationRestyles {
    // None requires a full walk within the requested scope.
    pending: RefCell<Option<IndexMap<DomHandle, StyleInvalidationScope>>>,
    // Only the last settled subtree is remembered. The effect index, playback
    // state and target membership are still consulted on every query.
    observed: Cell<Option<DomHandle>>,
}

impl AnimationRestyles {
    pub(super) fn invalidate_all(&self) {
        self.observed.set(None);
        self.pending.replace(None);
    }

    pub(super) fn note(&self, handle: DomHandle, scope: StyleInvalidationScope) {
        // A second mutation can hit an existing entry or a pending full walk.
        self.observed.set(None);
        let mut pending = self.pending.borrow_mut();
        if let Some(targets) = pending.as_mut() {
            let target = targets.entry(handle).or_insert(scope);
            *target = (*target).max(scope);
            if targets.len() > MAX_PENDING_RESTYLES {
                *pending = None;
            }
        }
    }

    pub(super) fn include_descendants(&self, handle: DomHandle, affected: impl FnOnce() -> bool) {
        if let Some(targets) = self.pending.borrow_mut().as_mut()
            && let Some(scope) = targets.get_mut(&handle)
            && *scope == StyleInvalidationScope::Element
            && affected()
        {
            self.observed.set(None);
            *scope = StyleInvalidationScope::Subtree;
        }
    }

    /// Called after native invalidation, with fixed DOM and style inputs.
    /// Preparing an element can widen its restyle to include descendants.
    pub(super) fn targets(
        &self,
        host: &DomHost,
        document: DomHandle,
        scope: AnimationRestyleScope,
        mut prepare: impl FnMut(DomHandle),
    ) -> Vec<DomHandle> {
        if let AnimationRestyleScope::Query(root) = scope
            && self
                .observed
                .get()
                .is_some_and(|ancestor| host.dom().contains(ancestor, root))
        {
            return Vec::new();
        }

        let elements = self
            .pending
            .borrow()
            .iter()
            .flat_map(|pending| {
                pending.iter().filter_map(|(&handle, &kind)| {
                    (kind == StyleInvalidationScope::Element && scope.may_affect(host, handle))
                        .then_some(handle)
                })
            })
            .collect::<Vec<_>>();
        for handle in elements {
            if host.is_connected(handle) {
                prepare(handle);
            }
        }

        let roots = self.pending.borrow().as_ref().map(|pending| {
            pending
                .iter()
                .filter_map(|(&handle, &kind)| {
                    if !host.is_connected(handle)
                        || host.owner_document_handle(handle) != Some(document)
                    {
                        return None;
                    }
                    scope.intersect(host, handle, kind).map(|root| (root, kind))
                })
                .collect::<Vec<_>>()
        });
        let mut targets = Vec::new();
        if let Some(roots) = roots {
            scope.expand_roots(host, roots, &mut targets);
        } else {
            let root = match scope {
                AnimationRestyleScope::Tick => document,
                AnimationRestyleScope::Query(root) => root,
            };
            scope.extend(host, root, &mut targets);
        }
        match scope {
            AnimationRestyleScope::Tick => {
                self.observed.set(None);
                self.pending.replace(Some(IndexMap::new()));
            }
            AnimationRestyleScope::Query(root) => self.observed.set(Some(root)),
        }
        targets
    }
}

impl AnimationRestyleScope {
    // An element restyle may expand to descendants during preparation. A
    // shadow branch may also reach a seemingly unrelated light child via slots.
    fn may_affect(self, host: &DomHost, handle: DomHandle) -> bool {
        let Self::Query(root) = self else { return true };
        host.dom().contains(root, handle)
            || host
                .dom()
                .is_host_including_inclusive_ancestor(handle, root)
            || host.containing_shadow_root(handle).is_some()
    }

    fn intersect(
        self,
        host: &DomHost,
        mut handle: DomHandle,
        kind: StyleInvalidationScope,
    ) -> Option<DomHandle> {
        if kind == StyleInvalidationScope::Subtree {
            // Slotted light children inherit through the shadow branch.
            // Widen through forwarded slots before intersecting the DOM scope.
            while let Some(shadow) = host.containing_shadow_root(handle)
                && host
                    .shadow_including_subtree(handle)
                    .any(|h| host.is_html_element_named(h, "slot"))
                && let Some(parent) = host.shadow_root_host(shadow)
            {
                handle = parent;
            }
            if let Self::Query(root) = self
                && host
                    .dom()
                    .is_host_including_inclusive_ancestor(handle, root)
            {
                return Some(root);
            }
        }
        match self {
            Self::Query(root) if !host.dom().contains(root, handle) => None,
            _ => Some(handle),
        }
    }

    /// Ancestors precede descendants. After clipping, several dirty roots
    /// can coincide or fall entirely inside an earlier subtree.
    fn expand_roots(
        self,
        host: &DomHost,
        mut roots: Vec<(DomHandle, StyleInvalidationScope)>,
        targets: &mut Vec<DomHandle>,
    ) {
        roots.sort_unstable_by(|(a, kind_a), (b, kind_b)| {
            host.compare_handles_in_shadow_including_tree_order(*a, *b)
                .then_with(|| kind_b.cmp(kind_a))
        });
        let mut covered = None;
        for (root, kind) in roots {
            if covered.is_some_and(|ancestor| {
                host.dom()
                    .is_host_including_inclusive_ancestor(ancestor, root)
            }) {
                continue;
            }
            if kind == StyleInvalidationScope::Subtree {
                self.extend(host, root, targets);
                covered = Some(root);
            } else if host.element(root).is_some() {
                targets.push(root);
            }
        }
    }

    fn extend(self, host: &DomHost, root: DomHandle, targets: &mut Vec<DomHandle>) {
        let element = |&handle: &DomHandle| host.element(handle).is_some();
        match self {
            Self::Tick => targets.extend(host.shadow_including_subtree(root).filter(element)),
            Self::Query(_) => {
                targets.extend(host.dom().light_subtree_handles(root, true).filter(element))
            }
        }
    }
}
