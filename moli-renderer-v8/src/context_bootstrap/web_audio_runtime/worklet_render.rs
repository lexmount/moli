use super::*;
use crate::{
    native_bridge::WindowExecutionContextIdentity,
    worker::{
        WorkerMessage,
        audio_worklet::{ProcessorError, RenderTask},
    },
};
use moli_audio::dsp::{WorkletClock, WorkletOutput, WorkletQuantum, WorkletRenderer};
use moli_webapi::web_audio::graph::{
    self, AudioRenderGraph, AudioRenderSession, AudioRenderTargets, AudioRenderedGraph, RenderError,
};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};
use tokio::sync::{mpsc::UnboundedSender, oneshot};

pub(super) struct WorkletRenderCompletion {
    pub(super) session: AudioRenderSession,
    pub(super) graph: AudioRenderedGraph,
    pub(super) errors: Vec<(u64, ProcessorError)>,
}

pub(super) enum WorkletRenderMode {
    Offline { resumed: bool },
    Realtime,
}

pub(super) struct PendingWorkletRender(Arc<AtomicBool>);

impl Drop for PendingWorkletRender {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

pub(crate) struct WorkletRenderTask {
    identity: WindowExecutionContextIdentity,
    context: v8::Global<v8::Object>,
    targets: AudioRenderTargets<v8::Global<v8::Object>>,
    result: oneshot::Receiver<Result<WorkletRenderCompletion, RenderError>>,
    mode: WorkletRenderMode,
    _cancel: PendingWorkletRender,
}

impl WorkletRenderTask {
    pub(crate) fn identity(&self) -> WindowExecutionContextIdentity {
        self.identity
    }

    pub(crate) fn is_ready(&self) -> bool {
        !self.result.is_empty()
    }

    pub(crate) fn dispatch(mut self, scope: &mut v8::PinScope<'_, '_>) -> bool {
        let context = v8::Local::new(scope, &self.context);
        let result = self
            .result
            .try_recv()
            .unwrap_or(Err(RenderError::Unsupported));
        let targets = self.targets.map(|target| v8::Local::new(scope, target));
        match self.mode {
            WorkletRenderMode::Offline { resumed } => {
                offline_context::complete_worklet_render(scope, context, result, targets, resumed)
            }
            WorkletRenderMode::Realtime => {
                realtime_context::complete_worklet_render(scope, context, result, targets)
            }
        }
    }
}

pub(super) fn report_errors<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    nodes: &[v8::Local<'s, v8::Object>],
    errors: Vec<(u64, ProcessorError)>,
) -> bool {
    for (id, error) in errors {
        if let Some(&node) = nodes
            .iter()
            .find(|&&node| graph::worklet_id(scope, node) == Some(id))
        {
            worklet_node::dispatch_processor_error(scope, node, error);
            if get_private_value(scope, context, AUDIO_CONTEXT_STATE_SLOT)
                .is_some_and(|state| state.strict_equals(v8str(scope, "closed").into()))
            {
                return false;
            }
        }
    }
    true
}

pub(super) fn queue<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    session: AudioRenderSession,
    graph: AudioRenderGraph,
    targets: AudioRenderTargets<v8::Local<'s, v8::Object>>,
    mode: WorkletRenderMode,
) -> Result<PendingWorkletRender, RenderError> {
    let realm = active_audio_context_realm(scope, context).ok_or(RenderError::Unsupported)?;
    let host =
        crate::util::context_host_ptr_from_context_slot(realm).ok_or(RenderError::Unsupported)?;
    let identity = unsafe { &*host }
        .window_execution_context_identity_for_v8_context(scope, realm)
        .ok_or(RenderError::Unsupported)?;
    let workers = targets
        .nodes
        .iter()
        .filter_map(|&node| {
            let id = graph::worklet_id(scope, node)?;
            let worker = worklet_node::worker(scope, node)?;
            Some((id, worker_host::running_worker_task_sender(scope, worker)?))
        })
        .collect();
    let cancel = Arc::new(AtomicBool::new(false));
    let pending = PendingWorkletRender(cancel.clone());
    let (send, receive) = oneshot::channel();
    let task = WorkletRenderTask {
        identity,
        context: v8::Global::new(scope, context),
        targets: targets.map(|target| v8::Global::new(scope, target)),
        result: receive,
        mode,
        _cancel: PendingWorkletRender(cancel.clone()),
    };
    unsafe { &mut *host }.queue_worklet_render(task, move || {
        let mut session = session;
        let mut renderer = WorkerRenderer {
            workers,
            current_quantum: Vec::new(),
            errors: Vec::new(),
            cancel,
        };
        let result = graph
            .render(&mut session, Some(&mut renderer))
            .map(|graph| WorkletRenderCompletion {
                session,
                graph,
                errors: renderer.errors,
            });
        send.send(result).is_ok()
    });
    Ok(pending)
}

struct WorkerRenderer {
    workers: HashMap<u64, UnboundedSender<WorkerMessage>>,
    current_quantum: Vec<UnboundedSender<WorkerMessage>>,
    errors: Vec<(u64, ProcessorError)>,
    cancel: Arc<AtomicBool>,
}

impl WorkerRenderer {
    fn wait<T>(&self, receiver: mpsc::Receiver<T>) -> Option<T> {
        while !self.cancel.load(Ordering::Acquire) {
            match receiver.recv_timeout(Duration::from_millis(100)) {
                Ok(result) => return Some(result),
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
        None
    }
}

impl WorkletRenderer for WorkerRenderer {
    fn process(&mut self, id: u64, quantum: WorkletQuantum) -> Option<WorkletOutput> {
        if self.cancel.load(Ordering::Acquire) {
            return None;
        }
        let worker = self.workers.get(&id)?;
        let (reply, result) = mpsc::channel();
        worker
            .send(WorkerMessage::AudioWorkletRender(Box::new(
                RenderTask::Process { id, quantum, reply },
            )))
            .ok()?;
        if !self
            .current_quantum
            .iter()
            .any(|entry| entry.same_channel(worker))
        {
            self.current_quantum.push(worker.clone());
        }
        match self.wait(result)? {
            Ok(output) => output,
            Err(error) => {
                self.errors.push((id, error));
                None
            }
        }
    }

    fn finish_quantum(&mut self, clock: WorkletClock) -> bool {
        let mut workers = std::mem::take(&mut self.current_quantum);
        for worker in workers.drain(..) {
            let (reply, result) = mpsc::channel();
            if worker
                .send(WorkerMessage::AudioWorkletRender(Box::new(
                    RenderTask::Checkpoint { clock, reply },
                )))
                .is_ok()
            {
                let _ = self.wait(result);
            }
        }
        self.current_quantum = workers;
        !self.cancel.load(Ordering::Acquire)
    }
}
