//! WebCodecs VideoFrame bindings. CPU layout and conversion live in moli-video-frame.

use crate::{
    canvas_context_values::CanvasImageSource,
    dom_rect::{DomRectInit, build_dom_rect_clone_object},
    interfaces as web_api_interfaces,
};
use moli_v8_util::{
    array_buffer_from_bytes, get_private_value, set_private_value, throw_type_error, v8str,
};
use moli_video_frame::{
    ColorSpace, FrameInfo as VideoFrameInfo, Layout, PixelFormat, PlaneLayout, Rect, orientation,
};
use moli_webapi_declare::{
    WebApiFunctionTemplate, WebApiObject, WebApiInstance, initialize_web_api_constructor_receiver,
    web_api_object_target,
};
use moli_webidl as webidl;
use std::{borrow::Cow, ops::Range};

// Use the native token spelling for WebIDL parsing, private slots and snapshots.
macro_rules! video_enum {
    ($name:ident, $ty:ty) => {
        #[derive(Clone, Copy)]
        struct $name($ty);

        impl webidl::WebIdlEnum for $name {
            const NAME: &'static str = stringify!($name);

            fn parse_token(value: &str) -> Option<Self> {
                value.parse().ok().map(Self)
            }
        }

        impl webidl::WebIdlEnumSnapshot for $name {
            fn snapshot_token(&self) -> &'static str {
                self.0.into()
            }
        }
    };
}

pub mod color_space;
mod pixels;
use color_space::VideoColorSpaceInit;
pub use pixels::result as pixel_result;
video_enum!(VideoPixelFormat, PixelFormat);
video_enum!(RgbColorSpace, moli_video_frame::RgbColorSpace);

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "PlaneLayout")]
struct PlaneLayoutInit {
    #[webidl(required, converter = "enforce_range_unsigned_long")]
    offset: u32,
    #[webidl(required, converter = "enforce_range_unsigned_long")]
    stride: u32,
}

fn compute_layout(
    rect: Rect,
    format: PixelFormat,
    supplied: Option<&[PlaneLayoutInit]>,
) -> Result<Layout, &'static str> {
    let planes = supplied.map(|entries| {
        entries
            .iter()
            .map(|p| PlaneLayout {
                offset: p.offset,
                stride: p.stride,
            })
            .collect::<Vec<_>>()
    });
    Layout::compute(rect, format, planes.as_deref())
}

fn rect_values(r: DomRectInit) -> [f64; 4] {
    [r.x, r.y, r.width, r.height]
}

const INFO: &str = "__moliVideoFrameInfo";
const DATA: &str = "__moliVideoFrameData";

#[derive(Clone, Copy, Default, webidl::WebIdlEnum)]
pub(crate) enum AlphaOption {
    #[default]
    Keep,
    Discard,
}

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "VideoFrameMetadata")]
struct MetadataInit {}

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "VideoFrameInit")]
struct FrameInit {
    #[webidl(converter = "enum", default = AlphaOption::Keep)]
    alpha: AlphaOption,
    #[webidl(converter = "enforce_range_unsigned_long")]
    display_height: Option<u32>,
    #[webidl(converter = "enforce_range_unsigned_long")]
    display_width: Option<u32>,
    #[webidl(converter = "unsigned_long_long")]
    duration: Option<u64>,
    #[webidl(converter = "boolean", default = false)]
    flip: bool,
    #[webidl(name = "metadata", dictionary)]
    _metadata: Option<MetadataInit>,
    #[webidl(converter = "double", default = 0.0)]
    rotation: f64,
    #[webidl(converter = "long_long")]
    timestamp: Option<i64>,
    #[webidl(dictionary)]
    visible_rect: Option<DomRectInit>,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "VideoFrameBufferInit")]
struct BufferInit<'s> {
    #[webidl(required, converter = "enforce_range_unsigned_long")]
    coded_height: u32,
    #[webidl(required, converter = "enforce_range_unsigned_long")]
    coded_width: u32,
    #[webidl(dictionary)]
    color_space: Option<VideoColorSpaceInit>,
    #[webidl(converter = "enforce_range_unsigned_long")]
    display_height: Option<u32>,
    #[webidl(converter = "enforce_range_unsigned_long")]
    display_width: Option<u32>,
    #[webidl(converter = "enforce_range_unsigned_long_long")]
    duration: Option<u64>,
    #[webidl(converter = "boolean", default = false)]
    flip: bool,
    #[webidl(required, converter = "enum")]
    format: VideoPixelFormat,
    #[webidl(sequence, converter = "dictionary")]
    layout: Option<Vec<PlaneLayoutInit>>,
    #[webidl(name = "metadata", dictionary)]
    _metadata: Option<MetadataInit>,
    #[webidl(converter = "double", default = 0.0)]
    rotation: f64,
    #[webidl(required, converter = "enforce_range_long_long")]
    timestamp: i64,
    #[webidl(converter = "raw", default = webidl::Sequence(Vec::new()))]
    transfer: webidl::Sequence<v8::Local<'s, v8::ArrayBuffer>>,
    #[webidl(dictionary)]
    visible_rect: Option<DomRectInit>,
}

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "VideoFrameCopyToOptions")]
struct CopyOptions {
    #[webidl(converter = "enum")]
    color_space: Option<RgbColorSpace>,
    #[webidl(converter = "enum")]
    format: Option<VideoPixelFormat>,
    #[webidl(sequence, converter = "dictionary")]
    layout: Option<Vec<PlaneLayoutInit>>,
    #[webidl(dictionary)]
    rect: Option<DomRectInit>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "VideoFrame.allocationSize")]
struct AllocationArgs {
    #[webidl(dictionary)]
    options: CopyOptions,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "VideoFrame.copyTo")]
struct CopyArgs<'s> {
    #[webidl(required, converter = "raw")]
    destination: webidl::AllowSharedBufferSource<'s>,
    #[webidl(dictionary)]
    options: CopyOptions,
}

// Metadata is private native state, not public properties. The resource's
// ArrayBuffer is immutable and shared by same-isolate clones until GC.
#[derive(WebApiObject)]
#[webapi(plain)]
struct InfoDeclaration<'s> {
    #[webapi(prototype, value = v8::null(scope))]
    prototype: (),
    #[webapi(slot = "format")]
    format: &'static str,
    #[webapi(slot = "codedWidth")]
    coded_width: u32,
    #[webapi(slot = "codedHeight")]
    coded_height: u32,
    #[webapi(slot = "x")]
    x: u32,
    #[webapi(slot = "y")]
    y: u32,
    #[webapi(slot = "width")]
    width: u32,
    #[webapi(slot = "height")]
    height: u32,
    #[webapi(slot = "displayWidth")]
    display_width: u32,
    #[webapi(slot = "displayHeight")]
    display_height: u32,
    #[webapi(slot = "rotation")]
    rotation: u32,
    #[webapi(slot = "flip")]
    flip: bool,
    #[webapi(slot = "timestamp")]
    timestamp: f64,
    #[webapi(slot = "duration")]
    duration: v8::Local<'s, v8::Value>,
    #[webapi(slot = "colorSpace")]
    color_space: v8::Local<'s, v8::Object>,
    #[webapi(slot = "layout")]
    layout: v8::Local<'s, v8::Array>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::VideoFrame, require_prototype)]
struct FrameDeclaration<'s> {
    #[webapi(slot = INFO)]
    info: v8::Local<'s, v8::Object>,
    #[webapi(slot = DATA)]
    data: v8::Local<'s, v8::ArrayBuffer>,
}

#[derive(Clone, Debug)]
pub struct VideoFrameClonePayload {
    pub info: VideoFrameInfo,
    pub bytes: Vec<u8>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::VideoFrame, enumerable, signature)]
struct FramePrototype {
    #[webapi(accessor_property, resolved_getter = getter, data = v8str(scope, "format"))]
    format: (),
    #[webapi(accessor_property, resolved_getter = getter, data = v8str(scope, "codedWidth"))]
    coded_width: (),
    #[webapi(accessor_property, resolved_getter = getter, data = v8str(scope, "codedHeight"))]
    coded_height: (),
    #[webapi(accessor_property, resolved_getter = getter, data = v8str(scope, "codedRect"))]
    coded_rect: (),
    #[webapi(accessor_property, resolved_getter = getter, data = v8str(scope, "visibleRect"))]
    visible_rect: (),
    #[webapi(accessor_property, resolved_getter = getter, data = v8str(scope, "rotation"))]
    rotation: (),
    #[webapi(accessor_property, resolved_getter = getter, data = v8str(scope, "flip"))]
    flip: (),
    #[webapi(accessor_property, resolved_getter = getter, data = v8str(scope, "displayWidth"))]
    display_width: (),
    #[webapi(accessor_property, resolved_getter = getter, data = v8str(scope, "displayHeight"))]
    display_height: (),
    #[webapi(accessor_property, resolved_getter = getter, data = v8str(scope, "timestamp"))]
    timestamp: (),
    #[webapi(accessor_property, resolved_getter = getter, data = v8str(scope, "duration"))]
    duration: (),
    #[webapi(accessor_property, resolved_getter = getter, data = v8str(scope, "colorSpace"))]
    color_space: (),
    #[webapi(method, length = 0, resolved_callback = metadata)]
    metadata: (),
    #[webapi(method, length = 0, resolved_callback = allocation_size)]
    allocation_size: (),
    #[webapi(method, length = 1, resolved_callback = copy_to, returns_promise)]
    copy_to: (),
    #[webapi(method, length = 0, resolved_callback = clone_frame)]
    clone: (),
    #[webapi(method, length = 0, resolved_callback = close)]
    close: (),
}

pub fn install_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    FramePrototype::initialize_prototype_template(scope, template.prototype_template(scope));
}

pub fn constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "VideoFrame requires the 'new' operator.");
        return;
    }
    let Some(parsed) = parse_constructor_args(scope, &args) else {
        return;
    };
    if !initialize_web_api_constructor_receiver(scope, args.this(), "VideoFrame") {
        return;
    }
    let Some((info, data)) = construct(scope, parsed) else {
        return;
    };
    declaration(scope, &info, data)
        .initialize(scope, args.this())
        .expect("VideoFrame native slots");
    rv.set(args.this().into());
}

enum ConstructorArgs<'s> {
    Buffer(webidl::AllowSharedBufferSource<'s>, BufferInit<'s>),
    Image(v8::Local<'s, v8::Object>, FrameInit),
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "VideoFrame")]
struct BufferConstructorArgs<'s> {
    #[webidl(required, converter = "raw")]
    source: webidl::AllowSharedBufferSource<'s>,
    #[webidl(required, dictionary)]
    init: BufferInit<'s>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "VideoFrame")]
struct ImageConstructorArgs<'s> {
    #[webidl(required, interface = CanvasImageSource)]
    image: v8::Local<'s, v8::Object>,
    #[webidl(dictionary)]
    init: FrameInit,
}

fn parse_constructor_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<ConstructorArgs<'s>> {
    // Web IDL overload discrimination is based only on native source identity.
    // Both branches then use the same derived conversion/order/error machinery.
    let source = args.get(0);
    if source.is_array_buffer() || source.is_shared_array_buffer() || source.is_array_buffer_view()
    {
        let parsed = webidl::parse_args::<BufferConstructorArgs>(scope, args)?;
        Some(ConstructorArgs::Buffer(parsed.source, parsed.init))
    } else {
        let parsed = webidl::parse_args::<ImageConstructorArgs>(scope, args)?;
        Some(ConstructorArgs::Image(parsed.image, parsed.init))
    }
}

fn construct<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parsed: ConstructorArgs<'s>,
) -> Option<(VideoFrameInfo, v8::Local<'s, v8::ArrayBuffer>)> {
    if let ConstructorArgs::Buffer(source, init) = parsed {
        let format = init.format.0;
        let coded = Rect::coded(init.coded_width, init.coded_height);
        if coded.width == 0 || coded.height == 0 {
            throw_type_error(scope, "The coded size must be nonzero.");
            return None;
        }
        let visible = type_result(
            scope,
            Rect::parse(coded, init.visible_rect.map(rect_values), coded, format),
        )?;
        let layout = type_result(scope, compute_layout(coded, format, init.layout.as_deref()))?;
        if source.byte_length() < layout.size as usize {
            throw_type_error(scope, "The source buffer is too small.");
            return None;
        }
        let (rotation, flip) = orientation(0, false, init.rotation, init.flip);
        let (display_width, display_height) = display_size(
            scope,
            init.display_width,
            init.display_height,
            visible.width,
            visible.height,
            rotation,
        )?;
        for (index, buffer) in init.transfer.0.iter().enumerate() {
            if buffer.was_detached()
                || !buffer.is_detachable()
                || init.transfer.0[..index]
                    .iter()
                    .any(|other| other.strict_equals((*buffer).into()))
            {
                webidl::throw_dom_exception(
                    scope,
                    "DataCloneError",
                    "The transfer list contains a duplicate or detached ArrayBuffer.",
                );
                return None;
            }
        }
        let Some(bytes) = source.copy_prefix(scope, layout.size as usize) else {
            throw_type_error(scope, "The source buffer is too small.");
            return None;
        };
        let data = array_buffer_from_bytes(scope, bytes)?;
        let info = VideoFrameInfo {
            format,
            coded_width: coded.width,
            coded_height: coded.height,
            visible,
            display_width,
            display_height,
            rotation,
            flip,
            timestamp: init.timestamp,
            duration: init.duration,
            color_space: init
                .color_space
                .map(ColorSpace::from)
                .unwrap_or_else(|| ColorSpace::for_format(format)),
            layout: layout.planes.iter().map(|p| p.layout).collect(),
        };
        for buffer in init.transfer.0 {
            if buffer.detach(None) != Some(true) {
                webidl::throw_dom_exception(
                    scope,
                    "DataCloneError",
                    "The ArrayBuffer cannot be transferred.",
                );
                return None;
            }
        }
        return Some((info, data));
    }
    let ConstructorArgs::Image(object, init) = parsed else {
        unreachable!("buffer construction returned")
    };
    let (mut info, data) = if let Some(instance) =
        web_api_interfaces::VideoFrame::DESCRIPTOR.resolve_instance(scope, object)
    {
        let data = require_open(scope, instance)?;
        (read_info(scope, instance), data)
    } else {
        let (bytes, width, height) = snapshot_image(scope, object)?;
        if width == 0 || height == 0 {
            webidl::throw_dom_exception(scope, "InvalidStateError", "The source image is empty.");
            return None;
        }
        let Some(timestamp) = init.timestamp else {
            throw_type_error(scope, "A timestamp is required for an image source.");
            return None;
        };
        let format = PixelFormat::Rgba;
        let layout = type_result(
            scope,
            Layout::compute(Rect::coded(width, height), format, None),
        )?;
        (
            VideoFrameInfo {
                format,
                coded_width: width,
                coded_height: height,
                visible: Rect::coded(width, height),
                display_width: width,
                display_height: height,
                rotation: 0,
                flip: false,
                timestamp,
                duration: None,
                color_space: ColorSpace::for_format(format),
                layout: layout.planes.iter().map(|p| p.layout).collect(),
            },
            array_buffer_from_bytes(scope, bytes)?,
        )
    };
    let visible = type_result(
        scope,
        Rect::parse(
            info.visible,
            init.visible_rect.map(rect_values),
            info.coded_rect(),
            info.format,
        ),
    )?;
    let (width, height) = type_result(scope, info.cropped_display_size(visible))?;
    let (rotation, flip) = orientation(info.rotation, info.flip, init.rotation, init.flip);
    let (display_width, display_height) = display_size(
        scope,
        init.display_width,
        init.display_height,
        width,
        height,
        rotation,
    )?;
    info.visible = visible;
    info.display_width = display_width;
    info.display_height = display_height;
    info.rotation = rotation;
    info.flip = flip;
    info.timestamp = init.timestamp.unwrap_or(info.timestamp);
    info.duration = init.duration.or(info.duration);
    if matches!(init.alpha, AlphaOption::Discard) {
        info.discard_alpha();
    }
    Some((info, data))
}

fn type_result<T>(scope: &mut v8::PinScope<'_, '_>, result: Result<T, &'static str>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(message) => {
            throw_type_error(scope, message);
            None
        }
    }
}

fn display_size(
    scope: &mut v8::PinScope<'_, '_>,
    width: Option<u32>,
    height: Option<u32>,
    default_width: u32,
    default_height: u32,
    rotation: u32,
) -> Option<(u32, u32)> {
    match (width, height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
        (None, None) => Some(if rotation.is_multiple_of(180) {
            (default_width, default_height)
        } else {
            (default_height, default_width)
        }),
        _ => {
            throw_type_error(
                scope,
                "Both display dimensions must be nonzero and provided together.",
            );
            None
        }
    }
}

fn declaration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    info: &VideoFrameInfo,
    data: v8::Local<'s, v8::ArrayBuffer>,
) -> FrameDeclaration<'s> {
    let layouts: Vec<_> = info
        .layout
        .iter()
        .flat_map(|p| {
            [
                v8::Number::new(scope, p.offset as f64).into(),
                v8::Number::new(scope, p.stride as f64).into(),
            ]
        })
        .collect();
    let layouts = v8::Array::new_with_elements(scope, &layouts);
    let duration = info
        .duration
        .map(|v| v8::Number::new(scope, v as f64).into())
        .unwrap_or_else(|| v8::null(scope).into());
    let color_space = VideoColorSpaceInit::from(info.color_space).build(scope);
    let rect = info.visible;
    let info = InfoDeclaration::new(
        info.format.into(),
        info.coded_width,
        info.coded_height,
        rect.x,
        rect.y,
        rect.width,
        rect.height,
        info.display_width,
        info.display_height,
        info.rotation,
        info.flip,
        info.timestamp as f64,
        duration,
        color_space,
        layouts,
    )
    .bind(scope)
    .expect("VideoFrame native metadata");
    FrameDeclaration::new(info, data)
}

fn info_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> v8::Local<'s, v8::Object> {
    v8::Local::try_from(
        get_private_value(scope, instance.target(), INFO).expect("VideoFrame metadata"),
    )
    .expect("VideoFrame metadata object")
}

fn data_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> Option<v8::Local<'s, v8::ArrayBuffer>> {
    v8::Local::try_from(get_private_value(scope, instance.target(), DATA)?).ok()
}

pub fn is_closed<'s>(scope: &mut v8::PinScope<'s, '_>, object: v8::Local<'s, v8::Object>) -> bool {
    web_api_interfaces::VideoFrame::DESCRIPTOR
        .resolve_instance(scope, object)
        .and_then(|instance| data_buffer(scope, instance))
        .is_none()
}
fn require_open<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> Option<v8::Local<'s, v8::ArrayBuffer>> {
    let buffer = data_buffer(scope, instance);
    if buffer.is_none() {
        webidl::throw_dom_exception(scope, "InvalidStateError", "The VideoFrame is closed.");
    }
    buffer
}

fn frame_bytes(backing: &v8::BackingStore) -> &[u8] {
    let Some(data) = backing.data() else {
        return &[];
    };
    // SAFETY: a frame owns private, immutable bytes copied from the input.
    // Clones share those bytes and never expose their ArrayBuffer. The caller
    // retains the backing store until this slice is dropped.
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), backing.byte_length()) }
}

fn read_info<'s>(scope: &mut v8::PinScope<'s, '_>, instance: WebApiInstance<'s>) -> VideoFrameInfo {
    let info = info_object(scope, instance);
    read_metadata(scope, info)
}

fn read_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    info: v8::Local<'s, v8::Object>,
) -> VideoFrameInfo {
    let value = |scope: &mut v8::PinScope<'s, '_>, key| {
        get_private_value(scope, info, key).expect("VideoFrame metadata slot")
    };
    let number = |scope: &mut v8::PinScope<'s, '_>, key| {
        value(scope, key)
            .number_value(scope)
            .expect("native number")
    };
    let layouts =
        v8::Local::<v8::Array>::try_from(value(scope, "layout")).expect("native plane layouts");
    let layout = (0..layouts.length())
        .step_by(2)
        .map(|i| PlaneLayout {
            offset: layouts
                .get_index(scope, i)
                .unwrap()
                .uint32_value(scope)
                .unwrap(),
            stride: layouts
                .get_index(scope, i + 1)
                .unwrap()
                .uint32_value(scope)
                .unwrap(),
        })
        .collect();
    let color_space =
        v8::Local::<v8::Object>::try_from(value(scope, "colorSpace")).expect("native color space");
    VideoFrameInfo {
        format: value(scope, "format")
            .to_rust_string_lossy(scope)
            .parse()
            .expect("native pixel format"),
        coded_width: number(scope, "codedWidth") as u32,
        coded_height: number(scope, "codedHeight") as u32,
        visible: Rect {
            x: number(scope, "x") as u32,
            y: number(scope, "y") as u32,
            width: number(scope, "width") as u32,
            height: number(scope, "height") as u32,
        },
        display_width: number(scope, "displayWidth") as u32,
        display_height: number(scope, "displayHeight") as u32,
        rotation: number(scope, "rotation") as u32,
        flip: value(scope, "flip").boolean_value(scope),
        timestamp: number(scope, "timestamp") as i64,
        duration: (!value(scope, "duration").is_null()).then(|| number(scope, "duration") as u64),
        color_space: VideoColorSpaceInit::from_native_object(scope, color_space).into(),
        layout,
    }
}

fn getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let key = args.data().to_rust_string_lossy(scope);
    let info = info_object(scope, instance);
    if data_buffer(scope, instance).is_none() && key != "timestamp" && key != "duration" {
        match key.as_str() {
            "format" | "codedRect" | "visibleRect" => rv.set_null(),
            "flip" => rv.set_bool(false),
            "colorSpace" => {
                rv.set(get_private_value(scope, info, "colorSpace").expect("closed color space"))
            }
            _ => rv.set_uint32(0),
        }
    } else if key == "codedRect" || key == "visibleRect" {
        let info = read_metadata(scope, info);
        let rect = if key == "codedRect" {
            info.coded_rect()
        } else {
            info.visible
        };
        rv.set(build_dom_rect_clone_object(scope, false, rect.values()).into());
    } else {
        rv.set(get_private_value(scope, info, &key).expect("native VideoFrame slot"));
    }
}

fn metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if require_open(scope, instance).is_some() {
        rv.set(v8::Object::new(scope).into());
    }
}
fn clone_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(data) = require_open(scope, instance) else {
        return;
    };
    let info = read_info(scope, instance);
    rv.set(
        declaration(scope, &info, data)
            .bind(scope)
            .expect("VideoFrame clone")
            .into(),
    );
}
fn close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue<'_, v8::Value>,
) {
    close_frame(scope, instance);
}

pub fn close_object<'s>(scope: &mut v8::PinScope<'s, '_>, object: v8::Local<'s, v8::Object>) {
    if let Some(instance) =
        web_api_interfaces::VideoFrame::DESCRIPTOR.resolve_instance(scope, object)
    {
        close_frame(scope, instance);
    }
}

fn close_frame<'s>(scope: &mut v8::PinScope<'s, '_>, instance: WebApiInstance<'s>) {
    if data_buffer(scope, instance).is_none() {
        return;
    }
    let target = instance.target();
    let info = info_object(scope, instance);
    let color = VideoColorSpaceInit::default().build(scope);
    set_private_value(scope, info, "colorSpace", color.into());
    set_private_value(scope, target, DATA, v8::null(scope).into());
}

fn copy_layout(
    scope: &mut v8::PinScope<'_, '_>,
    info: &VideoFrameInfo,
    options: &CopyOptions,
) -> Option<(Rect, PixelFormat, Layout)> {
    let rect = type_result(
        scope,
        Rect::parse(
            info.visible,
            options.rect.map(rect_values),
            info.coded_rect(),
            info.format,
        ),
    )?;
    let format = options.format.map_or(info.format, |v| v.0);
    if options.format.is_some() && !format.rgb() {
        webidl::throw_dom_exception(
            scope,
            "NotSupportedError",
            "Explicit copy formats must be RGB.",
        );
        return None;
    }
    let destination_rect = if options.format.is_some() {
        Rect::coded(rect.width, rect.height)
    } else {
        rect
    };
    let layout = type_result(
        scope,
        compute_layout(destination_rect, format, options.layout.as_deref()),
    )?;
    Some((rect, format, layout))
}
fn allocation_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<AllocationArgs>(scope, &args) else {
        return;
    };
    if require_open(scope, instance).is_none() {
        return;
    }
    let info = read_info(scope, instance);
    if let Some((_, _, layout)) = copy_layout(scope, &info, &parsed.options) {
        rv.set_uint32(layout.size);
    }
}
fn copy_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CopyArgs>(scope, &args) else {
        return;
    };
    let Some(buffer) = require_open(scope, instance) else {
        return;
    };
    let info = read_info(scope, instance);
    let Some((rect, format, layout)) = copy_layout(scope, &info, &parsed.options) else {
        return;
    };
    if parsed.destination.byte_length() < layout.size as usize {
        throw_type_error(scope, "The destination buffer is too small.");
        return;
    }
    let backing = buffer.get_backing_store();
    let bytes = frame_bytes(&backing);
    let (bytes, source_layout) = if parsed.options.format.is_some() {
        let Some(bytes) = pixels::result(
            scope,
            info.copy_rgb(
                bytes,
                rect,
                format,
                parsed.options.color_space.map(|v| v.0).unwrap_or_default(),
                moli_canvas::MAX_RGBA8_BYTE_LENGTH,
            ),
        ) else {
            return;
        };
        (
            Cow::Owned(bytes),
            vec![PlaneLayout {
                offset: 0,
                stride: rect.width * 4,
            }],
        )
    } else {
        (Cow::Borrowed(bytes), info.layout)
    };
    let mut results = Vec::new();
    for (index, plane) in layout.planes.iter().enumerate() {
        let source = source_layout[index];
        let start = if parsed.options.format.is_some() {
            0
        } else {
            source.offset as usize
                + plane.top as usize * source.stride as usize
                + plane.left as usize
        };
        for row in 0..plane.rows as usize {
            let start = start + row * source.stride as usize;
            let dest = plane.layout.offset as usize + row * plane.layout.stride as usize;
            if !parsed.destination.write_bytes_at(
                scope,
                dest,
                &bytes[start..start + plane.row_bytes as usize],
            ) {
                throw_type_error(scope, "The destination buffer was detached.");
                return;
            }
        }
        results.push(
            PlaneLayoutResult::new(plane.layout.offset, plane.layout.stride)
                .bind(scope)
                .expect("plane layout")
                .into(),
        );
    }
    let resolver = v8::PromiseResolver::new(scope).expect("VideoFrame copy promise");
    let result = v8::Array::new_with_elements(scope, &results);
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, result.into());
    rv.set(resolver.get_promise(scope).into());
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct PlaneLayoutResult {
    #[webapi(data_property, enumerable)]
    offset: u32,
    #[webapi(data_property, enumerable)]
    stride: u32,
}

pub fn clone_payload_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<VideoFrameClonePayload> {
    let instance = web_api_interfaces::VideoFrame::DESCRIPTOR.resolve_instance(scope, object)?;
    let buffer = data_buffer(scope, instance)?;
    let backing = buffer.get_backing_store();
    Some(VideoFrameClonePayload {
        info: read_info(scope, instance),
        bytes: frame_bytes(&backing).to_vec(),
    })
}
pub fn build_from_clone_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    payload: VideoFrameClonePayload,
) -> Option<v8::Local<'s, v8::Object>> {
    payload.info.validate(payload.bytes.len()).ok()?;
    let data = array_buffer_from_bytes(scope, payload.bytes)?;
    declaration(scope, &payload.info, data).bind(scope).ok()
}

/// Keeps the private backing store alive through canvas argument conversion.
pub struct VideoFrameDrawPixels(DrawPixels);

enum DrawPixels {
    Packed {
        backing: v8::SharedRef<v8::BackingStore>,
        range: Range<usize>,
    },
    Rendered(Vec<u8>),
}

impl VideoFrameDrawPixels {
    pub fn as_slice(&self) -> &[u8] {
        match &self.0 {
            DrawPixels::Packed { backing, range } => &frame_bytes(backing)[range.clone()],
            DrawPixels::Rendered(pixels) => pixels,
        }
    }
}

pub fn draw_pixels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<(VideoFrameDrawPixels, u32, u32)> {
    let instance = web_api_interfaces::VideoFrame::DESCRIPTOR.resolve_instance(scope, object)?;
    let backing = require_open(scope, instance)?.get_backing_store();
    let info = read_info(scope, instance);
    if let Some(range) =
        info.packed_rgba_range(backing.byte_length(), moli_canvas::MAX_RGBA8_BYTE_LENGTH)
    {
        // Keep the immutable backing alive through argument conversion and blitting.
        return Some((
            VideoFrameDrawPixels(DrawPixels::Packed { backing, range }),
            info.display_width,
            info.display_height,
        ));
    }
    let (bytes, width, height) = pixels::render(scope, &info, frame_bytes(&backing))?;
    Some((
        VideoFrameDrawPixels(DrawPixels::Rendered(bytes)),
        width,
        height,
    ))
}

pub fn rendered_pixels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<(Vec<u8>, u32, u32)> {
    let (pixels, width, height) = draw_pixels(scope, object)?;
    let bytes = match pixels.0 {
        DrawPixels::Rendered(bytes) => bytes,
        DrawPixels::Packed { backing, range } => {
            let source = &frame_bytes(&backing)[range];
            let mut bytes = Vec::new();
            pixels::result(
                scope,
                bytes
                    .try_reserve_exact(source.len())
                    .map_err(|_| moli_video_frame::PixelError::Allocation),
            )?;
            bytes.extend_from_slice(source);
            bytes
        }
    };
    Some((bytes, width, height))
}

fn snapshot_image<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<(Vec<u8>, u32, u32)> {
    v8::tc_scope!(let tc, scope);
    let pixels = crate::embedding::realm_runtime(tc)
        .and_then(|runtime| (runtime.snapshot_canvas_image)(tc, object));
    if pixels.is_none() {
        if !tc.has_caught() {
            webidl::throw_dom_exception(tc, "InvalidStateError", "The source has no image data.");
        }
        tc.rethrow();
    }
    pixels
}
