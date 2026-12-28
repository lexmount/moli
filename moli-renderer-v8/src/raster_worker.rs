use std::collections::VecDeque;
use std::sync::{Arc, LazyLock};
use std::thread;

use anyhow::{Context, Result};
use moli_paint::RasterCache;
use parking_lot::{Condvar, Mutex};
use tokio::sync::oneshot;

type RasterJob = Box<dyn FnOnce(&mut RasterCache) + Send>;

static RASTER_WORKER: LazyLock<Arc<RasterWorker>> =
    LazyLock::new(|| RasterWorker::new("moli-raster"));
#[cfg(feature = "molio")]
static VIEWPORT_WORKER: LazyLock<Arc<RasterWorker>> =
    LazyLock::new(|| RasterWorker::new("moli-viewport"));

struct RasterWorker {
    name: &'static str,
    queue: Mutex<RasterQueue>,
    ready: Condvar,
}

#[derive(Default)]
struct RasterQueue {
    next_stream: u64,
    live_streams: usize,
    running: bool,
    pending: VecDeque<(u64, RasterJob)>,
}

/// One output's slot on its process-wide worker. The first job starts
/// the thread, which exits once the last stream closes and active work ends.
/// New requests supersede waiting work without changing its queue position.
pub struct RendererRasterStream {
    worker: Arc<RasterWorker>,
    id: u64,
}

impl Default for RendererRasterStream {
    fn default() -> Self {
        RASTER_WORKER.stream()
    }
}

impl RendererRasterStream {
    /// All interactive viewports share one serial queue. Long captures and
    /// screencasts stay on the default worker, even on a viewport cache miss.
    #[cfg(feature = "molio")]
    pub fn viewport() -> Self {
        VIEWPORT_WORKER.stream()
    }

    pub fn submit<T: Send + 'static>(
        &self,
        raster: impl FnOnce(&mut RasterCache) -> T + Send + 'static,
    ) -> Result<oneshot::Receiver<T>> {
        let (result, receiver) = oneshot::channel();
        let job: RasterJob = Box::new(move |cache| {
            if !result.is_closed() {
                let _ = result.send(raster(cache));
            }
        });
        let replaced = {
            let mut queue = self.worker.queue.lock();
            if !queue.running {
                let worker = Arc::clone(&self.worker);
                thread::Builder::new()
                    .name(worker.name.to_owned())
                    .spawn(move || worker.run())
                    .context("could not start the raster thread")?;
                queue.running = true;
            }
            let replaced = if let Some((_, pending)) =
                queue.pending.iter_mut().find(|(id, _)| *id == self.id)
            {
                Some(std::mem::replace(pending, job))
            } else {
                queue.pending.push_back((self.id, job));
                None
            };
            self.worker.ready.notify_one();
            replaced
        };
        // Releasing a superseded snapshot can drop substantial resources.
        drop(replaced);
        Ok(receiver)
    }
}

impl Drop for RendererRasterStream {
    fn drop(&mut self) {
        let cancelled = {
            let mut queue = self.worker.queue.lock();
            queue.live_streams -= 1;
            let cancelled = queue
                .pending
                .iter()
                .position(|(id, _)| *id == self.id)
                .and_then(|index| queue.pending.remove(index));
            if queue.live_streams == 0 {
                self.worker.ready.notify_one();
            }
            cancelled
        };
        drop(cancelled);
    }
}

impl RasterWorker {
    fn new(name: &'static str) -> Arc<Self> {
        Arc::new(Self {
            name,
            queue: Mutex::default(),
            ready: Condvar::new(),
        })
    }

    fn stream(self: &Arc<Self>) -> RendererRasterStream {
        let mut queue = self.queue.lock();
        let id = queue.next_stream;
        queue.next_stream += 1;
        queue.live_streams += 1;
        RendererRasterStream {
            worker: Arc::clone(self),
            id,
        }
    }

    fn next_job(&self) -> Option<RasterJob> {
        let mut queue = self.queue.lock();
        while queue.pending.is_empty() && queue.live_streams != 0 {
            self.ready.wait(&mut queue);
        }
        match queue.pending.pop_front() {
            Some((_, job)) => Some(job),
            None => {
                queue.running = false;
                None
            }
        }
    }

    fn run(&self) {
        // Split the retained SVG budget between the two lazy workers.
        // Caches stay thread-local and are released when the last stream closes.
        let mut cache = RasterCache::for_workers(if cfg!(feature = "molio") { 2 } else { 1 });
        while let Some(job) = self.next_job() {
            job(&mut cache);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    #[test]
    fn starts_on_demand_and_keeps_only_the_latest_job_per_stream() {
        let worker = RasterWorker::new("moli-raster");
        let first = worker.stream();
        let second = worker.stream();
        assert!(!worker.queue.lock().running);

        let (entered, wait_for_entry) = mpsc::channel();
        let (release, wait_for_release) = mpsc::channel();
        let active = first
            .submit(move |_| {
                assert_eq!(thread::current().name(), Some("moli-raster"));
                entered.send(()).unwrap();
                wait_for_release
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
            })
            .unwrap();
        wait_for_entry.recv_timeout(Duration::from_secs(5)).unwrap();
        let stale = first.submit(|_| panic!("superseded job ran")).unwrap();
        let (completed, completion_order) = mpsc::channel();
        let other = second
            .submit({
                let completed = completed.clone();
                move |_| completed.send(2).unwrap()
            })
            .unwrap();
        let latest = first.submit(move |_| completed.send(1).unwrap()).unwrap();
        assert!(stale.blocking_recv().is_err());
        assert_eq!(worker.queue.lock().pending.len(), 2);

        release.send(()).unwrap();
        active.blocking_recv().unwrap();
        latest.blocking_recv().unwrap();
        other.blocking_recv().unwrap();
        assert_eq!(completion_order.into_iter().collect::<Vec<_>>(), [1, 2]);
    }

    #[cfg(feature = "molio")]
    #[test]
    fn visible_frames_do_not_wait_for_screenshot_work() {
        let raster = RendererRasterStream::default();
        let viewport = RendererRasterStream::viewport();
        let (release, wait) = mpsc::channel();
        let (entered, started) = mpsc::channel();
        let busy = raster
            .submit(move |_| {
                entered.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(10)).unwrap();
            })
            .unwrap();
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        let (done, ready) = mpsc::channel();
        let frame = viewport
            .submit(move |_| {
                assert_eq!(thread::current().name(), Some("moli-viewport"));
                done.send(()).unwrap();
            })
            .unwrap();
        let completed = ready.recv_timeout(Duration::from_secs(5));
        release.send(()).unwrap();
        completed.unwrap();
        frame.blocking_recv().unwrap();
        busy.blocking_recv().unwrap();
    }

    #[test]
    fn closing_a_stream_releases_its_pending_job() {
        let worker = RasterWorker::new("moli-raster");
        let active_stream = worker.stream();
        let retired_stream = worker.stream();
        let (entered, wait_for_entry) = mpsc::channel();
        let (release, wait_for_release) = mpsc::channel();
        let active = active_stream
            .submit(move |_| {
                entered.send(()).unwrap();
                wait_for_release
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
            })
            .unwrap();
        wait_for_entry.recv_timeout(Duration::from_secs(5)).unwrap();
        let pending = retired_stream
            .submit(|_| panic!("retired job ran"))
            .unwrap();
        drop(retired_stream);
        assert!(pending.blocking_recv().is_err());
        assert!(worker.queue.lock().pending.is_empty());
        release.send(()).unwrap();
        active.blocking_recv().unwrap();
    }
}
