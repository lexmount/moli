use super::*;

#[derive(Clone)]
pub(super) struct Texture {
    pub(super) target: Option<canvas::Target>,
    // Keep the public descriptor separate from internal presentation usage.
    pub(super) descriptor: Arc<rt::TextureDescriptor<'static>>,
}

pub(super) fn view_formats<'s>(
    scope: &mut Scope<'s, '_>,
    desc: Obj<'s>,
) -> Option<Vec<t::TextureFormat>> {
    optional_items::<webidl::DomString>(scope, desc, "viewFormats")?
        .into_iter()
        .map(|name| choice(scope, &name.0))
        .collect()
}

pub(super) fn create<'s>(
    scope: &mut Scope<'s, '_>,
    dev: &Arc<Device>,
    method: &str,
    desc: Obj<'s>,
) -> Option<Obj<'s>> {
    let device = dev.id;
    if method == "createSampler" {
        let min = field(scope, desc, "lodMinClamp")?;
        let max = field(scope, desc, "lodMaxClamp")?;
        let anisotropy = field(scope, desc, "maxAnisotropy")?;
        let anisotropy_clamp = if anisotropy.is_undefined() {
            1
        } else {
            convert::<webidl::ClampedUnsignedShort>(scope, anisotropy)?.0
        };
        let d = rt::SamplerDescriptor {
            label: None,
            address_modes: [
                option(scope, desc, "addressModeU", "clamp-to-edge")?,
                option(scope, desc, "addressModeV", "clamp-to-edge")?,
                option(scope, desc, "addressModeW", "clamp-to-edge")?,
            ],
            min_filter: option(scope, desc, "minFilter", "nearest")?,
            mag_filter: option(scope, desc, "magFilter", "nearest")?,
            mipmap_filter: option(scope, desc, "mipmapFilter", "nearest")?,
            compare: optional(scope, desc, "compare")?,
            lod_min_clamp: float(scope, min, 0.)?,
            lod_max_clamp: float(scope, max, 32.)?,
            anisotropy_clamp,
        };
        let sampler = dev.client.allocate(|h| h.samplers.process());
        dev.client
            .send(move |g| g.device_create_sampler(device, &d, sampler));
        return wrap(
            scope,
            "GPUSampler",
            dev,
            Key::Sampler(sampler),
            State::Plain,
        );
    }
    let size = field(scope, desc, "size")?;
    let format = text(scope, desc, "format", "")?;
    let d = rt::TextureDescriptor {
        size: extent(scope, size)?,
        label: None,
        format: choice(scope, &format)?,
        dimension: option(scope, desc, "dimension", "2d")?,
        mip_level_count: uint(scope, desc, "mipLevelCount", 1u32)?,
        sample_count: uint(scope, desc, "sampleCount", 1u32)?,
        usage: t::TextureUsages::from_bits(uint(scope, desc, "usage", 0u32)? & 31)?,
        view_formats: view_formats(scope, desc)?,
        texture_binding_view_dimension: None,
    };
    allocate(scope, dev, d, &format, None)
}

pub(super) fn allocate<'s>(
    scope: &mut Scope<'s, '_>,
    dev: &Arc<Device>,
    mut d: rt::TextureDescriptor<'static>,
    format: &str,
    canvas: Option<&canvas::Context>,
) -> Option<Obj<'s>> {
    let usage = d.usage;
    let descriptor = Arc::new(d.clone());
    let size = d.size;
    let dimension = match d.dimension {
        t::TextureDimension::D1 => "1d",
        t::TextureDimension::D2 => "2d",
        t::TextureDimension::D3 => "3d",
    };
    let samples = d.sample_count;
    let levels = d.mip_level_count;
    // Internal presentation requires copying. Script copy commands validate
    // the original usage before looking up the underlying texture.
    if canvas.is_some() {
        d.usage |= t::TextureUsages::COPY_SRC;
    }
    let id = dev.client.allocate(|h| h.textures.process());
    let device = dev.id;
    dev.client
        .send(move |g| g.device_create_texture(device, &d, id));
    let lease = dev.client.lease(Key::Texture(id));
    let target = canvas.and_then(|c| c.target(lease.clone(), size));
    let obj = new(scope, "GPUTexture")?;
    if let Some(target) = &target {
        target.acquire();
    }
    bind(
        scope,
        obj,
        Object {
            lease: Some(lease),
            device: Some(dev.clone()),
            state: State::Texture(Texture { target, descriptor }),
        },
    );
    attr_str(scope, obj, "dimension", dimension);
    attr_str(scope, obj, "format", format);
    for (name, value) in [
        ("width", size.width),
        ("height", size.height),
        ("depthOrArrayLayers", size.depth_or_array_layers),
        ("mipLevelCount", levels),
        ("sampleCount", samples),
        ("usage", usage.bits()),
    ] {
        attr_num(scope, obj, name, value);
    }
    Some(obj)
}

pub(super) fn call<'s>(
    scope: &mut Scope<'s, '_>,
    obj: &Object,
    method: &str,
    args: &Args<'s>,
) -> Option<Val<'s>> {
    let Key::Texture(tex) = obj.key()? else {
        return None;
    };
    let State::Texture(texture) = &obj.state else {
        return None;
    };
    let dev = obj.device()?;
    if method == "destroy" {
        dev.client.send(move |g| g.texture_destroy(tex));
        return return_void(scope);
    }
    let desc = dict(scope, args.get(0))?;
    let d = rt::TextureViewDescriptor {
        format: optional(scope, desc, "format")?,
        dimension: optional(scope, desc, "dimension")?,
        usage: optional_num(scope, desc, "usage")?.and_then(t::TextureUsages::from_bits),
        range: t::ImageSubresourceRange {
            aspect: option(scope, desc, "aspect", "all")?,
            base_mip_level: uint(scope, desc, "baseMipLevel", 0u32)?,
            mip_level_count: optional_num(scope, desc, "mipLevelCount")?,
            base_array_layer: uint(scope, desc, "baseArrayLayer", 0u32)?,
            array_layer_count: optional_num(scope, desc, "arrayLayerCount")?,
        },
        ..Default::default()
    };
    let view = dev.client.allocate(|h| h.texture_views.process());
    dev.client
        .send(move |g| g.texture_create_view(tex, &d, view));
    let state = State::Texture(texture.clone());
    let view = wrap(scope, "GPUTextureView", dev, Key::View(view), state)?;
    attr(scope, view, "moli.webgpu.texture", args.this().into());
    Some(view.into())
}
