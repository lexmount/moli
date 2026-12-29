use super::*;
use crate::context_bootstrap::owner_promise::OwnerPromiseSink;

const TARGET: &str = "moli.webgpu.pendingTarget";
pub(super) struct Pending(OwnerPromiseSink);

impl Pending {
    pub(super) fn create<'s>(
        scope: &mut Scope<'s, '_>,
        target: Option<Obj<'s>>,
    ) -> Option<(Val<'s>, Self)> {
        Self::register(scope, target, false)
    }

    pub(super) fn register<'s>(
        scope: &mut Scope<'s, '_>,
        target: Option<Obj<'s>>,
        passive: bool,
    ) -> Option<(Val<'s>, Self)> {
        let resolver = v8::PromiseResolver::new(scope)?;
        let promise = resolver.get_promise(scope);
        if let Some(target) = target {
            attr(scope, promise.into(), TARGET, target.into());
        }
        let route = OwnerPromiseSink::bind(scope, resolver, passive)?;
        Some((promise.into(), Self(route)))
    }

    pub(super) fn send(self, result: Reply) {
        self.0
            .send(crate::context_bootstrap::OwnerPromiseResult::Gpu(Box::new(
                result,
            )));
    }
}

pub(crate) enum Reply {
    Adapter(Arc<Lease>, t::Limits, bool),
    Device(Arc<Device>, t::Limits),
    Lost(t::DeviceLostReason, String),
    Uncaptured(u64),
    Scope(Option<t::error::Error>),
    Compilation(t::CompilationInfo),
    Mapped(u64, Result<Vec<u8>, rt::BufferMapError>),
    Created,
    PipelineError(&'static str, String),
    Present(u64),
    Bitmap,
    Placeholder(crate::document_runtime::DomHandle),
    Unavailable,
    Done,
    Failed(&'static str, String),
}

impl std::fmt::Debug for Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("GPU")
            .field(&std::mem::discriminant(self))
            .finish()
    }
}

pub(super) fn reject<'s>(
    scope: &mut Scope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    name: &str,
    message: &str,
) {
    let error = if name == "TypeError" {
        let msg = v8_string(scope, message).unwrap_or_else(|| v8str(scope, "WebGPU error"));
        v8::Exception::type_error(scope, msg)
    } else {
        crate::context_bootstrap::new_dom_exception_value(scope, message, name)
    };
    let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
}

impl Reply {
    pub(crate) fn settle<'s>(
        self,
        scope: &mut Scope<'s, '_>,
        resolver: v8::Local<'s, v8::PromiseResolver>,
    ) {
        let promise = resolver.get_promise(scope);
        let target = get_private_object(scope, promise.into(), TARGET);
        if target.is_some() {
            attr(scope, promise.into(), TARGET, v8::undefined(scope).into());
        }
        let result = match self {
            Self::Adapter(lease, limits, fallback) => {
                device::adapter_object(scope, lease, &limits, fallback).map(Into::into)
            }
            Self::Device(device, limits) => target
                .and_then(|a| device::device_object(scope, a, device, &limits))
                .map(Into::into),
            Self::Lost(reason, message) => new(scope, "GPUDeviceLostInfo").map(|obj| {
                attr_str(scope, obj, "message", &message);
                attr_str(
                    scope,
                    obj,
                    "reason",
                    if reason == t::DeviceLostReason::Destroyed {
                        "destroyed"
                    } else {
                        "unknown"
                    },
                );
                obj.into()
            }),
            Self::Mapped(serial, data) => {
                let Some(buffer) = target.and_then(|t| lookup(scope, t)) else {
                    return;
                };
                if let State::Buffer(buffer) = &buffer.state
                    && let Err((name, msg)) = buffer.complete(serial, data)
                {
                    reject(scope, resolver, name, &msg);
                    return;
                }
                return_void(scope)
            }
            Self::Bitmap => {
                if let Some(canvas) = target {
                    canvas::present_bitmap(scope, canvas);
                }
                return_void(scope)
            }
            Self::Placeholder(handle) => {
                crate::native_bridge::element::display_canvas_placeholder(scope, handle);
                return_void(scope)
            }
            Self::Present(generation) => {
                if let Some(ctx) = target {
                    canvas::present(scope, ctx, generation);
                }
                return_void(scope)
            }
            Self::Uncaptured(wrapper) => {
                device::dispatch_errors(scope, wrapper);
                return_void(scope)
            }
            Self::Created => target.map(Into::into),
            Self::PipelineError(reason, message) => {
                if let Some(error) = new(scope, "GPUPipelineError")
                    && errors::init_pipeline_error(scope, error, &message, reason).is_some()
                {
                    let _ = moli_v8_util::js::pending::reject(scope, resolver, error.into());
                    return;
                }
                None
            }
            Self::Scope(Some(error)) => device::error_object(scope, error).map(Into::into),
            Self::Compilation(info) => target
                .and_then(|shader| device::compilation_info(scope, shader, info))
                .map(Into::into),
            Self::Scope(None) | Self::Unavailable => Some(v8::null(scope).into()),
            Self::Done => return_void(scope),
            Self::Failed(name, msg) => {
                reject(scope, resolver, name, &msg);
                return;
            }
        };
        if let Some(value) = result {
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, value);
        } else {
            reject(scope, resolver, "OperationError", "WebGPU operation failed");
        }
    }
}
