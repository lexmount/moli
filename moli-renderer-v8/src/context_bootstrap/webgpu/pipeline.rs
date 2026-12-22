use super::*;
use rt::{binding_model as b, ffi::FfiOption as F, pipelines as p};

fn stage<'s>(
    scope: &mut Scope<'s, '_>,
    desc: Obj<'s>,
) -> Option<p::ProgrammableStageDescriptor<'static>> {
    let Key::Shader(module) = resource(scope, desc, "module")? else {
        return invalid(scope, "Expected a GPUShaderModule");
    };
    let entry = field(scope, desc, "entryPoint")?;
    let entry_point = if entry.is_undefined() {
        None
    } else {
        Some(string(scope, entry)?.into())
    };
    let mut stage = p::ProgrammableStageDescriptor {
        module,
        entry_point,
        constants: Default::default(),
    };
    let constants = field(scope, desc, "constants")?;
    if !constants.is_undefined() {
        let record =
            convert::<webidl::Record<webidl::UsvString, webidl::Double>>(scope, constants)?;
        stage
            .constants
            .extend(record.0.into_iter().map(|(key, value)| (key.0, value.0)));
    }
    Some(stage)
}

fn vertex_buffer<'s>(
    scope: &mut Scope<'s, '_>,
    d: Obj<'s>,
) -> Option<p::VertexBufferLayout<'static>> {
    let mut attributes = vec![];
    for v in items(scope, d, "attributes")? {
        let a = dict(scope, v)?;
        attributes.push(t::VertexAttribute {
            format: option(scope, a, "format", "")?,
            offset: uint(scope, a, "offset", 0u64)?,
            shader_location: uint(scope, a, "shaderLocation", 0u32)?,
        });
    }
    Some(p::VertexBufferLayout {
        array_stride: uint(scope, d, "arrayStride", 0u64)?,
        step_mode: option(scope, d, "stepMode", "vertex")?,
        attributes: attributes.into(),
    })
}

fn blend_component<'s>(
    scope: &mut Scope<'s, '_>,
    desc: Obj<'s>,
    name: &'static str,
) -> Option<t::BlendComponent> {
    let d = member(scope, desc, name)?;
    Some(t::BlendComponent {
        src_factor: option(scope, d, "srcFactor", "one")?,
        dst_factor: option(scope, d, "dstFactor", "zero")?,
        operation: option(scope, d, "operation", "add")?,
    })
}

fn stencil_face<'s>(
    scope: &mut Scope<'s, '_>,
    d: Obj<'s>,
    name: &'static str,
) -> Option<t::StencilFaceState> {
    let face = member(scope, d, name)?;
    Some(t::StencilFaceState {
        compare: option(scope, face, "compare", "always")?,
        depth_fail_op: option(scope, face, "depthFailOp", "keep")?,
        fail_op: option(scope, face, "failOp", "keep")?,
        pass_op: option(scope, face, "passOp", "keep")?,
    })
}

fn depth_stencil<'s>(scope: &mut Scope<'s, '_>, d: Obj<'s>) -> Option<t::DepthStencilState> {
    let bias = field(scope, d, "depthBias")?;
    let constant = signed(scope, bias)?;
    let clamp = field(scope, d, "depthBiasClamp")?;
    let clamp = float(scope, clamp, 0.)?;
    let slope_scale = field(scope, d, "depthBiasSlopeScale")?;
    let slope_scale = float(scope, slope_scale, 0.)?;
    let depth_compare = optional(scope, d, "depthCompare")?;
    let write = field(scope, d, "depthWriteEnabled")?;
    Some(t::DepthStencilState {
        format: option(scope, d, "format", "")?,
        depth_write_enabled: (!write.is_undefined()).then(|| write.boolean_value(scope)),
        depth_compare,
        stencil: t::StencilState {
            back: stencil_face(scope, d, "stencilBack")?,
            front: stencil_face(scope, d, "stencilFront")?,
            read_mask: uint(scope, d, "stencilReadMask", u32::MAX)?,
            write_mask: uint(scope, d, "stencilWriteMask", u32::MAX)?,
        },
        bias: t::DepthBiasState {
            constant,
            slope_scale,
            clamp,
        },
    })
}

fn render<'s>(
    scope: &mut Scope<'s, '_>,
    desc: Obj<'s>,
    layout: Option<id::PipelineLayoutId>,
) -> Option<p::RenderPipelineDescriptor<'static>> {
    let v = member(scope, desc, "vertex")?;
    let mut buffers = vec![];
    for value in optional_items::<Val>(scope, v, "buffers")? {
        buffers.push(if value.is_null() {
            None
        } else {
            let d = dict(scope, value)?;
            Some(vertex_buffer(scope, d)?)
        });
    }
    let vertex = p::VertexState {
        stage: stage(scope, v)?,
        buffers: buffers.into(),
    };
    let f = field(scope, desc, "fragment")?;
    let fragment = if f.is_undefined() {
        None
    } else {
        let f = dict(scope, f)?;
        let mut targets = vec![];
        for value in items(scope, f, "targets")? {
            if value.is_null() {
                targets.push(None);
                continue;
            }
            let d = dict(scope, value)?;
            let blend = field(scope, d, "blend")?;
            let blend = if blend.is_undefined() {
                None
            } else {
                let b = dict(scope, blend)?;
                Some(t::BlendState {
                    color: blend_component(scope, b, "color")?,
                    alpha: blend_component(scope, b, "alpha")?,
                })
            };
            targets.push(Some(t::ColorTargetState {
                format: option(scope, d, "format", "")?,
                blend,
                write_mask: t::ColorWrites::from_bits(uint(scope, d, "writeMask", 15u32)?)?,
            }));
        }
        Some(p::FragmentState {
            stage: stage(scope, f)?,
            targets: targets.into(),
        })
    };
    let prim = member(scope, desc, "primitive")?;
    let cull_mode = match text(scope, prim, "cullMode", "none")?.as_str() {
        "none" => None,
        "front" => Some(t::Face::Front),
        "back" => Some(t::Face::Back),
        _ => return invalid(scope, "Invalid cullMode"),
    };
    let primitive = t::PrimitiveState {
        topology: option(scope, prim, "topology", "triangle-list")?,
        front_face: option(scope, prim, "frontFace", "ccw")?,
        strip_index_format: optional(scope, prim, "stripIndexFormat")?,
        cull_mode,
        unclipped_depth: flag(scope, prim, "unclippedDepth")?,
        ..Default::default()
    };
    let ms = member(scope, desc, "multisample")?;
    let multisample = t::MultisampleState {
        count: uint(scope, ms, "count", 1u32)?,
        mask: uint(scope, ms, "mask", u32::MAX)? as u64,
        alpha_to_coverage_enabled: flag(scope, ms, "alphaToCoverageEnabled")?,
    };
    let depth = field(scope, desc, "depthStencil")?;
    let depth_stencil = if depth.is_undefined() {
        None
    } else {
        let d = dict(scope, depth)?;
        Some(depth_stencil(scope, d)?)
    };
    Some(p::RenderPipelineDescriptor {
        label: None,
        layout,
        vertex,
        fragment,
        primitive,
        multisample,
        depth_stencil,
    })
}

pub(super) fn pipeline<'s>(
    scope: &mut Scope<'s, '_>,
    dev: &Arc<Device>,
    method: &str,
    desc: Obj<'s>,
    label: &str,
) -> Option<Val<'s>> {
    let layout = field(scope, desc, "layout")?;
    let layout = if layout.is_string() && string(scope, layout)? == "auto" {
        None
    } else {
        let Key::PipelineLayout(id) = key(scope, layout)? else {
            return invalid(scope, "Expected a GPUPipelineLayout");
        };
        Some(id)
    };
    let device = dev.id;
    let asynchronous = method.ends_with("Async");
    let (kind, key, command): (&str, Key, Box<dyn FnOnce(&moli_webgpu::Global) + Send>) =
        if method.contains("Compute") {
            let compute = member(scope, desc, "compute")?;
            let d = p::ComputePipelineDescriptor {
                label: None,
                layout,
                stage: stage(scope, compute)?,
            };
            let id = dev.client.allocate(|h| h.compute_pipelines.process());
            (
                "GPUComputePipeline",
                Key::Compute(id),
                Box::new(move |g| g.device_create_compute_pipeline(device, &d, id)),
            )
        } else {
            let d = render(scope, desc, layout)?;
            let id = dev.client.allocate(|h| h.render_pipelines.process());
            (
                "GPURenderPipeline",
                Key::Render(id),
                Box::new(move |g| g.device_create_render_pipeline(device, &d, id)),
            )
        };
    if asynchronous {
        let obj = wrap(scope, kind, dev, key, State::Plain)?;
        attr_str(scope, obj, "label", label);
        let (promise, reply) = Pending::create(scope, Some(obj))?;
        dev.client.send(move |g| {
            // Async creation rejects the promise rather than reporting
            // validation failures to the caller's device error scopes.
            g.device_push_error_scope(device, t::error::ErrorFilter::Internal);
            g.device_push_error_scope(device, t::error::ErrorFilter::Validation);
            command(g);
            let validation = g.device_pop_error_scope(device);
            let internal = g.device_pop_error_scope(device);
            reply.send(match (validation, internal) {
                (Ok(None), Ok(None)) => Reply::Created,
                (Ok(Some(error)), _) => Reply::PipelineError("validation", error.to_string()),
                (_, Ok(Some(error))) => Reply::PipelineError("internal", error.to_string()),
                _ => Reply::PipelineError("internal", "Pipeline creation failed".into()),
            });
        });
        Some(promise)
    } else {
        dev.client.send(command);
        let obj = wrap(scope, kind, dev, key, State::Plain)?;
        attr_str(scope, obj, "label", label);
        Some(obj.into())
    }
}

pub(super) fn group_layout<'s>(
    scope: &mut Scope<'s, '_>,
    obj: &Object,
    args: &Args<'s>,
) -> Option<Val<'s>> {
    let index = integer(scope, args.get(0), 0u32)?;
    let dev = obj.device()?;
    let id = dev.client.allocate(|h| h.bind_group_layouts.process());
    match obj.key()? {
        Key::Render(p) => dev
            .client
            .send(move |g| g.render_pipeline_get_bind_group_layout(p, index, id)),
        Key::Compute(p) => dev
            .client
            .send(move |g| g.compute_pipeline_get_bind_group_layout(p, index, id)),
        _ => return None,
    }
    wrap(
        scope,
        "GPUBindGroupLayout",
        dev,
        Key::GroupLayout(id),
        State::Plain,
    )
    .map(Into::into)
}

fn layout_entry<'s>(scope: &mut Scope<'s, '_>, d: Obj<'s>) -> Option<b::BindGroupLayoutEntry> {
    let mut entry = b::BindGroupLayoutEntry {
        binding: uint(scope, d, "binding", 0u32)?,
        visibility: t::ShaderStagesWebGPU::from_bits(uint(scope, d, "visibility", 0u32)?)?,
        buffer: F::None,
        sampler: F::None,
        texture: F::None,
        storage_texture: F::None,
        external_texture: false,
    };
    if let Ok(o) = Obj::try_from(field(scope, d, "buffer")?) {
        let ty = match text(scope, o, "type", "uniform")?.as_str() {
            "uniform" => t::BufferBindingType::Uniform,
            "storage" => t::BufferBindingType::Storage { read_only: false },
            "read-only-storage" => t::BufferBindingType::Storage { read_only: true },
            _ => return invalid(scope, "Invalid buffer binding type"),
        };
        entry.buffer = F::Some(b::BufferBindingLayout {
            ty,
            has_dynamic_offset: flag(scope, o, "hasDynamicOffset")?,
            min_binding_size: t::BufferSize::new(uint(scope, o, "minBindingSize", 0u64)?),
        });
    }
    if let Ok(o) = Obj::try_from(field(scope, d, "sampler")?) {
        entry.sampler = F::Some(b::SamplerBindingLayout {
            ty: option(scope, o, "type", "filtering")?,
        });
    }
    if let Ok(o) = Obj::try_from(field(scope, d, "texture")?) {
        let sample_type = match text(scope, o, "sampleType", "float")?.as_str() {
            "float" => t::TextureSampleType::Float { filterable: true },
            "unfilterable-float" => t::TextureSampleType::Float { filterable: false },
            "sint" => t::TextureSampleType::Sint,
            "uint" => t::TextureSampleType::Uint,
            "depth" => t::TextureSampleType::Depth,
            _ => return invalid(scope, "Unknown texture sample type"),
        };
        entry.texture = F::Some(b::TextureBindingLayout {
            sample_type,
            view_dimension: option(scope, o, "viewDimension", "2d")?,
            multisampled: flag(scope, o, "multisampled")?,
        });
    }
    if let Ok(o) = Obj::try_from(field(scope, d, "storageTexture")?) {
        entry.storage_texture = F::Some(b::StorageTextureBindingLayout {
            access: option(scope, o, "access", "write-only")?,
            format: option(scope, o, "format", "")?,
            view_dimension: option(scope, o, "viewDimension", "2d")?,
        });
    }
    Some(entry)
}

pub(super) fn bindings<'s>(
    scope: &mut Scope<'s, '_>,
    dev: &Arc<Device>,
    method: &str,
    desc: Obj<'s>,
) -> Option<Obj<'s>> {
    let device = dev.id;
    let client = &dev.client;
    match method {
        "createPipelineLayout" => {
            let mut layouts = vec![];
            for v in items(scope, desc, "bindGroupLayouts")? {
                if v.is_null() {
                    layouts.push(None);
                    continue;
                }
                let Key::GroupLayout(id) = key(scope, v)? else {
                    return invalid(scope, "Expected a GPUBindGroupLayout");
                };
                layouts.push(Some(id));
            }
            let d = rt::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: layouts.into(),
                immediate_size: 0,
            };
            let id = client.allocate(|h| h.pipeline_layouts.process());
            client.send(move |g| g.device_create_pipeline_layout(device, &d, id));
            wrap(
                scope,
                "GPUPipelineLayout",
                dev,
                Key::PipelineLayout(id),
                State::Plain,
            )
        }
        "createBindGroupLayout" => {
            let mut entries = vec![];
            for value in items(scope, desc, "entries")? {
                let d = dict(scope, value)?;
                entries.push(layout_entry(scope, d)?);
            }
            let d = b::BindGroupLayoutDescriptor {
                label: None,
                entries: entries.into(),
            };
            let id = client.allocate(|h| h.bind_group_layouts.process());
            client.send(move |g| g.device_create_bind_group_layout(device, &d, id));
            wrap(
                scope,
                "GPUBindGroupLayout",
                dev,
                Key::GroupLayout(id),
                State::Plain,
            )
        }
        _ => {
            let Key::GroupLayout(layout) = resource(scope, desc, "layout")? else {
                return invalid(scope, "Expected a GPUBindGroupLayout");
            };
            let mut entries = vec![];
            let writes = commands::Writes::default();
            for value in items(scope, desc, "entries")? {
                let d = dict(scope, value)?;
                let binding = uint(scope, d, "binding", 0u32)?;
                let r = member(scope, d, "resource")?;
                let resource = match lookup(scope, r).and_then(|o| o.key()) {
                    Some(Key::Sampler(id)) => b::BindingResource::Sampler(id),
                    Some(Key::View(id)) => {
                        writes.track(scope, r);
                        b::BindingResource::TextureView(id)
                    }
                    _ => {
                        let Key::Buffer(buffer) = resource(scope, r, "buffer")? else {
                            return invalid(scope, "Expected a GPUBufferBinding");
                        };
                        let size = optional_num(scope, r, "size")?.map_or(F::None, F::Some);
                        b::BindingResource::Buffer(b::BufferBinding {
                            buffer,
                            offset: uint(scope, r, "offset", 0u64)?,
                            size,
                        })
                    }
                };
                entries.push(b::BindGroupEntry { binding, resource });
            }
            let d = b::BindGroupDescriptor {
                label: None,
                layout,
                entries: entries.into(),
            };
            let id = client.allocate(|h| h.bind_groups.process());
            client.send(move |g| g.device_create_bind_group(device, &d, id));
            wrap(
                scope,
                "GPUBindGroup",
                dev,
                Key::Group(id),
                State::Commands(writes),
            )
        }
    }
}
