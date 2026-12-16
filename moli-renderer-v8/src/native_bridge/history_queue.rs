use super::{
    NavigationHistoryEntrySeed, PageScriptHost, WindowExecutionContextBinding,
    WindowExecutionContextIdentity, WindowTaskTarget,
};
use crate::page_task_queue::{
    RendererPageHistoryTraversalProducer, RendererPageHistoryTraversalTaskId,
    RendererPageHistoryTraversalTaskKind, RendererPageNavigationApiTaskId,
    RendererPageNavigationApiTaskKind, RendererPageNavigationApiTaskProducer,
};
use moli_session_history::SessionHistoryStepId;
use moli_webapi::navigation_values::navigation_result_object;
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::Rc,
};

const NAVIGATION_LIFECYCLE_TRACE_LIMIT: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct NavigationAttemptId(u64);

pub(super) struct ActiveNavigationAttempt {
    kind: &'static str,
    // Preserve the original storage serialization until commit or cancellation.
    classic_history_state: Option<moli_history::SerializedScriptValue>,
}

impl NavigationAttemptId {
    pub(crate) fn from_raw(raw: u64) -> Option<Self> {
        (raw != 0).then_some(Self(raw))
    }

    pub(crate) fn raw(self) -> u64 {
        self.0
    }
}

pub(crate) struct PendingNavigationResult {
    pub(crate) committed_resolver: v8::Global<v8::PromiseResolver>,
    pub(crate) finished_resolver: v8::Global<v8::PromiseResolver>,
}

pub(crate) struct PendingNavigationFinishedResult {
    pub(crate) attempt_id: NavigationAttemptId,
    pub(crate) navigation: v8::Global<v8::Object>,
    pub(crate) signal: Option<v8::Global<v8::Object>>,
    pub(crate) committed_resolve: Option<v8::Global<v8::Function>>,
    pub(crate) finished_resolve: Option<v8::Global<v8::Function>>,
    pub(crate) finished_reject: Option<v8::Global<v8::Function>>,
    pub(crate) resolved_value: Option<v8::Global<v8::Value>>,
    pub(crate) transition_resolver: Option<v8::Global<v8::PromiseResolver>>,
    pub(crate) href: String,
}

pub(crate) enum PendingNavigationApiTaskAction {
    FinishResult(PendingNavigationFinishedResult),
}

pub(crate) struct QueuedNavigationApiTask {
    pub(crate) task_id: RendererPageNavigationApiTaskId,
    pub(crate) execution_context: WindowExecutionContextIdentity,
    pub(crate) relevant_context: WindowExecutionContextBinding,
    pub(crate) action: PendingNavigationApiTaskAction,
}

pub(crate) struct PendingHistoryTraversal {
    pub(crate) joint_step: Option<moli_session_history::SessionHistoryStepId>,
    pub(crate) target: WindowTaskTarget,
    pub(crate) target_index: u32,
    pub(crate) target_key: Option<String>,
    pub(crate) info: Option<v8::Global<v8::Value>>,
    pub(crate) results: Vec<PendingNavigationResult>,
}

pub(crate) struct PendingCrossDocumentTraversal {
    pub(crate) target: WindowTaskTarget,
    pub(crate) target_index: u32,
    pub(crate) target_key: Option<String>,
    pub(crate) seed: NavigationHistoryEntrySeed,
    pub(crate) info: Option<v8::Global<v8::Value>>,
    pub(crate) results: Vec<PendingNavigationResult>,
}

// A burst of classic History calls advances only on traversal commits. A
// synchronous push starts a new burst without retargeting already queued work.
pub(crate) struct HistoryTraversalPosition {
    pub(crate) popup: Option<u64>,
    source_step: SessionHistoryStepId,
    pub(crate) step: SessionHistoryStepId,
}

pub(crate) enum PendingHistoryTraversalAction {
    ByDelta {
        target: WindowTaskTarget,
        delta: i64,
        position: Rc<RefCell<HistoryTraversalPosition>>,
    },
    SameDocument(PendingHistoryTraversal),
    CrossDocument(Box<PendingCrossDocumentTraversal>),
    CompleteTopLevelHandoff {
        target: WindowTaskTarget,
    },
}

impl PendingHistoryTraversalAction {
    fn target_and_kind(&self) -> (WindowTaskTarget, RendererPageHistoryTraversalTaskKind) {
        match self {
            Self::ByDelta { target, .. } => {
                (*target, RendererPageHistoryTraversalTaskKind::ByDelta)
            }
            Self::SameDocument(pending) => (
                pending.target,
                RendererPageHistoryTraversalTaskKind::SameDocument,
            ),
            Self::CrossDocument(pending) => (
                pending.target,
                RendererPageHistoryTraversalTaskKind::CrossDocument,
            ),
            Self::CompleteTopLevelHandoff { target } => (
                *target,
                RendererPageHistoryTraversalTaskKind::CompleteTopLevelHandoff,
            ),
        }
    }
}

pub(crate) struct QueuedHistoryTraversalTask {
    pub(crate) task_id: RendererPageHistoryTraversalTaskId,
    pub(crate) execution_context: WindowExecutionContextIdentity,
    pub(crate) relevant_context: WindowExecutionContextBinding,
    pub(crate) action: PendingHistoryTraversalAction,
}

pub(super) struct HistoryQueueState {
    in_flight_delta_positions: HashMap<Option<u64>, Rc<RefCell<HistoryTraversalPosition>>>,
    deferred_traversals: VecDeque<(Option<u64>, QueuedHistoryTraversalTask)>,
    active_delta_position: Option<Rc<RefCell<HistoryTraversalPosition>>>,
    pending_history_traversal_tasks: VecDeque<QueuedHistoryTraversalTask>,
    next_history_traversal_task_id: RendererPageHistoryTraversalTaskId,
    pending_microtask_navigation_finished_results: VecDeque<PendingNavigationFinishedResult>,
    microtask_navigation_finished_flush_scheduled: bool,
    pending_navigation_api_tasks: VecDeque<QueuedNavigationApiTask>,
    next_navigation_api_task_id: RendererPageNavigationApiTaskId,
}

impl Default for HistoryQueueState {
    fn default() -> Self {
        Self {
            active_delta_position: None,
            in_flight_delta_positions: HashMap::new(),
            deferred_traversals: VecDeque::new(),
            pending_history_traversal_tasks: VecDeque::new(),
            next_history_traversal_task_id: RendererPageHistoryTraversalTaskId::first(),
            pending_microtask_navigation_finished_results: VecDeque::new(),
            microtask_navigation_finished_flush_scheduled: false,
            pending_navigation_api_tasks: VecDeque::new(),
            next_navigation_api_task_id: RendererPageNavigationApiTaskId::first(),
        }
    }
}

impl HistoryQueueState {
    fn pending_history_traversal_target_index(&self, target: WindowTaskTarget) -> Option<u32> {
        self.pending_history_traversal_tasks
            .iter()
            .rev()
            .find_map(|queued| match &queued.action {
                PendingHistoryTraversalAction::SameDocument(pending)
                    if pending.target == target =>
                {
                    Some(pending.target_index)
                }
                PendingHistoryTraversalAction::ByDelta { .. }
                | PendingHistoryTraversalAction::SameDocument(_)
                | PendingHistoryTraversalAction::CrossDocument(_)
                | PendingHistoryTraversalAction::CompleteTopLevelHandoff { .. } => None,
            })
    }

    fn queue_history_traversal(
        &mut self,
        execution_context: WindowExecutionContextIdentity,
        relevant_context: WindowExecutionContextBinding,
        target: WindowTaskTarget,
        target_index: u32,
        joint_step: Option<moli_session_history::SessionHistoryStepId>,
        target_key: Option<String>,
        info: Option<v8::Global<v8::Value>>,
        result: Option<PendingNavigationResult>,
    ) -> RendererPageHistoryTraversalTaskId {
        let task_id = self.next_history_traversal_task_id;
        self.next_history_traversal_task_id = task_id
            .checked_next()
            .expect("history-traversal task id overflow");
        self.pending_history_traversal_tasks
            .push_back(QueuedHistoryTraversalTask {
                task_id,
                execution_context,
                relevant_context,
                action: PendingHistoryTraversalAction::SameDocument(PendingHistoryTraversal {
                    joint_step,
                    target,
                    target_index,
                    target_key,
                    info,
                    results: result.into_iter().collect(),
                }),
            });
        task_id
    }

    fn queue_cross_document_history_traversal(
        &mut self,
        execution_context: WindowExecutionContextIdentity,
        relevant_context: WindowExecutionContextBinding,
        traversal: PendingCrossDocumentTraversal,
    ) -> RendererPageHistoryTraversalTaskId {
        let task_id = self.next_history_traversal_task_id;
        self.next_history_traversal_task_id = task_id
            .checked_next()
            .expect("history-traversal task id overflow");
        self.pending_history_traversal_tasks
            .push_back(QueuedHistoryTraversalTask {
                task_id,
                execution_context,
                relevant_context,
                action: PendingHistoryTraversalAction::CrossDocument(Box::new(traversal)),
            });
        task_id
    }

    fn pending_history_traversal_task(
        &self,
        task_id: RendererPageHistoryTraversalTaskId,
    ) -> Option<&QueuedHistoryTraversalTask> {
        self.pending_history_traversal_tasks
            .iter()
            .find(|queued| queued.task_id == task_id)
    }

    fn take_pending_history_traversal_task(
        &mut self,
        task_id: RendererPageHistoryTraversalTaskId,
    ) -> Option<QueuedHistoryTraversalTask> {
        let index = self
            .pending_history_traversal_tasks
            .iter()
            .position(|queued| queued.task_id == task_id)?;
        self.pending_history_traversal_tasks.remove(index)
    }

    fn queue_microtask_navigation_finished_result(
        &mut self,
        result: PendingNavigationFinishedResult,
    ) -> bool {
        self.pending_microtask_navigation_finished_results
            .push_back(result);
        if self.microtask_navigation_finished_flush_scheduled {
            return false;
        }
        self.microtask_navigation_finished_flush_scheduled = true;
        true
    }

    fn take_pending_microtask_navigation_finished_results(
        &mut self,
    ) -> Vec<PendingNavigationFinishedResult> {
        self.microtask_navigation_finished_flush_scheduled = false;
        self.pending_microtask_navigation_finished_results
            .drain(..)
            .collect()
    }

    fn take_pending_navigation_finished_results_for_navigation<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        navigation: v8::Local<'s, v8::Object>,
    ) -> Vec<PendingNavigationFinishedResult> {
        let mut matched = Vec::new();
        let mut retained =
            VecDeque::with_capacity(self.pending_microtask_navigation_finished_results.len());
        while let Some(result) = self
            .pending_microtask_navigation_finished_results
            .pop_front()
        {
            let result_navigation = v8::Local::new(scope, &result.navigation);
            if result_navigation.strict_equals(navigation.into()) {
                matched.push(result);
            } else {
                retained.push_back(result);
            }
        }
        self.pending_microtask_navigation_finished_results = retained;

        let mut retained_tasks = VecDeque::with_capacity(self.pending_navigation_api_tasks.len());
        while let Some(task) = self.pending_navigation_api_tasks.pop_front() {
            let navigation_matches = match &task.action {
                PendingNavigationApiTaskAction::FinishResult(result) => {
                    let result_navigation = v8::Local::new(scope, &result.navigation);
                    result_navigation.strict_equals(navigation.into())
                }
            };
            if navigation_matches {
                match task.action {
                    PendingNavigationApiTaskAction::FinishResult(result) => matched.push(result),
                }
            } else {
                retained_tasks.push_back(task);
            }
        }
        self.pending_navigation_api_tasks = retained_tasks;
        matched
    }

    fn queue_navigation_api_task(
        &mut self,
        execution_context: WindowExecutionContextIdentity,
        relevant_context: WindowExecutionContextBinding,
        action: PendingNavigationApiTaskAction,
    ) -> RendererPageNavigationApiTaskId {
        let task_id = self.next_navigation_api_task_id;
        self.next_navigation_api_task_id = task_id
            .checked_next()
            .expect("Navigation API task id overflow");
        self.pending_navigation_api_tasks
            .push_back(QueuedNavigationApiTask {
                task_id,
                execution_context,
                relevant_context,
                action,
            });
        task_id
    }

    fn pending_navigation_api_task(
        &self,
        task_id: RendererPageNavigationApiTaskId,
    ) -> Option<&QueuedNavigationApiTask> {
        self.pending_navigation_api_tasks
            .iter()
            .find(|task| task.task_id == task_id)
    }

    fn take_pending_navigation_api_task(
        &mut self,
        task_id: RendererPageNavigationApiTaskId,
    ) -> Option<QueuedNavigationApiTask> {
        let index = self
            .pending_navigation_api_tasks
            .iter()
            .position(|task| task.task_id == task_id)?;
        self.pending_navigation_api_tasks.remove(index)
    }
}

impl PageScriptHost {
    pub(crate) fn begin_navigation_lifecycle_attempt(
        &mut self,
        kind: &'static str,
    ) -> NavigationAttemptId {
        self.begin_navigation_attempt_with_state(kind, None)
    }

    pub(crate) fn begin_navigation_attempt_with_state(
        &mut self,
        kind: &'static str,
        classic_history_state: Option<moli_history::SerializedScriptValue>,
    ) -> NavigationAttemptId {
        let raw = self.next_navigation_attempt_id.max(1);
        self.next_navigation_attempt_id = raw
            .checked_add(1)
            .expect("history navigation-attempt id space exhausted");
        self.active_navigation_attempts.insert(
            raw,
            ActiveNavigationAttempt {
                kind,
                classic_history_state,
            },
        );
        let attempt_id = NavigationAttemptId(raw);
        self.trace_navigation_lifecycle_attempt(attempt_id, kind, "begin");
        attempt_id
    }

    pub(crate) fn navigation_lifecycle_attempt_is_active(
        &self,
        attempt_id: NavigationAttemptId,
    ) -> bool {
        self.active_navigation_attempts
            .contains_key(&attempt_id.raw())
    }

    pub(crate) fn complete_navigation_lifecycle_attempt(
        &mut self,
        attempt_id: NavigationAttemptId,
    ) -> Option<moli_history::SerializedScriptValue> {
        let attempt = self.active_navigation_attempts.remove(&attempt_id.raw());
        let kind = attempt.as_ref().map_or("unknown", |attempt| attempt.kind);
        self.trace_navigation_lifecycle_attempt(attempt_id, kind, "complete");
        attempt.and_then(|attempt| attempt.classic_history_state)
    }

    pub(crate) fn cancel_navigation_lifecycle_attempt(&mut self, attempt_id: NavigationAttemptId) {
        let kind = self
            .active_navigation_attempts
            .remove(&attempt_id.raw())
            .map_or("unknown", |attempt| attempt.kind);
        self.trace_navigation_lifecycle_attempt(attempt_id, kind, "cancel");
    }

    pub(crate) fn trace_navigation_lifecycle_attempt(
        &mut self,
        attempt_id: NavigationAttemptId,
        kind: &'static str,
        event: &'static str,
    ) {
        self.navigation_lifecycle_trace
            .push_back((attempt_id.raw(), kind, event));
        while self.navigation_lifecycle_trace.len() > NAVIGATION_LIFECYCLE_TRACE_LIMIT {
            self.navigation_lifecycle_trace.pop_front();
        }
    }

    pub(crate) fn pending_history_traversal_target_index(
        &self,
        target: WindowTaskTarget,
    ) -> Option<u32> {
        self.history_queue
            .pending_history_traversal_target_index(target)
    }

    pub(crate) fn update_history_delta_positions_after_removal(
        &mut self,
        popup: Option<u64>,
        removed: &[moli_session_history::RemovedSessionHistoryStep],
    ) {
        let queue = &self.history_queue;
        for position in queue
            .pending_history_traversal_tasks
            .iter()
            .chain(queue.deferred_traversals.iter().map(|(_, queued)| queued))
            .filter_map(|queued| match &queued.action {
                PendingHistoryTraversalAction::ByDelta { position, .. } => Some(position),
                _ => None,
            })
            .chain(queue.in_flight_delta_positions.get(&popup))
            .chain(queue.active_delta_position.as_ref())
        {
            let mut position = position.borrow_mut();
            if position.popup != popup {
                continue;
            }
            for step in removed {
                if position.source_step == step.step {
                    position.source_step = step.predecessor;
                }
                if position.step == step.step {
                    position.step = step.predecessor;
                }
            }
        }
    }

    pub(crate) fn queue_history_traversal_by_delta<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: WindowTaskTarget,
        delta: i64,
        popup: Option<u64>,
        source_step: SessionHistoryStepId,
    ) -> Option<RendererPageHistoryTraversalProducer> {
        let execution_context = self.current_runtime_window_execution_context_identity(scope)?;
        let relevant_context = self.current_runtime_window_execution_context_binding(scope)?;
        let previous = self
            .history_queue
            .pending_history_traversal_tasks
            .iter()
            .rev()
            .filter_map(|queued| match &queued.action {
                PendingHistoryTraversalAction::ByDelta { position, .. } => Some(position),
                _ => None,
            })
            .chain(
                self.history_queue
                    .deferred_traversals
                    .iter()
                    .rev()
                    .filter_map(|(_, queued)| match &queued.action {
                        PendingHistoryTraversalAction::ByDelta { position, .. } => Some(position),
                        _ => None,
                    }),
            )
            .chain(self.history_queue.in_flight_delta_positions.get(&popup))
            .chain(self.history_queue.active_delta_position.as_ref())
            .find(|position| {
                let position = position.borrow();
                position.popup == popup
                    && (position.source_step == source_step || position.step == source_step)
            });
        let position = previous.cloned().unwrap_or_else(|| {
            Rc::new(RefCell::new(HistoryTraversalPosition {
                popup,
                source_step,
                step: source_step,
            }))
        });
        if self.session_histories.has_pending_traversal(popup) {
            self.history_queue
                .in_flight_delta_positions
                .entry(popup)
                .or_insert_with(|| Rc::clone(&position));
        }
        let task_id = self.history_queue.next_history_traversal_task_id;
        self.history_queue.next_history_traversal_task_id = task_id
            .checked_next()
            .expect("history-traversal task id overflow");
        self.history_queue
            .pending_history_traversal_tasks
            .push_back(QueuedHistoryTraversalTask {
                task_id,
                execution_context,
                relevant_context,
                action: PendingHistoryTraversalAction::ByDelta {
                    target,
                    delta,
                    position,
                },
            });
        Some(self.page_history_traversal_sender().bind_task(
            execution_context,
            target,
            task_id,
            RendererPageHistoryTraversalTaskKind::ByDelta,
        ))
    }

    pub(crate) fn queue_top_level_history_handoff_completion(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Option<RendererPageHistoryTraversalProducer> {
        let execution_context = self.current_runtime_window_execution_context_identity(scope)?;
        let relevant_context = self.current_runtime_window_execution_context_binding(scope)?;
        let target = WindowTaskTarget::new(
            execution_context.dispatch_scope(),
            execution_context.owner(),
        );
        let task_id = self.history_queue.next_history_traversal_task_id;
        self.history_queue.next_history_traversal_task_id = task_id
            .checked_next()
            .expect("history-traversal task id overflow");
        self.history_queue
            .pending_history_traversal_tasks
            .push_back(QueuedHistoryTraversalTask {
                task_id,
                execution_context,
                relevant_context,
                action: PendingHistoryTraversalAction::CompleteTopLevelHandoff { target },
            });
        self.retain_active_history_delta_position(None);
        Some(self.page_history_traversal_sender().bind_task(
            execution_context,
            target,
            task_id,
            RendererPageHistoryTraversalTaskKind::CompleteTopLevelHandoff,
        ))
    }

    pub(crate) fn replace_active_history_delta_position(
        &mut self,
        position: Option<Rc<RefCell<HistoryTraversalPosition>>>,
    ) -> Option<Rc<RefCell<HistoryTraversalPosition>>> {
        std::mem::replace(&mut self.history_queue.active_delta_position, position)
    }

    // Only look ahead within the current sequence of relative History calls.
    // The following task keeps its own execution context and queue slot.
    pub(crate) fn following_history_delta(&self, target: WindowTaskTarget) -> Option<i64> {
        let queue = &self.history_queue;
        let active = queue.active_delta_position.as_ref()?;
        // Each traversable routes only its head task. Later requests wait
        // here until that task completes or releases its commit barrier.
        let popup = active.borrow().popup;
        let (_, queued) = queue
            .deferred_traversals
            .iter()
            .find(|(root, _)| *root == popup)?;
        let PendingHistoryTraversalAction::ByDelta {
            target: next,
            delta,
            position,
        } = &queued.action
        else {
            return None;
        };
        (*next == target && Rc::ptr_eq(active, position)).then_some(*delta)
    }

    pub(crate) fn commit_active_history_delta_position(
        &mut self,
        popup: Option<u64>,
        step: SessionHistoryStepId,
    ) {
        if let Some(position) = &self.history_queue.active_delta_position
            && position.borrow().popup == popup
        {
            position.borrow_mut().step = step;
        }
    }

    pub(crate) fn retain_active_history_delta_position(&mut self, popup: Option<u64>) {
        let current = self.session_histories.get_mut(popup).current_step();
        let position = self
            .history_queue
            .active_delta_position
            .as_ref()
            .or_else(|| {
                // Navigation API work can precede a classic delta in the queue.
                // That delta must follow the API traversal's actual commit too.
                self.history_queue
                    .pending_history_traversal_tasks
                    .iter()
                    .chain(
                        self.history_queue
                            .deferred_traversals
                            .iter()
                            .map(|(_, queued)| queued),
                    )
                    .find_map(|queued| {
                        let PendingHistoryTraversalAction::ByDelta { position, .. } =
                            &queued.action
                        else {
                            return None;
                        };
                        let source = position.borrow();
                        (source.popup == popup
                            && (source.source_step == current || source.step == current))
                            .then_some(position)
                    })
            })
            .cloned();
        if let Some(position) = position {
            self.history_queue
                .in_flight_delta_positions
                .insert(popup, position);
        }
    }

    pub(crate) fn history_traversal_popup(
        &self,
        action: &PendingHistoryTraversalAction,
    ) -> Option<u64> {
        match action {
            PendingHistoryTraversalAction::ByDelta { position, .. } => position.borrow().popup,
            PendingHistoryTraversalAction::SameDocument(traversal) => self
                .session_histories
                .popup_for_owner(traversal.target.dispatch_scope()),
            PendingHistoryTraversalAction::CrossDocument(traversal) => self
                .session_histories
                .popup_for_owner(traversal.target.dispatch_scope()),
            PendingHistoryTraversalAction::CompleteTopLevelHandoff { .. } => None,
        }
    }

    fn history_traversal_is_blocked(&self, popup: Option<u64>) -> bool {
        self.session_histories.has_pending_traversal(popup)
            || (popup.is_none()
                && self
                    .history_queue
                    .pending_history_traversal_tasks
                    .iter()
                    .any(|queued| {
                        matches!(
                            queued.action,
                            PendingHistoryTraversalAction::CompleteTopLevelHandoff { .. }
                        )
                    }))
    }

    pub(crate) fn defer_queued_history_traversal_task(
        &mut self,
        task_id: RendererPageHistoryTraversalTaskId,
    ) -> bool {
        let Some(index) = self
            .history_queue
            .pending_history_traversal_tasks
            .iter()
            .position(|queued| queued.task_id == task_id)
        else {
            return false;
        };
        let popup = self.history_traversal_popup(
            &self.history_queue.pending_history_traversal_tasks[index].action,
        );
        let earlier_task = self
            .history_queue
            .pending_history_traversal_tasks
            .iter()
            .take(index)
            .any(|queued| self.history_traversal_popup(&queued.action) == popup);
        if !earlier_task && !self.history_traversal_is_blocked(popup) {
            return false;
        }
        let queued = self
            .history_queue
            .pending_history_traversal_tasks
            .remove(index)
            .expect("queued traversal index was just located");
        self.history_queue
            .deferred_traversals
            .push_back((popup, queued));
        true
    }

    pub(crate) fn defer_pending_history_traversal_task(
        &mut self,
        queued: QueuedHistoryTraversalTask,
    ) -> Option<QueuedHistoryTraversalTask> {
        let popup = self.history_traversal_popup(&queued.action);
        if !matches!(
            queued.action,
            PendingHistoryTraversalAction::CompleteTopLevelHandoff { .. }
        ) && self.history_traversal_is_blocked(popup)
        {
            self.history_queue
                .deferred_traversals
                .push_back((popup, queued));
            None
        } else {
            Some(queued)
        }
    }

    pub(crate) fn resume_pending_history_traversals(
        &mut self,
        popup: Option<u64>,
    ) -> Vec<RendererPageHistoryTraversalProducer> {
        if self.session_histories.has_pending_traversal(popup)
            || self
                .history_queue
                .pending_history_traversal_tasks
                .iter()
                .any(|queued| self.history_traversal_popup(&queued.action) == popup)
            || !self
                .history_queue
                .deferred_traversals
                .iter()
                .any(|(root, _)| *root == popup)
        {
            return Vec::new();
        }
        let step = self.session_histories.get_mut(popup).current_step();
        self.finish_pending_history_traversal(popup, step)
    }

    pub(crate) fn finish_pending_history_traversal(
        &mut self,
        popup: Option<u64>,
        step: SessionHistoryStepId,
    ) -> Vec<RendererPageHistoryTraversalProducer> {
        self.commit_active_history_delta_position(popup, step);
        if let Some(position) = self.history_queue.in_flight_delta_positions.remove(&popup) {
            position.borrow_mut().step = step;
        }
        let mut producers = Vec::new();
        let mut retained = VecDeque::new();
        while let Some((root, mut queued)) = self.history_queue.deferred_traversals.pop_front() {
            if root != popup {
                retained.push_back((root, queued));
                continue;
            }
            let (target, kind) = queued.action.target_and_kind();
            queued.task_id = self.history_queue.next_history_traversal_task_id;
            self.history_queue.next_history_traversal_task_id = queued
                .task_id
                .checked_next()
                .expect("history-traversal task id overflow");
            producers.push(self.page_history_traversal_sender().bind_task(
                queued.execution_context,
                target,
                queued.task_id,
                kind,
            ));
            self.history_queue
                .pending_history_traversal_tasks
                .push_back(queued);
        }
        self.history_queue.deferred_traversals = retained;
        producers
    }

    pub(crate) fn queue_microtask_navigation_finished_result<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        attempt_id: NavigationAttemptId,
        navigation: v8::Local<'s, v8::Object>,
        signal: Option<v8::Local<'s, v8::Object>>,
        committed_resolve: Option<v8::Local<'s, v8::Function>>,
        finished_resolve: Option<v8::Local<'s, v8::Function>>,
        finished_reject: Option<v8::Local<'s, v8::Function>>,
        resolved_value: Option<v8::Local<'s, v8::Value>>,
        transition_resolver: Option<v8::Local<'s, v8::PromiseResolver>>,
        href: &str,
    ) -> bool {
        self.history_queue
            .queue_microtask_navigation_finished_result(PendingNavigationFinishedResult {
                attempt_id,
                navigation: v8::Global::new(scope, navigation),
                signal: signal.map(|signal| v8::Global::new(scope, signal)),
                committed_resolve: committed_resolve.map(|resolve| v8::Global::new(scope, resolve)),
                finished_resolve: finished_resolve.map(|resolve| v8::Global::new(scope, resolve)),
                finished_reject: finished_reject.map(|reject| v8::Global::new(scope, reject)),
                resolved_value: resolved_value.map(|value| v8::Global::new(scope, value)),
                transition_resolver: transition_resolver
                    .map(|resolver| v8::Global::new(scope, resolver)),
                href: href.to_owned(),
            })
    }

    pub(crate) fn take_pending_microtask_navigation_finished_results(
        &mut self,
    ) -> Vec<PendingNavigationFinishedResult> {
        self.history_queue
            .take_pending_microtask_navigation_finished_results()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn queue_navigation_api_finished_task<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        attempt_id: NavigationAttemptId,
        navigation: v8::Local<'s, v8::Object>,
        signal: Option<v8::Local<'s, v8::Object>>,
        finished_resolve: v8::Local<'s, v8::Function>,
        finished_reject: v8::Local<'s, v8::Function>,
        resolved_value: v8::Local<'s, v8::Value>,
        href: &str,
    ) -> Option<RendererPageNavigationApiTaskProducer> {
        let execution_context = self.current_runtime_window_execution_context_identity(scope)?;
        let relevant_context = self.current_runtime_window_execution_context_binding(scope)?;
        let sender = self.page_navigation_api_task_sender();
        let task_id = self.history_queue.queue_navigation_api_task(
            execution_context,
            relevant_context,
            PendingNavigationApiTaskAction::FinishResult(PendingNavigationFinishedResult {
                attempt_id,
                navigation: v8::Global::new(scope, navigation),
                signal: signal.map(|signal| v8::Global::new(scope, signal)),
                committed_resolve: None,
                finished_resolve: Some(v8::Global::new(scope, finished_resolve)),
                finished_reject: Some(v8::Global::new(scope, finished_reject)),
                resolved_value: Some(v8::Global::new(scope, resolved_value)),
                transition_resolver: None,
                href: href.to_owned(),
            }),
        );
        Some(sender.bind_task(
            execution_context,
            task_id,
            RendererPageNavigationApiTaskKind::FinishResult,
        ))
    }

    pub(crate) fn take_pending_navigation_finished_results_for_navigation<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        navigation: v8::Local<'s, v8::Object>,
    ) -> Vec<PendingNavigationFinishedResult> {
        self.history_queue
            .take_pending_navigation_finished_results_for_navigation(scope, navigation)
    }

    /// Promote the upcoming Navigation API tracker before a classic History
    /// traversal dispatches navigate. Calls made by that event's listeners
    /// register a new tracker and must not join the ongoing navigation.
    pub(crate) fn take_upcoming_history_traversal_tracker(
        &mut self,
        target: WindowTaskTarget,
        key: &str,
    ) -> Option<(Option<v8::Global<v8::Value>>, Vec<PendingNavigationResult>)> {
        let queue = &mut self.history_queue;
        for queued in queue.pending_history_traversal_tasks.iter_mut().chain(
            queue
                .deferred_traversals
                .iter_mut()
                .map(|(_, queued)| queued),
        ) {
            if let PendingHistoryTraversalAction::SameDocument(pending) = &mut queued.action
                && pending.target == target
                && pending.target_key.as_deref() == Some(key)
                && !pending.results.is_empty()
            {
                return Some((pending.info.take(), std::mem::take(&mut pending.results)));
            }
        }
        None
    }

    pub(crate) fn queue_history_traversal_with_result<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: WindowTaskTarget,
        target_index: u32,
        joint_step: Option<moli_session_history::SessionHistoryStepId>,
        target_key: Option<String>,
        info: Option<v8::Local<'s, v8::Value>>,
    ) -> Option<(
        v8::Local<'s, v8::Object>,
        Option<RendererPageHistoryTraversalProducer>,
    )> {
        let execution_context = self.current_runtime_window_execution_context_identity(scope)?;
        if target_key.is_some()
            && let Some(pending) = self
                .history_queue
                .pending_history_traversal_tasks
                .iter()
                .chain(
                    self.history_queue
                        .deferred_traversals
                        .iter()
                        .map(|(_, queued)| queued),
                )
                .find_map(|queued| match &queued.action {
                    PendingHistoryTraversalAction::SameDocument(pending)
                        if pending.target == target
                            && pending.target_key == target_key
                            && !pending.results.is_empty() =>
                    {
                        Some(pending)
                    }
                    _ => None,
                })
        {
            // Upcoming calls for one key share the original method tracker,
            // including its info, even while an earlier traversal blocks it.
            let result = &pending.results[0];
            let committed_resolver = v8::Local::new(scope, &result.committed_resolver);
            let finished_resolver = v8::Local::new(scope, &result.finished_resolver);
            return Some((
                navigation_result_object(
                    scope,
                    committed_resolver.get_promise(scope),
                    finished_resolver.get_promise(scope),
                ),
                None,
            ));
        }

        let committed_resolver = v8::PromiseResolver::new(scope)?;
        let finished_resolver = v8::PromiseResolver::new(scope)?;
        let committed = committed_resolver.get_promise(scope);
        let finished = finished_resolver.get_promise(scope);

        let result = navigation_result_object(scope, committed, finished);

        let relevant_context = self.current_runtime_window_execution_context_binding(scope)?;
        let sender = self.page_history_traversal_sender();
        let task_id = self.history_queue.queue_history_traversal(
            execution_context,
            relevant_context,
            target,
            target_index,
            joint_step,
            target_key,
            info.map(|info| v8::Global::new(scope, info)),
            Some(PendingNavigationResult {
                committed_resolver: v8::Global::new(scope, committed_resolver),
                finished_resolver: v8::Global::new(scope, finished_resolver),
            }),
        );
        let producer = sender.bind_task(
            execution_context,
            target,
            task_id,
            RendererPageHistoryTraversalTaskKind::SameDocument,
        );
        Some((result, Some(producer)))
    }

    pub(crate) fn queue_cross_document_history_traversal_with_result<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: WindowTaskTarget,
        target_index: u32,
        target_key: Option<String>,
        seed: NavigationHistoryEntrySeed,
        info: Option<v8::Local<'s, v8::Value>>,
    ) -> Option<(
        v8::Local<'s, v8::Object>,
        RendererPageHistoryTraversalProducer,
    )> {
        let committed_resolver = v8::PromiseResolver::new(scope)?;
        let finished_resolver = v8::PromiseResolver::new(scope)?;
        let committed = committed_resolver.get_promise(scope);
        let finished = finished_resolver.get_promise(scope);

        let result = navigation_result_object(scope, committed, finished);
        let execution_context = self.current_runtime_window_execution_context_identity(scope)?;
        let relevant_context = self.current_runtime_window_execution_context_binding(scope)?;
        let sender = self.page_history_traversal_sender();
        let task_id = self.history_queue.queue_cross_document_history_traversal(
            execution_context,
            relevant_context,
            PendingCrossDocumentTraversal {
                target,
                target_index,
                target_key,
                seed,
                info: info.map(|info| v8::Global::new(scope, info)),
                results: vec![PendingNavigationResult {
                    committed_resolver: v8::Global::new(scope, committed_resolver),
                    finished_resolver: v8::Global::new(scope, finished_resolver),
                }],
            },
        );
        Some((
            result,
            sender.bind_task(
                execution_context,
                target,
                task_id,
                RendererPageHistoryTraversalTaskKind::CrossDocument,
            ),
        ))
    }

    pub(crate) fn current_pending_history_traversal_task_owner(
        &self,
        task_id: RendererPageHistoryTraversalTaskId,
    ) -> Option<(
        WindowExecutionContextIdentity,
        WindowTaskTarget,
        RendererPageHistoryTraversalTaskKind,
    )> {
        let queued = self.history_queue.pending_history_traversal_task(task_id)?;
        if !self.window_execution_context_identity_is_current(queued.execution_context) {
            return None;
        }
        let (target, kind) = queued.action.target_and_kind();
        if self.current_window_execution_context_owner(target.dispatch_scope())
            != Some(target.owner())
        {
            return None;
        }
        Some((queued.execution_context, target, kind))
    }

    pub(crate) fn take_pending_history_traversal_task_for_exact_owner(
        &mut self,
        task_id: RendererPageHistoryTraversalTaskId,
        execution_context: WindowExecutionContextIdentity,
        target: WindowTaskTarget,
        kind: RendererPageHistoryTraversalTaskKind,
    ) -> Option<QueuedHistoryTraversalTask> {
        let queued = self.history_queue.pending_history_traversal_task(task_id)?;
        let (queued_target, queued_kind) = queued.action.target_and_kind();
        if queued.execution_context != execution_context
            || queued_target != target
            || queued_kind != kind
        {
            return None;
        }
        self.history_queue
            .take_pending_history_traversal_task(task_id)
    }

    pub(crate) fn current_pending_navigation_api_task_owner(
        &self,
        task_id: RendererPageNavigationApiTaskId,
    ) -> Option<(
        WindowExecutionContextIdentity,
        RendererPageNavigationApiTaskKind,
    )> {
        let queued = self.history_queue.pending_navigation_api_task(task_id)?;
        let target = WindowTaskTarget::new(
            queued.execution_context.dispatch_scope(),
            queued.execution_context.owner(),
        );
        if !self.window_execution_context_identity_is_current(queued.execution_context)
            || self.current_window_execution_context_owner(target.dispatch_scope())
                != Some(target.owner())
        {
            return None;
        }
        Some((
            queued.execution_context,
            match queued.action {
                PendingNavigationApiTaskAction::FinishResult(_) => {
                    RendererPageNavigationApiTaskKind::FinishResult
                }
            },
        ))
    }

    pub(crate) fn take_pending_navigation_api_task_for_exact_owner(
        &mut self,
        task_id: RendererPageNavigationApiTaskId,
        execution_context: WindowExecutionContextIdentity,
        kind: RendererPageNavigationApiTaskKind,
    ) -> Option<QueuedNavigationApiTask> {
        let queued = self.history_queue.pending_navigation_api_task(task_id)?;
        let queued_kind = match queued.action {
            PendingNavigationApiTaskAction::FinishResult(_) => {
                RendererPageNavigationApiTaskKind::FinishResult
            }
        };
        if queued.execution_context != execution_context || queued_kind != kind {
            return None;
        }
        self.history_queue.take_pending_navigation_api_task(task_id)
    }

    pub(crate) fn discard_pending_navigation_api_task(
        &mut self,
        task_id: RendererPageNavigationApiTaskId,
    ) -> bool {
        let Some(task) = self.history_queue.take_pending_navigation_api_task(task_id) else {
            return false;
        };
        match task.action {
            PendingNavigationApiTaskAction::FinishResult(result) => {
                self.cancel_navigation_lifecycle_attempt(result.attempt_id);
            }
        }
        true
    }

    pub(crate) fn take_pending_navigation_api_task(
        &mut self,
        task_id: RendererPageNavigationApiTaskId,
    ) -> Option<QueuedNavigationApiTask> {
        self.history_queue.take_pending_navigation_api_task(task_id)
    }

    pub(crate) fn take_pending_history_traversal_task(
        &mut self,
        task_id: RendererPageHistoryTraversalTaskId,
    ) -> Option<QueuedHistoryTraversalTask> {
        self.history_queue
            .take_pending_history_traversal_task(task_id)
    }
}
