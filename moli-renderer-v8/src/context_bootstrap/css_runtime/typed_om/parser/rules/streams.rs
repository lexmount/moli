//! Snapshot the options before pulling the first chunk. Keep the stream and
//! copies of the chunks alive only through the pending read callbacks.
use super::*;
use crate::util::{set_null_prototype, v8str};
use moli_v8_util::{buffer_source_bytes_from_value, new_uint8_array_from_bytes};
use moli_webapi::streams::adapter::{
    apply_readable_stream_access_transition, begin_readable_stream_body_consumption,
    read_from_stream_as_promise, readable_stream_access_snapshot,
};

const STREAM: &str = "__moliCssInputStream";
const MODE: &str = "__moliCssInputMode";
const OPTIONS: &str = "__moliCssInputOptions";
const CHUNKS: &str = "__moliCssInputChunks";

#[derive(WebApiObject)]
#[webapi(plain)]
struct Input<'s> {
    #[webapi(slot = STREAM)]
    stream: v8::Local<'s, v8::Object>,
    #[webapi(slot = MODE)]
    mode: u32,
    #[webapi(slot = OPTIONS)]
    options: v8::Local<'s, v8::Array>,
    #[webapi(slot = CHUNKS)]
    chunks: v8::Local<'s, v8::Array>,
}

pub(super) fn read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'s, v8::Object>,
    options: Options,
    mode: Mode,
) -> Option<v8::Local<'s, v8::Promise>> {
    let mut pairs = Vec::new();
    for (key, decls) in options {
        pairs.push(v8_string(scope, &key)?.into());
        pairs.push(v8::Boolean::new(scope, decls).into());
    }
    let chunks = v8::Array::new(scope, 0);
    set_null_prototype(scope, chunks.into());
    let input = Input::new(stream, mode as u32, array(scope, &pairs, false), chunks)
        .bind(scope)
        .ok()?;
    if !begin_readable_stream_body_consumption(scope, stream) {
        throw_type_error(scope, "CSS source stream is locked");
        return None;
    }
    next(scope, input, stream)
}

fn unlock<'s>(scope: &mut v8::PinScope<'s, '_>, stream: v8::Local<'s, v8::Object>) {
    let transition = readable_stream_access_snapshot(scope, stream).plan_unlock();
    apply_readable_stream_access_transition(scope, stream, transition);
}

fn next<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    input: v8::Local<'s, v8::Object>,
    stream: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let fulfilled = v8::Function::builder(chunk)
        .data(input.into())
        .build(scope)?;
    let rejected = v8::Function::builder(error)
        .data(stream.into())
        .build(scope)?;
    let promise = read_from_stream_as_promise(scope, stream)?;
    moli_v8_util::js::pending::then2(scope, promise, fulfilled, rejected).ok()
}

fn error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue<'_, v8::Value>,
) {
    unlock(scope, args.data().try_into().expect("CSS source stream"));
    scope.throw_exception(args.get(0));
}

fn chunk<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let input = v8::Local::<v8::Object>::try_from(args.data()).expect("CSS source");
    let stream = get_private_object(scope, input, STREAM).expect("CSS source stream");
    let chunks = v8::Local::<v8::Array>::try_from(
        get_private_value(scope, input, CHUNKS).expect("CSS chunks"),
    )
    .expect("CSS chunk array");
    let Ok(result) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        unlock(scope, stream);
        throw_type_error(scope, "Invalid CSS source stream read result");
        return;
    };
    if result
        .get(scope, v8str(scope, "done").into())
        .is_some_and(|v| v.is_true())
    {
        unlock(scope, stream);
        if let Some(value) = finish(scope, input, chunks) {
            rv.set(value);
        }
        return;
    }
    let Some(value) = result.get(scope, v8str(scope, "value").into()) else {
        unlock(scope, stream);
        return;
    };
    let copy = if value.is_string() {
        Some(value)
    } else if value.is_uint8_array() {
        buffer_source_bytes_from_value(scope, value)
            .and_then(|bytes| new_uint8_array_from_bytes(scope, bytes))
            .map(Into::into)
    } else {
        None
    };
    let Some(copy) = copy else {
        unlock(scope, stream);
        throw_type_error(scope, "CSS input chunks must be strings or Uint8Arrays");
        return;
    };
    chunks.set_index(scope, chunks.length(), copy);
    if let Some(promise) = next(scope, input, stream) {
        rv.set(promise.into());
    }
}

fn finish<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    input: v8::Local<'s, v8::Object>,
    chunks: v8::Local<'s, v8::Array>,
) -> Option<v8::Local<'s, v8::Value>> {
    let index = get_private_value(scope, input, MODE)?.uint32_value(scope)?;
    let mode = [
        Mode::Stylesheet,
        Mode::Rules,
        Mode::Rule,
        Mode::Declarations,
    ]
    .into_iter()
    .find(|mode| *mode as u32 == index)?;
    let pairs = v8::Local::<v8::Array>::try_from(get_private_value(scope, input, OPTIONS)?).ok()?;
    let mut options = Options::new();
    for i in (0..pairs.length()).step_by(2) {
        options.insert(
            pairs.get_index(scope, i)?.to_rust_string_lossy(scope),
            pairs.get_index(scope, i + 1)?.is_true(),
        );
    }
    // UTF-8 code points and CSS tokens can both straddle chunk boundaries.
    let mut bytes = Vec::new();
    for i in 0..chunks.length() {
        let value = chunks.get_index(scope, i)?;
        if value.is_string() {
            bytes.extend_from_slice(value.to_rust_string_lossy(scope).as_bytes());
        } else {
            bytes.extend(buffer_source_bytes_from_value(scope, value)?);
        }
    }
    let css = String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes));
    parse(scope, &css, &options, mode)
}
