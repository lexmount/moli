use super::{
    Call, Config, INVALID_ENUM, INVALID_OPERATION, INVALID_VALUE, Kind, MAX_TRANSFER,
    OUT_OF_MEMORY, Op, Source, Value,
    egl::{Display, Surface},
    gl,
};
use std::collections::HashMap;
use std::ffi::{CString, c_void};
use std::ptr::{null, null_mut};
use std::rc::Weak;
mod canvas;
mod pixels;
mod query;

// Bound allocations that have no corresponding array in the command stream
// (null textures, immutable storage and multisample renderbuffers).
fn validate_extent(w: i32, h: i32, layers: i32) -> Result<(), u32> {
    if w < 0 || h < 0 || layers < 0 {
        return Err(INVALID_VALUE);
    }
    if i64::from(w)
        .saturating_mul(h.into())
        .saturating_mul(layers.into())
        > 64 * 1024 * 1024
    {
        return Err(OUT_OF_MEMORY);
    }
    Ok(())
}

pub(crate) struct Device {
    surface: Surface,
    canvas: std::cell::OnceCell<Option<Surface>>,
    pub(super) lost: bool,
    cfg: Config,
    errors: Vec<u32>,
    pack_snapshots: bool,
    snapshot_buffer: u32,
    syncs: HashMap<u32, gl::types::GLsync>,
    next_sync: u32,
    flip_y: bool,
    premultiply: bool,
    colorspace: i32,
    alpha_write: u8,
    buffers: HashMap<u32, usize>,
    buffer_bytes: usize,
    vao_extension: bool,
    uniform_types: HashMap<u32, HashMap<i32, u32>>,
}

impl Device {
    pub fn new(cfg: &mut Config, display: &mut Weak<Display>) -> Option<Self> {
        if !matches!(cfg.version, 1 | 2) || !Config::valid_size(cfg.width, cfg.height) {
            return None;
        }
        let surface = Surface::new(cfg, display)?;
        // ANGLE's Metal backend uses a GPU transfer for ES3 pixel pack buffers.
        let pack_snapshots =
            cfg.version == 2 && surface.string(gl::RENDERER).contains("Metal Renderer");
        let device = Self {
            pack_snapshots,
            snapshot_buffer: 0,
            surface,
            canvas: std::cell::OnceCell::new(),
            lost: false,
            cfg: *cfg,
            errors: Vec::new(),
            syncs: HashMap::new(),
            next_sync: 1,
            flip_y: false,
            premultiply: false,
            colorspace: 0x9244,
            alpha_write: 1,
            buffers: HashMap::new(),
            buffer_bytes: 0,
            vao_extension: false,
            uniform_types: HashMap::new(),
        };
        device.clear_drawing_buffer();
        device.apply_alpha_mask();
        Some(device)
    }

    pub fn make_current(&self) -> bool {
        self.surface.make_current()
    }

    pub fn resize(&mut self, w: u32, h: u32) -> bool {
        if (w, h) != (self.cfg.width, self.cfg.height) {
            if !self.surface.resize(w, h) {
                return false;
            }
            self.release_snapshot_buffer();
        }
        self.cfg.width = w;
        self.cfg.height = h;
        self.clear_drawing_buffer();
        true
    }

    fn fail(&mut self, code: u32) -> Value {
        if !self.errors.contains(&code) {
            self.errors.push(code);
        }
        Value::Void
    }

    fn integer(&self, key: u32) -> i32 {
        let mut v = 0;
        unsafe { moli_angle::glGetIntegervRobustANGLE(key, 1, null_mut(), &mut v) };
        v
    }

    // ANGLE may supply an RGBA pbuffer even when EGL_ALPHA_SIZE is zero.
    // Keep its alpha opaque without changing the user mask on a bound FBO.
    fn opaque_target(&self) -> bool {
        !self.cfg.alpha && self.integer(gl::FRAMEBUFFER_BINDING) == 0
    }

    fn apply_alpha_mask(&self) {
        if self.cfg.alpha {
            return;
        }
        let g = &self.surface.gl;
        let mut mask = [0; 4];
        let alpha = if self.opaque_target() {
            0
        } else {
            self.alpha_write
        };
        // SAFETY: COLOR_WRITEMASK always writes four GLbooleans.
        unsafe {
            g.GetBooleanv(gl::COLOR_WRITEMASK, mask.as_mut_ptr());
            g.ColorMask(mask[0], mask[1], mask[2], alpha);
        }
    }

    pub fn execute(&mut self, mut c: Call) -> Value {
        use Op::*;
        let g = &self.surface.gl;
        let u = |n: usize| c.args[n] as u32;
        let i = |n: usize| c.args[n] as i32;
        let f = |n: usize| c.args[n] as f32;
        let b = |n: usize| u8::from(c.args[n] != 0.);
        let offset = |n: usize| c.args[n] as isize;
        if super::METHODS[c.op as usize].version > self.cfg.version {
            if self.vao_extension {
                // In ES2 the core VAO entry points are not available.
                unsafe {
                    return match c.op {
                        BindVertexArray => {
                            g.BindVertexArrayOES(u(0));
                            Value::Void
                        }
                        CreateVertexArray => {
                            let mut id = 0;
                            g.GenVertexArraysOES(1, &mut id);
                            Value::Object(Kind::VertexArrayObject, id)
                        }
                        DeleteVertexArray => {
                            g.DeleteVertexArraysOES(1, &u(0));
                            Value::Void
                        }
                        IsVertexArray => Value::Bool(g.IsVertexArrayOES(u(0)) != 0),
                        _ => self.fail(INVALID_OPERATION),
                    };
                }
            }
            return self.fail(INVALID_OPERATION);
        }
        if super::METHODS[c.op as usize].query && !c.valid_query_enums(self.cfg.version) {
            return self.fail(INVALID_ENUM);
        }
        let extent = match c.op {
            TexStorage2D => validate_extent(i(3), i(4), 1),
            TexStorage3D => validate_extent(i(3), i(4), i(5)),
            CopyTexImage2D => validate_extent(i(5), i(6), 1),
            RenderbufferStorage => validate_extent(i(2), i(3), 1),
            RenderbufferStorageMultisample => validate_extent(i(3), i(4), i(1).max(1)),
            _ => Ok(()),
        };
        if let Err(code) = extent {
            return self.fail(code);
        }
        let mut name = 0;
        let string = || CString::new(c.strings.first().map_or("", String::as_str)).ok();
        macro_rules! uniform {
            ($name:ident, $components:literal $(, $transpose:expr)?) => {{
                let data = c.words();
                let (values, tail) = data.as_chunks::<$components>();
                if values.is_empty() || !tail.is_empty() {
                    return self.fail(INVALID_VALUE);
                }
                g.$name(i(0), values.len() as i32, $($transpose,)? data.as_ptr().cast())
            }};
        }
        macro_rules! attrib {
            ($name:ident, $components:literal) => {{
                let data = c.words();
                let Some(values) = data.first_chunk::<$components>() else {
                    return self.fail(INVALID_VALUE);
                };
                g.$name(u(0), values.as_ptr().cast())
            }};
        }
        // SAFETY: this thread owns the current context. GLES client arrays
        // are disabled, so index and vertex pointers can only denote offsets.
        // Variable length transfers use checked storage or robust ANGLE calls.
        unsafe {
            match c.op {
                Enable | Disable | IsEnabled if u(0) == gl::PRIMITIVE_RESTART_FIXED_INDEX => {
                    return self.fail(INVALID_ENUM);
                }
                TexParameterf | TexParameteri
                    if matches!(u(1), gl::TEXTURE_SWIZZLE_R..=gl::TEXTURE_SWIZZLE_A) =>
                {
                    return self.fail(INVALID_ENUM);
                }
                GetError => {
                    if !self.errors.is_empty() {
                        return self.errors.remove(0).into();
                    }
                    return g.GetError().into();
                }
                BufferData => {
                    let len = if c.source == Source::Data {
                        c.bytes.len()
                    } else {
                        offset(1) as usize
                    };
                    if len > MAX_TRANSFER {
                        return self.fail(if offset(1) < 0 {
                            INVALID_VALUE
                        } else {
                            OUT_OF_MEMORY
                        });
                    }
                    let binding = match u(0) {
                        gl::ARRAY_BUFFER => gl::ARRAY_BUFFER_BINDING,
                        gl::ELEMENT_ARRAY_BUFFER => gl::ELEMENT_ARRAY_BUFFER_BINDING,
                        gl::UNIFORM_BUFFER => gl::UNIFORM_BUFFER_BINDING,
                        gl::COPY_READ_BUFFER | gl::COPY_WRITE_BUFFER => u(0),
                        gl::PIXEL_PACK_BUFFER => gl::PIXEL_PACK_BUFFER_BINDING,
                        gl::PIXEL_UNPACK_BUFFER => gl::PIXEL_UNPACK_BUFFER_BINDING,
                        gl::TRANSFORM_FEEDBACK_BUFFER => gl::TRANSFORM_FEEDBACK_BUFFER_BINDING,
                        _ => return self.fail(INVALID_ENUM),
                    };
                    let id = self.integer(binding) as u32;
                    if id == 0 {
                        return self.fail(INVALID_OPERATION);
                    }
                    let total =
                        self.buffer_bytes - self.buffers.get(&id).copied().unwrap_or_default();
                    if total + len > 256 * 1024 * 1024 {
                        return self.fail(OUT_OF_MEMORY);
                    }
                    g.BufferData(
                        u(0),
                        len as isize,
                        if c.source == Source::Data {
                            c.bytes.as_ptr().cast()
                        } else {
                            null()
                        },
                        u(2),
                    );
                    let mut size = 0;
                    g.GetBufferParameteriv(u(0), gl::BUFFER_SIZE, &mut size);
                    // Charge the actual allocation, including when GLES refused a resize.
                    self.buffer_bytes = total + size as usize;
                    self.buffers.insert(id, size as usize);
                }
                BufferSubData => g.BufferSubData(
                    u(0),
                    offset(1),
                    c.bytes.len() as isize,
                    c.bytes.as_ptr().cast(),
                ),
                GetBufferSubData => {
                    if !c.bytes.is_empty() {
                        let data = g.MapBufferRange(
                            u(0),
                            offset(1),
                            c.bytes.len() as isize,
                            gl::MAP_READ_BIT,
                        );
                        if data.is_null() {
                            return Value::Null;
                        }
                        std::ptr::copy_nonoverlapping(
                            data.cast(),
                            c.bytes.as_mut_ptr(),
                            c.bytes.len(),
                        );
                        g.UnmapBuffer(u(0));
                    }
                    return Value::Bytes(c.bytes);
                }
                ReadPixels => return self.read_pixels(c),
                TexImage2D | TexSubImage2D | TexImage3D | TexSubImage3D => return self.upload(c),
                CompressedTexImage2D
                | CompressedTexImage3D
                | CompressedTexSubImage2D
                | CompressedTexSubImage3D => return self.compressed(c),
                PixelStorei => match u(0) {
                    0x9240 => self.flip_y = b(1) != 0,
                    0x9241 => self.premultiply = b(1) != 0,
                    0x9243 if matches!(u(1), 0x9244 | 0) => self.colorspace = i(1),
                    0x9243 => return self.fail(INVALID_VALUE),
                    _ => g.PixelStorei(u(0), i(1)),
                },
                ShaderSource => {
                    let Some(src) = string() else {
                        return self.fail(INVALID_VALUE);
                    };
                    g.ShaderSource(u(0), 1, &src.as_ptr(), null());
                }
                BindAttribLocation => {
                    let Some(s) = string() else {
                        return self.fail(INVALID_VALUE);
                    };
                    g.BindAttribLocation(u(0), u(1), s.as_ptr());
                }
                DrawElements | DrawElementsInstanced | DrawRangeElements => {
                    if self.integer(gl::ELEMENT_ARRAY_BUFFER_BINDING) == 0 {
                        return self.fail(INVALID_OPERATION);
                    }
                    if c.op == DrawElements {
                        g.DrawElements(u(0), i(1), u(2), offset(3) as *const c_void)
                    } else if c.op == DrawElementsInstanced {
                        g.DrawElementsInstanced(u(0), i(1), u(2), offset(3) as *const c_void, i(4))
                    } else {
                        g.DrawRangeElements(
                            u(0),
                            u(1),
                            u(2),
                            i(3),
                            u(4),
                            offset(5) as *const c_void,
                        )
                    }
                }
                VertexAttribPointer => {
                    g.VertexAttribPointer(u(0), i(1), u(2), b(3), i(4), offset(5) as *const c_void)
                }
                VertexAttribIPointer => {
                    g.VertexAttribIPointer(u(0), i(1), u(2), i(3), offset(4) as *const c_void)
                }
                TransformFeedbackVaryings => {
                    let Ok(names) = c
                        .strings
                        .iter()
                        .map(|s| CString::new(s.as_str()))
                        .collect::<Result<Vec<_>, _>>()
                    else {
                        return self.fail(INVALID_VALUE);
                    };
                    let ptrs = names.iter().map(|s| s.as_ptr()).collect::<Vec<_>>();
                    g.TransformFeedbackVaryings(u(0), ptrs.len() as i32, ptrs.as_ptr(), u(2));
                }
                DrawBuffers | InvalidateFramebuffer | InvalidateSubFramebuffer => {
                    let data = c.words();
                    let n = data.len() as i32;
                    if c.op == DrawBuffers {
                        g.DrawBuffers(n, data.as_ptr())
                    } else if c.op == InvalidateFramebuffer {
                        g.InvalidateFramebuffer(u(0), n, data.as_ptr())
                    } else {
                        g.InvalidateSubFramebuffer(u(0), n, data.as_ptr(), i(2), i(3), i(4), i(5))
                    }
                }
                ClearBufferfv | ClearBufferiv | ClearBufferuiv => {
                    let data = c.words();
                    if data.len() < if u(0) == gl::COLOR { 4 } else { 1 } {
                        return self.fail(INVALID_VALUE);
                    }
                    match c.op {
                        ClearBufferfv => g.ClearBufferfv(u(0), i(1), data.as_ptr().cast()),
                        ClearBufferiv => g.ClearBufferiv(u(0), i(1), data.as_ptr().cast()),
                        _ => g.ClearBufferuiv(u(0), i(1), data.as_ptr()),
                    }
                }
                CreateProgram => return Value::Object(Kind::Program, g.CreateProgram()),
                CreateShader => return Value::Object(Kind::Shader, g.CreateShader(u(0))),
                DeleteBuffer => {
                    self.buffer_bytes -= self.buffers.remove(&u(0)).unwrap_or_default();
                    g.DeleteBuffers(1, &u(0));
                }
                FenceSync => {
                    let sync = g.FenceSync(u(0), u(1));
                    if sync.is_null() {
                        return Value::Null;
                    }
                    let id = self.next_sync;
                    self.next_sync += 1;
                    self.syncs.insert(id, sync);
                    return Value::Object(Kind::Sync, id);
                }
                ClientWaitSync | WaitSync | DeleteSync | IsSync | GetSyncParameter => {
                    let Some(&sync) = self.syncs.get(&u(0)) else {
                        return if c.op == IsSync {
                            Value::Bool(false)
                        } else {
                            self.fail(INVALID_VALUE)
                        };
                    };
                    match c.op {
                        DeleteSync => {
                            g.DeleteSync(sync);
                            self.syncs.remove(&u(0));
                        }
                        ClientWaitSync if c.args[2] == 0. => {
                            return g.ClientWaitSync(sync, u(1), 0).into();
                        }
                        WaitSync if c.args[2] == -1. => g.WaitSync(sync, u(1), u64::MAX),
                        GetSyncParameter => {
                            let mut p = 0;
                            g.GetSynciv(sync, u(1), 1, null_mut(), &mut p);
                            return p.into();
                        }
                        IsSync => return Value::Bool(g.IsSync(sync) != 0),
                        _ => return self.fail(INVALID_OPERATION),
                    }
                }

                // Scalar GLES calls and fixed-size vector transfers.
                ActiveTexture => g.ActiveTexture(u(0)),
                AttachShader => g.AttachShader(u(0), u(1)),
                BeginQuery => g.BeginQuery(u(0), u(1)),
                BeginTransformFeedback => g.BeginTransformFeedback(u(0)),
                BindBuffer => g.BindBuffer(u(0), u(1)),
                BindBufferBase => g.BindBufferBase(u(0), u(1), u(2)),
                BindBufferRange => g.BindBufferRange(u(0), u(1), u(2), offset(3), offset(4)),
                BindFramebuffer => {
                    g.BindFramebuffer(u(0), u(1));
                    self.apply_alpha_mask();
                }
                BindRenderbuffer => g.BindRenderbuffer(u(0), u(1)),
                BindSampler => g.BindSampler(u(0), u(1)),
                BindTexture => g.BindTexture(u(0), u(1)),
                BindTransformFeedback => g.BindTransformFeedback(u(0), u(1)),
                BindVertexArray => g.BindVertexArray(u(0)),
                BlendColor => g.BlendColor(f(0), f(1), f(2), f(3)),
                BlendEquation => g.BlendEquation(u(0)),
                BlendEquationSeparate => g.BlendEquationSeparate(u(0), u(1)),
                BlendFunc => g.BlendFunc(u(0), u(1)),
                BlendFuncSeparate => g.BlendFuncSeparate(u(0), u(1), u(2), u(3)),
                BlitFramebuffer => {
                    g.BlitFramebuffer(i(0), i(1), i(2), i(3), i(4), i(5), i(6), i(7), u(8), u(9))
                }
                Clear => g.Clear(u(0)),
                ClearBufferfi => g.ClearBufferfi(u(0), i(1), f(2), i(3)),
                ClearColor => g.ClearColor(f(0), f(1), f(2), f(3)),
                ClearDepth => g.ClearDepthf(f(0)),
                ClearStencil => g.ClearStencil(i(0)),
                ColorMask => {
                    self.alpha_write = b(3);
                    g.ColorMask(
                        b(0),
                        b(1),
                        b(2),
                        if self.opaque_target() { 0 } else { b(3) },
                    );
                }
                CompileShader => g.CompileShader(u(0)),
                CopyBufferSubData => {
                    g.CopyBufferSubData(u(0), u(1), offset(2), offset(3), offset(4))
                }
                CopyTexImage2D => g.CopyTexImage2D(u(0), i(1), u(2), i(3), i(4), i(5), i(6), i(7)),
                CopyTexSubImage2D => {
                    g.CopyTexSubImage2D(u(0), i(1), i(2), i(3), i(4), i(5), i(6), i(7))
                }
                CopyTexSubImage3D => {
                    g.CopyTexSubImage3D(u(0), i(1), i(2), i(3), i(4), i(5), i(6), i(7), i(8))
                }
                CreateBuffer => {
                    g.GenBuffers(1, &mut name);
                    return Value::Object(Kind::Buffer, name);
                }
                CreateFramebuffer => {
                    g.GenFramebuffers(1, &mut name);
                    return Value::Object(Kind::Framebuffer, name);
                }
                CreateQuery => {
                    g.GenQueries(1, &mut name);
                    return Value::Object(Kind::Query, name);
                }
                CreateRenderbuffer => {
                    g.GenRenderbuffers(1, &mut name);
                    return Value::Object(Kind::Renderbuffer, name);
                }
                CreateSampler => {
                    g.GenSamplers(1, &mut name);
                    return Value::Object(Kind::Sampler, name);
                }
                CreateTexture => {
                    g.GenTextures(1, &mut name);
                    return Value::Object(Kind::Texture, name);
                }
                CreateTransformFeedback => {
                    g.GenTransformFeedbacks(1, &mut name);
                    return Value::Object(Kind::TransformFeedback, name);
                }
                CreateVertexArray => {
                    g.GenVertexArrays(1, &mut name);
                    return Value::Object(Kind::VertexArrayObject, name);
                }
                CullFace => g.CullFace(u(0)),
                DeleteFramebuffer => {
                    g.DeleteFramebuffers(1, &u(0));
                    self.apply_alpha_mask();
                }
                DeleteProgram => {
                    self.uniform_types.remove(&u(0));
                    g.DeleteProgram(u(0));
                }
                DeleteQuery => {
                    // WebGL releases a query's active target on deletion.
                    // GLES can keep a delete-marked query active until EndQuery.
                    if u(0) != 0 {
                        for target in [
                            gl::ANY_SAMPLES_PASSED,
                            gl::ANY_SAMPLES_PASSED_CONSERVATIVE,
                            gl::TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN,
                        ] {
                            let mut active = 0;
                            g.GetQueryiv(target, gl::CURRENT_QUERY, &mut active);
                            if active as u32 == u(0) {
                                g.EndQuery(target);
                                break;
                            }
                        }
                        g.DeleteQueries(1, &u(0));
                    }
                }
                DeleteRenderbuffer => g.DeleteRenderbuffers(1, &u(0)),
                DeleteSampler => g.DeleteSamplers(1, &u(0)),
                DeleteShader => g.DeleteShader(u(0)),
                DeleteTexture => g.DeleteTextures(1, &u(0)),
                DeleteTransformFeedback => g.DeleteTransformFeedbacks(1, &u(0)),
                DeleteVertexArray => g.DeleteVertexArrays(1, &u(0)),
                DepthFunc => g.DepthFunc(u(0)),
                DepthMask => g.DepthMask(b(0)),
                DepthRange => g.DepthRangef(f(0), f(1)),
                DetachShader => g.DetachShader(u(0), u(1)),
                Disable => g.Disable(u(0)),
                DisableVertexAttribArray => g.DisableVertexAttribArray(u(0)),
                DrawArrays => g.DrawArrays(u(0), i(1), i(2)),
                DrawArraysInstanced => g.DrawArraysInstanced(u(0), i(1), i(2), i(3)),
                Enable => g.Enable(u(0)),
                EnableVertexAttribArray => g.EnableVertexAttribArray(u(0)),
                EndQuery => g.EndQuery(u(0)),
                EndTransformFeedback => g.EndTransformFeedback(),
                Finish => g.Finish(),
                Flush => g.Flush(),
                FramebufferRenderbuffer => g.FramebufferRenderbuffer(u(0), u(1), u(2), u(3)),
                FramebufferTexture2D => g.FramebufferTexture2D(u(0), u(1), u(2), u(3), i(4)),
                FramebufferTextureLayer => g.FramebufferTextureLayer(u(0), u(1), u(2), i(3), i(4)),
                FrontFace => g.FrontFace(u(0)),
                GenerateMipmap => g.GenerateMipmap(u(0)),
                Hint => g.Hint(u(0), u(1)),
                IsBuffer => return Value::Bool(g.IsBuffer(u(0)) != 0),
                IsEnabled => return Value::Bool(g.IsEnabled(u(0)) != 0),
                IsFramebuffer => return Value::Bool(g.IsFramebuffer(u(0)) != 0),
                IsProgram => return Value::Bool(g.IsProgram(u(0)) != 0),
                IsQuery => return Value::Bool(g.IsQuery(u(0)) != 0),
                IsRenderbuffer => return Value::Bool(g.IsRenderbuffer(u(0)) != 0),
                IsSampler => return Value::Bool(g.IsSampler(u(0)) != 0),
                IsShader => return Value::Bool(g.IsShader(u(0)) != 0),
                IsTexture => return Value::Bool(g.IsTexture(u(0)) != 0),
                IsTransformFeedback => return Value::Bool(g.IsTransformFeedback(u(0)) != 0),
                IsVertexArray => return Value::Bool(g.IsVertexArray(u(0)) != 0),
                LineWidth => g.LineWidth(f(0)),
                LinkProgram => {
                    self.uniform_types.remove(&u(0));
                    g.LinkProgram(u(0));
                }
                PauseTransformFeedback => g.PauseTransformFeedback(),
                PolygonOffset => g.PolygonOffset(f(0), f(1)),
                ReadBuffer => g.ReadBuffer(u(0)),
                RenderbufferStorage => g.RenderbufferStorage(u(0), u(1), i(2), i(3)),
                RenderbufferStorageMultisample => {
                    g.RenderbufferStorageMultisample(u(0), i(1), u(2), i(3), i(4))
                }
                ResumeTransformFeedback => g.ResumeTransformFeedback(),
                SampleCoverage => g.SampleCoverage(f(0), b(1)),
                SamplerParameterf => g.SamplerParameterf(u(0), u(1), f(2)),
                SamplerParameteri => g.SamplerParameteri(u(0), u(1), i(2)),
                Scissor => g.Scissor(i(0), i(1), i(2), i(3)),
                StencilFunc => g.StencilFunc(u(0), i(1), u(2)),
                StencilFuncSeparate => g.StencilFuncSeparate(u(0), u(1), i(2), u(3)),
                StencilMask => g.StencilMask(u(0)),
                StencilMaskSeparate => g.StencilMaskSeparate(u(0), u(1)),
                StencilOp => g.StencilOp(u(0), u(1), u(2)),
                StencilOpSeparate => g.StencilOpSeparate(u(0), u(1), u(2), u(3)),
                TexParameterf => g.TexParameterf(u(0), u(1), f(2)),
                TexParameteri => g.TexParameteri(u(0), u(1), i(2)),
                TexStorage2D => g.TexStorage2D(u(0), i(1), u(2), i(3), i(4)),
                TexStorage3D => g.TexStorage3D(u(0), i(1), u(2), i(3), i(4), i(5)),
                Uniform1f => g.Uniform1f(i(0), f(1)),
                Uniform1fv => uniform!(Uniform1fv, 1),
                Uniform1i => g.Uniform1i(i(0), i(1)),
                Uniform1iv => uniform!(Uniform1iv, 1),
                Uniform1ui => g.Uniform1ui(i(0), u(1)),
                Uniform1uiv => uniform!(Uniform1uiv, 1),
                Uniform2f => g.Uniform2f(i(0), f(1), f(2)),
                Uniform2fv => uniform!(Uniform2fv, 2),
                Uniform2i => g.Uniform2i(i(0), i(1), i(2)),
                Uniform2iv => uniform!(Uniform2iv, 2),
                Uniform2ui => g.Uniform2ui(i(0), u(1), u(2)),
                Uniform2uiv => uniform!(Uniform2uiv, 2),
                Uniform3f => g.Uniform3f(i(0), f(1), f(2), f(3)),
                Uniform3fv => uniform!(Uniform3fv, 3),
                Uniform3i => g.Uniform3i(i(0), i(1), i(2), i(3)),
                Uniform3iv => uniform!(Uniform3iv, 3),
                Uniform3ui => g.Uniform3ui(i(0), u(1), u(2), u(3)),
                Uniform3uiv => uniform!(Uniform3uiv, 3),
                Uniform4f => g.Uniform4f(i(0), f(1), f(2), f(3), f(4)),
                Uniform4fv => uniform!(Uniform4fv, 4),
                Uniform4i => g.Uniform4i(i(0), i(1), i(2), i(3), i(4)),
                Uniform4iv => uniform!(Uniform4iv, 4),
                Uniform4ui => g.Uniform4ui(i(0), u(1), u(2), u(3), u(4)),
                Uniform4uiv => uniform!(Uniform4uiv, 4),
                UniformBlockBinding => g.UniformBlockBinding(u(0), u(1), u(2)),
                UniformMatrix2fv => uniform!(UniformMatrix2fv, 4, b(1)),
                UniformMatrix2x3fv => uniform!(UniformMatrix2x3fv, 6, b(1)),
                UniformMatrix2x4fv => uniform!(UniformMatrix2x4fv, 8, b(1)),
                UniformMatrix3fv => uniform!(UniformMatrix3fv, 9, b(1)),
                UniformMatrix3x2fv => uniform!(UniformMatrix3x2fv, 6, b(1)),
                UniformMatrix3x4fv => uniform!(UniformMatrix3x4fv, 12, b(1)),
                UniformMatrix4fv => uniform!(UniformMatrix4fv, 16, b(1)),
                UniformMatrix4x2fv => uniform!(UniformMatrix4x2fv, 8, b(1)),
                UniformMatrix4x3fv => uniform!(UniformMatrix4x3fv, 12, b(1)),
                UseProgram => g.UseProgram(u(0)),
                ValidateProgram => g.ValidateProgram(u(0)),
                VertexAttrib1f => g.VertexAttrib1f(u(0), f(1)),
                VertexAttrib1fv => attrib!(VertexAttrib1fv, 1),
                VertexAttrib2f => g.VertexAttrib2f(u(0), f(1), f(2)),
                VertexAttrib2fv => attrib!(VertexAttrib2fv, 2),
                VertexAttrib3f => g.VertexAttrib3f(u(0), f(1), f(2), f(3)),
                VertexAttrib3fv => attrib!(VertexAttrib3fv, 3),
                VertexAttrib4f => g.VertexAttrib4f(u(0), f(1), f(2), f(3), f(4)),
                VertexAttrib4fv => attrib!(VertexAttrib4fv, 4),
                VertexAttribDivisor => g.VertexAttribDivisor(u(0), u(1)),
                VertexAttribI4i => g.VertexAttribI4i(u(0), i(1), i(2), i(3), i(4)),
                VertexAttribI4iv => attrib!(VertexAttribI4iv, 4),
                VertexAttribI4ui => g.VertexAttribI4ui(u(0), u(1), u(2), u(3), u(4)),
                VertexAttribI4uiv => attrib!(VertexAttribI4uiv, 4),
                Viewport => g.Viewport(i(0), i(1), i(2), i(3)),
                _ => return self.query(c),
            }
        }
        Value::Void
    }
}

impl Call {
    fn words(&self) -> Vec<u32> {
        // A byte vector does not guarantee the alignment GLES needs.
        self.bytes
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_ne_bytes)
            .collect()
    }
}
