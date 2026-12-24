use std::{ops::Range, sync::Arc, time::Instant};

use anyhow::{Context as _, Result};
use moli_page_types::ViewportSurface;
use moli_paint::{
    RasterBufferLayout, RasterCache, RasterPixelFormat, raster_buffer_layout, raster_damage_ranges,
};
use moli_renderer_v8::{
    RendererDocumentLifecycleIdentity, RendererRasterStream, RendererViewportCursor,
    RendererViewportFrame, RendererViewportPointerInput, RendererViewportPointerSample,
};
use parking_lot::Mutex;
use tokio::{sync::watch, task::JoinHandle};

use super::{Page, ViewportFrames};

/// Device-pixel height of an independently updated viewport band.
pub const VIEWPORT_BAND_HEIGHT: u32 = 256;

struct ViewportSlot {
    bytes: Arc<Vec<u8>>,
    versions: Option<Arc<[u64]>>,
}

#[derive(Clone)]
struct ViewportPixels {
    bytes: Arc<Vec<u8>>,
    band_versions: Arc<[u64]>,
}

/// Three caller-provided buffers for the visible frame, a reader, and a writer.
pub struct ViewportBuffers {
    layout: RasterBufferLayout,
    storage: [ViewportSlot; 3],
    last_frame: Option<RendererViewportFrame>,
    version: u64,
    band_versions: Arc<[u64]>,
}

impl ViewportBuffers {
    /// Returns the physical pixel layout required for this CSS viewport and DPR.
    pub fn layout_for(surface: ViewportSurface) -> Result<RasterBufferLayout> {
        Ok(raster_buffer_layout(
            surface.inner_width as f32,
            surface.inner_height as f32,
            surface.device_pixel_ratio as f32,
        )?)
    }

    /// Takes ownership of storage reserved by the caller. The writer initializes
    /// the bytes on first use, so vectors with reserved capacity are sufficient.
    pub fn new(layout: RasterBufferLayout, storage: [Vec<u8>; 3]) -> Result<Self> {
        anyhow::ensure!(
            storage
                .iter()
                .all(|bytes| bytes.capacity() >= layout.byte_len),
            "each viewport buffer must reserve at least {} bytes",
            layout.byte_len,
        );
        Ok(Self {
            layout,
            storage: storage.map(|bytes| ViewportSlot {
                bytes: Arc::new(bytes),
                versions: None,
            }),
            last_frame: None,
            version: 0,
            band_versions: vec![0; layout.height.div_ceil(VIEWPORT_BAND_HEIGHT) as usize].into(),
        })
    }

    fn paint(
        &mut self,
        frame: &RendererViewportFrame,
        cache: &mut RasterCache,
    ) -> Result<Option<ViewportPixels>> {
        let Some(snapshot) = &frame.snapshot else {
            self.last_frame = None;
            return Ok(None);
        };
        let started = moli_trace::cpu_profile_enabled().then(Instant::now);
        let previous = self
            .last_frame
            .as_ref()
            .filter(|last| {
                last.document == frame.document && last.viewport_revision == frame.viewport_revision
            })
            .and_then(|last| last.snapshot.as_deref());
        // Compare against the last successful raster, including when the
        // watch channel skipped snapshots. A failed write may have retired
        // the last unpinned copy, in which case nothing can be reused.
        let latest = self.storage.iter().position(|slot| {
            slot.versions
                .as_ref()
                .is_some_and(|v| Arc::ptr_eq(v, &self.band_versions))
        });
        let damage = match (previous, latest) {
            (Some(previous), Some(_)) => raster_damage_ranges(previous, snapshot, self.layout),
            _ => std::iter::once(0..self.layout.height).collect(),
        };
        // Relocating rows also invalidates the corresponding GPU bands.
        // Prefer existing sparse damage for small changes or mostly fixed UI.
        let scroll = previous
            .filter(|_| {
                latest.is_some()
                    && damage.iter().map(Range::len).sum::<usize>() * 2
                        >= self.layout.height as usize
            })
            .and_then(|previous| moli_paint::raster_scroll(previous, snapshot, self.layout));
        let damage = scroll
            .as_ref()
            .map_or(damage.as_slice(), |plan| plan.damage.as_slice());
        let damage_us = started.map(|time| time.elapsed().as_micros() as u64);
        let record = |repainted_rows: u32, copied_rows: u32| {
            if let (Some(time), Some(damage_us)) = (started, damage_us) {
                tracing::info!(target: "moli_cpu_profile", stage = "viewport_raster",
                    document = ?frame.document, revision = frame.viewport_revision,
                    sequence = frame.sequence, height = self.layout.height,
                    damage_rows = damage.iter().map(Range::len).sum::<usize>(),
                    repainted_rows, copied_rows, scrolled = scroll.is_some(), damage_us,
                    raster_us = time.elapsed().as_micros() as u64 - damage_us);
            }
        };
        if damage.is_empty()
            && let Some(i) = latest
        {
            record(0, 0);
            self.last_frame = Some(frame.clone());
            return Ok(Some(ViewportPixels {
                bytes: Arc::clone(&self.storage[i].bytes),
                band_versions: Arc::clone(&self.band_versions),
            }));
        }

        // Prefer the current pixels. While a reader pins them a different
        // slot needs only the bands that have changed since it was last used.
        let index = latest
            .filter(|&i| Arc::get_mut(&mut self.storage[i].bytes).is_some())
            .or_else(|| {
                self.storage
                    .iter_mut()
                    .position(|slot| Arc::get_mut(&mut slot.bytes).is_some())
            })
            .context("no writable viewport buffer")?;
        let full = matches!(damage, [range] if *range == (0..self.layout.height));
        let source = latest
            .filter(|&i| i != index && !full)
            .map(|i| Arc::clone(&self.storage[i].bytes));
        let slot = &mut self.storage[index];
        let bytes = Arc::get_mut(&mut slot.bytes).context("viewport slot no longer writable")?;
        bytes.resize(self.layout.byte_len, 0);
        // An interrupted repaint may have changed any part of the slot.
        // Publish the new versions only after every run has succeeded.
        let old = slot.versions.take();
        let mut copied = 0;
        let stride = self.layout.width as usize * 4;
        if let Some(plan) = &scroll {
            let from = plan.source.start as usize * stride..plan.source.end as usize * stride;
            let to = plan.destination as usize * stride;
            if let Some(source) = source {
                bytes[to..to + from.len()].copy_from_slice(&source[from]);
            } else {
                bytes.copy_within(from, to);
            }
            copied = plan.source.end - plan.source.start;
        } else if let Some(source) = source {
            for rows in rows_to_repaint(old.as_deref(), &self.band_versions, self.layout.height) {
                let span = rows.start as usize * stride..rows.end as usize * stride;
                bytes[span.clone()].copy_from_slice(&source[span]);
                copied += rows.end - rows.start;
            }
        }
        let (layout, rendered) =
            cache.raster_ranges_into(snapshot, bytes, RasterPixelFormat::Bgra8, damage)?;
        anyhow::ensure!(
            layout == self.layout,
            "snapshot and viewport buffer sizes differ"
        );
        record(rendered, copied);
        self.version = self
            .version
            .checked_add(1)
            .context("viewport band version exhausted")?;
        let versions = Arc::make_mut(&mut self.band_versions);
        if scroll.is_some() {
            // The GPU retains pixels at their old coordinates.
            versions.fill(self.version);
        } else {
            for rows in damage {
                let first = rows.start / VIEWPORT_BAND_HEIGHT;
                let limit = rows.end.div_ceil(VIEWPORT_BAND_HEIGHT);
                versions[first as usize..limit as usize].fill(self.version);
            }
        }
        slot.versions = Some(self.band_versions.clone());
        self.last_frame = Some(frame.clone());
        Ok(Some(ViewportPixels {
            bytes: slot.bytes.clone(),
            band_versions: self.band_versions.clone(),
        }))
    }
}

/// Contiguous runs missing from a stale writable slot. A hole between two
/// changes in the viewport stays untouched, even after several missed frames.
fn rows_to_repaint<'a>(
    previous: Option<&'a [u64]>,
    next: &'a [u64],
    height: u32,
) -> impl Iterator<Item = Range<u32>> + 'a {
    let mut changes = next
        .iter()
        .enumerate()
        .filter_map(move |(i, version)| {
            (previous.and_then(|old| old.get(i)) != Some(version)).then_some(i as u32)
        })
        .peekable();
    std::iter::from_fn(move || {
        let first = changes.next()?;
        let mut end = first + 1;
        while changes.next_if_eq(&end).is_some() {
            end += 1;
        }
        Some(first * VIEWPORT_BAND_HEIGHT..(end * VIEWPORT_BAND_HEIGHT).min(height))
    })
}

/// A readable view of the latest completed BGRA frame.
pub struct ViewportFrameRef<'a> {
    pub document: RendererDocumentLifecycleIdentity,
    pub viewport_revision: u64,
    pub sequence: u64,
    pub layout: RasterBufferLayout,
    pub pixels: Option<&'a [u8]>,
    /// Versions of successive full-width bands, valid for this viewport revision.
    pub band_versions: &'a [u64],
}

#[derive(Clone)]
struct ReadyFrame {
    document: RendererDocumentLifecycleIdentity,
    viewport_revision: u64,
    sequence: u64,
    layout: RasterBufferLayout,
    pixels: Option<ViewportPixels>,
}

impl ReadyFrame {
    fn new(
        frame: &RendererViewportFrame,
        layout: RasterBufferLayout,
        pixels: Option<ViewportPixels>,
    ) -> Self {
        Self {
            document: frame.document,
            viewport_revision: frame.viewport_revision,
            sequence: frame.sequence,
            layout,
            pixels,
        }
    }
}

#[derive(Default)]
struct OutputState {
    binding: u64,
    frame: Option<ReadyFrame>,
    cursor: Option<RendererViewportCursor>,
    display_tick_request: Option<u64>,
    visual_revision: u64,
}

impl OutputState {
    fn advance_binding(&mut self) -> bool {
        self.binding += 1;
        let frame = self.frame.take();
        let cursor = self.cursor.take();
        let tick = self.display_tick_request.take();
        let visual_changed = frame.is_some() || cursor.is_some();
        if visual_changed {
            self.visual_revision += 1;
        }
        visual_changed || tick.is_some()
    }
}

/// Shared presentation endpoint for one tab. The watch channel carries only
/// invalidations. The pixels stay in the transferred storage until reused.
pub struct ViewportOutput {
    state: Mutex<OutputState>,
    reader: Mutex<()>,
    changes: watch::Sender<()>,
}

impl Default for ViewportOutput {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            reader: Mutex::default(),
            changes: watch::Sender::new(()),
        }
    }
}

impl ViewportOutput {
    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.changes.subscribe()
    }

    pub fn cursor(&self) -> Option<RendererViewportCursor> {
        self.state.lock().cursor
    }

    /// The revision of the published frame and cursor state.
    pub fn visual_revision(&self) -> u64 {
        self.state.lock().visual_revision
    }

    pub fn display_tick_request(&self) -> Option<u64> {
        self.state.lock().display_tick_request
    }

    /// Reads a completed frame without waiting for rasterization. A callback
    /// pins one slot and does its work outside the output-state lock.
    pub fn read<R>(&self, read: impl FnOnce(ViewportFrameRef<'_>) -> R) -> Option<R> {
        let _reader = self.reader.try_lock()?;
        let frame = self.state.lock().frame.clone()?;
        Some(read(ViewportFrameRef {
            document: frame.document,
            viewport_revision: frame.viewport_revision,
            sequence: frame.sequence,
            layout: frame.layout,
            pixels: frame.pixels.as_ref().map(|pixels| pixels.bytes.as_slice()),
            band_versions: frame
                .pixels
                .as_ref()
                .map_or(&[], |pixels| pixels.band_versions.as_ref()),
        }))
    }

    fn bind(&self, display_tick_request: Option<u64>) -> u64 {
        let (binding, changed) = {
            let mut state = self.state.lock();
            let cleared = state.advance_binding();
            state.display_tick_request = display_tick_request;
            (state.binding, cleared || display_tick_request.is_some())
        };
        if changed {
            self.changes.send_replace(());
        }
        binding
    }

    fn unbind(&self, binding: u64) {
        let mut state = self.state.lock();
        if state.binding == binding {
            let cleared = state.advance_binding();
            drop(state);
            if cleared {
                self.changes.send_replace(());
            }
        }
    }

    fn publish_cursor(&self, binding: u64, cursor: Option<RendererViewportCursor>) {
        let mut state = self.state.lock();
        if state.binding == binding && state.cursor != cursor {
            state.cursor = cursor;
            state.visual_revision += 1;
            drop(state);
            self.changes.send_replace(());
        }
    }

    fn publish_display_tick_request(&self, binding: u64, request: Option<u64>) {
        let mut state = self.state.lock();
        if state.binding == binding && state.display_tick_request != request {
            state.display_tick_request = request;
            drop(state);
            self.changes.send_replace(());
        }
    }

    fn publish(&self, binding: u64, frame: Option<ReadyFrame>) {
        let mut state = self.state.lock();
        if state.binding == binding && (state.frame.is_some() || frame.is_some()) {
            state.frame = frame;
            state.visual_revision += 1;
            drop(state);
            self.changes.send_replace(());
        }
    }
}

pub use moli_renderer_v8::RendererViewportState as ViewportState;

pub enum ViewportUpdate {
    StateChanged,
    ResourceChanged,
}

/// Keeps the buffer binding active and exposes viewport editing updates.
pub struct BufferedViewportFrames {
    frames: ViewportFrames,
    output: Arc<ViewportOutput>,
    binding: u64,
    rasterizer: JoinHandle<()>,
}

impl BufferedViewportFrames {
    /// Wake even an idle page for the first move. Subsequent samples share that frame.
    pub fn queue_mouse_move(&self, input: RendererViewportPointerInput, sampled_at: Instant) {
        if self.frames.mouse_moves.push(input, sampled_at) {
            self.frames.resource_wake.notify_one();
        }
    }

    /// A discrete command must not overtake moves still waiting for a frame.
    pub fn take_mouse_moves(
        &self,
    ) -> Vec<(
        RendererViewportPointerInput,
        Vec<RendererViewportPointerSample>,
    )> {
        self.frames.mouse_moves.take()
    }

    pub async fn changed(&mut self) -> Result<ViewportUpdate, watch::error::RecvError> {
        loop {
            tokio::select! {
                update = self.frames.updates.changed() => return update.map(|()| ViewportUpdate::StateChanged),
                () = self.frames.resource_wake.notified() => return Ok(ViewportUpdate::ResourceChanged),
                cursor = self.frames.cursor.changed() => {
                    cursor?;
                    let cursor = *self.frames.cursor.borrow_and_update();
                    self.output.publish_cursor(self.binding, cursor);
                }
                request = self.frames.display_tick_requests.changed() => {
                    request?;
                    let request = *self.frames.display_tick_requests.borrow_and_update();
                    self.output.publish_display_tick_request(self.binding, request);
                }
            }
        }
    }

    pub fn latest_state(&mut self) -> Option<ViewportState> {
        self.frames
            .updates
            .borrow_and_update()
            .as_ref()
            .map(|frame| ViewportState {
                document: frame.document,
                sequence: frame.sequence,
                editor: frame.editor.clone(),
            })
    }
}

impl Drop for BufferedViewportFrames {
    fn drop(&mut self) {
        self.output.unbind(self.binding);
        self.rasterizer.abort();
    }
}

impl Page {
    /// Binds caller-provided pixel storage for the life of the returned subscription.
    pub async fn subscribe_viewport_buffer(
        &mut self,
        surface: ViewportSurface,
        viewport_revision: u64,
        buffers: ViewportBuffers,
        output: Arc<ViewportOutput>,
    ) -> Result<BufferedViewportFrames> {
        self.subscribe_viewport_buffer_with_pointer(
            surface,
            viewport_revision,
            None,
            buffers,
            output,
        )
        .await
    }

    /// Binds the buffers and the pointer's CSS coordinates to one viewport revision.
    pub async fn subscribe_viewport_buffer_with_pointer(
        &mut self,
        surface: ViewportSurface,
        viewport_revision: u64,
        initial_pointer_position: Option<(f64, f64)>,
        buffers: ViewportBuffers,
        output: Arc<ViewportOutput>,
    ) -> Result<BufferedViewportFrames> {
        anyhow::ensure!(
            buffers.layout == ViewportBuffers::layout_for(surface)?,
            "buffer layout does not match the viewport",
        );
        let mut frames = self
            .subscribe_viewport_frames_with_pointer(
                surface,
                viewport_revision,
                initial_pointer_position,
            )
            .await?;
        let binding = output.bind(*frames.display_tick_requests.borrow_and_update());
        let rasterizer = tokio::spawn(rasterize_frames(
            frames.updates.clone(),
            buffers,
            Arc::clone(&output),
            binding,
        ));
        Ok(BufferedViewportFrames {
            frames,
            output,
            binding,
            rasterizer,
        })
    }
}

async fn rasterize_frames(
    mut snapshots: watch::Receiver<Option<RendererViewportFrame>>,
    mut buffers: ViewportBuffers,
    output: Arc<ViewportOutput>,
    binding: u64,
) {
    let raster = RendererRasterStream::default();
    loop {
        let needs_raster = {
            let current = snapshots.borrow_and_update();
            let frame = current.as_ref();
            if frame.is_some_and(|frame| frame.snapshot.is_some()) {
                true
            } else {
                output.publish(
                    binding,
                    frame.map(|frame| ReadyFrame::new(frame, buffers.layout, None)),
                );
                false
            }
        };
        if needs_raster {
            let queued = moli_trace::cpu_profile_enabled().then(Instant::now);
            let output = Arc::clone(&output);
            let job = async {
                raster
                    .submit(move |cache| {
                        // The producer keeps replacing its watch value while
                        // another output has the worker. Sample at execution.
                        if output.state.lock().binding == binding {
                            let frame = snapshots.borrow_and_update().clone();
                            if let Some(frame) = frame {
                                if let Some(queued) = queued {
                                    tracing::info!(target: "moli_cpu_profile", stage = "viewport_dequeue",
                                        document = ?frame.document, revision = frame.viewport_revision,
                                        sequence = frame.sequence, job_wait_us = queued.elapsed().as_micros() as u64);
                                }
                                match buffers.paint(&frame, cache) {
                                    Ok(pixels) => {
                                        let current = snapshots.borrow();
                                        if current.as_ref().is_some_and(|current| {
                                            current.document == frame.document
                                                && current.viewport_revision
                                                    == frame.viewport_revision
                                        }) {
                                            output.publish(
                                                binding,
                                                Some(ReadyFrame::new(
                                                    &frame,
                                                    buffers.layout,
                                                    pixels,
                                                )),
                                            );
                                        }
                                    }
                                    Err(error) => {
                                        tracing::warn!(%error, "could not paint viewport buffer");
                                    }
                                }
                            } else {
                                output.publish(binding, None);
                            }
                        }
                        (snapshots, buffers)
                    })?
                    .await
                    .context("viewport raster job was cancelled")
            }
            .await;
            match job {
                Ok(latest) => (snapshots, buffers) = latest,
                Err(error) => {
                    tracing::warn!(%error);
                    break;
                }
            }
        }
        if snapshots.changed().await.is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_tick_requests_wake_without_invalidating_the_visual_output() {
        use moli_renderer_v8::{
            PageId, RendererDocumentToken, RendererFrameToken, RendererLifecycleEpoch,
            RendererViewportCursorKind,
        };

        let output = ViewportOutput::default();
        let mut changes = output.subscribe();
        let initial_revision = output.visual_revision();
        let binding = output.bind(Some(1));
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();
        assert_eq!(output.visual_revision(), initial_revision);

        let page_id = PageId::new_for_testing(1);
        let document = RendererDocumentLifecycleIdentity {
            frame: RendererFrameToken { page_id },
            document: RendererDocumentToken::new_for_testing(page_id, 1),
            epoch: RendererLifecycleEpoch(1),
        };
        output.publish_cursor(
            binding,
            Some(RendererViewportCursor {
                document,
                viewport_revision: 1,
                kind: RendererViewportCursorKind::Pointer,
            }),
        );
        let cursor_revision = output.visual_revision();
        assert_ne!(cursor_revision, initial_revision);
        output.publish_display_tick_request(binding, None);
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();
        assert_eq!(output.visual_revision(), cursor_revision);

        output.publish(
            binding,
            Some(ReadyFrame {
                document,
                viewport_revision: 1,
                sequence: 1,
                layout: raster_buffer_layout(1., 1., 1.).unwrap(),
                pixels: None,
            }),
        );
        let frame_revision = output.visual_revision();
        assert_ne!(frame_revision, cursor_revision);
        output.publish_display_tick_request(binding, Some(1));
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();
        assert_eq!(output.visual_revision(), frame_revision);

        output.unbind(binding);
        assert!(changes.has_changed().unwrap());
        assert_ne!(output.visual_revision(), frame_revision);
    }

    #[tokio::test]
    async fn unchanged_viewport_reuses_pinned_pixels_only_for_the_same_publication() -> Result<()> {
        use crate::runtime::{Browser, BrowserConfig};

        let browser = Browser::new(
            BrowserConfig::default().with_layout_policy(crate::LayoutPolicy::Realtime),
        )?;
        let mut page = browser.fetch("data:text/html,Hello").await?;
        let surface = ViewportSurface {
            inner_width: 40,
            inner_height: 30,
            ..Default::default()
        };
        let mut frames = page.subscribe_viewport_frames(surface, 1).await?;
        let mut frame = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            frames
                .updates
                .wait_for(|f| f.as_ref().is_some_and(|f| f.snapshot.is_some())),
        )
        .await??
        .clone()
        .unwrap();
        let layout = ViewportBuffers::layout_for(surface)?;
        let mut buffers = ViewportBuffers::new(
            layout,
            std::array::from_fn(|_| Vec::with_capacity(layout.byte_len)),
        )?;
        let mut cache = RasterCache::default();
        let first = buffers.paint(&frame, &mut cache)?.unwrap();
        frame.sequence += 1;
        let next = buffers.paint(&frame, &mut cache)?.unwrap();
        assert!(Arc::ptr_eq(&first.bytes, &next.bytes));
        assert_eq!(
            buffers.last_frame.as_ref().unwrap().sequence,
            frame.sequence
        );
        frame.viewport_revision += 1;
        let resized = buffers.paint(&frame, &mut cache)?.unwrap();
        assert!(!Arc::ptr_eq(&first.bytes, &resized.bytes));
        assert_eq!(first.bytes, resized.bytes);

        // Losing the only copy of a writable generation must force a full
        // retry, even when the next snapshot matches the last good frame.
        drop(resized);
        let mut invalid = frame.clone();
        Arc::make_mut(invalid.snapshot.as_mut().unwrap())
            .surface
            .css_width += 1.;
        assert!(buffers.paint(&invalid, &mut cache).is_err());
        let retried = buffers.paint(&frame, &mut cache)?.unwrap();
        assert_eq!(first.bytes, retried.bytes);
        assert_eq!(&*retried.band_versions, &[3]);
        Ok(())
    }

    #[tokio::test]
    async fn incremental_viewport_matches_full_pixels_across_skips_and_stale_slots() -> Result<()> {
        use crate::runtime::{Browser, BrowserConfig};
        use moli_paint::raster_snapshot_into;
        let browser = Browser::new(
            BrowserConfig::default().with_layout_policy(crate::LayoutPolicy::Realtime),
        )?;
        let html = "<!doctype html><style>body{margin:0}div{position:absolute;width:25px;height:18px;background:red}</style>                    <div id=a style='top:12px'></div><div id=b style='top:310px'></div><div id=c style='top:610px'></div>";
        let escaped: String = url::form_urlencoded::byte_serialize(html.as_bytes()).collect();
        let mut page = browser
            .fetch(&format!("data:text/html,{}", escaped.replace('+', "%20")))
            .await?;
        let surface = ViewportSurface {
            inner_width: 64,
            inner_height: 700,
            device_pixel_ratio: 1.0,
            ..Default::default()
        };
        let mut frames = page.subscribe_viewport_frames(surface, 1).await?;
        let layout = ViewportBuffers::layout_for(surface)?;
        let mut buffers = ViewportBuffers::new(
            layout,
            std::array::from_fn(|_| Vec::with_capacity(layout.byte_len)),
        )?;
        let mut cache = RasterCache::default();
        let mut sequence = 0;
        let mut pinned = Vec::new();
        // The worker sees neither the first color edit nor the first move.
        // Readers keep different generations pinned across the later writes.
        for (script, versions) in [
            ("", Some([1, 1, 1])),
            ("a.style.background='blue'", None),
            ("c.style.background='green'", Some([2, 1, 2])),
            ("b.style.background='purple'", Some([2, 3, 2])),
            ("a.style.top='24px'", None),
            ("c.style.top='582px'", Some([4, 3, 4])),
            ("b.style.left='6px'", Some([4, 5, 4])),
        ] {
            if !script.is_empty() {
                page.evaluate_runtime_expression_async(script).await?;
            }
            let frame = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                frames.updates.wait_for(|f| {
                    f.as_ref()
                        .is_some_and(|f| f.snapshot.is_some() && f.sequence > sequence)
                }),
            )
            .await??
            .clone()
            .unwrap();
            sequence = frame.sequence;
            let Some(versions) = versions else { continue };
            let actual = buffers.paint(&frame, &mut cache)?.unwrap();
            assert_eq!(&*actual.band_versions, &versions, "{script}");
            let mut expected = vec![0; layout.byte_len];
            raster_snapshot_into(
                frame.snapshot.as_deref().unwrap(),
                &mut expected,
                RasterPixelFormat::Bgra8,
            )?;
            assert!(actual.bytes.as_slice() == expected, "{script}");
            pinned.push(actual);
            if pinned.len() == 3 {
                pinned.remove(0);
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn vertical_scroll_matches_a_cold_raster_with_pinned_and_writable_slots() -> Result<()> {
        use crate::runtime::{Browser, BrowserConfig};
        let browser = Browser::new(
            BrowserConfig::default().with_layout_policy(crate::LayoutPolicy::Realtime),
        )?;
        let html = format!(
            "<!doctype html><style>html{{scrollbar-width:none}}body{{margin:0}}div{{height:31px;background:red}}div:nth-child(odd){{background:blue}}</style>{}",
            "<div></div>".repeat(100)
        );
        let escaped: String = url::form_urlencoded::byte_serialize(html.as_bytes()).collect();
        let mut page = browser
            .fetch(&format!("data:text/html,{}", escaped.replace('+', "%20")))
            .await?;
        let surface = ViewportSurface {
            inner_width: 64,
            inner_height: 700,
            device_pixel_ratio: 1.0,
            ..Default::default()
        };
        let mut frames = page.subscribe_viewport_frames(surface, 1).await?;
        let layout = ViewportBuffers::layout_for(surface)?;
        let mut buffers = ViewportBuffers::new(
            layout,
            std::array::from_fn(|_| Vec::with_capacity(layout.byte_len)),
        )?;
        let mut cache = RasterCache::default();
        let mut pin = None;
        let mut previous = None;
        let mut version = 0;
        for offset in [0, 7, 34, 15, 61, 23] {
            if offset > 0 {
                page.evaluate_runtime_expression_async(&format!("scrollTo(0, {offset})"))
                    .await?;
            }
            let frame = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                frames.updates.wait_for(|f| {
                    f.as_ref()
                        .and_then(|f| f.snapshot.as_ref())
                        .is_some_and(|s| s.viewport_scroll.y == offset as f32)
                }),
            )
            .await??
            .clone()
            .unwrap();
            if offset == 34 {
                // Simulate the watch channel skipping a completed snapshot.
                continue;
            }
            let snapshot = frame.snapshot.as_deref().unwrap();
            if let Some(old) = previous.as_deref() {
                let plan = moli_paint::raster_scroll(old, snapshot, layout)
                    .expect("the projected stripes only translate");
                assert!(plan.damage.iter().map(Range::len).sum::<usize>() < 64);
            }
            let actual = buffers.paint(&frame, &mut cache)?.unwrap();
            let mut expected = vec![0; layout.byte_len];
            moli_paint::raster_snapshot_into(snapshot, &mut expected, RasterPixelFormat::Bgra8)?;
            assert!(actual.bytes.as_slice() == expected, "scrollTop {offset}");
            version += 1;
            assert_eq!(&*actual.band_versions, &[version; 3]);
            if let Some(held) = pin.take() {
                assert!(!Arc::ptr_eq(&held, &actual.bytes));
            } else {
                pin = Some(actual.bytes);
            }
            previous = frame.snapshot;
        }
        Ok(())
    }

    #[test]
    fn viewport_damage_checks_all_versions_of_a_stale_slot() {
        let height = 700;
        assert!(rows_to_repaint(None, &[1, 2, 3], height).eq(std::iter::once(0..700)));
        assert!(
            rows_to_repaint(Some(&[1, 2, 3]), &[1, 2, 3], height)
                .next()
                .is_none()
        );
        assert!(
            rows_to_repaint(Some(&[1, 2, 3]), &[1, 5, 6], height).eq(std::iter::once(256..700))
        );
        assert!(rows_to_repaint(Some(&[1, 2, 3]), &[5, 2, 6], height).eq([0..256, 512..700]));
    }
}
