//! WebCodecs encoded audio and video data share the same immutable storage.

use crate::interfaces as web_api_interfaces;
use moli_v8_util::{get_private_value, throw_type_error, v8str};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
use moli_webidl as webidl;

const TYPE_SLOT: &str = "__moliEncodedChunkType";
const TIMESTAMP_SLOT: &str = "__moliEncodedChunkTimestamp";
const DURATION_SLOT: &str = "__moliEncodedChunkDuration";
const DATA_SLOT: &str = "__moliEncodedChunkData";

#[derive(Clone, Copy, Debug)]
pub enum ChunkType {
    Key,
    Delta,
}

impl ChunkType {
    fn label(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Delta => "delta",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ChunkClonePayload {
    pub kind: ChunkType,
    pub timestamp: i64,
    pub duration: Option<u64>,
    pub bytes: Vec<u8>,
}

macro_rules! define_chunk {
    ($module:ident, $interface:ident, $name:literal, $init:literal, $kind:literal, $copy:literal) => {
        pub mod $module {
            use super::*;

            #[derive(webidl::WebIdlEnum)]
            #[webidl(name = $kind)]
            enum Kind {
                Key,
                Delta,
            }

            #[derive(webidl::WebIdlDictionary)]
            #[webidl(prefix = $init)]
            struct Init<'s> {
                #[webidl(required, converter = "raw")]
                data: webidl::AllowSharedBufferSource<'s>,
                #[webidl(converter = "enforce_range_unsigned_long_long")]
                duration: Option<u64>,
                #[webidl(required, converter = "enforce_range_long_long")]
                timestamp: i64,
                #[webidl(converter = "raw", default = webidl::Sequence(Vec::new()))]
                transfer: webidl::Sequence<v8::Local<'s, v8::ArrayBuffer>>,
                #[webidl(name = "type", required, converter = "enum")]
                kind: Kind,
            }

            #[derive(webidl::WebIdlArgs)]
            #[webidl(prefix = $name)]
            struct ConstructorArgs<'s> {
                #[webidl(required, dictionary)]
                init: Init<'s>,
            }

            #[derive(webidl::WebIdlArgs)]
            #[webidl(prefix = $copy)]
            struct CopyToArgs<'s> {
                #[webidl(required, converter = "raw")]
                destination: webidl::AllowSharedBufferSource<'s>,
            }

            #[derive(WebApiObject)]
            #[webapi(interface = web_api_interfaces::$interface, require_prototype)]
            struct ChunkObject<'s> {
                #[webapi(slot = TYPE_SLOT)]
                kind: &'static str,
                #[webapi(slot = TIMESTAMP_SLOT)]
                timestamp: f64,
                #[webapi(slot = DURATION_SLOT)]
                duration: v8::Local<'s, v8::Value>,
                // This buffer is private and never returned to author code.
                #[webapi(slot = DATA_SLOT)]
                bytes: v8::Local<'s, v8::ArrayBuffer>,
            }

            #[derive(WebApiFunctionTemplate)]
            #[webapi(interface = web_api_interfaces::$interface, enumerable)]
            struct ChunkPrototype {
                #[webapi(accessor_property = "type", getter = slot_getter, data = v8str(scope, TYPE_SLOT))]
                kind: (),
                #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, TIMESTAMP_SLOT))]
                timestamp: (),
                #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, DURATION_SLOT))]
                duration: (),
                #[webapi(accessor_property, getter = byte_length_getter)]
                byte_length: (),
                #[webapi(method, length = 1, callback = copy_to_callback)]
                copy_to: (),
            }

            pub fn install_template<'s>(
                scope: &mut v8::PinScope<'s, '_, ()>,
                template: v8::Local<'s, v8::FunctionTemplate>,
            ) {
                let prototype = template.prototype_template(scope);
                ChunkPrototype::initialize_prototype_template(scope, prototype);
            }

            pub fn constructor<'s>(
                scope: &mut v8::PinScope<'s, '_>,
                args: v8::FunctionCallbackArguments<'s>,
                mut rv: v8::ReturnValue<'_, v8::Value>,
            ) {
                if !args.is_construct_call() {
                    throw_type_error(scope, concat!($name, " requires the 'new' operator."));
                    return;
                }
                let Some(parsed) = webidl::parse_args::<ConstructorArgs>(scope, &args) else {
                    return;
                };
                let init = parsed.init;
                if !validate_transfer(scope, &init.transfer.0) {
                    return;
                }
                // Read only after all dictionary getters and transfer iteration have run.
                let bytes = init.data.to_vec(scope);
                let payload = ChunkClonePayload {
                    kind: match init.kind {
                        Kind::Key => ChunkType::Key,
                        Kind::Delta => ChunkType::Delta,
                    },
                    timestamp: init.timestamp,
                    duration: init.duration,
                    bytes,
                };
                chunk_declaration(scope, payload)
                    .initialize(scope, args.this())
                    .expect("encoded chunk slots initialize");
                for buffer in init.transfer.0 {
                    if buffer.detach(None) != Some(true) {
                        webidl::throw_dom_exception(
                            scope,
                            "DataCloneError",
                            "ArrayBuffer could not be transferred.",
                        );
                        return;
                    }
                }
                rv.set(args.this().into());
            }

            fn copy_to_callback<'s>(
                scope: &mut v8::PinScope<'s, '_>,
                args: v8::FunctionCallbackArguments<'s>,
                mut rv: v8::ReturnValue<'_, v8::Value>,
            ) {
                let Some(parsed) = webidl::parse_args::<CopyToArgs>(scope, &args) else {
                    return;
                };
                if !copy_bytes(scope, args.this(), parsed.destination) {
                    throw_type_error(
                        scope,
                        concat!("The destination is too small for this ", $name, "."),
                    );
                    return;
                }
                rv.set_undefined();
            }

            fn chunk_declaration<'s>(
                scope: &mut v8::PinScope<'s, '_>,
                payload: ChunkClonePayload,
            ) -> ChunkObject<'s> {
                let duration = payload
                    .duration
                    .map(|duration| v8::Number::new(scope, duration as f64).into())
                    .unwrap_or_else(|| v8::null(scope).into());
                let backing =
                    v8::ArrayBuffer::new_backing_store_from_vec(payload.bytes).make_shared();
                let bytes = v8::ArrayBuffer::with_backing_store(scope, &backing);
                ChunkObject::new(payload.kind.label(), payload.timestamp as f64, duration, bytes)
            }

            pub fn build_from_clone_payload<'s>(
                scope: &mut v8::PinScope<'s, '_>,
                payload: ChunkClonePayload,
            ) -> Option<v8::Local<'s, v8::Object>> {
                // Native allocation also works inside V8's no-JavaScript deserializer scope.
                chunk_declaration(scope, payload).bind(scope).ok()
            }

            pub fn clone_payload_from_object<'s>(
                scope: &mut v8::PinScope<'s, '_>,
                object: v8::Local<'s, v8::Object>,
            ) -> Option<ChunkClonePayload> {
                if !web_api_interfaces::$interface::is_instance(scope, object) {
                    return None;
                }
                read_payload(scope, object)
            }
        }
    };
}

define_chunk!(
    audio,
    EncodedAudioChunk,
    "EncodedAudioChunk",
    "EncodedAudioChunkInit",
    "EncodedAudioChunkType",
    "EncodedAudioChunk.copyTo"
);
define_chunk!(
    video,
    EncodedVideoChunk,
    "EncodedVideoChunk",
    "EncodedVideoChunkInit",
    "EncodedVideoChunkType",
    "EncodedVideoChunk.copyTo"
);

fn validate_transfer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    buffers: &[v8::Local<'s, v8::ArrayBuffer>],
) -> bool {
    for (index, buffer) in buffers.iter().enumerate() {
        if buffers[..index]
            .iter()
            .any(|other| buffer.strict_equals((*other).into()))
        {
            webidl::throw_dom_exception(
                scope,
                "DataCloneError",
                "Duplicate ArrayBuffer in transfer.",
            );
            return false;
        }
    }
    for buffer in buffers {
        if buffer.was_detached() || !buffer.is_detachable() {
            webidl::throw_dom_exception(
                scope,
                "DataCloneError",
                "ArrayBuffer cannot be transferred.",
            );
            return false;
        }
    }
    true
}

fn slot_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let slot = args.data().to_rust_string_lossy(scope);
    let target = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("validated encoded chunk receiver");
    rv.set(get_private_value(scope, target, &slot).expect("encoded chunk slot"));
}

fn chunk_bytes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::ArrayBuffer> {
    let object = moli_webapi_declare::web_api_object_target(scope, object)
        .expect("validated encoded chunk receiver");
    v8::Local::try_from(get_private_value(scope, object, DATA_SLOT).expect("encoded chunk bytes"))
        .expect("encoded chunk bytes are a private ArrayBuffer")
}

fn byte_length_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set_uint32(chunk_bytes(scope, args.this()).byte_length() as u32);
}

fn copy_bytes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    chunk: v8::Local<'s, v8::Object>,
    destination: webidl::AllowSharedBufferSource<'s>,
) -> bool {
    let bytes = chunk_bytes(scope, chunk);
    if bytes.byte_length() > destination.byte_length() {
        return false;
    }
    let backing = bytes.get_backing_store();
    let bytes = if backing.byte_length() == 0 {
        &[]
    } else {
        // SAFETY: private fixed storage is retained by `backing`, never exposed
        // or mutated, and no JavaScript runs during this copy.
        unsafe {
            std::slice::from_raw_parts(
                backing
                    .data()
                    .expect("nonempty chunk backing")
                    .as_ptr()
                    .cast::<u8>(),
                backing.byte_length(),
            )
        }
    };
    destination.write_bytes(scope, bytes)
}

fn read_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<ChunkClonePayload> {
    let object = moli_webapi_declare::web_api_object_target(scope, object)?;
    let kind = match get_private_value(scope, object, TYPE_SLOT)?
        .to_rust_string_lossy(scope)
        .as_str()
    {
        "key" => ChunkType::Key,
        "delta" => ChunkType::Delta,
        _ => return None,
    };
    let timestamp = get_private_value(scope, object, TIMESTAMP_SLOT)?.number_value(scope)? as i64;
    let duration = get_private_value(scope, object, DURATION_SLOT)?;
    let duration = if duration.is_null() {
        None
    } else {
        Some(duration.number_value(scope)? as u64)
    };
    let backing = chunk_bytes(scope, object).get_backing_store();
    Some(ChunkClonePayload {
        kind,
        timestamp,
        duration,
        bytes: backing.iter().map(|byte| byte.get()).collect(),
    })
}

/// Inspect native chunk data without consulting author properties/getters.
pub fn is_key_chunk<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> bool {
    let target = moli_webapi_declare::web_api_object_target(scope, object)
        .expect("validated chunk argument");
    get_private_value(scope, target, TYPE_SLOT)
        .expect("encoded chunk type")
        .strict_equals(v8str(scope, "key").into())
}
