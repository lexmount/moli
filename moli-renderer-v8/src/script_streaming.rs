use std::{
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
};

use parking_lot::Mutex;
use tokio::sync::{Semaphore, SemaphorePermit};
use v8::script_compiler::{ScriptStreamInput, StreamingScript};

// Bound both the speculative byte queues and the number of threads that can
// block waiting for network input.
static STREAM_INPUTS: Semaphore = Semaphore::const_new(8);
static STREAM_COMPILERS: Semaphore = Semaphore::const_new(4);

pub(crate) struct ClassicScriptStream {
    input: ScriptStreamInput,
    input_slot: Mutex<Option<SemaphorePermit<'static>>>,
    started: AtomicBool,
}

impl ClassicScriptStream {
    pub(crate) fn try_new() -> Option<Arc<Self>> {
        let slot = STREAM_INPUTS.try_acquire().ok()?;
        Some(Arc::new(Self {
            input: ScriptStreamInput::default(),
            input_slot: Mutex::new(Some(slot)),
            started: AtomicBool::new(false),
        }))
    }

    pub(crate) fn input(&self) -> &ScriptStreamInput {
        &self.input
    }

    pub(super) fn can_start(&self) -> bool {
        !self.started.load(Ordering::Relaxed) && self.is_active()
    }

    pub(crate) fn cancel(&self) {
        self.input.cancel();
        self.input_slot.lock().take();
    }

    fn is_active(&self) -> bool {
        self.input_slot.lock().is_some()
    }
}

impl Drop for ClassicScriptStream {
    fn drop(&mut self) {
        self.input.cancel();
    }
}

/// The isolate owner joins these tasks before disposing the isolate.
pub(super) struct ClassicScriptStreamTask {
    stream: Weak<ClassicScriptStream>,
    worker: JoinHandle<StreamingScript>,
}

impl ClassicScriptStreamTask {
    pub(super) fn try_start(
        isolate: &mut v8::Isolate,
        stream: &Arc<ClassicScriptStream>,
    ) -> Option<Self> {
        if !stream.can_start() {
            return None;
        }
        let slot = STREAM_COMPILERS.try_acquire().ok()?;
        if stream.started.swap(true, Ordering::Relaxed) {
            return None;
        }
        // This task stays in the originating isolate's registry until
        // consumed. Teardown cancels its input and joins it before disposal.
        let mut script = unsafe { StreamingScript::start(isolate, stream.input()) }?;
        let worker = std::thread::Builder::new()
            .name("moli-script-stream".to_owned())
            // V8 uses the configured JS stack limit during background parsing.
            .stack_size(crate::render_runtime::RENDER_RUNTIME_STACK_SIZE_BYTES)
            .spawn(move || {
                let _slot = slot;
                // The downloader finishes the input or cancels it on drop.
                unsafe { script.run() };
                script
            })
            .ok()?;
        Some(Self {
            stream: Arc::downgrade(stream),
            worker,
        })
    }

    pub(super) fn matches(&self, stream: &Arc<ClassicScriptStream>) -> bool {
        self.stream.as_ptr() == Arc::as_ptr(stream)
    }

    pub(super) fn abandoned_and_finished(&self) -> bool {
        self.worker.is_finished()
            && self
                .stream
                .upgrade()
                .is_none_or(|stream| !stream.is_active())
    }

    pub(super) fn is_finished(&self) -> bool {
        self.worker.is_finished()
    }

    pub(super) fn cancel(&self) {
        if let Some(stream) = self.stream.upgrade() {
            stream.cancel();
        }
    }

    pub(super) fn join(self) -> Option<StreamingScript> {
        self.worker.join().ok()
    }
}
