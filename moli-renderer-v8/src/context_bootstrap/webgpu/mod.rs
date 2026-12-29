//! WebGPU's WebIDL surface is available in secure contexts with or without
//! a native backend. Only the webgpu feature links the device implementation.
use crate::util::{get_private_value, set_private_value, throw_type_error, v8_string, v8str};
use crate::webidl;
use moli_webapi::webgpu as api;

#[cfg(feature = "webgpu")]
mod backend;
#[cfg(feature = "webgpu")]
pub(crate) use backend::{DETACH_KEY, Reply};
#[cfg(not(feature = "webgpu"))]
mod facade;
pub(crate) use backend::canvas;
#[cfg(not(feature = "webgpu"))]
use facade as backend;
mod bindings;
mod errors;
pub(super) use errors::constructor_template;
mod feature_set;
mod limits;
mod read;
pub(crate) use bindings::{install, namespace_getter};
use read::*;

type Scope<'s, 'i> = v8::PinScope<'s, 'i>;
type Obj<'s> = v8::Local<'s, v8::Object>;
type Val<'s> = v8::Local<'s, v8::Value>;
type Args<'s> = v8::FunctionCallbackArguments<'s>;

fn new<'s>(scope: &mut Scope<'s, '_>, name: &str) -> Option<Obj<'s>> {
    api::descriptor(name)?.new_instance(scope).ok()
}

fn return_void<'s>(scope: &mut Scope<'s, '_>) -> Option<Val<'s>> {
    Some(v8::undefined(scope).into())
}

fn unavailable<'s>(scope: &mut Scope<'s, '_>) -> Option<Val<'s>> {
    let resolver = v8::PromiseResolver::new(scope)?;
    moli_v8_util::js::pending::resolve(scope, resolver, v8::null(scope).into()).ok()?;
    Some(resolver.get_promise(scope).into())
}
