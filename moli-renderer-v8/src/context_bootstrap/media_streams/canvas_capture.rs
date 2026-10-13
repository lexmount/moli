use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::LazyLock, time::Instant};

use base64::Engine as _;

use super::*;
use crate::context_bootstrap::canvas::{
    CanvasPixels, canvas_like_dimensions, canvas_like_origin_clean,
};
use crate::native_bridge::node_relevant_context;

const CANVAS: &str = "__moliMediaCaptureCanvas";
const CANVAS_ID: &str = "__moliMediaCaptureCanvasId";
const TRACK_ID: &str = "__moliMediaCaptureTrackId";
const FRAME_RATE: &str = "__moliMediaCaptureFrameRate";
const REQUESTED: &str = "__moliMediaCaptureRequested";
const NEXT_FRAME: &str = "__moliMediaCaptureNextFrame";
const FRAME: &str = "__moliMediaCaptureFrame";

type Observers = Rc<RefCell<CanvasObservers>>;

struct Observer {
    id: u64,
    track: v8::Weak<v8::Object>,
    waiters: RefCell<Vec<v8::Weak<v8::PromiseResolver>>>,
}

#[derive(Default)]
struct CanvasObservers {
    next_id: u64,
    tracks: HashMap<u64, Vec<Rc<Observer>>>,
}

impl CanvasObservers {
    fn allocate_id(&mut self) -> u64 {
        self.next_id = self
            .next_id
            .checked_add(1)
            .expect("canvas capture identity");
        self.next_id
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTMLCanvasElement.captureStream")]
struct CaptureArgs {
    #[webidl(converter = "double", default = 60.0)]
    frame_rate: f64,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CanvasCaptureMediaStreamTrack, enumerable)]
pub(super) struct CanvasTrackPrototype {
    #[webapi(accessor_property, getter = canvas_getter)]
    canvas: (),
    #[webapi(method, length = 0, callback = request_frame)]
    request_frame: (),
}

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct CaptureSettings {
    aspect_ratio: f64,
    device_id: String,
    frame_rate: f64,
    height: u32,
    resize_mode: &'static str,
    width: u32,
}

pub(in crate::context_bootstrap) fn capture_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CaptureArgs>(scope, &args) else {
        return;
    };
    if parsed.frame_rate < 0.0 {
        webidl::throw_dom_exception(
            scope,
            "NotSupportedError",
            "The frame rate must be nonnegative.",
        );
        return;
    }
    let canvas = args.this();
    if !canvas_like_origin_clean(scope, canvas) {
        webidl::throw_dom_exception(scope, "SecurityError", "Canvas is not origin-clean.");
        return;
    }
    let context =
        node_relevant_context(scope, canvas).unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    let source = v8::Object::new(scope);
    let mut identity = [0; 64];
    if let Err(error) = moli_crypto::fill_secure_random(&mut identity) {
        super::super::throw_error_exception(
            scope,
            &format!("Canvas capture identity failed: {error}"),
        );
        return;
    }
    let label = base64::engine::general_purpose::STANDARD.encode(identity);
    let Some(label) = crate::util::v8_string(scope, &label) else {
        return;
    };
    let kind = v8str(scope, "video");
    let rate = v8::Number::new(scope, parsed.frame_rate);
    let muted = v8::Boolean::new(scope, false);
    let requested = v8::Boolean::new(scope, true);
    let ready_state = v8str(scope, "live");
    set_private_value(scope, source, CANVAS, canvas.into());
    set_private_value(scope, source, KIND, kind.into());
    set_private_value(scope, source, LABEL, label.into());
    set_private_value(scope, source, FRAME_RATE, rate.into());
    set_private_value(scope, source, MUTED, muted.into());
    set_private_value(scope, source, REQUESTED, requested.into());
    let Some(track) = new_track(scope, source, true, ready_state.into()) else {
        return;
    };
    if let Some(stream) = new_stream(scope, vec![track]) {
        rv.set(stream.into());
    }
}

pub(super) fn canvas<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private_object(scope, source, CANVAS)
}

fn canvas_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let source = track_source(scope, args.this());
    rv.set(canvas(scope, source).expect("canvas capture source").into());
}

fn request_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if track_live(scope, args.this()) {
        let source = track_source(scope, args.this());
        set_private_value(
            scope,
            source,
            REQUESTED,
            v8::Boolean::new(scope, true).into(),
        );
    }
}

pub(super) fn get_settings<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let source = track_source(scope, args.this());
    let Some((width, height)) =
        canvas(scope, source).and_then(|canvas| canvas_like_dimensions(scope, canvas))
    else {
        rv.set(v8::Object::new(scope).into());
        return;
    };
    let aspect_ratio = if height == 0 {
        0.0
    } else {
        f64::from(width) / f64::from(height)
    };
    let device_id = get_private_value(scope, source, LABEL)
        .expect("canvas capture label")
        .to_rust_string_lossy(scope);
    if let Ok(settings) = CaptureSettings::new(
        aspect_ratio,
        device_id,
        rate(scope, source),
        height,
        "none",
        width,
    )
    .bind(scope)
    {
        rv.set(settings.into());
    }
}

fn canvas_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> Option<u64> {
    observer_id(scope, canvas, CANVAS_ID)
}

fn observer_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    slot: &str,
) -> Option<u64> {
    get_private_value(scope, target, slot)?
        .try_cast::<v8::BigInt>()
        .ok()
        .map(|id| id.u64_value().0)
}

pub(super) fn register<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    track: v8::Local<'s, v8::Object>,
) {
    let registry = if let Some(registry) = scope.get_slot::<Observers>() {
        registry.clone()
    } else {
        let registry = Observers::default();
        scope.set_slot(registry.clone());
        registry
    };
    let canvas_id = canvas_id(scope, canvas).unwrap_or_else(|| {
        let id = registry.borrow_mut().allocate_id();
        set_private_value(
            scope,
            canvas,
            CANVAS_ID,
            v8::BigInt::new_from_u64(scope, id).into(),
        );
        id
    });
    let track_id = registry.borrow_mut().allocate_id();
    let weak_registry = Rc::downgrade(&registry);
    let weak_track = v8::Weak::with_finalizer(
        scope,
        track,
        Box::new(move |_| {
            if let Some(registry) = weak_registry.upgrade() {
                let mut registry = registry.borrow_mut();
                if let Some(tracks) = registry.tracks.get_mut(&canvas_id) {
                    tracks.retain(|observer| observer.id != track_id);
                    if tracks.is_empty() {
                        registry.tracks.remove(&canvas_id);
                    }
                }
            }
        }),
    );
    registry
        .borrow_mut()
        .tracks
        .entry(canvas_id)
        .or_default()
        .push(Rc::new(Observer {
            id: track_id,
            track: weak_track,
            waiters: RefCell::default(),
        }));
    set_private_value(
        scope,
        track,
        TRACK_ID,
        v8::BigInt::new_from_u64(scope, track_id).into(),
    );
}

fn observer_for<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: v8::Local<'s, v8::Object>,
) -> Option<Rc<Observer>> {
    let track = target(scope, track);
    let id = observer_id(scope, track, TRACK_ID)?;
    let source = track_source(scope, track);
    let canvas = canvas(scope, source)?;
    let canvas_id = canvas_id(scope, canvas)?;
    let registry = scope.get_slot::<Observers>()?.borrow();
    registry
        .tracks
        .get(&canvas_id)?
        .iter()
        .find(|entry| entry.id == id)
        .cloned()
}

pub(super) fn wait_for_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: v8::Local<'s, v8::Object>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) -> bool {
    let Some(observer) = observer_for(scope, track) else {
        return false;
    };
    let waiter = v8::Weak::new(scope, resolver);
    let mut waiters = observer.waiters.borrow_mut();
    waiters.retain(|entry| !entry.is_empty());
    waiters.push(waiter);
    true
}

pub(super) fn cancel_waiting<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: v8::Local<'s, v8::Object>,
    message: &str,
) {
    if let Some(observer) = observer_for(scope, track) {
        reject_waiters(scope, &observer, "InvalidStateError", message);
    }
}

fn reject_waiters<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    observer: &Observer,
    name: &str,
    message: &str,
) {
    for waiter in observer.waiters.take() {
        if let Some(resolver) = waiter.to_local(scope) {
            image_capture::reject_frame(scope, resolver, name, message);
        }
    }
}

fn rate<'s>(scope: &mut v8::PinScope<'s, '_>, source: v8::Local<'s, v8::Object>) -> f64 {
    get_private_value(scope, source, FRAME_RATE)
        .and_then(|value| value.number_value(scope))
        .expect("canvas capture frame rate")
}

fn now() -> f64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_secs_f64()
}

pub(super) struct Frame<'s> {
    pub(super) buffer: v8::Local<'s, v8::ArrayBuffer>,
    pub(super) width: u32,
    pub(super) height: u32,
}

impl<'s> Frame<'s> {
    fn from_pixels(scope: &mut v8::PinScope<'s, '_>, pixels: &CanvasPixels) -> Option<Self> {
        if pixels.width == 0 || pixels.height == 0 {
            return None;
        }
        let backing =
            v8::ArrayBuffer::new_backing_store_from_vec(pixels.pixels_copy()?).make_shared();
        Some(Self {
            buffer: v8::ArrayBuffer::with_backing_store(scope, &backing),
            width: pixels.width,
            height: pixels.height,
        })
    }

    pub(super) fn as_value(&self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
        let width = v8::Integer::new_from_unsigned(scope, self.width);
        let height = v8::Integer::new_from_unsigned(scope, self.height);
        v8::Array::new_with_elements(scope, &[self.buffer.into(), width.into(), height.into()])
            .into()
    }

    fn from_source(
        scope: &mut v8::PinScope<'s, '_>,
        source: v8::Local<'s, v8::Object>,
    ) -> Option<Self> {
        let value = get_private_value(scope, source, FRAME)?;
        Self::from_value(scope, value)
    }

    pub(super) fn from_value(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
    ) -> Option<Self> {
        let frame = value.try_cast::<v8::Array>().ok()?;
        Some(Self {
            buffer: frame
                .get_index(scope, 0)?
                .try_cast::<v8::ArrayBuffer>()
                .ok()?,
            width: frame.get_index(scope, 1)?.uint32_value(scope)?,
            height: frame.get_index(scope, 2)?.uint32_value(scope)?,
        })
    }
}

fn sample_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    frame: &Frame<'s>,
    time: f64,
) {
    let value = frame.as_value(scope);
    set_private_value(scope, source, FRAME, value);
    set_private_value(
        scope,
        source,
        REQUESTED,
        v8::Boolean::new(scope, false).into(),
    );
    let rate = rate(scope, source);
    let next = if rate == 0.0 {
        f64::INFINITY
    } else {
        time + 1.0 / rate
    };
    set_private_value(
        scope,
        source,
        NEXT_FRAME,
        v8::Number::new(scope, next).into(),
    );
}

pub(crate) fn note_canvas_write<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    pixels: &CanvasPixels,
) {
    let Some(id) = canvas_id(scope, canvas) else {
        return;
    };
    let Some(registry) = scope.get_slot::<Observers>() else {
        return;
    };
    let Some(observers) = registry.borrow().tracks.get(&id).cloned() else {
        return;
    };
    let clean = canvas_like_origin_clean(scope, canvas);
    let time = now();
    let mut frame = None;
    for observer in observers {
        let Some(track) = observer
            .track
            .to_local(scope)
            .filter(|track| track_live(scope, *track))
        else {
            continue;
        };
        let source = track_source(scope, track);
        if !clean {
            set_private_value(scope, source, MUTED, v8::Boolean::new(scope, true).into());
            set_private_value(scope, source, FRAME, v8::undefined(scope).into());
            reject_waiters(scope, &observer, "UnknownError", "Canvas capture is muted.");
            continue;
        }
        let was_muted =
            get_private_value(scope, source, MUTED).is_some_and(|value| value.boolean_value(scope));
        if was_muted {
            set_private_value(scope, source, MUTED, v8::Boolean::new(scope, false).into());
        }
        let requested = get_private_value(scope, source, REQUESTED)
            .is_some_and(|value| value.boolean_value(scope));
        let next = get_private_value(scope, source, NEXT_FRAME)
            .and_then(|value| value.number_value(scope))
            .unwrap_or(0.0);
        if (was_muted || requested || time >= next) && pixels.width != 0 && pixels.height != 0 {
            let frame = frame.get_or_insert_with(|| {
                Frame::from_pixels(scope, pixels).expect("nonempty captured canvas")
            });
            sample_source(scope, source, frame, time);
        }
        let has_waiters = !observer.waiters.borrow().is_empty();
        if has_waiters && let Some(frame) = Frame::from_source(scope, source) {
            for waiter in observer.waiters.take() {
                if let Some(resolver) = waiter.to_local(scope) {
                    image_capture::frame_ready(scope, resolver, &frame);
                }
            }
        }
    }
}

pub(super) fn latest_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: v8::Local<'s, v8::Object>,
) -> Option<Frame<'s>> {
    if !track_live(scope, track) {
        return None;
    }
    if !clean_track_source(scope, track) {
        return None;
    }
    let source = track_source(scope, track);
    Frame::from_source(scope, source)
}

pub(super) fn clean_track_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: v8::Local<'s, v8::Object>,
) -> bool {
    let source = track_source(scope, track);
    canvas(scope, source).is_some_and(|canvas| canvas_like_origin_clean(scope, canvas))
}
