use super::*;

// WebGL uses bottom-left coordinates. Only display and canvas image sources
// cross the boundary to Moli's top-left, straight-alpha pixel convention.
fn flip_rows(bytes: &mut [u8], stride: usize, height: usize) {
    for y in 0..height / 2 {
        let (top, bottom) = bytes.split_at_mut((height - 1 - y) * stride);
        top[y * stride..(y + 1) * stride].swap_with_slice(&mut bottom[..stride]);
    }
}

impl Device {
    pub fn snapshot(&self) -> Value {
        let g = &self.surface.gl;
        let (w, h) = (self.cfg.width as usize, self.cfg.height as usize);
        let mut bytes = vec![0; 4 * w * h];
        if bytes.is_empty() {
            return Value::Bytes(bytes);
        }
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
        // Detach user pack buffers and row offsets for the internal read. Do
        // not call GetError here: pending errors belong to the script.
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
            (self.surface.angle.glReadPixelsRobustANGLE)(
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
        flip_rows(&mut bytes, 4 * w, h);
        for px in bytes.as_chunks_mut::<4>().0 {
            if !self.cfg.alpha {
                px[3] = 255;
            } else if self.cfg.premultiplied_alpha && px[3] != 255 {
                let a = u32::from(px[3]);
                for v in &mut px[..3] {
                    *v = (u32::from(*v) * 255 + a / 2)
                        .checked_div(a)
                        .unwrap_or_default()
                        .min(255) as u8;
                }
            }
        }
        Value::Bytes(bytes)
    }

    pub fn discard(&self) {
        if !self.cfg.preserve_drawing_buffer {
            self.clear_drawing_buffer();
        }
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
            (self.surface.angle.glReadPixelsRobustANGLE)(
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
        let image = c.source == Source::Image;
        let mut unpack = Vec::new();
        if image || (c.source == Source::Data && (self.flip_y || self.premultiply)) {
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
            Source::Data | Source::Image => c.bytes.as_ptr().cast(),
        };
        let len = c.bytes.len() as i32;
        let a = &self.surface.angle;
        unsafe {
            if image {
                for key in [
                    gl::UNPACK_ALIGNMENT,
                    gl::UNPACK_ROW_LENGTH,
                    gl::UNPACK_SKIP_ROWS,
                    gl::UNPACK_SKIP_PIXELS,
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
                TexImage2D => {
                    (a.glTexImage2DRobustANGLE)(u(0), i(1), i(2), w, h, i(5), u(6), u(7), len, ptr)
                }
                TexSubImage2D => (a.glTexSubImage2DRobustANGLE)(
                    u(0),
                    i(1),
                    i(2),
                    i(3),
                    w,
                    h,
                    u(6),
                    u(7),
                    len,
                    ptr,
                ),
                TexImage3D => (a.glTexImage3DRobustANGLE)(
                    u(0),
                    i(1),
                    i(2),
                    w,
                    h,
                    depth,
                    i(6),
                    u(7),
                    u(8),
                    len,
                    ptr,
                ),
                TexSubImage3D => (a.glTexSubImage3DRobustANGLE)(
                    u(0),
                    i(1),
                    i(2),
                    i(3),
                    i(4),
                    w,
                    h,
                    depth,
                    u(8),
                    u(9),
                    len,
                    ptr,
                ),
                _ => unreachable!(),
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
