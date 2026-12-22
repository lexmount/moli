//! Script-side WebGPU. Native wrappers are realm-local. Only IDs and owned
//! descriptors cross the device timeline, never a V8 handle or page pointer.
use super::*;
use crate::util::get_private_object;
use moli_webgpu::{Client, Lease, Resource as Key, id, remote as rt, types as t};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

mod buffer;
pub(crate) use buffer::DETACH_KEY;
pub(crate) mod canvas;
mod commands;
mod device;
mod pipeline;
mod read;
mod tasks;
mod texture;
use read::*;
use tasks::Pending;
pub(crate) use tasks::Reply;

pub(crate) struct Device {
    client: Arc<Client>,
    id: id::DeviceId,
    queue: id::QueueId,
    _device: Arc<Lease>,
    _queue: Arc<Lease>,
}

impl Device {
    /// Front-end validation participates in the same scope stack as
    /// backend validation, ordered with pushErrorScope and popErrorScope.
    fn validation_error(&self, method: &'static str, message: &'static str) {
        let id = self.id;
        self.client
            .send(move |gpu| gpu.device_handle_error(id, Validation(message), None, method));
    }
}

#[derive(Debug)]
struct Validation(&'static str);

impl std::fmt::Display for Validation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Validation {}
impl t::error::WebGpuError for Validation {
    fn webgpu_error_type(&self) -> t::error::ErrorType {
        t::error::ErrorType::Validation
    }
}

enum State {
    Plain,
    Adapter(Arc<std::sync::atomic::AtomicBool>),
    Device(Arc<device::Errors>),
    Buffer(buffer::Buffer),
    Texture(texture::Texture),
    Commands(commands::Writes),
    Canvas(canvas::Context),
    Placeholder(canvas::Surface),
}

struct Object {
    lease: Option<Arc<Lease>>,
    device: Option<Arc<Device>>,
    state: State,
}

impl Object {
    fn key(&self) -> Option<Key> {
        Some(self.lease.as_ref()?.key)
    }
    fn device(&self) -> Option<&Arc<Device>> {
        self.device.as_ref()
    }
}

#[derive(Default)]
struct Objects {
    next: u64,
    wrappers: std::collections::HashMap<u64, (v8::Weak<v8::Object>, Rc<Object>)>,
}

type Store = Rc<RefCell<Objects>>;
const OBJECT_ID: &str = "moli.webgpu.identity";

fn bind(scope: &mut Scope<'_, '_>, obj: Obj<'_>, value: Object) {
    let store = if let Some(store) = scope.get_slot::<Store>() {
        store.clone()
    } else {
        let store = Store::default();
        scope.set_slot(store.clone());
        store
    };
    let id = {
        let mut s = store.borrow_mut();
        s.next += 1;
        s.next
    };
    set_private_value(
        scope,
        obj,
        OBJECT_ID,
        v8::BigInt::new_from_u64(scope, id).into(),
    );
    let owner = Rc::downgrade(&store);
    let weak = v8::Weak::with_finalizer(
        scope,
        obj,
        Box::new(move |_| {
            if let Some(owner) = owner.upgrade() {
                owner.borrow_mut().wrappers.remove(&id);
            }
        }),
    );
    store
        .borrow_mut()
        .wrappers
        .insert(id, (weak, Rc::new(value)));
}

fn lookup<'s>(scope: &mut Scope<'s, '_>, obj: Obj<'s>) -> Option<Rc<Object>> {
    let id = v8::Local::<v8::BigInt>::try_from(get_private_value(scope, obj, OBJECT_ID)?)
        .ok()?
        .u64_value()
        .0;
    scope
        .get_slot::<Store>()?
        .borrow()
        .wrappers
        .get(&id)
        .map(|(_, data)| data.clone())
}

fn key<'s>(scope: &mut Scope<'s, '_>, value: Val<'s>) -> Option<Key> {
    let result = Obj::try_from(value)
        .ok()
        .and_then(|o| lookup(scope, o))
        .and_then(|s| s.key());
    if result.is_none() {
        throw_type_error(scope, "Expected a WebGPU resource");
    }
    result
}

fn wrap<'s>(
    scope: &mut Scope<'s, '_>,
    name: &str,
    device: &Arc<Device>,
    key: Key,
    state: State,
) -> Option<Obj<'s>> {
    let lease = device.client.lease(key);
    let obj = new(scope, name)?;
    bind(
        scope,
        obj,
        Object {
            lease: Some(lease),
            device: Some(device.clone()),
            state,
        },
    );
    Some(obj)
}

pub(super) use device::request_adapter;

pub(super) fn map_state<'s>(scope: &mut Scope<'s, '_>, obj: Obj<'s>) -> Option<&'static str> {
    let obj = lookup(scope, obj)?;
    let State::Buffer(buffer) = &obj.state else {
        return None;
    };
    Some(buffer.map_state())
}

pub(super) fn dispatch<'s>(
    scope: &mut Scope<'s, '_>,
    interface: &str,
    method: &'static str,
    args: &Args<'s>,
) -> Option<Val<'s>> {
    if matches!(
        method,
        "createQuerySet"
            | "createRenderBundleEncoder"
            | "importExternalTexture"
            | "resolveQuerySet"
            | "writeTimestamp"
            | "executeBundles"
            | "beginOcclusionQuery"
            | "endOcclusionQuery"
    ) {
        webidl::throw_dom_exception(scope, "NotSupportedError", "Unsupported WebGPU operation");
        return None;
    }
    let Some(obj) = lookup(scope, args.this()) else {
        return invalid(scope, "Illegal invocation");
    };
    match interface {
        "GPUAdapter" | "GPUDevice" | "GPUShaderModule" => device::call(scope, &obj, method, args),
        "GPUBuffer" => buffer::call(scope, &obj, method, args),
        "GPUTexture" => texture::call(scope, &obj, method, args),
        "GPUComputePipeline" | "GPURenderPipeline" => pipeline::group_layout(scope, &obj, args),
        _ => commands::call(scope, &obj, method, args),
    }
}
