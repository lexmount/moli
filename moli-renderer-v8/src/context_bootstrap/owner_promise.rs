//! One-shot native results share the exact Window/Worker owner route.
//! The queue retains the JS resolver. A producer only receives a send capability.
use super::{WebCryptoRejection, WebCryptoTaskResult};
use crate::util::context_host_ptr_from_global_bridge;

#[derive(Debug)]
pub(crate) enum OwnerPromiseResult {
    Crypto(Result<WebCryptoTaskResult, WebCryptoRejection>),
    ImageBitmap(Option<moli_image::RgbaImage>),
    #[cfg(feature = "audio-ext")]
    Audio(super::web_audio_runtime::realtime::Reply),
    #[cfg(feature = "webgpu")]
    Gpu(Box<super::webgpu::Reply>),
}

impl From<Result<WebCryptoTaskResult, WebCryptoRejection>> for OwnerPromiseResult {
    fn from(result: Result<WebCryptoTaskResult, WebCryptoRejection>) -> Self {
        Self::Crypto(result)
    }
}

impl OwnerPromiseResult {
    pub(crate) fn settle<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        resolver: v8::Local<'s, v8::PromiseResolver>,
    ) {
        match self {
            Self::Crypto(result) => {
                crate::script_vm::webcrypto_tasks::settle_webcrypto_task_result(
                    scope, resolver, result,
                )
            }
            Self::ImageBitmap(image) => super::canvas::settle_blob_bitmap(scope, resolver, image),
            #[cfg(feature = "audio-ext")]
            Self::Audio(result) => result.settle(scope, resolver),
            #[cfg(feature = "webgpu")]
            Self::Gpu(result) => result.settle(scope, resolver),
        }
    }
}

pub(crate) enum OwnerPromiseSink {
    Page(crate::page_task_queue::RendererPageWebCryptoTaskProducer),
    Worker {
        task_id: u64,
        tx: tokio::sync::mpsc::UnboundedSender<crate::worker::WorkerWebCryptoCompletion>,
    },
}

impl OwnerPromiseSink {
    /// Whether the page or worker still exists that waits for the result.
    pub(crate) fn has_open_owner(&self) -> bool {
        match self {
            Self::Page(producer) => producer.is_open(),
            Self::Worker { tx, .. } => !tx.is_closed(),
        }
    }

    /// Deliver exactly one result through the owner captured at registration.
    pub(crate) fn send(self, result: impl Into<OwnerPromiseResult>) {
        let result = result.into();
        match self {
            OwnerPromiseSink::Page(producer) => {
                let _ = producer.send(result);
            }
            OwnerPromiseSink::Worker { task_id, tx } => {
                let _ = tx.send(crate::worker::WorkerWebCryptoCompletion { task_id, result });
            }
        }
    }
}

impl OwnerPromiseSink {
    pub(crate) fn register<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        resolver: v8::Local<'s, v8::PromiseResolver>,
    ) -> Option<Self> {
        Self::bind(scope, resolver, false)
    }

    /// Passive observations such as device loss must not keep an idle page
    /// or Worker alive while waiting for an event that might never occur.
    pub(crate) fn bind<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        resolver: v8::Local<'s, v8::PromiseResolver>,
        passive: bool,
    ) -> Option<Self> {
        // Page runtimes expose a PageScriptHost on the global bridge and settle
        // through the renderer owner queue. Worker globals do not, so fall back to
        // the worker-owned completion lane routed through the worker event loop.
        if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
            // SAFETY: the global bridge stores the current realm's live
            // PageScriptHost. Registration runs synchronously inside the V8
            // callback before control returns to the owner. The returned producer
            // captures the exact PageVm, Window realm, and never-reused task id.
            let producer =
                unsafe { &mut *host_ptr }.register_owner_promise(passive, scope, resolver)?;
            return Some(Self::Page(producer));
        }
        let (task_id, completion_tx) =
            crate::worker::register_worker_webcrypto_task(passive, scope, resolver)?;
        Some(Self::Worker {
            task_id,
            tx: completion_tx,
        })
    }
}
