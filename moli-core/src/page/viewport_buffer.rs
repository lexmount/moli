use std::{ops::Range, sync::Arc, time::Instant};

use anyhow::{Context as _, Result};
use moli_page_types::ViewportSurface;
use moli_paint::{
    RasterBufferLayout, RasterCache, RasterPixelFormat, raster_buffer_layout, raster_damage_rows,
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
    layer: Option<moli_paint::ViewportLayer>,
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
            layer: None,
            version: 0,
            band_versions: vec![0; layout.height.div_ceil(VIEWPORT_BAND_HEIGHT) as usize].into(),
        })
    }

    fn composite(&mut self, frame: &RendererViewportFrame) -> Result<Option<ViewportPixels>> {
        // A rejected sample discards both planes. They never survive a change
        // of document, viewport binding, or the last successful snapshot.
        let prior = self.layer.take();
        let Some(previous) = self
            .last_frame
            .as_ref()
            .filter(|old| {
                old.document == frame.document && old.viewport_revision == frame.viewport_revision
            })
            .and_then(|old| old.snapshot.as_deref())
        else {
            return Ok(None);
        };
        let Some(snapshot) = &frame.snapshot else {
            return Ok(None);
        };
        let started =
            tracing::enabled!(target:"moli_cpu_profile", tracing::Level::INFO).then(Instant::now);
        let (layer, dirty, reused) = if let Some(mut layer) = prior {
            let old = layer.rows();
            if !layer.update(snapshot) {
                return Ok(None);
            }
            let new = layer.rows();
            (layer, old.start.min(new.start)..old.end.max(new.end), true)
        } else {
            let Some(layer) = moli_paint::ViewportLayer::capture(previous, snapshot, self.layout)
            else {
                return Ok(None);
            };
            (layer, 0..self.layout.height, false)
        };
        let version = self
            .version
            .checked_add(1)
            .context("viewport band version exhausted")?;
        let slot = self
            .storage
            .iter_mut()
            .find(|s| Arc::strong_count(&s.bytes) == 1)
            .context("no writable viewport buffer")?;
        let bytes = Arc::get_mut(&mut slot.bytes).context("viewport slot no longer writable")?;
        slot.versions = None;
        bytes.resize(self.layout.byte_len, 0);
        layer.compose_bgra(bytes);
        self.version = version;
        let first = dirty.start / VIEWPORT_BAND_HEIGHT;
        let limit = dirty.end.div_ceil(VIEWPORT_BAND_HEIGHT);
        Arc::make_mut(&mut self.band_versions)[first as usize..limit as usize].fill(version);
        slot.versions = Some(self.band_versions.clone());
        self.last_frame = Some(frame.clone());
        self.layer = Some(layer);
        if let Some(time) = started {
            tracing::info!(target:"moli_cpu_profile", stage="viewport_composite",
                document=?frame.document, revision=frame.viewport_revision, sequence=frame.sequence,
                reused, dirty_rows=dirty.len(), composite_us=time.elapsed().as_micros() as u64);
        }
        Ok(Some(ViewportPixels {
            bytes: slot.bytes.clone(),
            band_versions: self.band_versions.clone(),
        }))
    }

    fn paint(
        &mut self,
        frame: &RendererViewportFrame,
        cache: &mut RasterCache,
    ) -> Result<Option<ViewportPixels>> {
        if let Some(pixels) = self.composite(frame)? {
            return Ok(Some(pixels));
        }
        self.raster(frame, cache)
    }

    fn raster(
        &mut self,
        frame: &RendererViewportFrame,
        cache: &mut RasterCache,
    ) -> Result<Option<ViewportPixels>> {
        let Some(snapshot) = &frame.snapshot else {
            self.last_frame = None;
            return Ok(None);
        };
        let previous = self
            .last_frame
            .as_ref()
            .filter(|last| {
                last.document == frame.document && last.viewport_revision == frame.viewport_revision
            })
            .and_then(|last| last.snapshot.as_deref());
        let damage = previous.map_or(0..self.layout.height, |previous| {
            raster_damage_rows(previous, snapshot, self.layout)
        });
        // A reader may still pin the latest slot. With no damage we can
        // publish those immutable pixels again instead of repainting an older
        // writable slot. Keep advancing frame and snapshot identity.
        if damage.is_empty()
            && let Some(slot) = self.storage.iter().find(|slot| {
                slot.versions
                    .as_ref()
                    .is_some_and(|v| Arc::ptr_eq(v, &self.band_versions))
            })
        {
            self.last_frame = Some(frame.clone());
            return Ok(Some(ViewportPixels {
                bytes: Arc::clone(&slot.bytes),
                band_versions: Arc::clone(&self.band_versions),
            }));
        }
        let mut versions = Arc::clone(&self.band_versions);
        if !damage.is_empty() {
            self.version = self
                .version
                .checked_add(1)
                .context("viewport band version exhausted")?;
            let first = damage.start / VIEWPORT_BAND_HEIGHT;
            let limit = damage.end.div_ceil(VIEWPORT_BAND_HEIGHT);
            Arc::make_mut(&mut versions)[first as usize..limit as usize].fill(self.version);
        }
        for slot in &mut self.storage {
            if let Some(bytes) = Arc::get_mut(&mut slot.bytes) {
                bytes.resize(self.layout.byte_len, 0);
                // A free slot may be older than the latest presented frame.
                // Track its actual pixels independently of the watch channel.
                let rows = rows_to_repaint(
                    slot.versions.take().as_deref(),
                    &versions,
                    self.layout.height,
                );
                let layout =
                    cache.raster_rows_into(snapshot, bytes, RasterPixelFormat::Bgra8, rows)?;
                anyhow::ensure!(
                    layout == self.layout,
                    "snapshot and viewport buffer sizes differ"
                );
                slot.versions = Some(versions.clone());
                self.last_frame = Some(frame.clone());
                self.band_versions = versions.clone();
                return Ok(Some(ViewportPixels {
                    bytes: slot.bytes.clone(),
                    band_versions: versions,
                }));
            }
        }
        anyhow::bail!("no writable viewport buffer")
    }
}

fn rows_to_repaint(previous: Option<&[u64]>, next: &[u64], height: u32) -> Range<u32> {
    let Some(previous) = previous else {
        return 0..height;
    };
    let mut changed = previous
        .iter()
        .zip(next)
        .enumerate()
        .filter_map(|(index, (a, b))| (a != b).then_some(index as u32));
    let Some(first) = changed.next() else {
        return 0..0;
    };
    let last = changed.next_back().unwrap_or(first);
    first * VIEWPORT_BAND_HEIGHT..((last + 1) * VIEWPORT_BAND_HEIGHT).min(height)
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
    let compositor = RendererRasterStream::compositor();
    loop {
        let needs_pixels = {
            let current = snapshots.borrow_and_update();
            let frame = current.as_ref();
            if frame.is_some_and(|frame| frame.snapshot.is_some()) {
                true
            } else {
                buffers.layer = None;
                buffers.last_frame = None;
                output.publish(
                    binding,
                    frame.map(|frame| ReadyFrame::new(frame, buffers.layout, None)),
                );
                false
            }
        };
        // At most one job owns the three slots. A cache miss hands the
        // subscription back without waiting for another watch notification.
        let needs_raster = if needs_pixels && buffers.layer.is_some() {
            let output = Arc::clone(&output);
            let job = async {
                compositor
                    .submit(move |_| {
                        let retry =
                            try_composite_latest(&mut snapshots, &mut buffers, &output, binding);
                        (snapshots, buffers, retry)
                    })?
                    .await
                    .context("viewport composition job was cancelled")
            }
            .await;
            let retry;
            match job {
                Ok(latest) => (snapshots, buffers, retry) = latest,
                Err(error) => {
                    tracing::warn!(%error);
                    return;
                }
            }
            retry
        } else {
            needs_pixels
        };
        if needs_raster {
            let output = Arc::clone(&output);
            let job = async {
                raster
                    .submit(move |cache| {
                        // The producer keeps replacing its watch value while
                        // another output has the worker. Sample at execution.
                        if output.state.lock().binding == binding {
                            let frame = snapshots.borrow_and_update().clone();
                            if let Some(frame) = frame {
                                match buffers.paint(&frame, cache) {
                                    Ok(pixels) => {
                                        let current = snapshots.borrow();
                                        if current.as_ref().is_some_and(|current| {
                                            current.document == frame.document
                                                && current.viewport_revision
                                                    == frame.viewport_revision
                                                && current.snapshot.is_some()
                                                    == frame.snapshot.is_some()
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
                                buffers.layer = None;
                                buffers.last_frame = None;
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

// Sample at execution. If the cache proof fails, only the normal raster
// queue may capture a new foreground or replay the page display list.
fn try_composite_latest(
    snapshots: &mut watch::Receiver<Option<RendererViewportFrame>>,
    buffers: &mut ViewportBuffers,
    output: &ViewportOutput,
    binding: u64,
) -> bool {
    if output.state.lock().binding != binding {
        return false;
    }
    let Some(frame) = snapshots.borrow_and_update().clone() else {
        buffers.layer = None;
        buffers.last_frame = None;
        output.publish(binding, None);
        return false;
    };
    debug_assert!(buffers.layer.is_some());
    match buffers.composite(&frame) {
        Ok(None) if frame.snapshot.is_some() => return true,
        Ok(pixels) => {
            if pixels.is_none() {
                buffers.last_frame = None;
            }
            // Present completed work within this document even if the next
            // tick already arrived. Requiring sequence equality here can
            // starve presentation during a continuous animation.
            let current = snapshots.borrow();
            if current.as_ref().is_some_and(|current| {
                current.document == frame.document
                    && current.viewport_revision == frame.viewport_revision
                    && current.snapshot.is_some() == frame.snapshot.is_some()
            }) {
                output.publish(
                    binding,
                    Some(ReadyFrame::new(&frame, buffers.layout, pixels)),
                );
            }
        }
        Err(error) => {
            tracing::warn!(%error, "could not compose viewport buffer");
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn opacity_layer_reuses_pixels_until_content_or_revision_changes() -> Result<()> {
        use crate::runtime::{Browser, BrowserConfig};
        use moli_paint::raster_snapshot_into;

        let browser = Browser::new(
            BrowserConfig::default().with_layout_policy(crate::LayoutPolicy::Realtime),
        )?;
        let html = "<!doctype html><style>body{margin:0;background:tan}div{width:54px;height:80px;background:teal;opacity:0.5}</style><div id=a>Hello</div>";
        let escaped: String = url::form_urlencoded::byte_serialize(html.as_bytes()).collect();
        let mut page = browser
            .fetch(&format!("data:text/html,{}", escaped.replace('+', "%20")))
            .await?;
        let surface = ViewportSurface {
            inner_width: 96,
            inner_height: 600,
            device_pixel_ratio: 1.,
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
        let output = ViewportOutput::default();
        let binding = output.bind(None);
        let (tx, mut rx) = watch::channel(None);
        for (script, promoted) in [
            ("", false),
            ("a.style.opacity='0.7'", true),
            ("a.style.opacity='0.25'", true),
            ("a.style.opacity='0.1'", true),
            ("a.style.background='red'", false),
            ("a.style.opacity='0.78'", true),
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
            let snapshot = frame.snapshot.as_ref().unwrap();
            let cached = buffers.layer.is_some();
            let revision = output.visual_revision();
            tx.send_replace(Some(frame.clone()));
            let retry = cached && try_composite_latest(&mut rx, &mut buffers, &output, binding);
            assert_eq!(retry, script == "a.style.background='red'");
            if !cached || retry {
                // The property-only queue cannot replay the new content.
                // It leaves the displayed frame intact and retries now.
                assert_eq!(output.visual_revision(), revision);
                let pixels = buffers.paint(&frame, &mut cache)?;
                output.publish(
                    binding,
                    Some(ReadyFrame::new(&frame, buffers.layout, pixels)),
                );
            }
            let published = output.state.lock().frame.clone().unwrap();
            assert_eq!(published.sequence, sequence);
            let pixels = published.pixels.unwrap();
            assert_eq!(
                buffers.layer.is_some(),
                promoted,
                "{script} {:?}",
                snapshot.fragments
            );
            let mut expected = vec![0; layout.byte_len];
            raster_snapshot_into(snapshot, &mut expected, RasterPixelFormat::Bgra8)?;
            assert!(*pixels.bytes == expected, "{script}");
            if script == "a.style.opacity='0.25'" {
                assert_eq!(&*pixels.band_versions, &[3, 2, 2]);
            }
            pinned.push(pixels);
            if pinned.len() > 2 {
                pinned.remove(0);
            }
        }
        let mut changed = buffers.last_frame.clone().unwrap();
        output.unbind(binding);
        tx.send_replace(Some(changed.clone()));
        assert!(!try_composite_latest(
            &mut rx,
            &mut buffers,
            &output,
            binding
        ));
        assert!(output.read(|f| f.sequence).is_none());
        changed.viewport_revision += 1;
        buffers.paint(&changed, &mut cache)?;
        assert!(buffers.layer.is_none());
        Ok(())
    }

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
        Ok(())
    }

    #[test]
    fn viewport_damage_checks_all_versions_of_a_stale_slot() {
        let height = 700;
        assert_eq!(rows_to_repaint(None, &[1, 2, 3], height), 0..700);
        assert_eq!(rows_to_repaint(Some(&[1, 2, 3]), &[1, 2, 3], height), 0..0);
        assert_eq!(
            rows_to_repaint(Some(&[1, 2, 3]), &[1, 5, 6], height),
            256..700
        );
        assert_eq!(
            rows_to_repaint(Some(&[1, 2, 3]), &[5, 2, 6], height),
            0..700
        );
    }
}
