use std::collections::{BTreeMap, BTreeSet};

use crate::frame::FrameHistory;
use crate::{
    NavigationHistoryEntryKey, SessionHistoryContextId, SessionHistoryEntry,
    SessionHistoryPosition, SessionHistoryStepId,
};
use crate::{SessionHistoryContextChange, SessionHistoryRevision, SessionHistoryTraversalPlan};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemovedSessionHistoryStep {
    /// Index before any steps were removed.
    pub index: usize,
    pub step: SessionHistoryStepId,
    /// Closest preceding step that survived the entire removal.
    pub predecessor: SessionHistoryStepId,
}

/// Each frame owns its entry chain. The traversable owns their commit order
/// and one cursor, including opaque steps supplied by the browser. Step IDs
/// survive compaction and never double as indices into a frame's chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JointSessionHistory {
    revision: SessionHistoryRevision,
    steps: Vec<SessionHistoryStepId>,
    current: usize,
    frames: BTreeMap<SessionHistoryContextId, FrameHistory>,
}

impl Default for JointSessionHistory {
    fn default() -> Self {
        Self::new(SessionHistoryPosition::INITIAL)
    }
}

impl JointSessionHistory {
    pub fn new(position: SessionHistoryPosition) -> Self {
        Self {
            revision: SessionHistoryRevision::allocate(),
            steps: (0..position.length)
                .map(|_| SessionHistoryStepId::allocate())
                .collect(),
            current: position.index,
            frames: BTreeMap::new(),
        }
    }

    pub fn position(&self) -> SessionHistoryPosition {
        SessionHistoryPosition {
            index: self.current,
            length: self.steps.len(),
        }
    }

    pub fn current_step(&self) -> SessionHistoryStepId {
        self.steps[self.current]
    }

    pub fn entry(&self, context: SessionHistoryContextId) -> Option<&SessionHistoryEntry> {
        self.frames.get(&context)?.entry_at(self.current)
    }

    /// Attaching an initial document adds no step. Its entry is also active at
    /// other steps in the same parent Document, including its forward history.
    pub fn attach(
        &mut self,
        context: SessionHistoryContextId,
        parent: Option<SessionHistoryContextId>,
        entry: SessionHistoryEntry,
    ) {
        if self.entry(context).is_some() {
            return;
        }
        let length = self.steps.len();
        let ranges = parent
            .and_then(|id| self.frames.get(&id))
            .and_then(|frame| frame.document_ranges(self.current, length));
        let frame = self.frames.entry(context).or_default();
        frame.parent = parent;
        if let Some(ranges) = ranges {
            for range in ranges {
                frame.attach(range, &entry, length);
            }
        } else {
            frame.attach(self.current..self.current + 1, &entry, length);
        }
    }

    pub fn push(&mut self, context: SessionHistoryContextId, entry: SessionHistoryEntry) {
        let next = self.current + 1;
        if next < self.steps.len() {
            self.steps.truncate(next);
            for frame in self.frames.values_mut() {
                frame.truncate(next);
            }
            self.discard_empty_frames();
        }
        if self
            .entry(context)
            .is_some_and(|old| old.document != entry.document)
        {
            for child in self.descendants(context) {
                self.frames.get_mut(&child).unwrap().end_document(next);
            }
        }
        self.frames.entry(context).or_default().push(next, entry);
        self.steps.push(SessionHistoryStepId::allocate());
        self.current = next;
        self.revision = SessionHistoryRevision::allocate();
    }

    pub fn replace(&mut self, context: SessionHistoryContextId, entry: SessionHistoryEntry) {
        if self.entry(context) == Some(&entry) {
            return;
        }
        let length = self.steps.len();
        let retired = self
            .frames
            .entry(context)
            .or_default()
            .replace(self.current, entry, length);
        if !retired.is_empty() {
            for child in self.descendants(context) {
                let frame = self.frames.get_mut(&child).unwrap();
                for range in &retired {
                    frame.clear_range(range.clone(), length);
                }
            }
        }
        self.revision = SessionHistoryRevision::allocate();
    }

    pub fn contains_step(&self, step: SessionHistoryStepId) -> bool {
        self.steps.contains(&step)
    }

    fn index_of(&self, step: SessionHistoryStepId) -> Option<usize> {
        self.steps.iter().position(|&id| id == step)
    }

    pub fn step_by_delta(&self, delta: i64) -> Option<SessionHistoryStepId> {
        self.relative_step(self.current, delta)
    }

    /// Resolve queued relative work without changing even a temporary cursor.
    pub fn step_by_delta_from(
        &self,
        source: SessionHistoryStepId,
        delta: i64,
    ) -> Option<SessionHistoryStepId> {
        self.relative_step(self.index_of(source)?, delta)
    }

    fn relative_step(&self, source: usize, delta: i64) -> Option<SessionHistoryStepId> {
        let index = i64::try_from(source).ok()?.checked_add(delta)?;
        self.steps.get(usize::try_from(index).ok()?).copied()
    }

    pub fn delta_to(&self, target: SessionHistoryStepId) -> Option<i64> {
        let next = self.index_of(target)?;
        Some(i64::try_from(next).ok()? - i64::try_from(self.current).ok()?)
    }

    pub fn steps_for_entry(
        &self,
        context: SessionHistoryContextId,
        key: &NavigationHistoryEntryKey,
    ) -> Vec<usize> {
        let Some(frame) = self.frames.get(&context) else {
            return Vec::new();
        };
        frame
            .entry_ranges(key, self.steps.len())
            .flatten()
            .collect()
    }

    /// An entry can span several joint steps made by other frames. Traversal
    /// chooses the nearest such step, preserving intervening frame history.
    pub fn step_for_entry(
        &self,
        context: SessionHistoryContextId,
        key: &NavigationHistoryEntryKey,
    ) -> Option<SessionHistoryStepId> {
        let frame = self.frames.get(&context)?;
        let mut previous = None;
        for range in frame.entry_ranges(key, self.steps.len()) {
            if range.start > self.current {
                return previous.or(Some(self.steps[range.start]));
            }
            previous = Some(self.steps[self.current.min(range.end - 1)]);
        }
        previous
    }

    pub fn entry_at(
        &self,
        target: SessionHistoryStepId,
        context: SessionHistoryContextId,
    ) -> Option<&SessionHistoryEntry> {
        self.frames.get(&context)?.entry_at(self.index_of(target)?)
    }

    /// Materialize a joint view only when the caller needs all frames.
    pub fn entries_at(
        &self,
        target: SessionHistoryStepId,
    ) -> Option<BTreeMap<SessionHistoryContextId, SessionHistoryEntry>> {
        let index = self.index_of(target)?;
        Some(
            self.frames
                .iter()
                .filter_map(|(&context, frame)| Some((context, frame.entry_at(index)?.clone())))
                .collect(),
        )
    }

    /// Capture the complete joint transition before an adapter runs admission.
    pub fn plan_traversal(
        &self,
        target: SessionHistoryStepId,
    ) -> Option<SessionHistoryTraversalPlan> {
        let next = self.index_of(target)?;
        let delta = i64::try_from(next).ok()? - i64::try_from(self.current).ok()?;
        let mut changes = Vec::new();
        let mut target_entries = BTreeMap::new();
        for (&context, frame) in &self.frames {
            let from = frame.entry_at(self.current);
            let to = frame.entry_at(next);
            if from != to {
                changes.push(SessionHistoryContextChange {
                    context,
                    from: from.cloned(),
                    to: to.cloned(),
                });
            }
            if let Some(entry) = to {
                target_entries.insert(context, entry.clone());
            }
        }
        Some(SessionHistoryTraversalPlan {
            revision: self.revision,
            source_step: self.current_step(),
            target_step: target,
            delta,
            changes,
            target_entries,
        })
    }

    pub fn is_traversal_plan_current(&self, plan: &SessionHistoryTraversalPlan) -> bool {
        self.validated_target(plan).is_some()
    }

    fn validated_target(&self, plan: &SessionHistoryTraversalPlan) -> Option<usize> {
        if self.revision != plan.revision || self.current_step() != plan.source_step {
            return None;
        }
        let next = self.index_of(plan.target_step)?;
        // Compare borrowed transitions in context order. A newly attached
        // frame present with the same entry at both ends has no transition.
        let actual = self.frames.iter().filter_map(|(&context, frame)| {
            let from = frame.entry_at(self.current);
            let to = frame.entry_at(next);
            (from != to).then_some((context, from, to))
        });
        let expected = plan
            .changes
            .iter()
            .map(|change| (change.context, change.from.as_ref(), change.to.as_ref()));
        actual.eq(expected).then_some(next)
    }

    /// Commit exactly the admitted proposal. A stale plan cannot be repaired
    /// by silently resolving its target again; admission must be restarted.
    pub fn commit_traversal(&mut self, plan: &SessionHistoryTraversalPlan) -> Option<i64> {
        self.current = self.validated_target(plan)?;
        self.revision = SessionHistoryRevision::allocate();
        Some(plan.delta)
    }

    pub fn contains_entry(
        &self,
        context: SessionHistoryContextId,
        key: &NavigationHistoryEntryKey,
    ) -> bool {
        self.frames
            .get(&context)
            .is_some_and(|frame| frame.entry_ranges(key, self.steps.len()).next().is_some())
    }

    pub fn has_context_entries(&self, context: SessionHistoryContextId) -> bool {
        self.frames
            .get(&context)
            .is_some_and(|frame| frame.entries(self.steps.len()).next().is_some())
    }

    pub fn context_entries(
        &self,
        context: SessionHistoryContextId,
    ) -> Vec<(SessionHistoryStepId, SessionHistoryEntry)> {
        let Some(frame) = self.frames.get(&context) else {
            return Vec::new();
        };
        frame
            .entries(self.steps.len())
            .flat_map(|(range, entry)| {
                self.steps[range]
                    .iter()
                    .map(move |&step| (step, entry.clone()))
            })
            .collect()
    }

    pub fn restore_context(
        &mut self,
        context: SessionHistoryContextId,
        parent: SessionHistoryContextId,
        entries: &[(SessionHistoryStepId, SessionHistoryEntry)],
    ) {
        // A saved child can outlive a branch truncation or a sibling's removal.
        // Match surviving steps by identity because their indices may have shifted.
        let saved: BTreeMap<_, _> = entries
            .iter()
            .map(|(id, entry)| (id.raw(), entry))
            .collect();
        let frame = self.frames.entry(context).or_default();
        frame.parent = Some(parent);
        frame.restore(self.steps.iter().map(|id| saved.get(&id.raw()).copied()));
    }

    pub fn prune_all_but_current(&mut self) {
        if self.steps.len() == 1 {
            return;
        }
        for frame in self.frames.values_mut() {
            frame.keep_only(self.current);
        }
        self.discard_empty_frames();
        self.steps = vec![self.current_step()];
        self.current = 0;
        self.revision = SessionHistoryRevision::allocate();
    }

    /// Temporary detachment removes live projections but preserves the steps
    /// and the parent links needed if the subtree is later destroyed.
    pub fn detach(&mut self, context: SessionHistoryContextId) {
        let descendants = self.descendants(context);
        for id in descendants.into_iter().chain([context]) {
            if let Some(frame) = self.frames.get_mut(&id) {
                frame.detach();
            }
        }
        self.discard_empty_frames();
    }

    /// Only pushes from the destroyed subtree are candidates. A surviving
    /// frame's change point always keeps its step, even across a replacement.
    pub fn remove_child_history(
        &mut self,
        context: SessionHistoryContextId,
    ) -> Vec<RemovedSessionHistoryStep> {
        if context == SessionHistoryContextId::ROOT {
            return Vec::new();
        }
        let mut prune = vec![false; self.steps.len()];
        let mut changed = false;
        for id in self.descendants(context).into_iter().chain([context]) {
            if let Some(frame) = self.frames.get_mut(&id) {
                changed |= frame.detach();
                for &index in frame.pushed_steps() {
                    prune[index] = true;
                }
            }
        }
        for frame in self.frames.values() {
            frame.preserve_changes(&mut prune);
        }
        let compact = prune.contains(&true);
        if changed || compact {
            self.revision = SessionHistoryRevision::allocate();
        }
        if !compact {
            self.discard_empty_frames();
            return Vec::new();
        }
        let mut indices = Vec::with_capacity(self.steps.len());
        let mut retained = Vec::with_capacity(self.steps.len());
        let mut removed = Vec::new();
        for (index, step) in self.steps.drain(..).enumerate() {
            if prune[index] {
                removed.push(RemovedSessionHistoryStep {
                    index,
                    step,
                    predecessor: *retained.last().expect("the initial step cannot be pushed"),
                });
            } else {
                retained.push(step);
            }
            indices.push(retained.len() - 1);
        }
        for frame in self.frames.values_mut() {
            frame.reindex(&indices, &prune);
        }
        self.discard_empty_frames();
        self.current = indices[self.current];
        self.steps = retained;
        removed
    }

    fn descendants(&self, context: SessionHistoryContextId) -> Vec<SessionHistoryContextId> {
        let mut children = BTreeMap::<_, Vec<_>>::new();
        for (&id, frame) in &self.frames {
            if let Some(parent) = frame.parent {
                children.entry(parent).or_default().push(id);
            }
        }
        let mut descendants = children.remove(&context).unwrap_or_default();
        let mut index = 0;
        while index < descendants.len() {
            if let Some(nested) = children.remove(&descendants[index]) {
                descendants.extend(nested);
            }
            index += 1;
        }
        descendants
    }

    /// Keep a detached ancestor only while some remaining chain needs it.
    fn discard_empty_frames(&mut self) {
        let mut keep = BTreeSet::new();
        for (&id, frame) in &self.frames {
            if frame.can_discard() {
                continue;
            }
            let mut cursor = Some(id);
            while let Some(id) = cursor {
                if !keep.insert(id) {
                    break;
                }
                cursor = self.frames.get(&id).and_then(|frame| frame.parent);
            }
        }
        self.frames.retain(|id, _| keep.contains(id));
    }
}
