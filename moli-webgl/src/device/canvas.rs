//! Canvas source-over playback on the WebGL thread. A private ES3 context
//! isolates shaders, draw state, queries and errors from the application.
//! Only a fenced pixel buffer crosses back into the WebGL upload path.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Layer<'a> {
    pub base: &'a [u8],
    pub tails: &'a [u32],
    pub samples: &'a [[u32; 2]],
}

const VERTEX: &str = "#version 300 es
void main() {
    vec2 p = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}";

fn compositor(primary: &Surface) -> Option<Surface> {
    let surface = primary.companion()?;
    let g = &surface.gl;
    // SAFETY: the companion is current. Both shaders are static, length
    // delimited strings. All scalar outputs have the required storage.
    unsafe {
        let program = g.CreateProgram();
        for (kind, source) in [
            (gl::VERTEX_SHADER, VERTEX),
            (gl::FRAGMENT_SHADER, include_str!("canvas.frag")),
        ] {
            let shader = g.CreateShader(kind);
            g.ShaderSource(shader, 1, &source.as_ptr().cast(), &(source.len() as i32));
            g.CompileShader(shader);
            g.AttachShader(program, shader);
            g.DeleteShader(shader);
        }
        g.LinkProgram(program);
        let mut linked = 0;
        g.GetProgramiv(program, gl::LINK_STATUS, &mut linked);
        if linked != 0 {
            g.UseProgram(program);
        }
        // The program stays live while current on this private context.
        g.DeleteProgram(program);
        if linked == 0 {
            return None;
        }
        for (unit, name) in [c"baseImage", c"tails", c"samples"].into_iter().enumerate() {
            g.Uniform1i(g.GetUniformLocation(program, name.as_ptr()), unit as i32);
        }
        g.Disable(gl::DITHER);
        (g.GetError() == gl::NO_ERROR).then_some(surface)
    }
}

impl Device {
    /// Bind offset zero of the shared transfer buffer. The caller has
    /// already rejected a user PBO and will unbind after the texture call.
    pub(super) fn bind_canvas(&mut self, w: i32, h: i32, layer: Layer<'_>) -> Option<u32> {
        if self.cfg.version != 2
            || !(1..=2048).contains(&w)
            || !(1..=2048).contains(&h)
            || layer.base.len() != (w * h * 4) as usize
            || layer.tails.len() != (w * h) as usize
            || layer.samples.len() > 2048 * 1024
        {
            return None;
        }
        self.capture_errors();
        let transfer = self
            .canvas
            .get_or_init(|| compositor(&self.surface))
            .as_ref()
            .filter(|s| s.make_current())
            .and_then(|s| render(&s.gl, w, h, layer, self.flip_y, self.premultiply));
        if !self.surface.make_current() {
            // Never execute more client commands against the private context.
            self.lost = true;
            return None;
        }
        let (buffer, fence) = transfer?;
        let g = &self.surface.gl;
        // SAFETY: the objects belong to this share group. The fence was
        // flushed before switching contexts. The binding keeps the data
        // alive until the upload is enqueued.
        unsafe {
            g.WaitSync(fence, 0, gl::TIMEOUT_IGNORED);
            g.DeleteSync(fence);
            g.BindBuffer(gl::PIXEL_UNPACK_BUFFER, buffer);
            if g.GetError() != gl::NO_ERROR {
                g.BindBuffer(gl::PIXEL_UNPACK_BUFFER, 0);
                g.DeleteBuffers(1, &buffer);
                return None;
            }
        }
        Some(buffer)
    }
}

fn render(
    g: &gl::Gles2,
    w: i32,
    h: i32,
    layer: Layer<'_>,
    flip: bool,
    premultiply: bool,
) -> Option<(u32, gl::types::GLsync)> {
    let mut textures = [0; 3];
    let (mut fbo, mut color, mut buffer) = (0, 0, 0);
    let mut fence: gl::types::GLsync = null();
    // SAFETY: this is a private, current ES3 context. No unpack PBO or row
    // offsets are set. Input slices have exactly w*h texels, or the number
    // of complete 1024-wide sample rows followed by a single partial row.
    unsafe {
        g.GenTextures(3, textures.as_mut_ptr());
        for (unit, texture) in textures.into_iter().enumerate() {
            g.ActiveTexture(gl::TEXTURE0 + unit as u32);
            g.BindTexture(gl::TEXTURE_2D, texture);
            for filter in [gl::TEXTURE_MIN_FILTER, gl::TEXTURE_MAG_FILTER] {
                g.TexParameteri(gl::TEXTURE_2D, filter, gl::NEAREST as i32);
            }
        }
        let n = layer.samples.len();
        let samples = layer.samples.as_ptr();
        g.TexImage2D(
            gl::TEXTURE_2D,
            0,
            gl::RG32UI as i32,
            1024,
            n.div_ceil(1024) as i32,
            0,
            gl::RG_INTEGER,
            gl::UNSIGNED_INT,
            null(),
        );
        if n >= 1024 {
            g.TexSubImage2D(
                gl::TEXTURE_2D,
                0,
                0,
                0,
                1024,
                (n / 1024) as i32,
                gl::RG_INTEGER,
                gl::UNSIGNED_INT,
                samples.cast(),
            );
        }
        if !n.is_multiple_of(1024) {
            g.TexSubImage2D(
                gl::TEXTURE_2D,
                0,
                0,
                (n / 1024) as i32,
                (n % 1024) as i32,
                1,
                gl::RG_INTEGER,
                gl::UNSIGNED_INT,
                samples.add(n / 1024 * 1024).cast(),
            );
        }
        g.ActiveTexture(gl::TEXTURE1);
        g.TexImage2D(
            gl::TEXTURE_2D,
            0,
            gl::R32UI as i32,
            w,
            h,
            0,
            gl::RED_INTEGER,
            gl::UNSIGNED_INT,
            layer.tails.as_ptr().cast(),
        );
        g.ActiveTexture(gl::TEXTURE0);
        g.TexImage2D(
            gl::TEXTURE_2D,
            0,
            gl::RGBA8UI as i32,
            w,
            h,
            0,
            gl::RGBA_INTEGER,
            gl::UNSIGNED_BYTE,
            layer.base.as_ptr().cast(),
        );
        g.GenFramebuffers(1, &mut fbo);
        g.BindFramebuffer(gl::FRAMEBUFFER, fbo);
        g.GenRenderbuffers(1, &mut color);
        g.BindRenderbuffer(gl::RENDERBUFFER, color);
        g.RenderbufferStorage(gl::RENDERBUFFER, gl::RGBA8, w, h);
        g.FramebufferRenderbuffer(
            gl::FRAMEBUFFER,
            gl::COLOR_ATTACHMENT0,
            gl::RENDERBUFFER,
            color,
        );
        let mut program = 0;
        g.GetIntegerv(gl::CURRENT_PROGRAM, &mut program);
        for (name, value) in [(c"flipY", flip), (c"premultiply", premultiply)] {
            g.Uniform1i(
                g.GetUniformLocation(program as u32, name.as_ptr()),
                i32::from(value),
            );
        }
        g.Viewport(0, 0, w, h);
        g.DrawArrays(gl::TRIANGLES, 0, 3);
        g.GenBuffers(1, &mut buffer);
        g.BindBuffer(gl::PIXEL_PACK_BUFFER, buffer);
        g.BufferData(
            gl::PIXEL_PACK_BUFFER,
            layer.base.len() as isize,
            null(),
            gl::STREAM_COPY,
        );
        if g.GetError() == gl::NO_ERROR && buffer != 0 {
            // No CPU mapping. ReadPixels writes to a validated PBO at offset zero.
            g.ReadPixels(0, 0, w, h, gl::RGBA, gl::UNSIGNED_BYTE, null_mut());
            if g.GetError() == gl::NO_ERROR {
                fence = g.FenceSync(gl::SYNC_GPU_COMMANDS_COMPLETE, 0);
                g.Flush();
            }
        }
        g.BindBuffer(gl::PIXEL_PACK_BUFFER, 0);
        g.DeleteTextures(3, textures.as_ptr());
        g.DeleteFramebuffers(1, &fbo);
        g.DeleteRenderbuffers(1, &color);
        if fence.is_null() {
            g.DeleteBuffers(1, &buffer);
            return None;
        }
    }
    Some((buffer, fence))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a working graphics driver"]
    fn canvas_shader_writes_exact_pixels_into_a_shared_buffer() {
        let mut cfg = Config {
            version: 2,
            width: 2,
            height: 2,
            alpha: false,
            depth: false,
            stencil: false,
            antialias: false,
            premultiplied_alpha: true,
            preserve_drawing_buffer: true,
            fail_if_major_performance_caveat: false,
        };
        let mut device = Device::new(&mut cfg, &mut Weak::new()).unwrap();
        // Pixel 0 has half red then half blue over transparent black.
        // The other pixel retains the straight-alpha bitmap underneath it.
        let layer = Layer {
            base: &[0, 0, 0, 0, 20, 80, 255, 128],
            tails: &[0x02000002, 0],
            samples: &[[0; 2], [0xff0000ff, 0x80000002], [0xffff0000, 0x80000001]],
        };
        for (transform, expected) in [
            (false, [85, 0, 170, 192, 20, 80, 255, 128]),
            (true, [10, 40, 128, 128, 64, 0, 128, 192]),
        ] {
            device.flip_y = transform;
            device.premultiply = transform;
            // This directly tests the GPU backend. A CPU fallback must fail the test.
            let buffer = device
                .bind_canvas(1, 2, layer)
                .expect("GPU transfer failed");
            let g = &device.surface.gl;
            // SAFETY: the test owns the current ES3 context and the bound
            // transfer has exactly eight bytes. Copy before unmapping.
            unsafe {
                let data = g.MapBufferRange(gl::PIXEL_UNPACK_BUFFER, 0, 8, gl::MAP_READ_BIT);
                assert!(!data.is_null());
                let bytes = *data.cast::<[u8; 8]>();
                assert_ne!(g.UnmapBuffer(gl::PIXEL_UNPACK_BUFFER), 0);
                g.DeleteBuffers(1, &buffer);
                assert_eq!(bytes, expected);
            }
        }
    }
}
