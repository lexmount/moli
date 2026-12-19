use moli_webidl_callback::WebIdlCallbackFunction;
use tokio::sync::oneshot;

use crate::{
    blob::build_blob_object, context_bootstrap::new_dom_exception_value,
    native_bridge::PageScriptHost, util::context_host_ptr_from_global_bridge, webidl,
    window_webidl_callback::WindowWebIdlCallbackFunction,
};

use super::{backing_store::canvas_image_snapshot, pixels::CanvasImage};
use crate::context_bootstrap::image_data::{ImageDataColorSpace, ImageDataPixelFormat};
use moli_image::{PngColorSpace, PngRgba};

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTMLCanvasElement.toBlob")]
struct CanvasToBlobArgs {
    #[webidl(required, converter = "callback_function")]
    callback: webidl::WebIdlCallbackFunction,
    #[webidl(converter = "dom_string", default = "image/png".to_owned())]
    mime_type: String,
}

pub(crate) enum CanvasBlobTaskEffect {
    Completed,
    Retired,
}

pub(crate) struct CanvasBlobFile {
    bytes: Vec<u8>,
    mime_type: &'static str,
}

impl CanvasBlobFile {
    pub(super) fn into_data_url(self) -> String {
        let mut url = format!("data:{};base64,", self.mime_type);
        base64::Engine::encode_string(
            &base64::engine::general_purpose::STANDARD,
            self.bytes,
            &mut url,
        );
        url
    }
}

fn encode_canvas_png(image: CanvasImage) -> Option<moli_image::EncodedPng> {
    let source = image.color_space;
    let format = ImageDataPixelFormat::from_native(image.pixels.format());
    let color_space = match source {
        // Preserve the existing untagged sRGB8 encoding for default canvases.
        ImageDataColorSpace::Srgb if format == ImageDataPixelFormat::RgbaUnorm8 => None,
        ImageDataColorSpace::Srgb => Some(PngColorSpace::Srgb),
        ImageDataColorSpace::SrgbLinear => Some(PngColorSpace::SrgbLinear),
        ImageDataColorSpace::DisplayP3 => Some(PngColorSpace::DisplayP3),
        ImageDataColorSpace::DisplayP3Linear => Some(PngColorSpace::DisplayP3Linear),
    };
    let image = image.convert(source, format, moli_canvas::AlphaMode::Straight)?;
    let width = image.pixels.width();
    let height = image.pixels.height();
    let mut bytes = image.pixels.into_bytes();
    let samples = match format {
        ImageDataPixelFormat::RgbaUnorm8 => PngRgba::Unorm8(&bytes),
        ImageDataPixelFormat::RgbaFloat16 => {
            // PNG has no floating-point representation. Reuse the snapshot
            // storage for full-range, big-endian unsigned 16-bit samples.
            for channel in bytes.as_chunks_mut::<2>().0 {
                let value = half::f16::from_ne_bytes(*channel).to_f32();
                let sample = (value.clamp(0.0, 1.0) * 65535.0).round_ties_even() as u16;
                *channel = sample.to_be_bytes();
            }
            PngRgba::Unorm16Be(&bytes)
        }
    };
    moli_image::encode_png_rgba(width, height, samples, color_space, Default::default()).ok()
}

/// Immutable serialization input; no DOM or V8 residence crosses threads.
pub(crate) struct CanvasBlobEncodeJob {
    pixels: Option<CanvasImage>,
    jpeg_quality: Option<u8>,
}

impl CanvasBlobEncodeJob {
    pub(super) fn new(pixels: Option<CanvasImage>, mime_type: &str, quality: Option<f64>) -> Self {
        Self {
            pixels,
            jpeg_quality: mime_type.eq_ignore_ascii_case("image/jpeg").then(|| {
                quality
                    .filter(|quality| (0.0..=1.0).contains(quality))
                    .map(|quality| (quality * 100.0).round() as u8)
                    .unwrap_or(92)
            }),
        }
    }

    pub(crate) fn encode(self) -> Option<CanvasBlobFile> {
        let image = self.pixels?;
        if image.pixels.width() == 0 || image.pixels.height() == 0 {
            return None;
        }
        let (bytes, mime_type) = match self.jpeg_quality {
            Some(quality) => {
                let (mut pixels, width, height) = image.into_rgba8()?;
                // JPEG has no alpha channel. Composite over opaque black before
                // passing the RGBA surface to the existing JPEG encoder.
                moli_canvas::premultiply_rgba8_in_place(&mut pixels)?;
                for pixel in pixels.as_chunks_mut::<4>().0 {
                    pixel[3] = 255;
                }
                let image = moli_image::RgbaImage::try_new(width, height, pixels).ok()?;
                (
                    moli_image::encode_jpeg(&image, quality).ok()?.bytes,
                    "image/jpeg",
                )
            }
            None => (encode_canvas_png(image)?.bytes, "image/png"),
        };
        Some(CanvasBlobFile { bytes, mime_type })
    }

    pub(crate) fn spawn(
        self,
        encoded_tx: oneshot::Sender<Option<CanvasBlobFile>>,
        ready: impl FnOnce() + Send + 'static,
    ) {
        let encode = move || {
            if encoded_tx.send(self.encode()).is_ok() {
                ready();
            }
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn_blocking(encode);
        } else {
            std::thread::spawn(encode);
        }
    }
}

/// The resolver and canvas relevant realm stay on their owning event loop.
pub(crate) struct CanvasBlobPromise {
    resolver: v8::Global<v8::PromiseResolver>,
    canvas_context: v8::Global<v8::Context>,
}

impl CanvasBlobPromise {
    pub(crate) fn new(
        scope: &mut v8::PinScope<'_, '_>,
        resolver: v8::Local<'_, v8::PromiseResolver>,
        canvas_context: v8::Local<'_, v8::Context>,
    ) -> Self {
        Self {
            resolver: v8::Global::new(scope, resolver),
            canvas_context: v8::Global::new(scope, canvas_context),
        }
    }

    pub(crate) fn settle(self, scope: &mut v8::PinScope<'_, '_>, file: Option<CanvasBlobFile>) {
        let context = v8::Local::new(scope, &self.canvas_context);
        let scope = &mut v8::ContextScope::new(scope, context);
        let resolver = v8::Local::new(scope, &self.resolver);
        let blob =
            file.and_then(|file| build_blob_object(scope, file.bytes, file.mime_type.to_owned()));
        if let Some(blob) = blob {
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, blob.into());
        } else {
            let error =
                new_dom_exception_value(scope, "The canvas could not be encoded.", "EncodingError");
            let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
        }
    }
}

pub(crate) enum CanvasBlobCompletion {
    Callback(WindowWebIdlCallbackFunction),
    Promise(CanvasBlobPromise),
}

impl CanvasBlobCompletion {
    pub(crate) fn callback(
        scope: &mut v8::PinScope<'_, '_>,
        host: &PageScriptHost,
        callback: WebIdlCallbackFunction,
    ) -> Self {
        Self::Callback(WindowWebIdlCallbackFunction::new(scope, host, callback))
    }
}

/// Completion residence and the canvas relevant realm never leave the V8 Host.
/// Only the encoder's owned result crosses the blocking-job boundary.
pub(crate) struct CanvasBlobTask {
    completion: CanvasBlobCompletion,
    canvas_context: v8::Global<v8::Context>,
    encoded: oneshot::Receiver<Option<CanvasBlobFile>>,
}

impl CanvasBlobTask {
    pub(crate) fn context<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> v8::Local<'s, v8::Context> {
        v8::Local::new(scope, &self.canvas_context)
    }

    pub(crate) fn new(
        scope: &mut v8::PinScope<'_, '_>,
        completion: CanvasBlobCompletion,
        canvas_context: v8::Local<'_, v8::Context>,
        encoded: oneshot::Receiver<Option<CanvasBlobFile>>,
    ) -> Self {
        Self {
            completion,
            canvas_context: v8::Global::new(scope, canvas_context),
            encoded,
        }
    }

    pub(crate) fn invoke(
        mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
    ) -> CanvasBlobTaskEffect {
        // Publication sends the result before admitting this scheduler task.
        let encoded = self
            .encoded
            .try_recv()
            .expect("ready canvas blob task must retain its encoder result");
        let context = v8::Local::new(scope, &self.canvas_context);
        let scope = &mut v8::ContextScope::new(scope, context);
        let callback = match self.completion {
            CanvasBlobCompletion::Promise(promise) => {
                promise.settle(scope, encoded);
                return CanvasBlobTaskEffect::Completed;
            }
            CanvasBlobCompletion::Callback(callback) => callback,
        };
        let blob = match encoded {
            Some(file) => build_blob_object(scope, file.bytes, file.mime_type.to_owned())
                .map(Into::into)
                .unwrap_or_else(|| v8::null(scope).into()),
            None => v8::null(scope).into(),
        };
        let Some(execution) = callback.prepare_execution(scope, host_ptr, None) else {
            return CanvasBlobTaskEffect::Retired;
        };
        let receiver = v8::undefined(scope).into();
        if execution.invoke_and_report(
            scope,
            "canvas",
            "HTMLCanvasElement.toBlob callback",
            receiver,
            &[blob],
        ) {
            CanvasBlobTaskEffect::Completed
        } else {
            CanvasBlobTaskEffect::Retired
        }
    }
}

pub(crate) fn canvas_to_blob_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CanvasToBlobArgs>(scope, &args) else {
        return;
    };
    // Quality is IDL `any`: only a primitive Number in [0, 1] selects a JPEG
    // quality. Objects, strings and non-finite values do not undergo ToNumber.
    let quality = v8::Local::<v8::Number>::try_from(args.get(2))
        .ok()
        .map(|quality| quality.value());
    let canvas = instance.target();
    if !super::layers::require_closed(scope, canvas)
        || !super::backing_store::require_canvas_origin_clean(scope, canvas)
    {
        return;
    }
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let canvas_context = canvas
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    // Conversion may mutate the canvas. Snapshot after conversion and before
    // returning to script; later drawing or resizing cannot alter this export.
    let encode = CanvasBlobEncodeJob::new(
        canvas_image_snapshot(scope, canvas),
        &parsed.mime_type,
        quality,
    );
    let _ = unsafe { &mut *host_ptr }.queue_canvas_blob_serialization_task(
        scope,
        canvas_context,
        parsed.callback,
        encode,
    );
}
