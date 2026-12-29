use super::*;

// WebGL uses bottom-left coordinates. Only display and canvas image sources
// cross the boundary to Moli's top-left, straight-alpha pixel convention.
fn flip_rows(bytes: &mut [u8], stride: usize, height: usize) {
    for y in 0..height / 2 {
        let (top, bottom) = bytes.split_at_mut((height - 1 - y) * stride);
        top[y * stride..(y + 1) * stride].swap_with_slice(&mut bottom[..stride]);
    }
}

// Many WebGL scenes use an alpha-enabled canvas but paint an opaque
// background. Check entire blocks so that the common case can vectorize.
fn unpremultiply_snapshot(pixels: &mut [[u8; 4]]) {
    for block in pixels.chunks_mut(128) {
        let mask = block
            .iter()
            .fold(u32::MAX, |mask, px| mask & u32::from_le_bytes(*px));
        if mask >> 24 == 255 {
            continue;
        }
        for px in block {
            let a = u32::from(px[3]);
            if a == 255 {
                continue;
            }
            for v in &mut px[..3] {
                *v = (u32::from(*v) * 255 + a / 2)
                    .checked_div(a)
                    .unwrap_or_default()
                    .min(255) as u8;
            }
        }
    }
}

impl Device {
    pub fn snapshot(&mut self) -> Vec<u8> {
        let (w, h) = (self.cfg.width as usize, self.cfg.height as usize);
        let mut bytes = vec![0; 4 * w * h];
        if bytes.is_empty() {
            return bytes;
        }
        if self.pack_snapshots {
            // Preserve script errors before checking our private buffer operations.
            self.capture_errors();
        }
        let g = &self.surface.gl;
        let es3 = self.cfg.version == 2;
        let target = if es3 {
            gl::READ_FRAMEBUFFER
        } else {
            gl::FRAMEBUFFER
        };
        let binding = self.integer(if es3 {
            gl::READ_FRAMEBUFFER_BINDING
        } else {
            gl::FRAMEBUFFER_BINDING
        });
        let alignment = self.integer(gl::PACK_ALIGNMENT);
        // Detach user pack buffers and row offsets for the internal read.
        let top_down;
        unsafe {
            g.BindFramebuffer(target, 0);
            let pack = [
                gl::PACK_ROW_LENGTH,
                gl::PACK_SKIP_ROWS,
                gl::PACK_SKIP_PIXELS,
            ];
            let mut params = [0; 3];
            let mut pbo = 0;
            let mut read = 0;
            if es3 {
                pbo = self.integer(gl::PIXEL_PACK_BUFFER_BINDING);
                read = self.integer(gl::READ_BUFFER);
                g.ReadBuffer(gl::BACK);
                g.BindBuffer(gl::PIXEL_PACK_BUFFER, 0);
                params = pack.map(|p| self.integer(p));
                for p in pack {
                    g.PixelStorei(p, 0)
                }
            }
            g.PixelStorei(gl::PACK_ALIGNMENT, 1);
            top_down = self.pack_snapshots && self.read_packed_snapshot(&mut bytes);
            let g = &self.surface.gl;
            if !top_down {
                moli_angle::glReadPixelsRobustANGLE(
                    0,
                    0,
                    w as i32,
                    h as i32,
                    gl::RGBA,
                    gl::UNSIGNED_BYTE,
                    bytes.len() as i32,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    bytes.as_mut_ptr().cast(),
                );
            }
            g.PixelStorei(gl::PACK_ALIGNMENT, alignment);
            if es3 {
                for (p, v) in pack.into_iter().zip(params) {
                    g.PixelStorei(p, v)
                }
                g.BindBuffer(gl::PIXEL_PACK_BUFFER, pbo as u32);
                g.ReadBuffer(read as u32);
            }
            g.BindFramebuffer(target, binding as u32);
        }
        if !top_down {
            flip_rows(&mut bytes, 4 * w, h);
        }
        let pixels = bytes.as_chunks_mut::<4>().0;
        if !self.cfg.alpha {
            for px in pixels {
                px[3] = 255;
            }
        } else if self.cfg.premultiplied_alpha {
            unpremultiply_snapshot(pixels);
        }
        bytes
    }

    // Reading directly into CPU memory makes Metal decompress the texture
    // on the CPU. A pixel pack buffer lets ANGLE use a GPU blit instead.
    fn read_packed_snapshot(&mut self, pixels: &mut [u8]) -> bool {
        let g = &self.surface.gl;
        let size = pixels.len() as isize;
        let stride = self.cfg.width as usize * 4;
        // SAFETY: the current ES3 context has tight pack state. The snapshot
        // size is checked by Config::valid_size. ReadPixels uses offset zero
        // only after the private buffer has been successfully bound and sized.
        unsafe {
            if self.snapshot_buffer == 0 {
                g.GenBuffers(1, &mut self.snapshot_buffer);
                g.BindBuffer(gl::PIXEL_PACK_BUFFER, self.snapshot_buffer);
                g.BufferData(gl::PIXEL_PACK_BUFFER, size, null(), gl::STREAM_READ);
            } else {
                g.BindBuffer(gl::PIXEL_PACK_BUFFER, self.snapshot_buffer);
            }
            let mut copied = false;
            if g.GetError() == gl::NO_ERROR && self.snapshot_buffer != 0 {
                g.ReadPixels(
                    0,
                    0,
                    self.cfg.width as i32,
                    self.cfg.height as i32,
                    gl::RGBA,
                    gl::UNSIGNED_BYTE,
                    null_mut(),
                );
                if g.GetError() == gl::NO_ERROR {
                    let data = g.MapBufferRange(gl::PIXEL_PACK_BUFFER, 0, size, gl::MAP_READ_BIT);
                    if !data.is_null() {
                        // Copy in display order while the mapping is valid.
                        let rows = std::slice::from_raw_parts(data.cast::<u8>(), pixels.len());
                        for (dst, src) in pixels
                            .chunks_exact_mut(stride)
                            .zip(rows.rchunks_exact(stride))
                        {
                            dst.copy_from_slice(src);
                        }
                        copied = g.UnmapBuffer(gl::PIXEL_PACK_BUFFER) != 0;
                    }
                }
            }
            // Never pass a CPU address to GL as a buffer offset on fallback.
            g.BindBuffer(gl::PIXEL_PACK_BUFFER, 0);
            if g.GetError() == gl::NO_ERROR && copied {
                return true;
            }
            self.release_snapshot_buffer();
            false
        }
    }

    // Reuse the allocation until the drawing buffer changes size. Destroying
    // this unshared context releases all remaining GL resources.
    pub(super) fn release_snapshot_buffer(&mut self) {
        if self.snapshot_buffer != 0 {
            // SAFETY: this context owns the buffer and is current.
            unsafe { self.surface.gl.DeleteBuffers(1, &self.snapshot_buffer) };
            self.snapshot_buffer = 0;
        }
    }

    // Only presentation discards the drawing buffer. Keep both operations
    // together so the next script read sees the right contents.
    pub fn present(&mut self) -> Vec<u8> {
        let pixels = self.snapshot();
        if !self.cfg.preserve_drawing_buffer {
            self.clear_drawing_buffer();
        }
        pixels
    }

    // Explicitly initialize all samples, including after transferToImageBitmap.
    // A replacement pbuffer can reuse the previous multisample storage. Leave
    // the application's clear values, masks, framebuffer and viewport intact.
    pub(super) fn clear_drawing_buffer(&self) {
        let g = &self.surface.gl;
        let es3 = self.cfg.version == 2;
        let target = if es3 {
            gl::DRAW_FRAMEBUFFER
        } else {
            gl::FRAMEBUFFER
        };
        let binding = self.integer(gl::FRAMEBUFFER_BINDING);
        let depth_mask = self.integer(gl::DEPTH_WRITEMASK);
        let front = self.integer(gl::STENCIL_WRITEMASK);
        let back = self.integer(gl::STENCIL_BACK_WRITEMASK);
        let stencil = self.integer(gl::STENCIL_CLEAR_VALUE);
        let mut depth = 1.;
        let mut mask = [0; 4];
        let mut color = [0.; 4];
        // SAFETY: this is the current context. Query output sizes match their
        // fixed GLES state types. The draw-buffer array has exactly one entry.
        unsafe {
            g.BindFramebuffer(target, 0);
            let disabled = es3 && self.integer(gl::DRAW_BUFFER0) == gl::NONE as i32;
            if disabled {
                g.DrawBuffers(1, &gl::BACK);
            }
            let scissor = g.IsEnabled(gl::SCISSOR_TEST) != 0;
            let discard = es3 && g.IsEnabled(gl::RASTERIZER_DISCARD) != 0;
            g.GetBooleanv(gl::COLOR_WRITEMASK, mask.as_mut_ptr());
            g.GetFloatv(gl::COLOR_CLEAR_VALUE, color.as_mut_ptr());
            g.GetFloatv(gl::DEPTH_CLEAR_VALUE, &mut depth);
            if scissor {
                g.Disable(gl::SCISSOR_TEST);
            }
            if discard {
                g.Disable(gl::RASTERIZER_DISCARD);
            }
            g.ColorMask(1, 1, 1, 1);
            g.DepthMask(1);
            g.StencilMask(u32::MAX);
            g.ClearColor(0., 0., 0., if self.cfg.alpha { 0. } else { 1. });
            g.ClearDepthf(1.);
            g.ClearStencil(0);
            g.Clear(gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT | gl::STENCIL_BUFFER_BIT);
            g.ClearStencil(stencil);
            g.ClearDepthf(depth);
            g.ClearColor(color[0], color[1], color[2], color[3]);
            g.StencilMaskSeparate(gl::FRONT, front as u32);
            g.StencilMaskSeparate(gl::BACK, back as u32);
            g.DepthMask(depth_mask as u8);
            g.ColorMask(mask[0], mask[1], mask[2], mask[3]);
            if scissor {
                g.Enable(gl::SCISSOR_TEST);
            }
            if discard {
                g.Enable(gl::RASTERIZER_DISCARD);
            }
            if disabled {
                g.DrawBuffers(1, &gl::NONE);
            }
            g.BindFramebuffer(target, binding as u32);
        }
    }

    fn pbo(&self, pack: bool) -> bool {
        self.cfg.version == 2
            && self.integer(if pack {
                gl::PIXEL_PACK_BUFFER_BINDING
            } else {
                gl::PIXEL_UNPACK_BUFFER_BINDING
            }) != 0
    }

    pub(super) fn read_pixels(&mut self, mut c: Call) -> Value {
        let pbo = self.pbo(true);
        let ptr = match c.source {
            Source::Data if !pbo => c.bytes.as_mut_ptr().cast(),
            Source::Offset(n) if pbo => n as *mut c_void,
            _ => return self.fail(INVALID_OPERATION),
        };
        let [x, y, w, h, format, ty, ..] = c.args;
        // The ANGLE robust entry checks the complete pack range (alignment,
        // skip rows, skip pixels and row length) against the supplied slice.
        unsafe {
            moli_angle::glReadPixelsRobustANGLE(
                x as i32,
                y as i32,
                w as i32,
                h as i32,
                format as u32,
                ty as u32,
                c.bytes.len() as i32,
                null_mut(),
                null_mut(),
                null_mut(),
                ptr,
            );
        }
        if pbo {
            Value::Void
        } else {
            Value::Bytes(c.bytes)
        }
    }

    // TexImageSource inputs are straight RGBA8 rows. Pixel store skips
    // address the source after flipping, before packing the requested format.
    fn image_bytes(
        &self,
        source: Vec<u8>,
        [sw, sh]: [usize; 2],
        [w, h, depth]: [usize; 3],
        format: u32,
        ty: u32,
        is_3d: bool,
        is_bitmap: bool,
    ) -> Result<(Vec<u8>, u32), u32> {
        use gl::*;
        // ImageBitmap fixes orientation and alpha at creation. Its uploads
        // ignore the WebGL unpack transforms, but still honor row/pixel skips.
        let flip_y = !is_bitmap && self.flip_y;
        let premultiply = !is_bitmap && self.premultiply;
        let skip = |key| {
            if self.cfg.version == 2 {
                self.integer(key) as usize
            } else {
                0
            }
        };
        let x = skip(UNPACK_SKIP_PIXELS);
        let mut y = skip(UNPACK_SKIP_ROWS);
        let mut rows = h;
        if is_3d {
            let stride = skip(UNPACK_IMAGE_HEIGHT);
            if stride != 0 {
                rows = stride;
            }
            y = y.saturating_add(rows.saturating_mul(skip(UNPACK_SKIP_IMAGES)));
        }
        let end = y
            .saturating_add(rows.saturating_mul(depth.saturating_sub(1)))
            .saturating_add(h);
        if x.saturating_add(w) > sw
            || end > sh
            || rows < h
            || sw.checked_mul(sh).and_then(|n| n.checked_mul(4)) != Some(source.len())
        {
            return Err(INVALID_VALUE);
        }
        if w == 0 || h == 0 || depth == 0 {
            return Ok((Vec::new(), ty));
        }
        if (w, h, depth, format, ty) == (sw, sh, 1, RGBA, UNSIGNED_BYTE) && !flip_y && !premultiply
        {
            return Ok((source, ty));
        }
        // GLES accepts FLOAT uploads to these sized floating point formats
        // and performs the rounding to the destination precision.
        let ty = match ty {
            HALF_FLOAT | UNSIGNED_INT_10F_11F_11F_REV if self.cfg.version == 2 => FLOAT,
            _ => ty,
        };
        let channels = match format {
            RED | RED_INTEGER | ALPHA | LUMINANCE => 1,
            RG | RG_INTEGER | LUMINANCE_ALPHA => 2,
            RGB | RGB_INTEGER => 3,
            RGBA | RGBA_INTEGER => 4,
            _ => return Err(INVALID_ENUM),
        };
        let bpp = match (format, ty) {
            (_, UNSIGNED_BYTE) => channels,
            (_, FLOAT) => channels * 4,
            (RGB, UNSIGNED_SHORT_5_6_5)
            | (RGBA, UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1) => 2,
            (RGBA, UNSIGNED_INT_2_10_10_10_REV) => 4,
            _ => return Err(INVALID_OPERATION),
        };
        let bytes = (w * h * depth)
            .checked_mul(bpp)
            .filter(|&n| n <= MAX_TRANSFER)
            .ok_or(OUT_OF_MEMORY)?;
        let mut output = Vec::with_capacity(bytes);
        for layer in 0..depth {
            for j in 0..h {
                let row = y + layer * rows + j;
                let row = if flip_y { sh - 1 - row } else { row };
                let start = (sw * row + x) * 4;
                for &[r, g, b, a] in source[start..start + 4 * w].as_chunks::<4>().0 {
                    let mut pixel = [r, g, b, a];
                    if premultiply {
                        for v in &mut pixel[..3] {
                            *v = ((u16::from(*v) * u16::from(a) + 127) / 255) as u8;
                        }
                    }
                    match format {
                        ALPHA => pixel[0] = a,
                        LUMINANCE_ALPHA => pixel[1] = a,
                        _ => {}
                    }
                    let data = &pixel[..channels];
                    match ty {
                        UNSIGNED_BYTE => output.extend_from_slice(data),
                        FLOAT => {
                            for &v in data {
                                output.extend((f32::from(v) / 255.).to_ne_bytes());
                            }
                        }
                        UNSIGNED_INT_2_10_10_10_REV => {
                            let [r, g, b, a] = pixel.map(u32::from);
                            let scale = |x: u32| (x * 1023 + 127) / 255;
                            let packed = scale(r)
                                | (scale(g) << 10)
                                | (scale(b) << 20)
                                | (((a * 3 + 127) / 255) << 30);
                            output.extend(packed.to_ne_bytes());
                        }
                        _ => {
                            let [r, g, b, a] = pixel.map(u16::from);
                            let packed = match ty {
                                UNSIGNED_SHORT_5_6_5 => (r >> 3) << 11 | (g >> 2) << 5 | (b >> 3),
                                UNSIGNED_SHORT_4_4_4_4 => {
                                    (r >> 4) << 12 | (g >> 4) << 8 | (b >> 4) << 4 | (a >> 4)
                                }
                                _ => (r >> 3) << 11 | (g >> 3) << 6 | (b >> 3) << 1 | (a >> 7),
                            };
                            output.extend(packed.to_ne_bytes());
                        }
                    }
                }
            }
        }
        Ok((output, ty))
    }

    pub(super) fn upload(&mut self, mut c: Call) -> Value {
        use Op::*;
        let i = |n: usize| c.args[n] as i32;
        let u = |n: usize| c.args[n] as u32;
        let pbo = self.pbo(false);
        if pbo != matches!(c.source, Source::Offset(_)) {
            return self.fail(INVALID_OPERATION);
        }
        let (start, format, is_3d) = match c.op {
            TexImage2D => (3, 6, false),
            TexSubImage2D => (4, 6, false),
            TexImage3D => (3, 7, true),
            TexSubImage3D => (5, 8, true),
            _ => unreachable!(),
        };
        let (w, h) = (i(start), i(start + 1));
        let depth = if is_3d { i(start + 2) } else { 1 };
        if let Err(code) = validate_extent(w, h, depth) {
            return self.fail(code);
        }
        let image = matches!(c.source, Source::Image { .. });
        let mut ty = u(format + 1);
        let mut unpack = Vec::new();
        let mut transfer = None;
        if let Source::Image {
            width,
            height,
            is_bitmap,
        } = c.source
        {
            if let Some(layer) = c.canvas {
                if (width, height) != (w as u32, h as u32)
                    || c.bytes.len() != layer.tails().len() * 4
                {
                    return self.fail(INVALID_VALUE);
                }
                if !is_3d
                    && !is_bitmap
                    && self.cfg.version == 2
                    && u(format) == gl::RGBA
                    && ty == gl::UNSIGNED_BYTE
                    && self.integer(gl::UNPACK_SKIP_PIXELS) == 0
                    && self.integer(gl::UNPACK_SKIP_ROWS) == 0
                {
                    transfer = self.bind_canvas(
                        w,
                        h,
                        canvas::Layer {
                            base: &c.bytes,
                            tails: layer.tails(),
                            samples: layer.samples(),
                        },
                    );
                    if self.lost {
                        return Value::Null;
                    }
                }
                if transfer.is_none() {
                    layer.composite(&mut c.bytes);
                }
            }
            if transfer.is_some() {
                c.source = Source::Offset(0);
                c.bytes.clear();
            } else {
                (c.bytes, ty) = match self.image_bytes(
                    c.bytes,
                    [width as usize, height as usize],
                    [w as usize, h as usize, depth as usize],
                    u(format),
                    ty,
                    is_3d,
                    is_bitmap,
                ) {
                    Ok(data) => data,
                    Err(code) => return self.fail(code),
                };
            }
        } else if c.source == Source::Data && (self.flip_y || self.premultiply) {
            if depth != 1 || u(format) != gl::RGBA || u(format + 1) != gl::UNSIGNED_BYTE {
                return self.fail(INVALID_OPERATION);
            }
            let needed = w as usize * h as usize * 4;
            if c.bytes.len() < needed {
                return self.fail(INVALID_OPERATION);
            }
            if self.flip_y {
                flip_rows(&mut c.bytes, w as usize * 4, h as usize)
            }
            if self.premultiply {
                for px in c.bytes[..needed].as_chunks_mut::<4>().0 {
                    let a = u16::from(px[3]);
                    for v in &mut px[..3] {
                        *v = ((u16::from(*v) * a + 127) / 255) as u8
                    }
                }
            }
        }
        let ptr = match c.source {
            Source::Null => null(),
            Source::Offset(n) => n as *const c_void,
            Source::Data | Source::Image { .. } => c.bytes.as_ptr().cast(),
        };
        let len = c.bytes.len() as i32;
        unsafe {
            if image {
                for key in [
                    gl::UNPACK_ALIGNMENT,
                    gl::UNPACK_ROW_LENGTH,
                    gl::UNPACK_SKIP_ROWS,
                    gl::UNPACK_SKIP_PIXELS,
                    gl::UNPACK_SKIP_IMAGES,
                    gl::UNPACK_IMAGE_HEIGHT,
                ] {
                    if key != gl::UNPACK_ALIGNMENT && self.cfg.version == 1 {
                        break;
                    }
                    unpack.push((key, self.integer(key)));
                    self.surface
                        .gl
                        .PixelStorei(key, if key == gl::UNPACK_ALIGNMENT { 1 } else { 0 });
                }
            }
            match c.op {
                TexImage2D => moli_angle::glTexImage2DRobustANGLE(
                    u(0),
                    i(1),
                    i(2),
                    w,
                    h,
                    i(5),
                    u(6),
                    ty,
                    len,
                    ptr,
                ),
                TexSubImage2D => moli_angle::glTexSubImage2DRobustANGLE(
                    u(0),
                    i(1),
                    i(2),
                    i(3),
                    w,
                    h,
                    u(6),
                    ty,
                    len,
                    ptr,
                ),
                TexImage3D => moli_angle::glTexImage3DRobustANGLE(
                    u(0),
                    i(1),
                    i(2),
                    w,
                    h,
                    depth,
                    i(6),
                    u(7),
                    ty,
                    len,
                    ptr,
                ),
                TexSubImage3D => moli_angle::glTexSubImage3DRobustANGLE(
                    u(0),
                    i(1),
                    i(2),
                    i(3),
                    i(4),
                    w,
                    h,
                    depth,
                    u(8),
                    ty,
                    len,
                    ptr,
                ),
                _ => unreachable!(),
            }
            if let Some(buffer) = transfer {
                self.surface.gl.BindBuffer(gl::PIXEL_UNPACK_BUFFER, 0);
                self.surface.gl.DeleteBuffers(1, &buffer);
            }
            for (p, v) in unpack {
                self.surface.gl.PixelStorei(p, v)
            }
        }
        Value::Void
    }

    pub(super) fn compressed(&mut self, c: Call) -> Value {
        let g = &self.surface.gl;
        if self.pbo(false) || c.source != Source::Data {
            return self.fail(INVALID_OPERATION);
        }
        let i = |n: usize| c.args[n] as i32;
        let u = |n: usize| c.args[n] as u32;
        let ptr = c.bytes.as_ptr().cast();
        let size = c.bytes.len() as i32;
        unsafe {
            match c.op {
                Op::CompressedTexImage2D => {
                    g.CompressedTexImage2D(u(0), i(1), u(2), i(3), i(4), i(5), size, ptr)
                }
                Op::CompressedTexImage3D => {
                    g.CompressedTexImage3D(u(0), i(1), u(2), i(3), i(4), i(5), i(6), size, ptr)
                }
                Op::CompressedTexSubImage2D => {
                    g.CompressedTexSubImage2D(u(0), i(1), i(2), i(3), i(4), i(5), u(6), size, ptr)
                }
                Op::CompressedTexSubImage3D => g.CompressedTexSubImage3D(
                    u(0),
                    i(1),
                    i(2),
                    i(3),
                    i(4),
                    i(5),
                    i(6),
                    i(7),
                    u(8),
                    size,
                    ptr,
                ),
                _ => unreachable!(),
            }
        }
        Value::Void
    }
}

#[cfg(test)]
mod tests {
    use super::unpremultiply_snapshot;

    #[test]
    fn snapshot_alpha_preserves_opaque_blocks_and_converts_translucent_edges() {
        let opaque = [25, 42, 233, 255];
        let mut pixels = [opaque; 385];
        pixels[255] = [32, 64, 128, 128];
        pixels[256] = [255, 51, 37, 0];
        pixels[384] = [16, 17, 255, 32];

        unpremultiply_snapshot(&mut pixels);

        assert_eq!(pixels[..255], [opaque; 255]);
        assert_eq!(pixels[255], [64, 128, 255, 128]);
        assert_eq!(pixels[256], [0, 0, 0, 0]);
        assert_eq!(pixels[257..384], [opaque; 127]);
        assert_eq!(pixels[384], [128, 135, 255, 32]);
    }
}
