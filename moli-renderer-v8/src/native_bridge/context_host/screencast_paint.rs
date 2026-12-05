use std::{
    cell::{OnceCell, RefCell},
    rc::Rc,
    sync::{Arc, OnceLock, Weak},
    time::Instant,
};

use tokio::{
    sync::{Notify, watch},
    task::JoinHandle,
};

use super::layout_state::DocumentLayoutState;
use crate::raster_worker::RendererRasterStream;

/// The active screen paint consumer owns the sender. Polls clone it while a
/// request is in flight. Closing the channel only wakes cache cleanup.
#[derive(Clone)]
pub struct RendererScreencastPaintSession(Arc<ScreencastPaintSession>);

struct ScreencastPaintSession {
    active: watch::Sender<()>,
    presentation: OnceLock<ScreencastPresentation>,
    raster: OnceLock<Arc<RendererRasterStream>>,
}

struct ScreencastPresentation {
    latest: watch::Sender<Option<Instant>>,
    ready: Arc<Notify>,
}

impl Default for RendererScreencastPaintSession {
    fn default() -> Self {
        Self(Arc::new(ScreencastPaintSession {
            active: watch::Sender::new(()),
            presentation: OnceLock::new(),
            raster: OnceLock::new(),
        }))
    }
}

impl std::fmt::Debug for RendererScreencastPaintSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RendererScreencastPaintSession")
            .finish_non_exhaustive()
    }
}

impl RendererScreencastPaintSession {
    /// Wake the protocol scheduler when this consumer's page finishes a frame.
    pub fn frame_updates(
        &self,
        ready: impl FnOnce() -> Arc<Notify>,
    ) -> watch::Receiver<Option<Instant>> {
        self.0
            .presentation
            .get_or_init(|| ScreencastPresentation {
                latest: watch::Sender::new(None),
                ready: ready(),
            })
            .latest
            .subscribe()
    }

    pub(crate) fn raster_stream(&self) -> Weak<RendererRasterStream> {
        Arc::downgrade(self.0.raster.get_or_init(Arc::default))
    }

    #[cfg(test)]
    pub(crate) fn has_raster_stream_for_test(&self) -> bool {
        self.0.raster.get().is_some()
    }

    pub(super) fn has_frame_subscribers(&self) -> bool {
        self.0.subscribed_presentation().is_some()
    }

    pub(crate) fn latest_frame_sample(&self) -> Option<Instant> {
        *self.0.subscribed_presentation()?.latest.borrow()
    }
}

impl ScreencastPaintSession {
    fn subscribed_presentation(&self) -> Option<&ScreencastPresentation> {
        self.presentation
            .get()
            .filter(|presentation| presentation.latest.receiver_count() > 0)
    }
}

impl PartialEq for RendererScreencastPaintSession {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for RendererScreencastPaintSession {}

struct ScreenPaintConsumer {
    closed: watch::Receiver<()>,
    session: Weak<ScreencastPaintSession>,
    cleanup: JoinHandle<()>,
}

impl Drop for ScreenPaintConsumer {
    fn drop(&mut self) {
        self.cleanup.abort();
    }
}

#[derive(Default)]
pub(super) struct ScreenPaintConsumers(OnceCell<Rc<RefCell<Vec<ScreenPaintConsumer>>>>);

impl ScreenPaintConsumers {
    pub(super) fn attach(
        &self,
        session: &RendererScreencastPaintSession,
        document_layout: &Rc<RefCell<DocumentLayoutState>>,
    ) -> bool {
        let store = self.0.get_or_init(Default::default);
        let mut consumers = store.borrow_mut();
        consumers.retain(|consumer| consumer.closed.has_changed().is_ok());
        let closed = session.0.active.subscribe();
        if consumers
            .iter()
            .any(|consumer| consumer.closed.same_channel(&closed))
        {
            return false;
        }

        // The task releases paint on the local thread even when the page is
        // idle. A weak lease set prevents an old layout policy from clearing
        // the world of a new publication after the policy has been replaced.
        let weak_consumers = Rc::downgrade(store);
        let weak_layout = Rc::downgrade(document_layout);
        let mut signal = closed.clone();
        let cleanup = tokio::task::spawn_local(async move {
            let _ = signal.changed().await;
            if let Some(consumers) = weak_consumers.upgrade() {
                let mut consumers = consumers.borrow_mut();
                consumers.retain(|consumer| consumer.closed.has_changed().is_ok());
                if consumers.is_empty()
                    && let Some(layout) = weak_layout.upgrade()
                {
                    layout.borrow_mut().discard_full_screen_paint();
                }
            }
        });
        consumers.push(ScreenPaintConsumer {
            closed,
            session: Arc::downgrade(&session.0),
            cleanup,
        });
        true
    }

    pub(super) fn notify_frame_ready(&self, sample: Instant) {
        if let Some(store) = self.0.get() {
            for consumer in &*store.borrow() {
                if let Some(session) = consumer.session.upgrade()
                    && let Some(presentation) = session.subscribed_presentation()
                {
                    presentation.latest.send_replace(Some(sample));
                    presentation.ready.notify_one();
                }
            }
        }
    }

    pub(super) fn has_frame_subscribers(&self) -> bool {
        self.0.get().is_some_and(|store| {
            store.borrow().iter().any(|consumer| {
                consumer
                    .session
                    .upgrade()
                    .is_some_and(|session| session.subscribed_presentation().is_some())
            })
        })
    }

    pub(super) fn is_active(&self) -> bool {
        self.0.get().is_some_and(|store| {
            store
                .borrow()
                .iter()
                .any(|consumer| consumer.closed.has_changed().is_ok())
        })
    }
}
