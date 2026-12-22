use super::super::initialize_simple_event_target;
use super::*;

pub(super) fn gpu<'s>(scope: &mut Scope<'s, '_>, method: &str, args: &Args<'s>) -> Option<Val<'s>> {
    if method == "getPreferredCanvasFormat" {
        return Some(
            v8str(
                scope,
                if cfg!(target_vendor = "apple") {
                    "bgra8unorm"
                } else {
                    "rgba8unorm"
                },
            )
            .into(),
        );
    }
    let opts = dict(scope, args.get(0))?;
    if !matches!(
        text(scope, opts, "featureLevel", "core")?.as_str(),
        "core" | "compatibility"
    ) {
        let (promise, reply) = Pending::create(scope, None)?;
        reply.send(Reply::Unavailable);
        return Some(promise);
    }
    let power_preference = match text(scope, opts, "powerPreference", "")?.as_str() {
        "low-power" => t::PowerPreference::LowPower,
        "high-performance" => t::PowerPreference::HighPerformance,
        "" => t::PowerPreference::None,
        _ => return invalid(scope, "Invalid powerPreference"),
    };
    let opts = rt::RequestAdapterOptions {
        power_preference,
        force_fallback_adapter: flag(scope, opts, "forceFallbackAdapter")?,
    };
    let (promise, reply) = Pending::create(scope, None)?;
    let client = if let Some(c) = scope.get_slot::<Arc<Client>>() {
        c.clone()
    } else {
        let Ok(client) = Client::start() else {
            reply.send(Reply::Unavailable);
            return Some(promise);
        };
        scope.set_slot(client.clone());
        client
    };
    let id = client.allocate(|hub| hub.adapters.process());
    let owner = client.clone();
    client.send(move |gpu| {
        if gpu
            .request_adapter(&opts, true, moli_webgpu::BACKENDS, id)
            .is_err()
        {
            owner.allocate(|hub| hub.adapters.free(id));
            reply.send(Reply::Unavailable);
        } else {
            let fallback = gpu.adapter_get_info(id).device_type == t::DeviceType::Cpu;
            reply.send(Reply::Adapter(
                owner.lease(Key::Adapter(id)),
                gpu.adapter_limits(id),
                fallback,
            ));
        }
    });
    Some(promise)
}

macro_rules! web_limits {
    ($($name:literal => $field:ident),* $(,)?) => {
        fn limits_object<'s>(scope: &mut Scope<'s, '_>, limits: &t::Limits) -> Option<Obj<'s>> {
            let obj = new(scope, "GPUSupportedLimits")?;
            $(
                let n = v8::Number::new(scope, limits.$field as f64);
                obj.define_own_property(
                    scope, v8str(scope, $name).into(), n.into(), v8::PropertyAttribute::READ_ONLY,
                )?;
            )*
            Some(obj)
        }

        fn required_limits(entries: Vec<(webidl::DomString, Limit)>) -> Option<t::Limits> {
            let mut limits = t::Limits::default();
            for (name, Limit(value)) in entries {
                let Some(v) = value else { continue };
                match name.0.as_str() {
                    $($name => {
                        let n = v.try_into().ok()?;
                        limits.$field = if $name.starts_with("min") {
                            if !v.is_power_of_two() { return None; }
                            limits.$field.min(n)
                        } else {
                            limits.$field.max(n)
                        };
                    })*
                    _ => return None,
                }
            }
            Some(limits)
        }
    }
}

// requiredLimits allows explicitly undefined entries.
struct Limit(Option<u64>);
impl<'s> webidl::WebIdlConverter<'s> for Limit {
    type Options = ();
    fn convert(
        scope: &mut Scope<'s, '_>,
        v: Val<'s>,
        context: webidl::Context,
        _: &(),
    ) -> Result<Self, webidl::WebIdlError> {
        if v.is_undefined() {
            return Ok(Self(None));
        }
        webidl::convert::<webidl::EnforceRangeUnsignedLongLong>(scope, v, context)
            .map(|n| Self(Some(n.0)))
    }
}

web_limits! {
    "maxTextureDimension1D" => max_texture_dimension_1d,
    "maxTextureDimension2D" => max_texture_dimension_2d,
    "maxTextureDimension3D" => max_texture_dimension_3d,
    "maxTextureArrayLayers" => max_texture_array_layers,
    "maxBindGroups" => max_bind_groups,
    "maxBindGroupsPlusVertexBuffers" => max_bind_groups_plus_vertex_buffers,
    "maxBindingsPerBindGroup" => max_bindings_per_bind_group,
    "maxDynamicUniformBuffersPerPipelineLayout" => max_dynamic_uniform_buffers_per_pipeline_layout,
    "maxDynamicStorageBuffersPerPipelineLayout" => max_dynamic_storage_buffers_per_pipeline_layout,
    "maxSampledTexturesPerShaderStage" => max_sampled_textures_per_shader_stage,
    "maxSamplersPerShaderStage" => max_samplers_per_shader_stage,
    "maxStorageBuffersPerShaderStage" => max_storage_buffers_per_shader_stage,
    "maxStorageTexturesPerShaderStage" => max_storage_textures_per_shader_stage,
    "maxStorageBuffersInVertexStage" => max_storage_buffers_in_vertex_stage,
    "maxStorageBuffersInFragmentStage" => max_storage_buffers_in_fragment_stage,
    "maxStorageTexturesInVertexStage" => max_storage_textures_in_vertex_stage,
    "maxStorageTexturesInFragmentStage" => max_storage_textures_in_fragment_stage,
    "maxImmediateSize" => max_immediate_size,
    "maxUniformBuffersPerShaderStage" => max_uniform_buffers_per_shader_stage,
    "maxUniformBufferBindingSize" => max_uniform_buffer_binding_size,
    "maxStorageBufferBindingSize" => max_storage_buffer_binding_size,
    "maxVertexBuffers" => max_vertex_buffers,
    "maxBufferSize" => max_buffer_size,
    "maxVertexAttributes" => max_vertex_attributes,
    "maxVertexBufferArrayStride" => max_vertex_buffer_array_stride,
    "maxInterStageShaderVariables" => max_inter_stage_shader_variables,
    "minUniformBufferOffsetAlignment" => min_uniform_buffer_offset_alignment,
    "minStorageBufferOffsetAlignment" => min_storage_buffer_offset_alignment,
    "maxColorAttachments" => max_color_attachments,
    "maxColorAttachmentBytesPerSample" => max_color_attachment_bytes_per_sample,
    "maxComputeWorkgroupStorageSize" => max_compute_workgroup_storage_size,
    "maxComputeInvocationsPerWorkgroup" => max_compute_invocations_per_workgroup,
    "maxComputeWorkgroupSizeX" => max_compute_workgroup_size_x,
    "maxComputeWorkgroupSizeY" => max_compute_workgroup_size_y,
    "maxComputeWorkgroupSizeZ" => max_compute_workgroup_size_z,
    "maxComputeWorkgroupsPerDimension" => max_compute_workgroups_per_dimension,
}

fn capabilities<'s>(scope: &mut Scope<'s, '_>, obj: Obj<'s>, limits: &t::Limits) -> Option<()> {
    let limits = limits_object(scope, limits)?;
    attr(scope, obj, "limits", limits.into());
    attr(scope, obj, "features", v8::Set::new(scope).into());
    Some(())
}

pub(super) fn adapter_object<'s>(
    scope: &mut Scope<'s, '_>,
    lease: Arc<Lease>,
    limits: &t::Limits,
    fallback: bool,
) -> Option<Obj<'s>> {
    let obj = new(scope, "GPUAdapter")?;
    let info = new(scope, "GPUAdapterInfo")?;
    for field in ["vendor", "architecture", "device", "description"] {
        attr_str(scope, info, field, "");
    }
    attr(
        scope,
        info,
        "isFallbackAdapter",
        v8::Boolean::new(scope, fallback).into(),
    );
    attr_num(scope, info, "subgroupMinSize", 4);
    attr_num(scope, info, "subgroupMaxSize", 128);
    attr(scope, obj, "info", info.into());
    capabilities(scope, obj, limits)?;
    bind(
        scope,
        obj,
        Object {
            lease: Some(lease),
            device: None,
            state: State::Adapter(Arc::default()),
        },
    );
    Some(obj)
}

fn request_device<'s>(
    scope: &mut Scope<'s, '_>,
    adapter: &Object,
    args: &Args<'s>,
) -> Option<Val<'s>> {
    let State::Adapter(used) = &adapter.state else {
        return None;
    };
    let Key::Adapter(adapter_id) = adapter.key()? else {
        return None;
    };
    let client = &adapter.lease.as_ref()?.client;
    let opts = dict(scope, args.get(0))?;
    let features = optional_items::<webidl::DomString>(scope, opts, "requiredFeatures")?;
    let limits = field(scope, opts, "requiredLimits")?;
    let limits = if limits.is_undefined() {
        Some(t::Limits::default())
    } else {
        required_limits(convert::<webidl::Record<webidl::DomString, Limit>>(scope, limits)?.0)
    };
    let (promise, reply) = Pending::create(scope, Some(args.this()))?;
    if !features.is_empty() {
        reply.send(Reply::Failed(
            "TypeError",
            "Unsupported WebGPU feature".into(),
        ));
    } else if let Some(required_limits) = limits {
        let used = Arc::clone(used);
        let desc = rt::DeviceDescriptor {
            required_limits,
            ..Default::default()
        };
        let owner = client.clone();
        client.send(move |gpu| {
            use std::sync::atomic::Ordering;
            // Device requests are serialized on this timeline. Only a
            // successful request consumes the adapter, even with concurrent
            // script calls made before either promise settles.
            if used.load(Ordering::Relaxed) {
                reply.send(Reply::Failed(
                    "OperationError",
                    "Adapter already consumed".into(),
                ));
                return;
            }
            let (id, queue) = owner.allocate(|h| (h.devices.process(), h.queues.process()));
            match gpu.adapter_request_device(
                adapter_id,
                &desc,
                t::Trace::Off,
                t::Features::empty(),
                id,
                queue,
            ) {
                Ok(_) => {
                    used.store(true, Ordering::Relaxed);
                    let device = Device {
                        id,
                        queue,
                        _device: owner.lease(Key::Device(id)),
                        _queue: owner.lease(Key::Queue(queue)),
                        client: owner,
                    };
                    reply.send(Reply::Device(Arc::new(device), gpu.device_limits(id)));
                }
                Err(e) => {
                    owner.allocate(|h| {
                        h.devices.free(id);
                        h.queues.free(queue);
                    });
                    reply.send(Reply::Failed("OperationError", format!("{e:?}")));
                }
            }
        });
    } else {
        reply.send(Reply::Failed(
            "OperationError",
            "Invalid required limit".into(),
        ));
    }
    Some(promise)
}

pub(super) fn device_object<'s>(
    scope: &mut Scope<'s, '_>,
    adapter: Obj<'s>,
    device: Arc<Device>,
    limits: &t::Limits,
) -> Option<Obj<'s>> {
    let obj = new(scope, "GPUDevice")?;
    initialize_simple_event_target(scope, obj);
    capabilities(scope, obj, limits)?;
    let info = get_private_value(scope, adapter, "info")?;
    attr(scope, obj, "adapterInfo", info);
    let queue = new(scope, "GPUQueue")?;
    bind(
        scope,
        queue,
        Object {
            lease: Some(device._queue.clone()),
            device: Some(device.clone()),
            state: State::Plain,
        },
    );
    attr(scope, obj, "queue", queue.into());
    let (promise, reply) = Pending::register(scope, None, true)?;
    attr(scope, obj, "lost", promise);
    let errors = Arc::new(Errors::default());
    bind(
        scope,
        obj,
        Object {
            lease: Some(device._device.clone()),
            device: Some(device.clone()),
            state: State::Device(errors.clone()),
        },
    );
    let wrapper = v8::Local::<v8::BigInt>::try_from(get_private_value(scope, obj, OBJECT_ID)?)
        .ok()?
        .u64_value()
        .0;
    errors.0.lock().wakeup = Some(Pending::register(scope, None, true)?.1);
    let errors = Arc::downgrade(&errors);
    let id = device.id;
    device.client.send(move |gpu| {
        gpu.device_on_uncaptured_error(
            id,
            Arc::new(move |error| {
                if let Some(errors) = errors.upgrade() {
                    let mut inbox = errors.0.lock();
                    if inbox.batch.len() < 256 {
                        inbox.batch.push(error);
                    }
                    if let Some(wakeup) = inbox.wakeup.take() {
                        wakeup.send(Reply::Uncaptured(wrapper));
                    }
                }
            }),
        );
        let observer = LossObserver(Some(reply));
        gpu.device_set_device_lost_closure(
            id,
            Box::new(move |reason, msg| observer.resolve(reason, msg)),
        );
    });
    Some(obj)
}

/// The backend may drop its notification without invoking it. In that case
/// release the owner resolver as well, even if JS retained the lost promise.
struct LossObserver(Option<Pending>);

impl LossObserver {
    fn resolve(mut self, reason: t::DeviceLostReason, message: String) {
        if let Some(reply) = self.0.take() {
            reply.send(Reply::Lost(reason, message));
        }
    }
}

impl Drop for LossObserver {
    fn drop(&mut self) {
        if let Some(reply) = self.0.take() {
            reply.send(Reply::Lost(t::DeviceLostReason::Unknown, String::new()));
        }
    }
}

/// Keep one passive owner wakeup per live device. Driver callbacks can batch
/// errors without holding a JS device alive or entering its realm.
#[derive(Default)]
pub(super) struct Errors(parking_lot::Mutex<Inbox>);

#[derive(Default)]
struct Inbox {
    batch: Vec<t::error::Error>,
    wakeup: Option<Pending>,
}

impl Drop for Errors {
    fn drop(&mut self) {
        if let Some(wakeup) = self.0.get_mut().wakeup.take() {
            wakeup.send(Reply::Done);
        }
    }
}

pub(super) fn dispatch_errors<'s>(scope: &mut Scope<'s, '_>, wrapper: u64) -> Option<()> {
    let store = scope.get_slot::<Store>()?.clone();
    let (obj, dev) = {
        let objects = store.borrow();
        let (weak, dev) = objects.wrappers.get(&wrapper)?;
        (weak.to_local(scope)?, dev.clone())
    };
    let State::Device(errors) = &dev.state else {
        return None;
    };
    let (_, wakeup) = Pending::register(scope, None, true)?;
    let batch = {
        let mut inbox = errors.0.lock();
        inbox.wakeup = Some(wakeup);
        std::mem::take(&mut inbox.batch)
    };
    for error in batch {
        let event = new(scope, "GPUUncapturedErrorEvent")?;
        let error = error_object(scope, error)?;
        super::super::events::initialize_event_object(
            scope,
            event,
            "uncapturederror",
            false,
            false,
        );
        super::super::mark_event_trusted(scope, event);
        attr(scope, event, "error", error.into());
        super::super::dispatch_simple_event_target_event(scope, obj, "uncapturederror", event);
    }
    Some(())
}

pub(super) fn call<'s>(
    scope: &mut Scope<'s, '_>,
    obj: &Object,
    method: &str,
    args: &Args<'s>,
) -> Option<Val<'s>> {
    if method == "requestDevice" {
        return request_device(scope, obj, args);
    }
    let dev = obj.device()?;
    let id = dev.id;
    let client = &dev.client;
    match method {
        "destroy" => {
            buffer::unmap_device(scope, dev);
            client.send(move |gpu| gpu.device_destroy(id));
        }
        "pushErrorScope" => {
            let filter = match string(scope, args.get(0))?.as_str() {
                "validation" => t::error::ErrorFilter::Validation,
                "out-of-memory" => t::error::ErrorFilter::OutOfMemory,
                "internal" => t::error::ErrorFilter::Internal,
                _ => return invalid(scope, "Unknown WebGPU error filter"),
            };
            client.send(move |gpu| gpu.device_push_error_scope(id, filter));
        }
        "popErrorScope" => {
            let (promise, reply) = Pending::create(scope, None)?;
            client.send(move |gpu| {
                reply.send(match gpu.device_pop_error_scope(id) {
                    Ok(error) => Reply::Scope(error),
                    Err(_) => Reply::Failed("OperationError", "No error scope to pop".into()),
                })
            });
            return Some(promise);
        }
        "getCompilationInfo" => {
            let Key::Shader(shader) = obj.key()? else {
                return None;
            };
            let (promise, reply) = Pending::create(scope, Some(args.this()))?;
            client.send(move |gpu| {
                reply.send(Reply::Compilation(
                    gpu.shader_module_compilation_info(shader),
                ))
            });
            return Some(promise);
        }
        _ => {
            let desc = dict(scope, args.get(0))?;
            let label = text(scope, desc, "label", "")?;
            let resource = match method {
                "createBuffer" => buffer::create(scope, dev, desc)?,
                "createSampler" | "createTexture" => texture::create(scope, dev, method, desc)?,
                "createShaderModule" => {
                    let code = text(scope, desc, "code", "")?;
                    let utf16_source = (!code.is_ascii())
                        .then(|| v8_string(scope, &code))
                        .flatten();
                    let shader = client.allocate(|h| h.shader_modules.process());
                    client.send(move |gpu| {
                        gpu.device_create_shader_module(
                            id,
                            &rt::ShaderModuleDescriptor {
                                label: None,
                                code: code.into(),
                            },
                            shader,
                        )
                    });
                    let result = wrap(
                        scope,
                        "GPUShaderModule",
                        dev,
                        Key::Shader(shader),
                        State::Plain,
                    )?;
                    if let Some(source) = utf16_source {
                        attr(scope, result, "moli.webgpu.source", source.into());
                    }
                    result
                }
                "createCommandEncoder" => commands::encoder(scope, dev)?,
                "createComputePipeline"
                | "createRenderPipeline"
                | "createComputePipelineAsync"
                | "createRenderPipelineAsync" => {
                    return pipeline::pipeline(scope, dev, method, desc, &label);
                }
                _ => pipeline::bindings(scope, dev, method, desc)?,
            };
            attr_str(scope, resource, "label", &label);
            return Some(resource.into());
        }
    }
    return_void(scope)
}

pub(super) fn error_object<'s>(
    scope: &mut Scope<'s, '_>,
    error: t::error::Error,
) -> Option<Obj<'s>> {
    let kind = match error {
        t::error::Error::Validation { .. } => "GPUValidationError",
        t::error::Error::OutOfMemory { .. } => "GPUOutOfMemoryError",
        _ => "GPUInternalError",
    };
    let obj = new(scope, kind)?;
    attr_str(scope, obj, "message", &error.to_string());
    Some(obj)
}

pub(super) fn compilation_info<'s>(
    scope: &mut Scope<'s, '_>,
    shader: Obj<'s>,
    info: t::CompilationInfo,
) -> Option<Obj<'s>> {
    let obj = new(scope, "GPUCompilationInfo")?;
    let source =
        get_private_value(scope, shader, "moli.webgpu.source").and_then(|v| string(scope, v));
    let messages = v8::Array::new(scope, info.messages.len() as i32);
    for (i, msg) in info.messages.into_iter().enumerate() {
        let m = new(scope, "GPUCompilationMessage")?;
        attr_str(scope, m, "message", &msg.message);
        attr_str(
            scope,
            m,
            "type",
            match msg.message_type {
                t::CompilationMessageType::Error => "error",
                t::CompilationMessageType::Warning => "warning",
                t::CompilationMessageType::Info => "info",
            },
        );
        let loc = msg.location.map(|mut l| {
            if let Some(source) = &source {
                let utf = l.to_utf16(source);
                l.offset = utf.offset;
                l.length = utf.length;
                l.line_position = utf.line_position;
            }
            l
        });
        attr_num(scope, m, "lineNum", loc.map_or(0, |l| l.line_number));
        attr_num(scope, m, "linePos", loc.map_or(0, |l| l.line_position));
        attr_num(scope, m, "offset", loc.map_or(0, |l| l.offset));
        attr_num(scope, m, "length", loc.map_or(0, |l| l.length));
        messages.set_index(scope, i as u32, m.into())?;
    }
    attr(scope, obj, "messages", messages.into());
    Some(obj)
}
