//! WebGPU's device timeline. Only owned descriptors, resource IDs and bytes
//! cross the channel. The remote hub never leaves its owning thread.
#![cfg(feature = "webgpu")]

mod readback;
pub use readback::Readback;
pub use wgpu_core_remote::{global::Global, map_buffer_access_error};
pub use wgpu_core_remote_types::{self as remote, id};
pub use wgpu_types as types;

use parking_lot::Mutex;
use remote::identity::IdentityHub;
use std::{
    sync::{Arc, Weak, mpsc},
    time::{Duration, Instant},
};
use wgpu_core::instance::Instance;

type Command = Box<dyn FnOnce(&Global) + Send>;

pub const BACKENDS: types::Backends = types::Backends::PRIMARY;

/// Intersect the stable browser surface with what our WGSL frontend
/// accepts. No adapter or GPU thread is needed to read this property.
pub fn wgsl_language_features() -> impl Iterator<Item = &'static str> {
    use wgpu_core::naga::front::wgsl::ImplementedLanguageExtension as Extension;
    Extension::all()
        .iter()
        .filter_map(|&extension| match extension {
            Extension::ReadOnlyAndReadWriteStorageTextures
            | Extension::Packed4x8IntegerDotProduct
            | Extension::PointerCompositeAccess => Some(extension.to_ident()),
            _ => None,
        })
}

fn instance() -> Arc<Instance> {
    static INSTANCE: Mutex<Weak<Instance>> = Mutex::new(Weak::new());
    let mut slot = INSTANCE.lock();
    if let Some(instance) = slot.upgrade() {
        return instance;
    }
    let mut desc = types::InstanceDescriptor::new_without_display_handle();
    desc.backends = BACKENDS;
    let instance = Instance::new("Moli WebGPU", desc, None);
    *slot = Arc::downgrade(&instance);
    instance
}

fn serve(commands: mpsc::Receiver<Command>) {
    let gpu = Global::from_instance(instance());
    // Sleep indefinitely when there are no submissions. Poll between batches
    // even under sustained producer traffic so map callbacks cannot starve.
    let mut idle = true;
    loop {
        let first = if idle {
            let Ok(command) = commands.recv() else { break };
            Some(command)
        } else {
            match commands.recv_timeout(Duration::from_millis(1)) {
                Ok(command) => Some(command),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => None,
            }
        };
        let start = Instant::now();
        for cmd in first.into_iter().chain(commands.try_iter()) {
            cmd(&gpu);
            if start.elapsed() >= Duration::from_millis(1) {
                break;
            }
        }
        idle = gpu.poll_all_devices(false).unwrap_or(true);
    }
}

/// A client and its matching remote hub share one ID namespace. Resource
/// disposal is ordered on the same stream as use, including finalizers.
pub struct Client {
    tx: mpsc::Sender<Command>,
    ids: Mutex<IdentityHub>,
}

impl Client {
    pub fn start() -> std::io::Result<Arc<Self>> {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("webgpu".into())
            .spawn(move || serve(rx))?;
        Ok(Arc::new(Self {
            tx,
            ids: Mutex::new(IdentityHub::new()),
        }))
    }

    pub fn allocate<I>(&self, f: impl FnOnce(&IdentityHub) -> I) -> I {
        f(&self.ids.lock())
    }

    pub fn send(&self, command: impl FnOnce(&Global) + Send + 'static) {
        let _ = self.tx.send(Box::new(command));
    }

    pub fn lease(self: &Arc<Self>, key: Resource) -> Arc<Lease> {
        Arc::new(Lease {
            client: self.clone(),
            key,
        })
    }
}

/// An ID stays valid while it is referenced by a wrapper or an unpublished
/// canvas frame. Remote resource removal precedes reuse of its slot.
pub struct Lease {
    pub client: Arc<Client>,
    pub key: Resource,
}

macro_rules! resources {
    ($($kind:ident($id:ident) => $table:ident, $remove:ident;)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Resource {
            $($kind(id::$id),)+
        }
        impl Drop for Lease {
            fn drop(&mut self) {
                let key = self.key;
                // A requestDevice already in the queue can allocate on
                // the device thread before this removal runs. Keep the ID
                // reserved until its previous generation leaves the hub.
                let owner = self.client.clone();
                self.client.send(move |gpu| match key {
                    $(Resource::$kind(id) => {
                        gpu.$remove(id);
                        owner.ids.lock().$table.free(id);
                    },)+
                });
            }
        }
    };
}

resources! {
    Adapter(AdapterId) => adapters, adapter_remove;
    Device(DeviceId) => devices, device_remove;
    Queue(QueueId) => queues, queue_remove;
    Buffer(BufferId) => buffers, buffer_remove;
    Texture(TextureId) => textures, texture_remove;
    View(TextureViewId) => texture_views, texture_view_remove;
    Sampler(SamplerId) => samplers, sampler_remove;
    Shader(ShaderModuleId) => shader_modules, shader_module_remove;
    PipelineLayout(PipelineLayoutId) => pipeline_layouts, pipeline_layout_remove;
    GroupLayout(BindGroupLayoutId) => bind_group_layouts, bind_group_layout_remove;
    Group(BindGroupId) => bind_groups, bind_group_remove;
    Compute(ComputePipelineId) => compute_pipelines, compute_pipeline_remove;
    Render(RenderPipelineId) => render_pipelines, render_pipeline_remove;
    Encoder(CommandEncoderId) => command_encoders, command_encoder_remove;
    ComputePass(ComputePassEncoderId) => compute_passes, compute_pass_remove;
    RenderPass(RenderPassEncoderId) => render_passes, render_pass_remove;
    Command(CommandBufferId) => command_buffers, command_buffer_remove;
}

#[cfg(test)]
mod tests;
