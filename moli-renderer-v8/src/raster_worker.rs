use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, LazyLock};
use std::thread;

use anyhow::{Context, Result};
use parking_lot::{Condvar, Mutex};
use tokio::sync::oneshot;

struct RasterJob {
    render: Box<dyn FnOnce(&mut RasterStreamState) + Send>,
    #[cfg(feature = "devtools")]
    working_bytes: usize,
}

enum WorkerEvent {
    Retire(u64),
    Render(u64, RasterJob),
}

#[derive(Default)]
pub(crate) struct RasterStreamState {
    #[cfg(feature = "devtools")]
    scene: Option<moli_paint::RetainedPaintScene>,
    #[cfg(feature = "devtools")]
    viewport_pixels: Vec<u8>,
    #[cfg(feature = "devtools")]
    pixel_budget: Option<usize>,
}

impl RasterStreamState {
    #[cfg(feature = "devtools")]
    pub(crate) fn render_document_viewport(
        &mut self,
        recording: Arc<moli_layout::PaintSnapshot>,
        viewport_overlay: Option<Arc<moli_layout::PaintSnapshot>>,
        coverage: moli_paint::RasterRegion,
        viewport: moli_paint::RasterRegion,
        profile: bool,
    ) -> Result<moli_paint::RasterImage> {
        let (scene, recording_changed) = match &mut self.scene {
            Some(scene) => {
                let changed = scene.update_for_viewport(recording, profile.then_some(viewport))?;
                (scene, changed)
            }
            empty @ None => (
                empty.insert(moli_paint::RetainedPaintScene::new(recording)?),
                true,
            ),
        };
        let recording_changed = scene.set_paint_interest(Some(coverage)) || recording_changed;
        let layout =
            moli_paint::raster_buffer_layout(viewport.width as f32, viewport.height as f32, 1.0)?;
        let mut rgba = std::mem::take(&mut self.viewport_pixels);
        if rgba.len() != layout.byte_len {
            drop(rgba);
            rgba = vec![0; layout.byte_len];
        }
        // Successful retained paint overwrites the whole viewport. Reuse
        // the output allocation even at unaligned scroll offsets.
        let metrics = scene
            .paint_with_overlay(
                viewport,
                &mut rgba,
                viewport_overlay.as_deref(),
                self.pixel_budget
                    .unwrap_or(moli_paint::MAX_TRANSIENT_RASTER_BYTES),
            )?
            .context("retained viewport is outside the recording")?;
        if profile {
            if recording_changed {
                let (measured, reused) = scene.text_ink_counts();
                if measured != 0 || reused != 0 {
                    tracing::info!(
                        target: "moli_cpu_profile",
                        stage = "retained_text_ink",
                        measured,
                        reused,
                    );
                }
            }
            for sample in scene.damage_profile() {
                tracing::info!(
                    target: "moli_cpu_profile",
                    stage = "retained_damage_scope",
                    reason = sample.reason,
                    kind = sample.kind,
                    event = sample.event.unwrap_or_default(),
                    commands = sample.commands,
                    viewport_pixels = sample.viewport_pixels,
                );
            }
            tracing::info!(
                target: "moli_cpu_profile",
                stage = "retained_document_tiles",
                recording_changed,
                viewport_overlay = viewport_overlay.is_some(),
                recorded = metrics.record_us.is_some(),
                record_us = metrics.record_us.unwrap_or_default(),
                tile_raster_us = metrics.tile_raster_us,
                filter_us = metrics.filter_us,
                tagged_filters = metrics.tagged_filters,
                reused_filters = metrics.reused_filters,
                filter_bytes = metrics.filter_bytes,
                overlay_us = metrics.overlay_us,
                color_filter_pixels = metrics.color_filter_pixels,
                reused_chunks = metrics.reused_chunks,
                changed_chunk_bounds = metrics.changed_chunk_bounds,
                refined_clip_damage = metrics.refined_clip_damage,
                full_chunk_damage = metrics.full_chunk_damage,
                recorded_commands = metrics.recorded_commands,
                scene_commands = metrics.scene_commands,
                rasterized_pixels = metrics.rasterized_pixels,
                copied_retained_pixels = metrics.copied_retained_pixels,
                retained_bytes = metrics.retained_bytes,
            );
        }
        Ok(moli_paint::RasterImage {
            width: viewport.width,
            height: viewport.height,
            rgba,
        })
    }

    #[cfg(feature = "devtools")]
    fn scene_pixel_bytes(&self) -> usize {
        self.scene
            .as_ref()
            .map_or(0, moli_paint::RetainedPaintScene::retained_pixel_bytes)
    }

    #[cfg(feature = "devtools")]
    fn retained_pixel_bytes(&self) -> usize {
        self.scene_pixel_bytes() + self.viewport_pixels.capacity()
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn recycle_document_pixels(&mut self, rgba: Vec<u8>) {
        self.viewport_pixels = rgba;
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn clear_scene(&mut self) {
        self.scene = None;
        self.viewport_pixels = Vec::new();
    }
}

/// Make space before the active capture allocates output or missing tiles.
#[cfg(feature = "devtools")]
fn reserve_raster_pixel_budget(
    streams: &mut HashMap<u64, RasterStreamState>,
    current: u64,
    working_bytes: usize,
    limit: usize,
) -> Option<usize> {
    if working_bytes == 0 {
        return None;
    }
    let limit_for_idle = limit.saturating_sub(working_bytes);
    let mut idle_bytes: usize = streams
        .iter()
        .filter(|(id, _)| **id != current)
        .map(|(_, state)| state.retained_pixel_bytes())
        .sum();
    if idle_bytes > limit_for_idle {
        for (id, state) in streams.iter_mut() {
            if *id != current {
                idle_bytes -= state.retained_pixel_bytes();
                state.clear_scene();
                if idle_bytes <= limit_for_idle {
                    break;
                }
            }
        }
    }
    let available = limit - idle_bytes;
    // The active job's working bytes already include its viewport buffer.
    if let Some(state) = streams.get_mut(&current)
        && state.scene_pixel_bytes() > available.saturating_sub(working_bytes)
    {
        state.clear_scene();
    }
    Some(available)
}

static RASTER_WORKER: LazyLock<Arc<RasterWorker>> = LazyLock::new(Arc::default);

#[derive(Default)]
struct RasterWorker {
    queue: Mutex<RasterQueue>,
    ready: Condvar,
}

#[derive(Default)]
struct RasterQueue {
    next_stream: u64,
    live_streams: usize,
    running: bool,
    pending: VecDeque<(u64, RasterJob)>,
    retired: VecDeque<u64>,
}

/// One output's slot on the process-wide raster thread. The first job starts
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
    #[cfg(any(feature = "molio", test))]
    pub fn submit<T: Send + 'static>(
        &self,
        raster: impl FnOnce() -> T + Send + 'static,
    ) -> Result<oneshot::Receiver<T>> {
        self.submit_with_state(
            #[cfg(feature = "devtools")]
            0,
            move |_| raster(),
        )
    }

    pub(crate) fn submit_with_state<T: Send + 'static>(
        &self,
        #[cfg(feature = "devtools")] working_bytes: usize,
        raster: impl FnOnce(&mut RasterStreamState) -> T + Send + 'static,
    ) -> Result<oneshot::Receiver<T>> {
        let (result, receiver) = oneshot::channel();
        let job = RasterJob {
            render: Box::new(move |state| {
                if !result.is_closed() {
                    let _ = result.send(raster(state));
                }
            }),
            #[cfg(feature = "devtools")]
            working_bytes,
        };
        let replaced = {
            let mut queue = self.worker.queue.lock();
            if !queue.running {
                let worker = Arc::clone(&self.worker);
                thread::Builder::new()
                    .name("moli-raster".to_owned())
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
            if queue.running {
                queue.retired.push_back(self.id);
                self.worker.ready.notify_one();
            }
            cancelled
        };
        drop(cancelled);
    }
}

impl RasterWorker {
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

    fn next_event(&self) -> Option<WorkerEvent> {
        let mut queue = self.queue.lock();
        while queue.pending.is_empty() && queue.retired.is_empty() && queue.live_streams != 0 {
            self.ready.wait(&mut queue);
        }
        if let Some(id) = queue.retired.pop_front() {
            return Some(WorkerEvent::Retire(id));
        }
        match queue.pending.pop_front() {
            Some((id, job)) => Some(WorkerEvent::Render(id, job)),
            None => {
                queue.running = false;
                None
            }
        }
    }

    fn run(&self) {
        let mut streams = HashMap::<u64, RasterStreamState>::new();
        while let Some(event) = self.next_event() {
            match event {
                WorkerEvent::Retire(id) => {
                    streams.remove(&id);
                }
                WorkerEvent::Render(id, job) => {
                    #[cfg(feature = "devtools")]
                    let pixel_budget = reserve_raster_pixel_budget(
                        &mut streams,
                        id,
                        job.working_bytes,
                        moli_paint::MAX_TRANSIENT_RASTER_BYTES,
                    );
                    let state = streams.entry(id).or_default();
                    #[cfg(feature = "devtools")]
                    {
                        state.pixel_budget = pixel_budget;
                    }
                    if catch_unwind(AssertUnwindSafe(|| (job.render)(state))).is_err() {
                        streams.remove(&id);
                        tracing::error!("raster job panicked");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    #[cfg(feature = "devtools")]
    #[test]
    fn retained_stream_reservation_releases_idle_pixels_before_allocating() {
        use moli_layout::{PaintColor, PaintSnapshot, PaintViewport};

        let viewport = moli_paint::RasterRegion {
            x: 0,
            y: 0,
            width: 256,
            height: 256,
        };
        let working = viewport
            .retained_viewport_working_bytes((256, 256))
            .unwrap();
        let warm = || {
            let snapshot = Arc::new(PaintSnapshot::new(
                PaintViewport::new(256, 256, 1.0),
                PaintColor::WHITE,
            ));
            let mut state = RasterStreamState::default();
            let raster = state
                .render_document_viewport(snapshot, None, viewport, viewport, false)
                .unwrap();
            state.recycle_document_pixels(raster.rgba);
            state
        };
        let tile_bytes = working / 3;
        let stream_bytes = 2 * tile_bytes;
        let mut active_only = HashMap::from([(3, warm())]);
        let active_limit = working + tile_bytes;
        assert_eq!(
            reserve_raster_pixel_budget(&mut active_only, 3, working, active_limit),
            Some(active_limit)
        );
        assert_eq!(active_only[&3].retained_pixel_bytes(), stream_bytes);

        let mut streams = HashMap::from([(1, warm()), (2, warm())]);
        let limit = working + stream_bytes;
        assert_eq!(
            reserve_raster_pixel_budget(&mut streams, 3, working, limit),
            Some(working)
        );
        assert_eq!(
            streams
                .values()
                .map(RasterStreamState::retained_pixel_bytes)
                .sum::<usize>(),
            stream_bytes
        );
        let mut current = warm();
        current.pixel_budget = Some(working);
        streams.insert(3, current);
        assert_eq!(
            reserve_raster_pixel_budget(&mut streams, 3, working, limit),
            Some(working)
        );
        assert_eq!(streams[&3].retained_pixel_bytes(), 0);
    }

    #[cfg(feature = "devtools")]
    #[test]
    fn retained_stream_reuses_viewport_storage_after_unaligned_scroll() {
        use moli_layout::{PaintColor, PaintFragment, PaintRect, PaintSnapshot, PaintViewport};
        use moli_paint::RasterRegion;

        let coverage = RasterRegion {
            x: 0,
            y: 0,
            width: 256,
            height: 256,
        };
        let viewport = RasterRegion {
            width: 123,
            height: 97,
            ..coverage
        };
        let mut snapshot = PaintSnapshot::new(
            PaintViewport::new(coverage.width, coverage.height, 1.0),
            PaintColor::TRANSPARENT,
        );
        snapshot.push_fragment(PaintFragment::solid_rect(
            PaintRect::new(7.5, 19.0, 64.0, 52.0),
            PaintColor::new(0.2, 0.4, 0.6, 0.8),
        ));
        let snapshot = Arc::new(snapshot);
        let mut state = RasterStreamState::default();
        let mut first = state
            .render_document_viewport(snapshot.clone(), None, coverage, viewport, false)
            .unwrap();
        first.rgba.fill(0xa5);
        let storage = first.rgba.as_ptr();
        state.recycle_document_pixels(first.rgba);

        let scrolled = RasterRegion {
            x: 17,
            y: 15,
            ..viewport
        };
        let actual = state
            .render_document_viewport(snapshot.clone(), None, coverage, scrolled, false)
            .unwrap();
        let expected = RasterStreamState::default()
            .render_document_viewport(snapshot, None, coverage, scrolled, false)
            .unwrap();
        assert_eq!(actual.rgba.as_ptr(), storage);
        assert_eq!(actual.rgba, expected.rgba);
    }

    #[test]
    fn starts_on_demand_and_keeps_only_the_latest_job_per_stream() {
        let worker = Arc::new(RasterWorker::default());
        let first = worker.stream();
        let second = worker.stream();
        assert!(!worker.queue.lock().running);

        let (entered, wait_for_entry) = mpsc::channel();
        let (release, wait_for_release) = mpsc::channel();
        let active = first
            .submit(move || {
                assert_eq!(thread::current().name(), Some("moli-raster"));
                entered.send(()).unwrap();
                wait_for_release
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
            })
            .unwrap();
        wait_for_entry.recv_timeout(Duration::from_secs(5)).unwrap();
        let stale = first.submit(|| panic!("superseded job ran")).unwrap();
        let (completed, completion_order) = mpsc::channel();
        let other = second
            .submit({
                let completed = completed.clone();
                move || completed.send(2).unwrap()
            })
            .unwrap();
        let latest = first.submit(move || completed.send(1).unwrap()).unwrap();
        assert!(stale.blocking_recv().is_err());
        assert_eq!(worker.queue.lock().pending.len(), 2);

        release.send(()).unwrap();
        active.blocking_recv().unwrap();
        latest.blocking_recv().unwrap();
        other.blocking_recv().unwrap();
        assert_eq!(completion_order.into_iter().collect::<Vec<_>>(), [1, 2]);
    }

    #[test]
    fn closing_a_stream_releases_its_pending_job() {
        let worker = Arc::new(RasterWorker::default());
        let active_stream = worker.stream();
        let retired_stream = worker.stream();
        let (entered, wait_for_entry) = mpsc::channel();
        let (release, wait_for_release) = mpsc::channel();
        let active = active_stream
            .submit(move || {
                entered.send(()).unwrap();
                wait_for_release
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
            })
            .unwrap();
        wait_for_entry.recv_timeout(Duration::from_secs(5)).unwrap();
        let pending = retired_stream.submit(|| panic!("retired job ran")).unwrap();
        drop(retired_stream);
        assert!(pending.blocking_recv().is_err());
        assert!(worker.queue.lock().pending.is_empty());
        release.send(()).unwrap();
        active.blocking_recv().unwrap();
    }
}
