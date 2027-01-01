use std::{fmt, num::NonZeroU64, sync::Arc};

use parking_lot::Mutex;

use super::{
    PendingRendererOutputRecord, RendererOutputCursor, RendererOutputFence,
    RendererOutputPublication, RendererOutputRecord, RendererOutputStreamCloseReason,
    RendererOutputStreamControl, RendererOutputStreamIdentity, RendererOutputTransportSender,
};

struct RendererTurnOutputJournalState {
    stream: RendererOutputStreamIdentity,
    next_sequence: NonZeroU64,
    last_published_sequence: Option<NonZeroU64>,
    records: Vec<PendingRendererOutputRecord>,
    transport: Option<RendererOutputTransportSender>,
    reserved_transport: Option<RendererOutputTransportSender>,
    closed: bool,
    deferred_publications: Vec<RendererOutputPublication>,
    deferred_close: Option<RendererOutputStreamControl>,
}

impl fmt::Debug for RendererTurnOutputJournalState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Records can hold live renderer handles. Keep their formatting out of the journal lock.
        f.debug_struct("RendererTurnOutputJournalState")
            .field("stream", &self.stream)
            .field("next_sequence", &self.next_sequence)
            .field("last_published_sequence", &self.last_published_sequence)
            .field("pending_records", &self.records.len())
            .field("deferred_publications", &self.deferred_publications.len())
            .field("closed", &self.closed)
            .finish_non_exhaustive()
    }
}

impl RendererTurnOutputJournalState {
    fn append(&mut self, records: impl IntoIterator<Item = PendingRendererOutputRecord>) {
        let start = self.records.len();
        self.records.extend(records);
        for record in &self.records[start..] {
            record.publish_page_source();
        }
    }
}

/// Shared journal for one exact renderer output stream.
///
/// Page producers append on their owner lane and settle once per selected
/// turn. Worker producers may run on worker/service threads, so stream
/// sequencing and channel admission share this mutex. Holding the lock through
/// `send()` is intentional: two concurrent worker facts must not allocate
/// sequence 1/2 and then enter the transport in 2/1 order.
#[derive(Clone, Debug)]
pub(crate) struct RendererTurnOutputJournal {
    state: Arc<Mutex<RendererTurnOutputJournalState>>,
}

/// Move-owned records reserved at one exact stream sequence but not yet
/// published. Realm enrichment runs on this value after the journal mutex is
/// released, so an Inspector callback can never re-enter the same journal
/// while its state lock is held.
pub(crate) struct PendingRendererOutputPublication {
    cursor: RendererOutputCursor,
    records: Vec<PendingRendererOutputRecord>,
}

impl PendingRendererOutputPublication {
    pub(crate) fn records_mut(&mut self) -> &mut [PendingRendererOutputRecord] {
        &mut self.records
    }

    pub(crate) fn finish(self) -> RendererOutputPublication {
        let records = self
            .records
            .into_iter()
            .map(|record| {
                record.resolve().unwrap_or_else(|_| {
                    panic!("renderer output publication cannot retain unresolved realm identities")
                })
            })
            .collect();
        RendererOutputPublication::new(self.cursor, records)
    }
}

impl RendererTurnOutputJournal {
    pub(crate) fn new(stream: RendererOutputStreamIdentity) -> Self {
        Self {
            state: Arc::new(Mutex::new(RendererTurnOutputJournalState {
                stream,
                next_sequence: NonZeroU64::MIN,
                last_published_sequence: None,
                records: Vec::new(),
                transport: None,
                reserved_transport: None,
                closed: false,
                deferred_publications: Vec::new(),
                deferred_close: None,
            })),
        }
    }

    pub(crate) fn new_with_transport(
        stream: RendererOutputStreamIdentity,
        transport: RendererOutputTransportSender,
    ) -> Self {
        let journal = Self::new(stream);
        journal.bind_transport(transport);
        journal
    }

    pub(crate) fn stream(&self) -> RendererOutputStreamIdentity {
        self.state.lock().stream
    }

    pub(crate) fn last_published_cursor(&self) -> Option<RendererOutputCursor> {
        let state = self.state.lock();
        state
            .last_published_sequence
            .map(|sequence| RendererOutputCursor::new(state.stream, sequence))
    }

    /// Exports one already-published cursor to an independent completion
    /// channel while retaining the stream's protocol-side retirement state.
    pub(crate) fn declare_fence(&self, cursor: RendererOutputCursor) -> RendererOutputFence {
        let state = self.state.lock();
        assert!(
            !state.closed,
            "renderer output fence must be declared before stream closure"
        );
        assert_eq!(
            cursor.stream(),
            state.stream,
            "renderer output fence must belong to its declaring journal"
        );
        assert!(
            state
                .last_published_sequence
                .is_some_and(|sequence| sequence.get() >= cursor.sequence()),
            "renderer output fence cannot name an unpublished cursor"
        );
        // Declaration occurs while holding the same stream lock used by
        // publication and Close, so the transport observes a deterministic
        // publication -> declaration -> close order.
        RendererOutputFence::declare(cursor, state.transport.clone())
    }

    pub(crate) fn transport_is_bound(&self) -> bool {
        self.state.lock().transport.is_some()
    }

    pub(crate) fn append(&self, record: PendingRendererOutputRecord) {
        let mut state = self.state.lock();
        assert!(
            !state.closed,
            "renderer output cannot be appended after stream closure"
        );
        state.append([record]);
    }

    pub(crate) fn append_records(
        &self,
        records: impl IntoIterator<Item = PendingRendererOutputRecord>,
    ) {
        let mut state = self.state.lock();
        assert!(
            !state.closed,
            "renderer output cannot be appended after stream closure"
        );
        state.append(records);
    }

    /// Appends one non-empty owner-command batch and atomically captures the
    /// cursor of the publication that must contain it.
    pub(crate) fn append_command_records(
        &self,
        records: Vec<PendingRendererOutputRecord>,
    ) -> RendererOutputCursor {
        assert!(
            !records.is_empty(),
            "renderer command output cursor requires at least one record"
        );
        let mut state = self.state.lock();
        assert!(
            !state.closed,
            "renderer output cannot be appended after stream closure"
        );
        let expected_cursor = RendererOutputCursor::new(state.stream, state.next_sequence);
        state.append(records);
        expected_cursor
    }

    #[cfg(test)]
    pub(crate) fn settle(&self) -> Option<RendererOutputPublication> {
        let mut state = self.state.lock();
        Self::settle_locked(&mut state)
    }

    pub(crate) fn take_unpublished_records_for_initial_context_adoption(
        &self,
    ) -> anyhow::Result<Vec<PendingRendererOutputRecord>> {
        let mut state = self.state.lock();
        anyhow::ensure!(
            !state.closed,
            "initial Context adoption requires a live stream"
        );
        // Modal prefixes retain their already-published cursors. Only the
        // unpublished tail is placed after Inspector context registration.
        Ok(std::mem::take(&mut state.records))
    }

    pub(crate) fn take_pending_for_resolution(&self) -> Option<PendingRendererOutputPublication> {
        let mut state = self.state.lock();
        Self::take_pending_locked(&mut state)
    }

    /// Freezes and admits the records produced so far without ending the
    /// enclosing Page turn.
    ///
    /// Most Page output is published when its owner turn returns. A modal
    /// JavaScript dialog and a V8 debugger pause deliberately suspend that
    /// return while protocol must remain able to observe and resolve the
    /// suspension. Those two production boundaries flush their exact prefix
    /// through this method; later records in the same physical turn continue
    /// at the next stream sequence.
    pub(crate) fn publish_pending(&self) -> Option<RendererOutputCursor> {
        let mut state = self.state.lock();
        Self::publish_pending_locked(&mut state)
    }

    pub(crate) fn publish_pending_before_modal_wait(&self) -> Option<RendererOutputCursor> {
        let mut state = self.state.lock();
        // An unadopted Page without a creation predecessor must keep ordinary
        // records after its Inspector context registration.
        if state.transport.is_none()
            && !state
                .records
                .iter()
                .any(|record| Self::is_modal_dependency(record.item()))
        {
            return None;
        }
        Self::publish_pending_locked(&mut state)
    }

    fn publish_pending_locked(
        state: &mut RendererTurnOutputJournalState,
    ) -> Option<RendererOutputCursor> {
        let publication = Self::settle_locked(state)?;
        let cursor = publication.cursor();
        let modal_prefix = Self::contains_modal_dependency(&publication);
        if let Some(transport) = state.transport.as_ref() {
            // A closed transport means the protocol owner has already
            // retired. The concrete prefix is still settled at `cursor`; it
            // must not be put back into the journal and rediscovered by a
            // later owner turn.
            let _ = publication.publish_to(transport);
        } else {
            state.deferred_publications.push(publication);
            if modal_prefix && let Some(transport) = state.reserved_transport.take() {
                Self::bind_transport_locked(state, transport);
            }
        }
        Some(cursor)
    }

    /// Admit a prefix whose cursor was already allocated by
    /// `take_pending_for_resolution`. Resolution updates Inspector mirrors
    /// outside the journal lock and must not allocate a second cursor.
    /// Publication and its retention lease share this lock, so retirement
    /// cannot close the stream between admitting the prefix and its fence.
    #[cfg(feature = "devtools")]
    pub(crate) fn publish_resolved_prefix_and_declare_fence(
        &self,
        publication: RendererOutputPublication,
    ) -> Option<RendererOutputFence> {
        let mut state = self.state.lock();
        let cursor = publication.cursor();
        assert_eq!(cursor.stream(), state.stream);
        if state.closed {
            return None;
        }
        assert!(
            state
                .last_published_sequence
                .is_some_and(|sequence| sequence.get() >= cursor.sequence()),
            "renderer output fence cannot name an unpublished cursor"
        );
        if let Some(transport) = state.transport.as_ref() {
            publication.publish_to(transport).ok()?;
        } else {
            state.deferred_publications.push(publication);
        }
        Some(RendererOutputFence::declare(
            cursor,
            state.transport.clone(),
        ))
    }

    #[cfg(feature = "devtools")]
    /// Atomically appends and publishes one already-resolved producer batch.
    ///
    /// A DevTools session response is a terminal renderer observation, not a
    /// command-side acknowledgement. Admitting it through the same journal as
    /// that session's notifications keeps their producer order without a
    /// second completion sequencer. The returned fence names the terminal
    /// batch itself so the command completion cannot release post-response
    /// owner actions before protocol ingress admits that batch. `None` means
    /// the exact attachment stream was closed, unbound, or rejected the
    /// publication before it could take ownership of the records.
    pub(crate) fn try_publish_terminal_records_and_declare_fence(
        &self,
        records: impl IntoIterator<Item = PendingRendererOutputRecord>,
    ) -> Option<RendererOutputFence> {
        let records = records.into_iter().collect::<Vec<_>>();
        assert!(
            !records.is_empty(),
            "renderer output publication must contain at least one record"
        );
        let mut state = self.state.lock();
        if state.closed {
            return None;
        }
        // A terminal response cannot settle against a deferred publication:
        // the DevTools session has no adapter-reply fallback if later
        // transport admission fails.
        let transport = state.transport.clone()?;
        state.append(records);
        let publication = Self::settle_locked(&mut state)
            .expect("newly appended renderer output records must settle")
            .with_terminal_response_admission();
        let cursor = publication.cursor();
        // Once this exact publication is rejected, the bounded transport is
        // terminal. Report the rejection to the response authority instead
        // of manufacturing a fence and falsely settling the frontend call.
        if publication.publish_to(&transport).is_err() {
            return None;
        }
        Some(RendererOutputFence::declare(cursor, Some(transport)))
    }

    fn settle_locked(
        state: &mut RendererTurnOutputJournalState,
    ) -> Option<RendererOutputPublication> {
        Self::take_pending_locked(state).map(PendingRendererOutputPublication::finish)
    }

    fn take_pending_locked(
        state: &mut RendererTurnOutputJournalState,
    ) -> Option<PendingRendererOutputPublication> {
        assert!(
            !state.closed,
            "renderer output stream cannot settle after closure"
        );
        if state.records.is_empty() {
            return None;
        }
        let cursor = Self::reserve_cursor_locked(state);
        let records = std::mem::take(&mut state.records);
        Some(PendingRendererOutputPublication { cursor, records })
    }

    fn reserve_cursor_locked(state: &mut RendererTurnOutputJournalState) -> RendererOutputCursor {
        let sequence = state.next_sequence;
        state.next_sequence = NonZeroU64::new(
            sequence
                .get()
                .checked_add(1)
                .expect("renderer output stream sequence exhausted"),
        )
        .expect("renderer output stream sequence wrapped to zero");
        state.last_published_sequence = Some(sequence);
        RendererOutputCursor::new(state.stream, sequence)
    }

    /// Publishes one already-resolved Worker fact at its production boundary.
    ///
    /// Page turns use [`Self::append`] plus [`Self::settle`]; Worker streams
    /// have no enclosing Page turn, so this operation is their atomic
    /// append/settle/admit boundary.
    pub(crate) fn publish_record(&self, record: RendererOutputRecord) {
        assert!(
            self.try_publish_record(record),
            "renderer output cannot be published after stream closure"
        );
    }

    /// Asynchronous resource completion can race retirement of its observer.
    /// The same stream lock admits the record or observes terminal retirement.
    pub(crate) fn try_publish_record(&self, record: RendererOutputRecord) -> bool {
        let mut state = self.state.lock();
        if state.closed {
            return false;
        }
        let cursor = Self::reserve_cursor_locked(&mut state);
        let publication = RendererOutputPublication::new(cursor, vec![record]);
        if let Some(transport) = state.transport.as_ref() {
            // A closed channel means the protocol owner has already retired.
            // The renderer stream remains settled and must not resurrect the
            // record on a later transport.
            let _ = publication.publish_to(transport);
        } else {
            // Keep the already sequenced concrete batch frozen until the
            // browser context binds its protocol transport.
            state.deferred_publications.push(publication);
        }
        true
    }

    #[cfg(feature = "molio")]
    pub(crate) fn take_closed_popup_actions(&self) -> Vec<super::RendererOwnerAction> {
        let mut state = self.state.lock();
        debug_assert!(state.closed);
        std::mem::take(&mut state.deferred_publications)
            .into_iter()
            .flat_map(RendererOutputPublication::into_records)
            .filter_map(|record| match record.into_parts().1 {
                super::RendererOutputItem::OwnerAction(action) => Some(action),
                _ => None,
            })
            .collect()
    }

    /// Binds the browser-context protocol transport to a stream that may have
    /// produced facts before a CDP connection installed its receiver.
    pub(crate) fn bind_transport(&self, transport: RendererOutputTransportSender) {
        let mut state = self.state.lock();
        Self::bind_transport_locked(&mut state, transport);
    }

    /// Protocol has reserved this Page, but Inspector adoption may still need
    /// its renderer thread. Only a modal prefix activates delivery early;
    /// ordinary creator-script records retain their context-registration order.
    pub(crate) fn reserve_transport_for_initial_context(
        &self,
        transport: RendererOutputTransportSender,
    ) {
        let mut state = self.state.lock();
        if let Some(existing) = state
            .transport
            .as_ref()
            .or(state.reserved_transport.as_ref())
        {
            assert!(
                existing.same_channel(&transport),
                "one transport per renderer stream"
            );
        }
        if state.transport.is_some() {
            return;
        }
        state.reserved_transport = Some(transport);
        if state
            .deferred_publications
            .iter()
            .any(Self::contains_modal_dependency)
        {
            let transport = state
                .reserved_transport
                .take()
                .expect("reserved initial transport");
            Self::bind_transport_locked(&mut state, transport);
        }
    }

    fn contains_modal_dependency(publication: &RendererOutputPublication) -> bool {
        publication
            .records()
            .iter()
            .any(|record| Self::is_modal_dependency(record.item()))
    }

    fn is_modal_dependency(item: &super::RendererOutputItem) -> bool {
        matches!(
            item,
            super::RendererOutputItem::OwnerAction(
                crate::runtime::RendererOwnerAction::JavaScriptDialog(_)
                    | crate::runtime::RendererOwnerAction::Popup(_)
                    | crate::runtime::RendererOwnerAction::SubresourceFetchPause {
                        network_pause: Some(_),
                        ..
                    }
            )
        )
    }

    fn bind_transport_locked(
        state: &mut RendererTurnOutputJournalState,
        transport: RendererOutputTransportSender,
    ) {
        if let Some(existing) = state.transport.as_ref() {
            assert!(
                existing.same_channel(&transport),
                "renderer output stream cannot be rebound to a different transport"
            );
            return;
        }
        // Binding is a one-shot stream-lifecycle transition, including for a
        // stream which already retired before protocol transport existed.
        // Record it before the first send: a closed receiver is a terminal
        // protocol boundary, not permission to replay Opened or a concrete
        // prefix into a later, unrelated transport.
        state.transport = Some(transport.clone());
        state.reserved_transport = None;
        let opened = RendererOutputStreamControl::Opened {
            stream: state.stream,
        };
        if transport.send(opened.into()).is_err() {
            return;
        }
        for publication in &state.deferred_publications {
            if publication.clone().publish_to(&transport).is_err() {
                return;
            }
        }
        state.deferred_publications.clear();
        if !state.records.is_empty() {
            let publication =
                Self::settle_locked(state).expect("pre-transport renderer records must settle");
            if publication.publish_to(&transport).is_err() {
                return;
            }
        }
        if let Some(control) = state.deferred_close.take() {
            let _ = transport.send(control.into());
        }
    }

    fn close_locked(
        state: &mut RendererTurnOutputJournalState,
        reason: RendererOutputStreamCloseReason,
    ) -> RendererOutputStreamControl {
        assert!(
            state.records.is_empty(),
            "renderer output stream cannot close with unsettled records"
        );
        assert!(!state.closed, "renderer output stream closed twice");
        state.closed = true;
        RendererOutputStreamControl::Closed {
            stream: state.stream,
            last_published_sequence: state.last_published_sequence,
            reason,
        }
    }

    pub(crate) fn retire(&self, reason: RendererOutputStreamCloseReason) {
        // Context teardown is itself the final owner-lane turn and may append
        // a terminal lifecycle record. Freeze that record before closing the
        // stream so protocol ingress always observes:
        //
        //     final publication -> Closed(last_published_sequence)
        //
        // `settle()` also rejects unresolved records, preventing teardown from
        // laundering an unfinished producer turn into a valid stream close.
        let mut state = self.state.lock();
        let final_publication = Self::settle_locked(&mut state);
        let control = Self::close_locked(&mut state, reason);
        if let Some(transport) = state.transport.as_ref() {
            if let Some(publication) = final_publication {
                let _ = publication.publish_to(transport);
            }
            // A closed channel means the protocol attachment/runtime already
            // reached its terminal boundary. Page teardown must still retire
            // its local stream state without turning normal shutdown into a
            // process-fatal invariant.
            let _ = transport.send(control.into());
        } else {
            // A stream may finish before protocol installs a transport (for
            // example, a short-lived worker created during connection setup).
            // Preserve the final concrete fact and close boundary for ordered
            // late transport binding; do not synthesize them from live state.
            if let Some(publication) = final_publication {
                state.deferred_publications.push(publication);
            }
            state.deferred_close = Some(control);
        }
    }

    #[cfg(test)]
    pub(crate) fn pending_len(&self) -> usize {
        self.state.lock().records.len()
    }
}
