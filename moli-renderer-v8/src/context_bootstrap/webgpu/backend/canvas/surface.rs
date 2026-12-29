//! The producer can live in another isolate. Only immutable frames and
//! one-shot notifications cross to the placeholder's owning Window.
use super::*;
use crate::document_runtime::DomHandle;
use moli_image::RgbaImage;
use parking_lot::Mutex;
use std::sync::Weak;

/// Also shared with the HTML placeholder when control is transferred to a
/// Worker. The frame carries no page, DOM or V8 references.
#[derive(Clone, Default)]
pub(crate) struct Surface(Arc<Mutex<Presentation>>);

impl std::fmt::Debug for Surface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Canvas surface")
    }
}

#[derive(Default)]
struct Presentation {
    generation: u64,
    frame: Option<Frame>,
    placeholder: Option<Placeholder>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

struct Placeholder {
    handle: DomHandle,
    ready: Option<Pending>,
    displayed: Option<Frame>,
}

impl Drop for Placeholder {
    fn drop(&mut self) {
        if let Some(ready) = self.ready.take() {
            ready.send(Reply::Done);
        }
    }
}

#[derive(Clone)]
enum Frame {
    Gpu(Arc<GpuFrame>),
    Bitmap {
        size: (u32, u32),
        image: Option<Arc<RgbaImage>>,
        clean: bool,
    },
}

impl Frame {
    fn size(&self) -> (u32, u32) {
        match self {
            Self::Gpu(frame) => (frame.target.width, frame.target.height),
            Self::Bitmap { size, .. } => *size,
        }
    }

    fn image(self) -> Option<Arc<RgbaImage>> {
        match self {
            Self::Gpu(frame) => frame.image(),
            Self::Bitmap { image, .. } => image,
        }
    }
}

struct GpuFrame {
    target: Target,
    pixels: Mutex<Pixels>,
}

enum Pixels {
    Clear,
    Dirty,
    Pending(moli_webgpu::Readback),
    Complete(Option<Arc<RgbaImage>>),
}

impl GpuFrame {
    fn start(&self) {
        let t = &self.target;
        let mut pixels = self.pixels.lock();
        if matches!(*pixels, Pixels::Dirty)
            && let Key::Texture(tex) = t.texture.key
        {
            *pixels = t
                .dev
                .client
                .read_texture(
                    t.dev.id,
                    t.dev.queue,
                    tex,
                    t.width,
                    t.height,
                    t.bgra,
                    t.opaque,
                )
                .map_or(Pixels::Complete(None), Pixels::Pending);
        }
    }

    fn image(&self) -> Option<Arc<RgbaImage>> {
        self.start();
        let mut pixels = self.pixels.lock();
        if let Pixels::Complete(image) = &*pixels {
            return image.clone();
        }
        let rgba = match std::mem::replace(&mut *pixels, Pixels::Complete(None)) {
            Pixels::Pending(rx) => rx.wait()?,
            Pixels::Clear => {
                let mut bytes =
                    vec![0; moli_canvas::byte_len(self.target.width, self.target.height)?];
                if self.target.opaque {
                    for pixel in bytes.as_chunks_mut::<4>().0 {
                        pixel[3] = 255;
                    }
                }
                bytes
            }
            _ => return None,
        };
        let image = Arc::new(RgbaImage::try_new(self.target.width, self.target.height, rgba).ok()?);
        *pixels = Pixels::Complete(Some(image.clone()));
        Some(image)
    }
}

impl Presentation {
    fn notify(&mut self) {
        if let Some(placeholder) = &mut self.placeholder {
            // A single outstanding delivery consumes the most recent frame.
            if let Some(ready) = placeholder.ready.take() {
                ready.send(Reply::Placeholder(placeholder.handle));
            }
        } else if let Some(wake) = &self.wake {
            wake();
        }
    }
}

impl Surface {
    pub(crate) fn for_placeholder(scope: &mut Scope<'_, '_>, handle: DomHandle) -> Option<Self> {
        let (_, ready) = Pending::register(scope, None, true)?;
        Some(Self(Arc::new(Mutex::new(Presentation {
            placeholder: Some(Placeholder {
                handle,
                ready: Some(ready),
                displayed: None,
            }),
            ..Default::default()
        }))))
    }

    pub(crate) fn set_wake(&self, wake: impl Fn() + Send + Sync + 'static) {
        self.0.lock().wake = Some(Arc::new(wake));
    }

    pub(crate) fn image(&self) -> Option<Arc<RgbaImage>> {
        self.pixels(true)
    }

    pub(super) fn pixels(&self, displayed: bool) -> Option<Arc<RgbaImage>> {
        // Never block a producer while waiting for a GPU readback.
        let frame = {
            let p = self.0.lock();
            if displayed && let Some(ph) = &p.placeholder {
                ph.displayed.clone()
            } else {
                p.frame.clone()
            }
        };
        frame?.image()
    }

    pub(crate) fn is_placeholder(&self) -> bool {
        self.0.lock().placeholder.is_some()
    }

    pub(crate) fn origin_clean(&self) -> bool {
        !matches!(
            self.0
                .lock()
                .placeholder
                .as_ref()
                .and_then(|ph| ph.displayed.as_ref()),
            Some(Frame::Bitmap { clean: false, .. })
        )
    }

    // Runs exclusively on the receiving Window. A producer may already
    // have submitted a newer frame by the time this notification runs.
    pub(crate) fn display(&self, scope: &mut Scope<'_, '_>) -> Option<(u32, u32)> {
        let (_, ready) = Pending::register(scope, None, true)?;
        let mut p = self.0.lock();
        let latest = p.frame.clone();
        let Some(ph) = &mut p.placeholder else {
            ready.send(Reply::Done);
            return None;
        };
        ph.ready = Some(ready);
        ph.displayed = latest;
        if let Some(wake) = &p.wake {
            wake();
        }
        p.frame.as_ref().map(Frame::size)
    }

    pub(super) fn generation(&self) -> u64 {
        self.0.lock().generation
    }

    pub(super) fn clear(&self) {
        let mut p = self.0.lock();
        p.generation += 1;
        p.frame = None;
        if p.placeholder.is_none() {
            p.notify();
        }
    }

    pub(super) fn target(&self, texture: Arc<Lease>, size: t::Extent3d, c: &Config) -> Target {
        Target {
            surface: Arc::downgrade(&self.0),
            generation: self.generation(),
            texture,
            dev: c.device.clone(),
            width: size.width,
            height: size.height,
            bgra: c.format == "bgra8unorm",
            opaque: c.opaque,
        }
    }

    pub(super) fn present(&self, generation: u64) -> bool {
        let frame = {
            let mut s = self.0.lock();
            if generation != s.generation {
                return false;
            }
            s.generation += 1;
            if s.placeholder.is_some() {
                s.notify();
            }
            s.frame.clone()
        };
        if let Some(Frame::Gpu(frame)) = frame
            && frame.target.generation == generation
        {
            frame.start();
        }
        true
    }
}

#[derive(Clone)]
pub(in crate::context_bootstrap::webgpu) struct Target {
    surface: Weak<Mutex<Presentation>>,
    generation: u64,
    texture: Arc<Lease>,
    dev: Arc<Device>,
    width: u32,
    height: u32,
    bgra: bool,
    opaque: bool,
}

impl Target {
    pub(in crate::context_bootstrap::webgpu) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.texture, &other.texture)
    }
    pub(in crate::context_bootstrap::webgpu) fn publish(&self) {
        self.install(Pixels::Dirty);
    }
    // Acquiring the drawing buffer replaces the previous frame, even when
    // script never submits work. Materialize the clear color only on demand.
    pub(in crate::context_bootstrap::webgpu) fn acquire(&self) {
        self.install(Pixels::Clear);
    }
    fn install(&self, pixels: Pixels) {
        let Some(p) = self.surface.upgrade() else {
            return;
        };
        let mut p = p.lock();
        if self.generation != p.generation {
            return;
        }
        p.frame = Some(Frame::Gpu(Arc::new(GpuFrame {
            target: self.clone(),
            pixels: Mutex::new(pixels),
        })));
        if p.placeholder.is_none() {
            p.notify();
        }
    }
}

const BITMAP_QUEUED: &str = "moli.canvas.bitmapQueued";

// Snapshot an OffscreenCanvas at most once per owner turn. Keep the mutable
// V8 backing store on the producer thread, even for same-page transfers.
pub(crate) fn queue_bitmap<'s>(scope: &mut Scope<'s, '_>, canvas: Obj<'s>) {
    if !crate::web_api_interfaces::OffscreenCanvas::is_instance(scope, canvas)
        || surface(scope, canvas).is_none()
        || !crate::context_bootstrap::canvas::canvas_like_has_context(scope, canvas)
        || get_private_value(scope, canvas, BITMAP_QUEUED).is_some()
    {
        return;
    }
    if let Some((_, task)) = Pending::create(scope, Some(canvas)) {
        attr(
            scope,
            canvas,
            BITMAP_QUEUED,
            v8::Boolean::new(scope, true).into(),
        );
        task.send(Reply::Bitmap);
    }
}

pub(in crate::context_bootstrap::webgpu) fn present_bitmap<'s>(
    scope: &mut Scope<'s, '_>,
    canvas: Obj<'s>,
) -> Option<()> {
    use crate::context_bootstrap::canvas::{canvas_like_origin_clean, present_offscreen_bitmap};
    attr(scope, canvas, BITMAP_QUEUED, v8::undefined(scope).into());
    let surface = surface(scope, canvas)?;
    let size = canvas_like_dimensions(scope, canvas)?;
    let clean = canvas_like_origin_clean(scope, canvas);
    let image = present_offscreen_bitmap(scope, canvas)
        .and_then(|bytes| RgbaImage::try_new(size.0, size.1, bytes).ok())
        .map(Arc::new);
    let mut p = surface.0.lock();
    p.frame = Some(Frame::Bitmap { size, image, clean });
    p.notify();
    Some(())
}
