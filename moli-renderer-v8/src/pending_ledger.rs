use slotmap::{DenseSlotMap, Key};

/// Target, kind and payload for one outstanding operation.
#[derive(Debug)]
pub(crate) struct PendingEntry<K, P, T> {
    target: T,
    kind: K,
    payload: P,
    order: u64,
}

impl<K: Copy, P, T: Copy> PendingEntry<K, P, T> {
    pub(crate) const fn target(&self) -> T {
        self.target
    }

    pub(crate) const fn kind(&self) -> K {
        self.kind
    }

    pub(crate) const fn payload(&self) -> &P {
        &self.payload
    }

    pub(crate) fn into_payload(self) -> P {
        self.payload
    }
}

/// Owner-local storage for outstanding operations. Routing and execution order
/// belong to the caller. A key identifies one lifetime of a payload.
#[derive(Debug)]
pub(crate) struct PendingLedger<I: Key, K, P, T> {
    // Most request families are idle. Allocate the slot map on first admission.
    pending: Option<DenseSlotMap<I, PendingEntry<K, P, T>>>,
    next_order: u64,
}

impl<I: Key, K, P, T> Default for PendingLedger<I, K, P, T> {
    fn default() -> Self {
        Self {
            pending: None,
            next_order: 0,
        }
    }
}

impl<I: Key, K: Copy + Eq, P, T: Copy + Eq> PendingLedger<I, K, P, T> {
    pub(crate) fn insert(&mut self, target: T, kind: K, payload: P) -> I {
        self.insert_with_key(target, kind, |_| payload)
    }

    pub(crate) fn insert_with_key(
        &mut self,
        target: T,
        kind: K,
        payload: impl FnOnce(I) -> P,
    ) -> I {
        let order = self.next_order;
        self.next_order = order.checked_add(1).expect("Pending task order overflow");
        self.pending
            .get_or_insert_with(DenseSlotMap::with_key)
            .insert_with_key(|key| PendingEntry {
                target,
                kind,
                payload: payload(key),
                order,
            })
    }

    pub(crate) fn pending(&self, key: I) -> Option<&PendingEntry<K, P, T>> {
        self.pending.as_ref()?.get(key)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &PendingEntry<K, P, T>> {
        self.pending.iter().flat_map(DenseSlotMap::values)
    }

    pub(crate) fn entries(&self) -> impl Iterator<Item = (I, &PendingEntry<K, P, T>)> {
        self.pending.iter().flat_map(DenseSlotMap::iter)
    }

    pub(crate) fn payload_mut(&mut self, key: I) -> Option<&mut P> {
        self.pending
            .as_mut()?
            .get_mut(key)
            .map(|pending| &mut pending.payload)
    }

    pub(crate) fn targets(&self) -> impl Iterator<Item = T> + '_ {
        self.iter().map(PendingEntry::target)
    }

    pub(crate) fn contains_target(&self, target: T) -> bool {
        self.targets().any(|pending| pending == target)
    }

    pub(crate) fn find_key(
        &self,
        target: T,
        kind: K,
        payload_matches: impl Fn(&P) -> bool,
    ) -> Option<I> {
        // Removing a dense slot can move the last entry into its place.
        self.entries()
            .filter(|(_, pending)| {
                pending.target() == target
                    && pending.kind() == kind
                    && payload_matches(pending.payload())
            })
            .min_by_key(|(_, pending)| pending.order)
            .map(|(key, _)| key)
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&PendingEntry<K, P, T>) -> bool) {
        self.retain_with_key(|_, entry| keep(entry));
    }

    pub(crate) fn retain_with_key(
        &mut self,
        mut keep: impl FnMut(I, &PendingEntry<K, P, T>) -> bool,
    ) {
        if let Some(pending) = &mut self.pending {
            pending.retain(|key, entry| keep(key, entry));
        }
    }

    pub(crate) fn clear(&mut self) {
        if let Some(pending) = &mut self.pending {
            pending.clear();
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pending.as_ref().is_none_or(DenseSlotMap::is_empty)
    }

    pub(crate) fn len(&self) -> usize {
        self.pending.as_ref().map_or(0, DenseSlotMap::len)
    }

    pub(crate) fn remove(&mut self, key: I) -> Option<PendingEntry<K, P, T>> {
        self.pending.as_mut()?.remove(key)
    }

    pub(crate) fn remove_exact(
        &mut self,
        key: I,
        target: T,
        kind: K,
    ) -> Option<PendingEntry<K, P, T>> {
        let pending = self.pending(key)?;
        if pending.target() != target || pending.kind() != kind {
            return None;
        }
        self.remove(key)
    }
}

pub(crate) type PendingRequests<I, P> = PendingLedger<I, (), P, ()>;

impl<I: Key, P> PendingRequests<I, P> {
    pub(crate) fn insert_request(&mut self, payload: P) -> I {
        self.insert((), (), payload)
    }

    pub(crate) fn publish_request(&mut self, payload: P, publish: impl FnOnce(I) -> bool) -> bool {
        let key = self.insert_request(payload);
        let published = publish(key);
        if !published {
            self.remove(key);
        }
        published
    }

    pub(crate) fn take_request(&mut self, key: I) -> Option<P> {
        self.remove(key).map(PendingEntry::into_payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slotmap::DefaultKey;

    #[test]
    fn coalescing_keeps_the_earliest_task_after_a_dense_slot_moves() {
        let mut ledger = PendingLedger::<DefaultKey, _, _, _>::default();
        let unrelated = ledger.insert(0, (), ());
        let earliest = ledger.insert(1, (), ());
        let later = ledger.insert(1, (), ());
        assert!(ledger.remove(unrelated).is_some());
        assert_eq!(ledger.find_key(1, (), |_| true), Some(earliest));
        assert!(ledger.remove(earliest).is_some());
        assert_eq!(ledger.find_key(1, (), |_| true), Some(later));
    }

    #[test]
    fn ledger_rejects_old_keys_and_checks_the_exact_target() {
        let mut ledger = PendingLedger::<DefaultKey, _, _, _>::default();
        let first = ledger.insert(1, 'f', "first");
        assert!(ledger.remove_exact(first, 2, 'f').is_none());
        assert!(ledger.remove_exact(first, 1, 's').is_none());
        assert_eq!(
            ledger.remove_exact(first, 1, 'f').unwrap().into_payload(),
            "first"
        );

        let replacement = ledger.insert(1, 'f', "replacement");
        assert_ne!(replacement, first);
        assert!(ledger.remove_exact(first, 1, 'f').is_none());
        assert_eq!(
            ledger
                .remove_exact(replacement, 1, 'f')
                .unwrap()
                .into_payload(),
            "replacement"
        );
    }

    #[test]
    fn request_ledger_consumes_each_key_once() {
        let mut requests = PendingRequests::<DefaultKey, _>::default();
        let first = requests.insert_request("first");
        let second = requests.insert_request("second");
        assert_eq!(requests.take_request(first), Some("first"));
        let replacement = requests.insert_request("replacement");

        assert_eq!(requests.take_request(first), None);
        assert_eq!(requests.take_request(replacement), Some("replacement"));
        assert_eq!(requests.take_request(second), Some("second"));
        assert!(requests.is_empty());
    }

    #[test]
    fn rejected_publication_releases_the_pending_request() {
        let mut requests = PendingRequests::<DefaultKey, _>::default();
        let mut rejected = None;
        assert!(!requests.publish_request("undeliverable", |key| {
            rejected = Some(key);
            false
        }));
        assert!(requests.is_empty());

        let mut delivered = None;
        assert!(requests.publish_request("delivered", |key| {
            delivered = Some(key);
            true
        }));
        assert_ne!(rejected, delivered);
        assert_eq!(requests.take_request(rejected.unwrap()), None);
        assert_eq!(requests.take_request(delivered.unwrap()), Some("delivered"));
    }
}
