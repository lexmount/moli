use std::{
    cell::{OnceCell, RefCell},
    rc::Rc,
    sync::{Arc, OnceLock, Weak},
};

use tokio::{sync::watch, task::JoinHandle};

use super::layout_state::DocumentLayoutState;
use crate::{layout_renderer::InlineSvgCache, raster_worker::RendererRasterStream};

/// The active screen paint consumer owns the sender. Polls clone it while a
/// request is in flight. Closing the channel only wakes cache cleanup.
#[derive(Clone)]
pub struct RendererScreencastPaintSession(Arc<ScreencastPaintSession>);

struct ScreencastPaintSession {
    active: watch::Sender<()>,
    raster: OnceLock<Arc<RendererRasterStream>>,
}

impl Default for RendererScreencastPaintSession {
    fn default() -> Self {
        Self(Arc::new(ScreencastPaintSession {
            active: watch::Sender::new(()),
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
    pub(crate) fn raster_stream(&self) -> Weak<RendererRasterStream> {
        Arc::downgrade(self.0.raster.get_or_init(Arc::default))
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
    cleanup: JoinHandle<()>,
}

impl Drop for ScreenPaintConsumer {
    fn drop(&mut self) {
        self.cleanup.abort();
    }
}

#[derive(Default)]
struct ScreenPaintConsumerState {
    consumers: Vec<ScreenPaintConsumer>,
    inline_svg: InlineSvgCache,
}

impl ScreenPaintConsumerState {
    fn release_closed_consumers(&mut self) {
        self.consumers
            .retain(|consumer| consumer.closed.has_changed().is_ok());
        if self.consumers.is_empty() {
            self.inline_svg = InlineSvgCache::default();
        }
    }

    fn is_active(&self) -> bool {
        self.consumers
            .iter()
            .any(|consumer| consumer.closed.has_changed().is_ok())
    }
}

#[derive(Default)]
pub(super) struct ScreenPaintConsumers(OnceCell<Rc<RefCell<ScreenPaintConsumerState>>>);

impl ScreenPaintConsumers {
    pub(super) fn attach(
        &self,
        session: &RendererScreencastPaintSession,
        document_layout: &Rc<RefCell<DocumentLayoutState>>,
    ) {
        let store = self.0.get_or_init(Default::default);
        let mut state = store.borrow_mut();
        state.release_closed_consumers();
        let closed = session.0.active.subscribe();
        if state
            .consumers
            .iter()
            .any(|consumer| consumer.closed.same_channel(&closed))
        {
            return;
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
                let mut state = consumers.borrow_mut();
                state.release_closed_consumers();
                if state.consumers.is_empty()
                    && let Some(layout) = weak_layout.upgrade()
                {
                    layout.borrow_mut().discard_full_screen_paint();
                }
            }
        });
        state
            .consumers
            .push(ScreenPaintConsumer { closed, cleanup });
    }

    pub(super) fn is_active(&self) -> bool {
        self.0.get().is_some_and(|store| store.borrow().is_active())
    }

    pub(super) fn with_inline_svg_cache<T>(
        &self,
        operation: impl FnOnce(&mut InlineSvgCache) -> T,
    ) -> Option<T> {
        let mut state = self.0.get()?.borrow_mut();
        state.is_active().then(|| operation(&mut state.inline_svg))
    }

    pub(super) fn clear_inline_svg_cache(&self) {
        if let Some(store) = self.0.get() {
            store.borrow_mut().inline_svg = InlineSvgCache::default();
        }
    }
}
