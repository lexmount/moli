use super::*;
use rt::{encoders as c, ffi::FfiOption as F};

/// Shared by the encoder and its passes. Only destinations of submitted
/// command buffers can publish a frame.
#[derive(Clone, Default)]
pub(super) struct Writes(Rc<RefCell<Vec<canvas::Target>>>);

impl Writes {
    fn add(&self, t: &canvas::Target) {
        let mut writes = self.0.borrow_mut();
        if !writes.iter().any(|w| w.same(t)) {
            writes.push(t.clone());
        }
    }
    pub(super) fn track<'s>(&self, scope: &mut Scope<'s, '_>, obj: Obj<'s>) {
        if let Some(obj) = lookup(scope, obj)
            && let State::Texture(texture) = &obj.state
            && let Some(target) = &texture.target
        {
            self.add(target);
        }
    }
    fn extend(&self, obj: &Object) {
        if let State::Commands(other) = &obj.state
            && !Rc::ptr_eq(&other.0, &self.0)
        {
            for target in other.0.borrow().iter() {
                self.add(target);
            }
        }
    }
    fn publish(&self) {
        for t in self.0.borrow().iter() {
            t.publish();
        }
    }
}

pub(super) fn encoder<'s>(scope: &mut Scope<'s, '_>, dev: &Arc<Device>) -> Option<Obj<'s>> {
    let device = dev.id;
    let id = dev.client.allocate(|h| h.command_encoders.process());
    dev.client
        .send(move |g| g.device_create_command_encoder(device, &Default::default(), id));
    wrap(
        scope,
        "GPUCommandEncoder",
        dev,
        Key::Encoder(id),
        State::Commands(Writes::default()),
    )
}

fn attachment<'s>(scope: &mut Scope<'s, '_>, w: &Writes, v: Val<'s>) -> Option<id::TextureViewId> {
    let o = Obj::try_from(v).ok()?;
    let Key::View(id) = key(scope, v)? else {
        return invalid(scope, "Expected a GPUTextureView");
    };
    w.track(scope, o);
    Some(id)
}

fn render_pass<'s>(
    scope: &mut Scope<'s, '_>,
    writes: &Writes,
    desc: Obj<'s>,
) -> Option<c::RenderPassDescriptor<'static>> {
    let mut colors = vec![];
    for v in items(scope, desc, "colorAttachments")? {
        if v.is_null() {
            colors.push(None);
            continue;
        }
        let d = dict(scope, v)?;
        let view = field(scope, d, "view")?;
        let view = attachment(scope, writes, view)?;
        let target = field(scope, d, "resolveTarget")?;
        let resolve_target = if target.is_undefined() {
            None
        } else {
            Some(attachment(scope, writes, target)?)
        };
        let load_op = match text(scope, d, "loadOp", "")?.as_str() {
            "clear" => {
                let v = field(scope, d, "clearValue")?;
                c::LoadOp::Clear(if v.is_undefined() {
                    t::Color::TRANSPARENT
                } else {
                    color(scope, v)?
                })
            }
            "load" => c::LoadOp::Load,
            _ => return invalid(scope, "Invalid loadOp"),
        };
        colors.push(Some(c::RenderPassColorAttachment {
            view,
            resolve_target,
            load_op,
            store_op: option(scope, d, "storeOp", "")?,
            depth_slice: optional_num(scope, d, "depthSlice")?.map_or(F::None, F::Some),
        }));
    }
    let depth = field(scope, desc, "depthStencilAttachment")?;
    let depth_stencil_attachment = if depth.is_undefined() {
        None
    } else {
        let d = dict(scope, depth)?;
        let v = field(scope, d, "view")?;
        let view = attachment(scope, writes, v)?;
        let depth = c::PassChannel {
            read_only: flag(scope, d, "depthReadOnly")?,
            store_op: optional(scope, d, "depthStoreOp")?.map_or(F::None, F::Some),
            load_op: match text(scope, d, "depthLoadOp", "")?.as_str() {
                "load" => F::Some(c::LoadOp::Load),
                "clear" => {
                    let n = field(scope, d, "depthClearValue")?;
                    F::Some(c::LoadOp::Clear(if n.is_undefined() {
                        F::None
                    } else {
                        F::Some(float(scope, n, 0.)?)
                    }))
                }
                _ => F::None,
            },
        };
        let stencil = c::PassChannel {
            read_only: flag(scope, d, "stencilReadOnly")?,
            store_op: optional(scope, d, "stencilStoreOp")?.map_or(F::None, F::Some),
            load_op: match text(scope, d, "stencilLoadOp", "")?.as_str() {
                "load" => F::Some(c::LoadOp::Load),
                "clear" => F::Some(c::LoadOp::Clear(F::Some(uint(
                    scope,
                    d,
                    "stencilClearValue",
                    0u32,
                )?))),
                _ => F::None,
            },
        };
        Some(c::RenderPassDepthStencilAttachment {
            view,
            depth,
            stencil,
        })
    };
    Some(c::RenderPassDescriptor {
        color_attachments: colors.into(),
        depth_stencil_attachment,
        ..Default::default()
    })
}

fn image_layout<'s>(scope: &mut Scope<'s, '_>, d: Obj<'s>) -> Option<t::TexelCopyBufferLayout> {
    Some(t::TexelCopyBufferLayout {
        offset: uint(scope, d, "offset", 0u64)?,
        bytes_per_row: optional_num(scope, d, "bytesPerRow")?,
        rows_per_image: optional_num(scope, d, "rowsPerImage")?,
    })
}
fn image_buffer<'s>(scope: &mut Scope<'s, '_>, d: Obj<'s>) -> Option<c::TexelCopyBufferInfo> {
    let Key::Buffer(buffer) = resource(scope, d, "buffer")? else {
        return invalid(scope, "Expected a GPUBuffer");
    };
    Some(c::TexelCopyBufferInfo {
        buffer,
        layout: image_layout(scope, d)?,
    })
}
struct ImageCopy {
    info: c::TexelCopyTextureInfo,
    texture: texture::Texture,
}

impl ImageCopy {
    fn destination(self, writes: &Writes) -> c::TexelCopyTextureInfo {
        if let Some(target) = &self.texture.target {
            writes.add(target);
        }
        self.info
    }

    fn source(mut self, dev: &Device) -> (c::TexelCopyTextureInfo, Option<Arc<Lease>>) {
        // The presentation texture has a private COPY_SRC bit for readback.
        // For a disallowed script read, give wgpu its native error resource.
        // This lets finish() invalidate the whole command buffer and keeps
        // validation ordered with GPUDevice error scopes.
        let desc = self.texture.descriptor;
        if self.texture.target.is_none() || desc.usage.contains(t::TextureUsages::COPY_SRC) {
            return (self.info, None);
        }
        let device = dev.id;
        let id = dev.client.allocate(|h| h.textures.process());
        dev.client
            .send(move |g| g.create_texture_error(device, id, &desc));
        self.info.texture = id;
        (self.info, Some(dev.client.lease(Key::Texture(id))))
    }
}

fn image_texture<'s>(scope: &mut Scope<'s, '_>, d: Obj<'s>) -> Option<ImageCopy> {
    let obj = member(scope, d, "texture")?;
    let Some(o) = lookup(scope, obj) else {
        return invalid(scope, "Expected a GPUTexture");
    };
    let (Some(Key::Texture(texture)), State::Texture(data)) = (o.key(), &o.state) else {
        return invalid(scope, "Expected a GPUTexture");
    };
    let [x, y, z] = origin(scope, d)?;
    Some(ImageCopy {
        info: c::TexelCopyTextureInfo {
            texture,
            origin: t::Origin3d { x, y, z },
            mip_level: uint(scope, d, "mipLevel", 0u32)?,
            aspect: option(scope, d, "aspect", "all")?,
        },
        texture: data.clone(),
    })
}

fn external_pixels<'s>(
    scope: &mut Scope<'s, '_>,
    source: Obj<'s>,
    size: t::Extent3d,
) -> Option<Vec<u8>> {
    let obj = member(scope, source, "source")?;
    let instance = moli_webapi_declare::WebApiInstance::from_object(scope, obj)?;
    let (bytes, width, height) =
        if instance.implements(scope, crate::web_api_interfaces::ImageData::DESCRIPTOR) {
            let img = moli_webapi::image_data::image_data_clone_payload_from_object(
                scope,
                instance.target(),
            )?;
            (img.bytes, img.width, img.height)
        } else {
            // Reuse CanvasImageSource snapshots, including origin-clean and
            // detached image checks, before crossing the device timeline.
            crate::context_bootstrap::canvas::image_source_pixels(
                scope,
                instance,
                crate::native_bridge::CanvasImageSize::NaturalPixels,
            )?
        };
    let [x, y] = origin(scope, source)?;
    if size.depth_or_array_layers > 1
        || x.checked_add(size.width).is_none_or(|end| end > width)
        || y.checked_add(size.height).is_none_or(|end| end > height)
    {
        moli_webapi::dom_exception::throw_dom_exception_value(
            scope,
            "Image copy outside source",
            "OperationError",
        );
        return None;
    }
    let flip = flag(scope, source, "flipY")?;
    let mut out = vec![];
    for row in 0..size.height {
        let row = if flip { size.height - 1 - row } else { row };
        let start = (((y + row) as usize) * width as usize + x as usize) * 4;
        out.extend_from_slice(bytes.get(start..start + size.width as usize * 4)?);
    }
    Some(out)
}

fn queue<'s>(
    scope: &mut Scope<'s, '_>,
    dev: &Arc<Device>,
    method: &str,
    args: &Args<'s>,
) -> Option<Val<'s>> {
    let client = &dev.client;
    let queue = dev.queue;
    let writes = Writes::default();
    match method {
        "submit" => {
            let mut ids = vec![];
            for value in convert::<webidl::Sequence<Obj<'s>>>(scope, args.get(0))?.0 {
                let Some(obj) = lookup(scope, value) else {
                    return invalid(scope, "Expected a GPUCommandBuffer");
                };
                let Key::Command(id) = obj.key()? else {
                    return invalid(scope, "Expected a GPUCommandBuffer");
                };
                writes.extend(&obj);
                ids.push(id);
            }
            client.send(move |g| {
                g.queue_submit(queue, &ids);
            });
        }
        "onSubmittedWorkDone" => {
            let (promise, reply) = Pending::create(scope, None)?;
            client.send(move |g| {
                g.queue_on_submitted_work_done(queue, Box::new(move || reply.send(Reply::Done)));
            });
            return Some(promise);
        }
        "writeBuffer" => {
            let Key::Buffer(buffer) = key(scope, args.get(0))? else {
                return invalid(scope, "Expected a GPUBuffer");
            };
            let offset = integer(scope, args.get(1), 0u64)?;
            let source = args.get(2);
            let unit = if let Ok(a) = v8::Local::<v8::TypedArray>::try_from(source) {
                a.byte_length().checked_div(a.length()).unwrap_or(1)
            } else {
                1
            };
            let start = integer(scope, args.get(3), 0usize)?.checked_mul(unit)?;
            let length = maybe_num::<usize>(scope, args.get(4))?;
            let data = moli_v8_util::buffer_source_bytes_from_value(scope, source)?;
            let len = match length {
                Some(n) => n.checked_mul(unit)?,
                None => data.len().saturating_sub(start),
            };
            let Some(slice) = data
                .get(start..start.checked_add(len)?)
                .filter(|s| s.len().is_multiple_of(4))
            else {
                moli_webapi::dom_exception::throw_dom_exception_value(
                    scope,
                    "Invalid writeBuffer source range",
                    "OperationError",
                );
                return None;
            };
            let data = if len == data.len() {
                data
            } else {
                slice.to_vec()
            };
            client.send(move |g| g.queue_write_buffer(queue, buffer, offset, &data));
        }
        "writeTexture" => {
            let d = dict(scope, args.get(0))?;
            let dest = image_texture(scope, d)?.destination(&writes);
            let data = moli_v8_util::buffer_source_bytes_from_value(scope, args.get(1))?;
            let layout = dict(scope, args.get(2))?;
            let layout = image_layout(scope, layout)?;
            let size = extent(scope, args.get(3))?;
            client.send(move |g| g.queue_write_texture(queue, &dest, &data, &layout, &size));
        }
        "copyExternalImageToTexture" => {
            let source = dict(scope, args.get(0))?;
            let d = dict(scope, args.get(1))?;
            let dest = image_texture(scope, d)?;
            let premultiply = flag(scope, d, "premultipliedAlpha")?;
            let size = extent(scope, args.get(2))?;
            let mut bytes = external_pixels(scope, source, size)?;
            let descriptor = &dest.texture.descriptor;
            if !descriptor
                .usage
                .contains(t::TextureUsages::COPY_DST | t::TextureUsages::RENDER_ATTACHMENT)
                || descriptor.sample_count != 1
                || descriptor.dimension != t::TextureDimension::D2
            {
                dev.validation_error(
                    "GPUQueue.copyExternalImageToTexture",
                    "Expected a single-sampled 2D texture with COPY_DST and RENDER_ATTACHMENT",
                );
                return return_void(scope);
            }
            let bgra = match descriptor.format {
                t::TextureFormat::Bgra8Unorm | t::TextureFormat::Bgra8UnormSrgb => true,
                t::TextureFormat::Rgba8Unorm | t::TextureFormat::Rgba8UnormSrgb => false,
                _ => {
                    dev.validation_error(
                        "GPUQueue.copyExternalImageToTexture",
                        "Unsupported destination format",
                    );
                    return return_void(scope);
                }
            };
            let dest = dest.destination(&writes);
            for pixel in bytes.as_chunks_mut::<4>().0 {
                if bgra {
                    pixel.swap(0, 2);
                }
                if premultiply {
                    let alpha = u16::from(pixel[3]);
                    for c in &mut pixel[..3] {
                        *c = ((u16::from(*c) * alpha + 127) / 255) as u8;
                    }
                }
            }
            let layout = t::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.width.checked_mul(4)?),
                rows_per_image: None,
            };
            client.send(move |g| g.queue_write_texture(queue, &dest, &bytes, &layout, &size));
        }
        _ => return None,
    }
    writes.publish();
    return_void(scope)
}

pub(super) fn call<'s>(
    scope: &mut Scope<'s, '_>,
    obj: &Object,
    method: &str,
    args: &Args<'s>,
) -> Option<Val<'s>> {
    let dev = obj.device()?;
    let client = &dev.client;
    let receiver = obj.key()?;
    if matches!(receiver, Key::Queue(_)) {
        return queue(scope, dev, method, args);
    }
    let State::Commands(writes) = &obj.state else {
        return None;
    };
    let a = |s: &mut Scope<'s, '_>, i, default| integer::<u32>(s, args.get(i), default);
    match (receiver, method) {
        (Key::Encoder(enc), "beginComputePass") => {
            let id = client.allocate(|h| h.compute_passes.process());
            client
                .send(move |g| g.command_encoder_begin_compute_pass(enc, &Default::default(), id));
            return wrap(
                scope,
                "GPUComputePassEncoder",
                dev,
                Key::ComputePass(id),
                State::Commands(writes.clone()),
            )
            .map(Into::into);
        }
        (Key::Encoder(enc), "beginRenderPass") => {
            let desc = dict(scope, args.get(0))?;
            let pass = render_pass(scope, writes, desc)?;
            let id = client.allocate(|h| h.render_passes.process());
            client.send(move |g| g.command_encoder_begin_render_pass(enc, &pass, id));
            return wrap(
                scope,
                "GPURenderPassEncoder",
                dev,
                Key::RenderPass(id),
                State::Commands(writes.clone()),
            )
            .map(Into::into);
        }
        (Key::Encoder(enc), "finish") => {
            let id = client.allocate(|h| h.command_buffers.process());
            client.send(move |g| g.command_encoder_finish(enc, &Default::default(), id));
            return wrap(
                scope,
                "GPUCommandBuffer",
                dev,
                Key::Command(id),
                State::Commands(writes.clone()),
            )
            .map(Into::into);
        }
        (Key::Encoder(enc), "clearBuffer") => {
            let Key::Buffer(b) = key(scope, args.get(0))? else {
                return invalid(scope, "Expected a GPUBuffer");
            };
            let off = integer(scope, args.get(1), 0u64)?;
            let size = maybe_num(scope, args.get(2))?;
            client.send(move |g| g.command_encoder_clear_buffer(enc, b, off, size));
        }
        (Key::Encoder(enc), "copyBufferToBuffer") => {
            let short = args.get(1).is_object();
            let Key::Buffer(src) = key(scope, args.get(0))? else {
                return invalid(scope, "Expected source GPUBuffer");
            };
            let Key::Buffer(dst) = key(scope, args.get(if short { 1 } else { 2 }))? else {
                return invalid(scope, "Expected destination GPUBuffer");
            };
            let from = if short {
                0
            } else {
                integer(scope, args.get(1), 0u64)?
            };
            let to = if short {
                0
            } else {
                integer(scope, args.get(3), 0u64)?
            };
            let len = maybe_num(scope, args.get(if short { 2 } else { 4 }))?;
            client.send(move |g| {
                g.command_encoder_copy_buffer_to_buffer(enc, src, from, dst, to, len)
            });
        }
        (
            Key::Encoder(enc),
            "copyTextureToTexture" | "copyBufferToTexture" | "copyTextureToBuffer",
        ) => {
            let src = dict(scope, args.get(0))?;
            let dst = dict(scope, args.get(1))?;
            let size = extent(scope, args.get(2))?;
            match method {
                "copyTextureToBuffer" => {
                    let src = image_texture(scope, src)?;
                    let dst = image_buffer(scope, dst)?;
                    let (src, _error_texture) = src.source(dev);
                    client.send(move |g| {
                        g.command_encoder_copy_texture_to_buffer(enc, &src, &dst, &size)
                    });
                }
                "copyBufferToTexture" => {
                    let src = image_buffer(scope, src)?;
                    let dst = image_texture(scope, dst)?.destination(writes);
                    client.send(move |g| {
                        g.command_encoder_copy_buffer_to_texture(enc, &src, &dst, &size)
                    });
                }
                _ => {
                    let src = image_texture(scope, src)?;
                    let dst = image_texture(scope, dst)?.destination(writes);
                    let (src, _error_texture) = src.source(dev);
                    client.send(move |g| {
                        g.command_encoder_copy_texture_to_texture(enc, &src, &dst, &size)
                    });
                }
            }
        }
        (_, "setPipeline") => match (receiver, key(scope, args.get(0))?) {
            (Key::ComputePass(p), Key::Compute(id)) => {
                client.send(move |g| g.compute_pass_set_pipeline(p, id))
            }
            (Key::RenderPass(p), Key::Render(id)) => {
                client.send(move |g| g.render_pass_set_pipeline(p, id))
            }
            _ => return invalid(scope, "Wrong pipeline kind"),
        },
        (_, "setBindGroup") => {
            let index = a(scope, 0, 0)?;
            let group = if args.get(1).is_null() {
                None
            } else {
                let group = lookup(scope, Obj::try_from(args.get(1)).ok()?)?;
                let Key::Group(id) = group.key()? else {
                    return invalid(scope, "Expected a GPUBindGroup");
                };
                writes.extend(&group);
                Some(id)
            };
            let offsets = dynamic_offsets(scope, args)?;
            match receiver {
                Key::ComputePass(p) => {
                    client.send(move |g| g.compute_pass_set_bind_group(p, index, group, &offsets))
                }
                Key::RenderPass(p) => {
                    client.send(move |g| g.render_pass_set_bind_group(p, index, group, &offsets))
                }
                _ => return None,
            }
        }
        (Key::ComputePass(p), "dispatchWorkgroups") => {
            let (x, y, z) = (a(scope, 0, 0)?, a(scope, 1, 1)?, a(scope, 2, 1)?);
            client.send(move |g| g.compute_pass_dispatch_workgroups(p, x, y, z));
        }
        (Key::ComputePass(p), "end") => client.send(move |g| g.compute_pass_end(p)),
        (Key::RenderPass(p), "end") => client.send(move |g| g.render_pass_end(p)),
        (Key::RenderPass(p), "draw") => {
            let (n, i, v, b) = (
                a(scope, 0, 0)?,
                a(scope, 1, 1)?,
                a(scope, 2, 0)?,
                a(scope, 3, 0)?,
            );
            client.send(move |g| g.render_pass_draw(p, n, i, v, b));
        }
        (Key::RenderPass(p), "drawIndexed") => {
            let (n, i, v, b) = (
                a(scope, 0, 0)?,
                a(scope, 1, 1)?,
                a(scope, 2, 0)?,
                a(scope, 4, 0)?,
            );
            let base = signed(scope, args.get(3))?;
            client.send(move |g| g.render_pass_draw_indexed(p, n, i, v, base, b));
        }
        (_, "dispatchWorkgroupsIndirect" | "drawIndirect" | "drawIndexedIndirect") => {
            let Key::Buffer(b) = key(scope, args.get(0))? else {
                return invalid(scope, "Expected a GPUBuffer");
            };
            let off = integer(scope, args.get(1), 0u64)?;
            match receiver {
                Key::ComputePass(p) => {
                    client.send(move |g| g.compute_pass_dispatch_workgroups_indirect(p, b, off))
                }
                Key::RenderPass(p) if method == "drawIndirect" => {
                    client.send(move |g| g.render_pass_draw_indirect(p, b, off))
                }
                Key::RenderPass(p) => {
                    client.send(move |g| g.render_pass_draw_indexed_indirect(p, b, off))
                }
                _ => return None,
            }
        }
        (Key::RenderPass(p), "setVertexBuffer") => {
            let slot = a(scope, 0, 0)?;
            let b = if args.get(1).is_null() {
                None
            } else {
                let Key::Buffer(id) = key(scope, args.get(1))? else {
                    return invalid(scope, "Expected a GPUBuffer");
                };
                Some(id)
            };
            let off = integer(scope, args.get(2), 0u64)?;
            let size = maybe_num(scope, args.get(3))?;
            client.send(move |g| g.render_pass_set_vertex_buffer(p, slot, b, off, size));
        }
        (Key::RenderPass(p), "setIndexBuffer") => {
            let Key::Buffer(b) = key(scope, args.get(0))? else {
                return invalid(scope, "Expected a GPUBuffer");
            };
            let name = string(scope, args.get(1))?;
            let index = choice(scope, &name)?;
            let off = integer(scope, args.get(2), 0u64)?;
            let size = maybe_num(scope, args.get(3))?;
            client.send(move |g| g.render_pass_set_index_buffer(p, b, index, off, size));
        }
        (Key::RenderPass(p), "setViewport") => {
            let f = |s: &mut Scope<'s, '_>, i| float(s, args.get(i), 0.);
            let (x, y, w, h, near, far) = (
                f(scope, 0)?,
                f(scope, 1)?,
                f(scope, 2)?,
                f(scope, 3)?,
                f(scope, 4)?,
                f(scope, 5)?,
            );
            client.send(move |g| g.render_pass_set_viewport(p, x, y, w, h, near, far));
        }
        (Key::RenderPass(p), "setScissorRect") => {
            let (x, y, w, h) = (
                a(scope, 0, 0)?,
                a(scope, 1, 0)?,
                a(scope, 2, 0)?,
                a(scope, 3, 0)?,
            );
            client.send(move |g| g.render_pass_set_scissor_rect(p, x, y, w, h));
        }
        (Key::RenderPass(p), "setStencilReference") => {
            let n = a(scope, 0, 0)?;
            client.send(move |g| g.render_pass_set_stencil_reference(p, n));
        }
        (Key::RenderPass(p), "setBlendConstant") => {
            let color = color(scope, args.get(0))?;
            client.send(move |g| g.render_pass_set_blend_constant(p, color));
        }
        _ => {
            let label = string(scope, args.get(0))?;
            let push = method == "pushDebugGroup";
            let pop = method == "popDebugGroup";
            client.send(move |g| match receiver {
                Key::ComputePass(id) if push => g.compute_pass_push_debug_group(id, &label, 0),
                Key::ComputePass(id) if pop => g.compute_pass_pop_debug_group(id),
                Key::ComputePass(id) => g.compute_pass_insert_debug_marker(id, &label, 0),
                Key::RenderPass(id) if push => g.render_pass_push_debug_group(id, &label, 0),
                Key::RenderPass(id) if pop => g.render_pass_pop_debug_group(id),
                Key::RenderPass(id) => g.render_pass_insert_debug_marker(id, &label, 0),
                Key::Encoder(id) if push => g.command_encoder_push_debug_group(id, &label),
                Key::Encoder(id) if pop => g.command_encoder_pop_debug_group(id),
                Key::Encoder(id) => g.command_encoder_insert_debug_marker(id, &label),
                _ => {}
            })
        }
    }
    return_void(scope)
}

fn dynamic_offsets<'s>(scope: &mut Scope<'s, '_>, args: &Args<'s>) -> Option<Vec<u32>> {
    let v = args.get(2);
    if args.length() >= 5 {
        let Ok(array) = v8::Local::<v8::Uint32Array>::try_from(v) else {
            return invalid(scope, "Expected Uint32Array for dynamic offsets");
        };
        let start = integer(scope, args.get(3), 0usize)?;
        let n = integer(scope, args.get(4), 0u32)? as usize;
        if start.checked_add(n).is_none_or(|end| end > array.length()) {
            moli_webapi::dom_exception::throw_dom_exception_value(
                scope,
                "Dynamic offset range outside array",
                "OperationError",
            );
            return None;
        }
        let mut offsets = vec![0u32; n];
        let store = array.get_backing_store()?;
        let offset = array.byte_offset() + start * 4;
        for (word, bytes) in offsets
            .iter_mut()
            .zip(store.get(offset..offset + n * 4)?.as_chunks::<4>().0)
        {
            *word = u32::from_ne_bytes(bytes.each_ref().map(|b| b.get()));
        }
        return Some(offsets);
    }
    if v.is_undefined() {
        return Some(Vec::new());
    }
    let seq = convert::<webidl::Sequence<webidl::EnforceRangeUnsignedLong>>(scope, v)?;
    Some(seq.0.into_iter().map(|v| v.0).collect())
}
