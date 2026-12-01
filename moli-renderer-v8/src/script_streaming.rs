use std::sync::{Arc, Weak};

use moli_v8_platform::V8IsolateWorkNotifier;
use parking_lot::Mutex;
use tokio::sync::{Semaphore, SemaphorePermit};
use v8::script_compiler::{ScriptStreamInput, StreamingScript};

// Bound both the speculative byte queues and the number of threads that can
// block waiting for network input.
static STREAM_INPUTS: Semaphore = Semaphore::const_new(8);
static STREAM_COMPILERS: Semaphore = Semaphore::const_new(4);

pub(crate) struct ClassicScriptStream {
    input: ScriptStreamInput,
    state: Mutex<ClassicScriptStreamState>,
}

struct ClassicScriptStreamState {
    input_slot: Option<SemaphorePermit<'static>>,
    owner: Option<V8IsolateWorkNotifier>,
}

impl ClassicScriptStream {
    pub(crate) fn try_new() -> Option<Arc<Self>> {
        let slot = STREAM_INPUTS.try_acquire().ok()?;
        Some(Arc::new(Self {
            input: ScriptStreamInput::default(),
            state: Mutex::new(ClassicScriptStreamState {
                input_slot: Some(slot),
                owner: None,
            }),
        }))
    }

    pub(crate) fn push(&self, bytes: &[u8]) {
        self.input.push(bytes);
    }

    pub(crate) fn finish(&self) {
        self.input.finish();
    }

    pub(crate) fn is_complete(&self, bytes: usize) -> bool {
        self.input.is_complete(bytes)
    }

    pub(super) fn can_start(&self) -> bool {
        let state = self.state.lock();
        state.owner.is_none() && state.input_slot.is_some()
    }

    fn claim(&self, owner: &V8IsolateWorkNotifier) -> bool {
        let mut state = self.state.lock();
        if state.owner.is_some() || state.input_slot.is_none() {
            return false;
        }
        state.owner = Some(owner.clone());
        true
    }

    pub(crate) fn cancel(&self) {
        self.input.cancel();
        let owner = {
            let mut state = self.state.lock();
            if state.input_slot.take().is_none() {
                return;
            }
            state.owner.clone()
        };
        // Validation can reject a source after V8 finishes parsing it.
        if let Some(owner) = owner {
            owner.notify();
        }
    }

    fn is_active(&self) -> bool {
        self.state.lock().input_slot.is_some()
    }
}

impl Drop for ClassicScriptStream {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Owns the published result until the originating isolate consumes it or
/// reaps it after cancellation. The worker publishes after its last V8 call.
pub(super) struct ClassicScriptStreamTask {
    stream: Weak<ClassicScriptStream>,
    result: Arc<Mutex<Option<StreamingScript>>>,
}

impl ClassicScriptStreamTask {
    pub(super) fn try_start(
        isolate: &mut v8::Isolate,
        stream: &Arc<ClassicScriptStream>,
        owner: V8IsolateWorkNotifier,
    ) -> Option<Self> {
        Self::try_start_with(isolate, stream, owner, |script| {
            // The downloader finishes the input or cancels it on drop.
            unsafe { script.run() };
        })
    }

    pub(super) fn try_start_with(
        isolate: &mut v8::Isolate,
        stream: &Arc<ClassicScriptStream>,
        owner: V8IsolateWorkNotifier,
        run: impl FnOnce(&mut StreamingScript) + Send + 'static,
    ) -> Option<Self> {
        let slot = STREAM_COMPILERS.try_acquire().ok()?;
        if !stream.claim(&owner) {
            return None;
        }
        let Some(mut script) = (unsafe { StreamingScript::start(isolate, &stream.input) }) else {
            stream.cancel();
            return None;
        };
        let result = Arc::new(Mutex::new(None));
        let worker_result = result.clone();
        let worker = std::thread::Builder::new()
            .name("moli-script-stream".to_owned())
            // V8 uses the configured JS stack limit during background parsing.
            .stack_size(crate::render_runtime::RENDER_RUNTIME_STACK_SIZE_BYTES)
            .spawn(move || {
                run(&mut script);
                drop(slot);
                *worker_result.lock() = Some(script);
                owner.notify();
            });
        if worker.is_err() {
            stream.cancel();
            return None;
        }
        Some(Self {
            stream: Arc::downgrade(stream),
            result,
        })
    }

    pub(super) fn matches(&self, stream: &Arc<ClassicScriptStream>) -> bool {
        self.stream.as_ptr() == Arc::as_ptr(stream)
    }

    pub(super) fn discard_if_abandoned(&self) -> bool {
        self.stream
            .upgrade()
            .is_none_or(|stream| !stream.is_active())
            && self.take_result().is_some()
    }

    pub(super) fn is_finished(&self) -> bool {
        self.result.lock().is_some()
    }

    pub(super) fn cancel(&self) {
        if let Some(stream) = self.stream.upgrade() {
            stream.cancel();
        }
    }

    pub(super) fn take_result(&self) -> Option<StreamingScript> {
        self.result.lock().take()
    }
}
