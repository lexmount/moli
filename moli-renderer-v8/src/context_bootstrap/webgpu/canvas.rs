use super::super::canvas::{CanvasPixels, canvas_like_dimensions};
use super::*;
use moli_image::RgbaImage;
use parking_lot::Mutex;
use std::sync::Weak;
use webidl::WebIdlDictionarySerialize;

const CONTEXT: &str = "moli.webgpu.context";
const CURRENT: &str = "moli.webgpu.current";
const CONFIG: &str = "moli.webgpu.configuration";
pub(crate) const DETACHED: &str = "moli.webgpu.detached";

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
    frame: Option<Arc<Frame>>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

struct Frame {
    target: Target,
    pixels: Mutex<Pixels>,
}

enum Pixels {
    Clear,
    Dirty,
    Pending(moli_webgpu::Readback),
    Complete(Option<Arc<RgbaImage>>),
}

impl Frame {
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

impl Surface {
    pub(crate) fn set_wake(&self, wake: impl Fn() + Send + Sync + 'static) {
        self.0.lock().wake = Some(Arc::new(wake));
    }
    pub(crate) fn image(&self) -> Option<Arc<RgbaImage>> {
        let frame = self.0.lock().frame.clone()?;
        frame.image()
    }
    fn clear(&self) {
        let mut p = self.0.lock();
        p.generation += 1;
        p.frame = None;
        if let Some(wake) = &p.wake {
            wake();
        }
    }
}

#[derive(Clone)]
pub(super) struct Target {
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
    pub(super) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.texture, &other.texture)
    }
    pub(super) fn publish(&self) {
        self.install(Pixels::Dirty);
    }
    // Acquiring the drawing buffer replaces the previous frame, even when
    // script never submits work. Materialize the clear color only on demand.
    pub(super) fn acquire(&self) {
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
        p.frame = Some(Arc::new(Frame {
            target: self.clone(),
            pixels: Mutex::new(pixels),
        }));
        if let Some(wake) = &p.wake {
            wake();
        }
    }
}

pub(super) struct Context {
    surface: Surface,
    config: RefCell<Option<Config>>,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "GPUCanvasToneMapping", snapshot)]
struct ToneMapping {
    #[webidl(default = "standard".to_owned())]
    mode: String,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "GPUCanvasConfiguration", snapshot)]
struct Configuration<'s> {
    #[webidl(default = "opaque".to_owned())]
    alpha_mode: String,
    #[webidl(default = "srgb".to_owned())]
    color_space: String,
    #[webidl(required)]
    device: v8::Local<'s, v8::Object>,
    #[webidl(required)]
    format: String,
    #[webidl(dictionary)]
    tone_mapping: ToneMapping,
    #[webidl(converter="enforce_range_unsigned_long",default=t::TextureUsages::RENDER_ATTACHMENT.bits())]
    usage: u32,
    #[webidl(sequence,default=Vec::new())]
    view_formats: Vec<String>,
}

#[derive(Clone)]
struct Config {
    device: Arc<Device>,
    format: String,
    usage: t::TextureUsages,
    opaque: bool,
    views: Vec<t::TextureFormat>,
}

impl Context {
    pub(super) fn target(&self, texture: Arc<Lease>, size: t::Extent3d) -> Option<Target> {
        let c = self.config.borrow();
        let c = c.as_ref()?;
        Some(Target {
            surface: Arc::downgrade(&self.surface.0),
            generation: self.surface.0.lock().generation,
            texture,
            dev: c.device.clone(),
            width: size.width,
            height: size.height,
            bgra: c.format == "bgra8unorm",
            opaque: c.opaque,
        })
    }
}

pub(crate) fn build<'s>(scope: &mut Scope<'s, '_>, canvas: Obj<'s>) -> Option<Obj<'s>> {
    let ctx = new(scope, "GPUCanvasContext")?;
    let surface = surface(scope, canvas).unwrap_or_default();
    if let Some((host, handle)) = super::super::canvas::html_canvas_identity(scope, canvas) {
        // The native canvas bridge verified both the host and the node.
        unsafe { &mut *host }.register_gpu_canvas(handle, surface.clone());
    }
    bind(
        scope,
        ctx,
        Object {
            lease: None,
            device: None,
            state: State::Canvas(Context {
                surface,
                config: RefCell::new(None),
            }),
        },
    );
    attr(scope, ctx, "canvas", canvas.into());
    attr(scope, canvas, CONTEXT, ctx.into());
    attr(
        scope,
        canvas,
        moli_webapi::canvas_context_values::CANVAS_BACKING_STORE_SLOT,
        v8::undefined(scope).into(),
    );
    Some(ctx)
}

pub(crate) fn surface<'s>(scope: &mut Scope<'s, '_>, canvas: Obj<'s>) -> Option<Surface> {
    if let Some(ctx) = get_private_object(scope, canvas, CONTEXT)
        && let Some(obj) = lookup(scope, ctx)
        && let State::Canvas(c) = &obj.state
    {
        return Some(c.surface.clone());
    }
    if let Some(obj) = lookup(scope, canvas)
        && let State::Placeholder(surface) = &obj.state
    {
        return Some(surface.clone());
    }
    None
}

pub(crate) fn attach_placeholder<'s>(scope: &mut Scope<'s, '_>, canvas: Obj<'s>, surface: Surface) {
    bind(
        scope,
        canvas,
        Object {
            lease: None,
            device: None,
            state: State::Placeholder(surface),
        },
    );
}

pub(crate) fn pixels<'s>(scope: &mut Scope<'s, '_>, canvas: Obj<'s>) -> Option<CanvasPixels> {
    let s = surface(scope, canvas)?;
    if let Some(image) = s.image() {
        return Some(CanvasPixels::from_owned(
            image.width,
            image.height,
            image.rgba.clone(),
        ));
    }
    let (w, h) = canvas_like_dimensions(scope, canvas)?;
    let len = moli_canvas::byte_len(w, h)?;
    Some(CanvasPixels::from_owned(w, h, vec![0; len]))
}

pub(crate) fn active<'s>(scope: &mut Scope<'s, '_>, canvas: Obj<'s>) -> bool {
    get_private_object(scope, canvas, CONTEXT).is_some()
}

pub(crate) fn reset<'s>(scope: &mut Scope<'s, '_>, canvas: Obj<'s>) -> bool {
    let Some(ctx) = get_private_object(scope, canvas, CONTEXT) else {
        return false;
    };
    if let Some(surface) = surface(scope, canvas) {
        surface.clear();
    }
    expire_texture(scope, ctx);
    true
}

pub(super) fn present<'s>(scope: &mut Scope<'s, '_>, ctx: Obj<'s>, generation: u64) {
    let Some(obj) = lookup(scope, ctx) else {
        return;
    };
    let State::Canvas(c) = &obj.state else {
        return;
    };
    let frame = {
        let mut s = c.surface.0.lock();
        if generation != s.generation {
            return;
        }
        s.generation += 1;
        s.frame.clone()
    };
    if let Some(frame) = frame
        && frame.target.generation == generation
    {
        frame.start();
    }
    expire_texture(scope, ctx);
}

// Enqueue destruction after any readback. A script retaining an old view may
// still use it to encode commands, but it no longer has a live drawing buffer.
fn expire_texture<'s>(scope: &mut Scope<'s, '_>, ctx: Obj<'s>) {
    if let Some(texture) = get_private_object(scope, ctx, CURRENT)
        && let Some(obj) = lookup(scope, texture)
        && let Some(lease) = &obj.lease
        && let Key::Texture(id) = lease.key
    {
        lease.client.send(move |gpu| gpu.texture_destroy(id));
    }
    attr(scope, ctx, CURRENT, v8::undefined(scope).into());
}

pub(super) fn call<'s>(
    scope: &mut Scope<'s, '_>,
    method: &str,
    args: &Args<'s>,
) -> Option<Val<'s>> {
    let ctx = args.this();
    let obj = lookup(scope, ctx)?;
    let State::Canvas(c) = &obj.state else {
        return None;
    };
    let canvas = get_private_object(scope, ctx, "canvas")?;
    match method {
        "configure" => {
            let desc = convert::<webidl::Dictionary<Configuration>>(scope, args.get(0))?.0;
            let Some(d) =
                lookup(scope, desc.device).filter(|obj| matches!(obj.key(), Some(Key::Device(_))))
            else {
                return invalid(scope, "Expected a GPUDevice");
            };
            if !matches!(desc.format.as_str(), "rgba8unorm" | "bgra8unorm") {
                return invalid(scope, "Unsupported GPU canvas format");
            }
            if !matches!(desc.alpha_mode.as_str(), "opaque" | "premultiplied") {
                return invalid(scope, "Invalid alpha mode");
            }
            if !matches!(desc.color_space.as_str(), "srgb" | "display-p3") {
                return invalid(scope, "Invalid canvas color space");
            }
            if !matches!(desc.tone_mapping.mode.as_str(), "standard" | "extended") {
                return invalid(scope, "Invalid canvas tone mapping mode");
            }
            let views = desc
                .view_formats
                .iter()
                .map(|name| choice(scope, name))
                .collect::<Option<Vec<_>>>()?;
            let device = d.device()?.clone();
            let usage = t::TextureUsages::from_bits_truncate(desc.usage & 31);
            if usage.is_empty() || usage.bits() != desc.usage {
                device
                    .validation_error("GPUCanvasContext.configure", "Invalid canvas texture usage");
            }
            desc.to_snapshot(scope)?.store_private(scope, ctx, CONFIG)?;
            reset(scope, canvas);
            c.config.replace(Some(Config {
                device,
                format: desc.format,
                opaque: desc.alpha_mode == "opaque",
                usage,
                views,
            }));
            return_void(scope)
        }
        "unconfigure" => {
            reset(scope, canvas);
            attr(scope, ctx, CONFIG, v8::undefined(scope).into());
            c.config.take();
            return_void(scope)
        }
        "getConfiguration" => {
            let Some(config) =
                webidl::DictionarySnapshot::<Configuration>::from_private_slot(scope, ctx, CONFIG)
            else {
                return Some(v8::null(scope).into());
            };
            config
                .to_js_snapshot(scope, webidl::SnapshotPrototype::Ordinary)
                .map(Into::into)
        }
        _ => {
            let Some(config) = c.config.borrow().clone() else {
                moli_webapi::dom_exception::throw_dom_exception_value(
                    scope,
                    "The WebGPU canvas is not configured",
                    "InvalidStateError",
                );
                return None;
            };
            if let Some(current) = get_private_value(scope, ctx, CURRENT) {
                return Some(current);
            }
            let (width, height) = canvas_like_dimensions(scope, canvas)?;
            let descriptor = rt::TextureDescriptor {
                label: None,
                size: t::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                dimension: t::TextureDimension::D2,
                format: choice(scope, &config.format)?,
                usage: config.usage,
                mip_level_count: 1,
                sample_count: 1,
                view_formats: config.views,
                texture_binding_view_dimension: None,
            };
            let texture =
                texture::allocate(scope, &config.device, descriptor, &config.format, Some(c))?;
            attr(scope, ctx, CURRENT, texture.into());
            let generation = c.surface.0.lock().generation;
            let (_, reply) = Pending::create(scope, Some(ctx))?;
            reply.send(Reply::Present(generation));
            Some(texture.into())
        }
    }
}

pub(crate) fn is_placeholder<'s>(scope: &mut Scope<'s, '_>, canvas: Obj<'s>) -> bool {
    crate::web_api_interfaces::HTMLCanvasElement::is_instance(scope, canvas)
        && lookup(scope, canvas).is_some_and(|obj| matches!(obj.state, State::Placeholder(_)))
}

/// Context-free OffscreenCanvas transfers carry dimensions and optional
/// presentation endpoint. The receiving isolate creates its own wrapper.
#[derive(Clone, Debug)]
pub(crate) struct Transfer {
    width: u32,
    height: u32,
    surface: Option<Surface>,
}

impl Transfer {
    pub(crate) fn take<'s>(scope: &mut Scope<'s, '_>, canvas: Obj<'s>) -> Option<Self> {
        use super::super::canvas::{
            OFFSCREEN_CANVAS_HEIGHT_SLOT, OFFSCREEN_CANVAS_WIDTH_SLOT, canvas_like_has_context,
        };
        if get_private_value(scope, canvas, DETACHED).is_some() {
            moli_webapi::dom_exception::throw_dom_exception_value(
                scope,
                "OffscreenCanvas was already transferred",
                "DataCloneError",
            );
            return None;
        }
        if canvas_like_has_context(scope, canvas) {
            moli_webapi::dom_exception::throw_dom_exception_value(
                scope,
                "OffscreenCanvas has a rendering context",
                "InvalidStateError",
            );
            return None;
        }
        let (width, height) = canvas_like_dimensions(scope, canvas)?;
        let surface = surface(scope, canvas);
        attr(
            scope,
            canvas,
            DETACHED,
            v8::Boolean::new(scope, true).into(),
        );
        for slot in [OFFSCREEN_CANVAS_HEIGHT_SLOT, OFFSCREEN_CANVAS_WIDTH_SLOT] {
            attr_num(scope, canvas, slot, 0.);
        }
        Some(Self {
            width,
            height,
            surface,
        })
    }
    pub(crate) fn receive<'s>(&self, scope: &mut Scope<'s, '_>) -> Option<Obj<'s>> {
        let canvas =
            super::super::canvas::build_offscreen_canvas_object(scope, self.width, self.height)?;
        if let Some(surface) = &self.surface {
            attach_placeholder(scope, canvas, surface.clone());
        }
        Some(canvas)
    }
}
