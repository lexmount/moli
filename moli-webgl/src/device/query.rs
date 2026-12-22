use super::*;

fn decoded(text: &[u8], len: i32) -> String {
    String::from_utf8_lossy(&text[..(len as usize).min(text.len())]).into_owned()
}

// Reflect only when the page actually reads a uniform. Array locations need
// not be contiguous. Relinking or deleting the program drops this index.
fn uniform_types(g: &gl::Gles2, program: u32) -> HashMap<i32, u32> {
    let mut types = HashMap::new();
    let (mut count, mut max_len) = (0, 0);
    // SAFETY: count and max_len are scalar queries, and each name buffer is
    // limited to the exact capacity passed to GLES.
    unsafe {
        g.GetProgramiv(program, gl::ACTIVE_UNIFORMS, &mut count);
        g.GetProgramiv(program, gl::ACTIVE_UNIFORM_MAX_LENGTH, &mut max_len);
        let mut name = vec![0; max_len.max(1) as usize];
        for index in 0..count {
            let (mut len, mut size, mut ty) = (0, 0, 0);
            g.GetActiveUniform(
                program,
                index as u32,
                max_len,
                &mut len,
                &mut size,
                &mut ty,
                name.as_mut_ptr().cast(),
            );
            if len <= 0 {
                continue;
            }
            let loc = g.GetUniformLocation(program, name.as_ptr().cast());
            if loc < 0 {
                continue;
            } // Uniform block member.
            types.insert(loc, ty);
            if size > 1 {
                let first = decoded(&name, len);
                let base = first.strip_suffix("[0]").unwrap_or(&first);
                for i in 1..size {
                    let element = CString::new(format!("{base}[{i}]")).unwrap();
                    let loc = g.GetUniformLocation(program, element.as_ptr());
                    if loc >= 0 {
                        types.insert(loc, ty);
                    }
                }
            }
        }
    }
    types
}

impl Device {
    fn uniform(&mut self, program: u32, location: i32) -> Value {
        let types = self
            .uniform_types
            .entry(program)
            .or_insert_with(|| uniform_types(&self.surface.gl, program));
        let Some(&ty) = types.get(&location) else {
            return self.fail(INVALID_OPERATION);
        };
        let angle = &self.surface.angle;
        // ANGLE takes the destination capacity in bytes for GetUniform.
        // Each read returns just one element, at most a mat4.
        macro_rules! read {
            ($get:ident, $ty:ty) => {{
                let mut values = [<$ty>::default(); 16];
                let mut len = 0;
                // SAFETY: values is live for the complete robust query.
                unsafe {
                    (angle.$get)(
                        program,
                        location,
                        size_of_val(&values) as i32,
                        &mut len,
                        values.as_mut_ptr(),
                    );
                }
                if !(1..=16).contains(&len) {
                    return Value::Null;
                }
                values[..len as usize].to_vec()
            }};
        }
        use gl::*;
        match ty {
            BOOL | BOOL_VEC2 | BOOL_VEC3 | BOOL_VEC4 => {
                let v = read!(glGetUniformivRobustANGLE, i32);
                if v.len() == 1 {
                    Value::Bool(v[0] != 0)
                } else {
                    Value::Bools(v.iter().map(|&x| x != 0).collect())
                }
            }
            UNSIGNED_INT | UNSIGNED_INT_VEC2 | UNSIGNED_INT_VEC3 | UNSIGNED_INT_VEC4 => {
                let v = read!(glGetUniformuivRobustANGLE, u32);
                if v.len() == 1 {
                    v[0].into()
                } else {
                    Value::Uints(v)
                }
            }
            FLOAT
            | FLOAT_VEC2
            | FLOAT_VEC3
            | FLOAT_VEC4
            | FLOAT_MAT2
            | FLOAT_MAT3
            | FLOAT_MAT4
            | gl::FLOAT_MAT2x3..=gl::FLOAT_MAT4x3 => {
                let v = read!(glGetUniformfvRobustANGLE, f32);
                if v.len() == 1 {
                    v[0].into()
                } else {
                    Value::Floats(v)
                }
            }
            // Signed integers and sampler units.
            _ => {
                let v = read!(glGetUniformivRobustANGLE, i32);
                if v.len() == 1 {
                    v[0].into()
                } else {
                    Value::Ints(v)
                }
            }
        }
    }

    fn extensions(&self) -> Vec<String> {
        let available = format!(
            "{} {}",
            self.surface.string(gl::EXTENSIONS),
            self.surface.string(0x93a8)
        );
        let mut names = vec![
            "WEBGL_lose_context".into(),
            "WEBGL_debug_renderer_info".into(),
        ];
        for (min, max, name) in [
            (1, 1, "OES_vertex_array_object"),
            (1, 1, "OES_texture_float"),
            (1, 1, "OES_texture_half_float"),
            (1, 1, "OES_texture_half_float_linear"),
            (1, 1, "OES_element_index_uint"),
            (1, 1, "OES_standard_derivatives"),
            (1, 1, "EXT_frag_depth"),
            (1, 1, "EXT_shader_texture_lod"),
            (1, 2, "OES_texture_float_linear"),
            (1, 2, "EXT_color_buffer_half_float"),
            (2, 2, "EXT_color_buffer_float"),
            (1, 2, "EXT_float_blend"),
            (1, 2, "EXT_texture_filter_anisotropic"),
        ] {
            if (min..=max).contains(&self.cfg.version)
                && (name != "OES_vertex_array_object" || {
                    let g = &self.surface.gl;
                    g.GenVertexArraysOES.is_loaded()
                        && g.DeleteVertexArraysOES.is_loaded()
                        && g.BindVertexArrayOES.is_loaded()
                        && g.IsVertexArrayOES.is_loaded()
                })
                && available
                    .split_ascii_whitespace()
                    .any(|e| e.strip_prefix("GL_") == Some(name))
            {
                names.push(name.into());
            }
        }
        names
    }

    fn parameter(&mut self, key: u32) -> Value {
        use gl::*;
        let g = &self.surface.gl;
        let kind = match key {
            ARRAY_BUFFER_BINDING
            | ELEMENT_ARRAY_BUFFER_BINDING
            | PIXEL_PACK_BUFFER_BINDING
            | PIXEL_UNPACK_BUFFER_BINDING
            | COPY_READ_BUFFER_BINDING
            | COPY_WRITE_BUFFER_BINDING
            | UNIFORM_BUFFER_BINDING
            | TRANSFORM_FEEDBACK_BUFFER_BINDING => Some(Kind::Buffer),
            TEXTURE_BINDING_2D
            | TEXTURE_BINDING_3D
            | TEXTURE_BINDING_2D_ARRAY
            | TEXTURE_BINDING_CUBE_MAP => Some(Kind::Texture),
            FRAMEBUFFER_BINDING | READ_FRAMEBUFFER_BINDING => Some(Kind::Framebuffer),
            RENDERBUFFER_BINDING => Some(Kind::Renderbuffer),
            CURRENT_PROGRAM => Some(Kind::Program),
            SAMPLER_BINDING => Some(Kind::Sampler),
            VERTEX_ARRAY_BINDING => Some(Kind::VertexArrayObject),
            TRANSFORM_FEEDBACK_BINDING => Some(Kind::TransformFeedback),
            _ => None,
        };
        if let Some(kind) = kind {
            return Value::Object(kind, self.integer(key) as u32);
        }
        match key {
            NUM_COMPRESSED_TEXTURE_FORMATS
            | SHADER_COMPILER
            | SHADER_BINARY_FORMATS
            | NUM_SHADER_BINARY_FORMATS
            | NUM_PROGRAM_BINARY_FORMATS
            | PROGRAM_BINARY_FORMATS => self.fail(INVALID_ENUM),
            VERSION => Value::Text(format!(
                "WebGL {}.0 ({})",
                self.cfg.version,
                self.surface.string(VERSION)
            )),
            SHADING_LANGUAGE_VERSION => Value::Text(format!(
                "WebGL GLSL ES {} ({})",
                if self.cfg.version == 2 { "3.00" } else { "1.0" },
                self.surface.string(key)
            )),
            VENDOR => Value::Text("WebKit".into()),
            RENDERER => Value::Text("WebKit WebGL".into()),
            0x9245 => Value::Text(self.surface.string(VENDOR)),
            0x9246 => Value::Text(self.surface.string(RENDERER)),
            0x9247 => Value::Number(0.),
            0x9240 => Value::Bool(self.flip_y),
            0x9241 => Value::Bool(self.premultiply),
            0x9243 => self.colorspace.into(),
            COMPRESSED_TEXTURE_FORMATS => Value::Uints(vec![]),
            ALPHA_BITS if self.opaque_target() => Value::Number(0.),
            COLOR_WRITEMASK => {
                let mut v = [0; 4];
                unsafe { g.GetBooleanv(key, v.as_mut_ptr()) }
                v[3] = self.alpha_write;
                Value::Bools(v.iter().map(|&x| x != 0).collect())
            }
            COLOR_CLEAR_VALUE
            | BLEND_COLOR
            | DEPTH_RANGE
            | ALIASED_POINT_SIZE_RANGE
            | ALIASED_LINE_WIDTH_RANGE
            | DEPTH_CLEAR_VALUE
            | POLYGON_OFFSET_FACTOR
            | POLYGON_OFFSET_UNITS
            | LINE_WIDTH
            | SAMPLE_COVERAGE_VALUE
            | MAX_TEXTURE_LOD_BIAS => {
                let len = match key {
                    COLOR_CLEAR_VALUE | BLEND_COLOR => 4,
                    DEPTH_RANGE | ALIASED_POINT_SIZE_RANGE | ALIASED_LINE_WIDTH_RANGE => 2,
                    _ => 1,
                };
                let mut v = vec![0.; len];
                unsafe { g.GetFloatv(key, v.as_mut_ptr()) }
                if len == 1 {
                    v[0].into()
                } else {
                    Value::Floats(v)
                }
            }
            VIEWPORT | SCISSOR_BOX | MAX_VIEWPORT_DIMS => {
                let mut v = vec![0; if key == MAX_VIEWPORT_DIMS { 2 } else { 4 }];
                unsafe { g.GetIntegerv(key, v.as_mut_ptr()) }
                Value::Ints(v)
            }
            BLEND
            | CULL_FACE
            | DEPTH_TEST
            | DEPTH_WRITEMASK
            | DITHER
            | POLYGON_OFFSET_FILL
            | SAMPLE_ALPHA_TO_COVERAGE
            | SAMPLE_COVERAGE
            | SAMPLE_COVERAGE_INVERT
            | SCISSOR_TEST
            | STENCIL_TEST
            | RASTERIZER_DISCARD
            | TRANSFORM_FEEDBACK_ACTIVE
            | TRANSFORM_FEEDBACK_PAUSED => Value::Bool(self.integer(key) != 0),
            _ => {
                let mut v = 0;
                let mut len = 0;
                unsafe { (self.surface.angle.glGetIntegervRobustANGLE)(key, 1, &mut len, &mut v) }
                if len == 0 { Value::Null } else { v.into() }
            }
        }
    }

    // Nullable object queries must distinguish a real zero from a failed
    // GLES query. Preserve pending errors for getError before isolating this call.
    pub(super) fn query(&mut self, c: Call) -> Value {
        use Op::*;
        if !matches!(
            c.op,
            GetBufferParameter
                | GetFramebufferAttachmentParameter
                | GetProgramParameter
                | GetRenderbufferParameter
                | GetShaderParameter
                | GetTexParameter
                | GetSamplerParameter
                | GetVertexAttrib
                | GetInternalformatParameter
                | GetActiveUniforms
                | GetActiveUniformBlockName
                | GetActiveUniformBlockParameter
                | GetQueryParameter
                | GetIndexedParameter
                | GetQuery
        ) {
            return self.query_value(c);
        }
        let _ = self.capture_errors();
        let value = self.query_value(c);
        if self.capture_errors() {
            Value::Null
        } else {
            value
        }
    }

    fn capture_errors(&mut self) -> bool {
        let mut failed = false;
        // SAFETY: the helper owns the current GL context.
        loop {
            let code = unsafe { self.surface.gl.GetError() };
            if code == gl::NO_ERROR {
                return failed;
            }
            self.fail(code);
            failed = true;
        }
    }

    fn query_value(&mut self, c: Call) -> Value {
        use Op::*;
        let u = |n: usize| c.args[n] as u32;
        let g = &self.surface.gl;
        let a = u(0);
        let b = u(1);
        let mut p = 0;
        // Fixed-size query outputs use the maximum for their specified pname.
        // Names and logs always have an explicit destination capacity.
        unsafe {
            match c.op {
                GetSupportedExtensions => Value::Strings(self.extensions()),
                GetExtension => {
                    let Some(name) = c.strings.first().and_then(|requested| {
                        self.extensions()
                            .into_iter()
                            .find(|k| k.eq_ignore_ascii_case(requested))
                    }) else {
                        return Value::Null;
                    };
                    if !name.starts_with("WEBGL_") {
                        let ext = CString::new(format!("GL_{name}")).unwrap();
                        let available = self.surface.string(gl::EXTENSIONS);
                        if !available
                            .split_ascii_whitespace()
                            .any(|e| e.as_bytes() == ext.as_bytes())
                        {
                            (self.surface.angle.glRequestExtensionANGLE)(ext.as_ptr());
                            if !self
                                .surface
                                .string(gl::EXTENSIONS)
                                .split_ascii_whitespace()
                                .any(|e| e.as_bytes() == ext.as_bytes())
                            {
                                return Value::Null;
                            }
                        }
                    }
                    if name == "OES_vertex_array_object" {
                        self.vao_extension = true;
                    }
                    Value::Text(name)
                }
                GetParameter => self.parameter(a),
                GetShaderPrecisionFormat => {
                    let mut range = [0; 2];
                    g.GetShaderPrecisionFormat(a, b, range.as_mut_ptr(), &mut p);
                    Value::Precision([range[0], range[1], p])
                }
                GetActiveAttrib | GetActiveUniform | GetTransformFeedbackVarying => {
                    let mut buf = vec![0; 16384];
                    let (mut length, mut size, mut ty) = (0, 0, 0);
                    let ptr = buf.as_mut_ptr().cast();
                    let n = buf.len() as i32;
                    match c.op {
                        GetActiveUniform => {
                            g.GetActiveUniform(a, b, n, &mut length, &mut size, &mut ty, ptr)
                        }
                        GetActiveAttrib => {
                            g.GetActiveAttrib(a, b, n, &mut length, &mut size, &mut ty, ptr)
                        }
                        _ => g.GetTransformFeedbackVarying(
                            a,
                            b,
                            n,
                            &mut length,
                            &mut size,
                            &mut ty,
                            ptr,
                        ),
                    }
                    if length == 0 {
                        Value::Null
                    } else {
                        Value::Active(decoded(&buf, length), size, ty)
                    }
                }
                GetProgramInfoLog
                | GetShaderInfoLog
                | GetShaderSource
                | GetActiveUniformBlockName => {
                    match c.op {
                        GetShaderSource => g.GetShaderiv(a, gl::SHADER_SOURCE_LENGTH, &mut p),
                        GetProgramInfoLog => g.GetProgramiv(a, gl::INFO_LOG_LENGTH, &mut p),
                        GetShaderInfoLog => g.GetShaderiv(a, gl::INFO_LOG_LENGTH, &mut p),
                        _ => {
                            g.GetProgramiv(a, gl::LINK_STATUS, &mut p);
                            if p == 0 {
                                return self.fail(INVALID_OPERATION);
                            }
                            p = 16384;
                        }
                    }
                    let mut buf = vec![0; p.clamp(1, 4 * 1024 * 1024) as usize];
                    let n = buf.len() as i32;
                    let ptr = buf.as_mut_ptr().cast();
                    match c.op {
                        GetShaderSource => g.GetShaderSource(a, n, &mut p, ptr),
                        GetProgramInfoLog => g.GetProgramInfoLog(a, n, &mut p, ptr),
                        GetShaderInfoLog => g.GetShaderInfoLog(a, n, &mut p, ptr),
                        _ => g.GetActiveUniformBlockName(a, b, n, &mut p, ptr),
                    }
                    Value::Text(decoded(&buf, p))
                }
                GetAttribLocation | GetUniformLocation | GetFragDataLocation
                | GetUniformBlockIndex => {
                    let Ok(s) = CString::new(c.strings.first().map_or("", String::as_str)) else {
                        return self.fail(INVALID_VALUE);
                    };
                    match c.op {
                        GetAttribLocation => g.GetAttribLocation(a, s.as_ptr()).into(),
                        GetFragDataLocation => g.GetFragDataLocation(a, s.as_ptr()).into(),
                        GetUniformBlockIndex => g.GetUniformBlockIndex(a, s.as_ptr()).into(),
                        _ => {
                            let loc = g.GetUniformLocation(a, s.as_ptr());
                            if loc < 0 {
                                Value::Null
                            } else {
                                Value::Object(Kind::UniformLocation, loc as u32)
                            }
                        }
                    }
                }
                GetAttachedShaders => {
                    let mut ids = vec![0; 2];
                    g.GetAttachedShaders(a, 2, &mut p, ids.as_mut_ptr());
                    ids.truncate(p as usize);
                    Value::Objects(Kind::Shader, ids)
                }
                GetShaderParameter | GetProgramParameter => {
                    if c.op == GetShaderParameter {
                        g.GetShaderiv(a, b, &mut p);
                    } else {
                        g.GetProgramiv(a, b, &mut p);
                    }
                    if matches!(
                        b,
                        gl::COMPILE_STATUS
                            | gl::LINK_STATUS
                            | gl::VALIDATE_STATUS
                            | gl::DELETE_STATUS
                    ) {
                        Value::Bool(p != 0)
                    } else {
                        p.into()
                    }
                }
                GetBufferParameter => {
                    g.GetBufferParameteriv(a, b, &mut p);
                    p.into()
                }
                GetRenderbufferParameter => {
                    g.GetRenderbufferParameteriv(a, b, &mut p);
                    p.into()
                }
                GetFramebufferAttachmentParameter => {
                    let binding = if a == gl::READ_FRAMEBUFFER {
                        gl::READ_FRAMEBUFFER_BINDING
                    } else {
                        gl::FRAMEBUFFER_BINDING
                    };
                    let default = self.integer(binding) == 0;
                    if default && self.cfg.version == 1 {
                        return self.fail(INVALID_OPERATION);
                    }
                    if default != matches!(b, gl::BACK | gl::DEPTH | gl::STENCIL) {
                        return self.fail(INVALID_ENUM);
                    }
                    g.GetFramebufferAttachmentParameteriv(a, b, u(2), &mut p);
                    if u(2) == gl::FRAMEBUFFER_ATTACHMENT_OBJECT_NAME {
                        let mut ty = 0;
                        g.GetFramebufferAttachmentParameteriv(
                            a,
                            b,
                            gl::FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE,
                            &mut ty,
                        );
                        Value::Object(
                            if ty as u32 == gl::TEXTURE {
                                Kind::Texture
                            } else {
                                Kind::Renderbuffer
                            },
                            p as u32,
                        )
                    } else {
                        p.into()
                    }
                }
                GetTexParameter | GetSamplerParameter => {
                    let mut values = [0.; 4];
                    if c.op == GetTexParameter {
                        g.GetTexParameterfv(a, b, values.as_mut_ptr())
                    } else {
                        g.GetSamplerParameterfv(a, b, values.as_mut_ptr())
                    }
                    let v = values[0];
                    if b == gl::TEXTURE_IMMUTABLE_FORMAT {
                        Value::Bool(v != 0.)
                    } else {
                        v.into()
                    }
                }
                GetVertexAttrib => {
                    if a >= self.integer(gl::MAX_VERTEX_ATTRIBS) as u32 {
                        return self.fail(INVALID_VALUE);
                    }
                    if b == gl::CURRENT_VERTEX_ATTRIB {
                        let mut v = vec![0.; 4];
                        g.GetVertexAttribfv(a, b, v.as_mut_ptr());
                        return Value::Floats(v);
                    }
                    g.GetVertexAttribiv(a, b, &mut p);
                    match b {
                        gl::VERTEX_ATTRIB_ARRAY_BUFFER_BINDING => {
                            Value::Object(Kind::Buffer, p as u32)
                        }
                        gl::VERTEX_ATTRIB_ARRAY_ENABLED
                        | gl::VERTEX_ATTRIB_ARRAY_INTEGER
                        | gl::VERTEX_ATTRIB_ARRAY_NORMALIZED => Value::Bool(p != 0),
                        _ => p.into(),
                    }
                }
                GetVertexAttribOffset => {
                    let mut ptr = null_mut();
                    g.GetVertexAttribPointerv(a, b, &raw mut ptr);
                    Value::Number(ptr as usize as f64)
                }
                GetUniform => self.uniform(a, b as i32),
                GetInternalformatParameter => {
                    g.GetInternalformativ(a, b, gl::NUM_SAMPLE_COUNTS, 1, &mut p);
                    let mut v = vec![0; p.clamp(0, 128) as usize];
                    if !v.is_empty() {
                        g.GetInternalformativ(a, b, u(2), v.len() as i32, v.as_mut_ptr())
                    }
                    Value::Ints(v)
                }
                GetQuery => {
                    g.GetQueryiv(a, b, &mut p);
                    Value::Object(Kind::Query, p as u32)
                }
                GetQueryParameter => {
                    let mut x = 0;
                    // A read of QUERY_RESULT must not wait on the driver.
                    g.GetQueryObjectuiv(a, gl::QUERY_RESULT_AVAILABLE, &mut x);
                    if b == gl::QUERY_RESULT_AVAILABLE || x == 0 {
                        return Value::Bool(x != 0);
                    }
                    g.GetQueryObjectuiv(a, b, &mut x);
                    x.into()
                }
                GetIndexedParameter => {
                    let mut x = 0;
                    g.GetInteger64i_v(a, b, &mut x);
                    if matches!(
                        a,
                        gl::UNIFORM_BUFFER_BINDING | gl::TRANSFORM_FEEDBACK_BUFFER_BINDING
                    ) {
                        Value::Object(Kind::Buffer, x as u32)
                    } else {
                        Value::Number(x as f64)
                    }
                }
                GetUniformIndices => {
                    let Ok(names) = c
                        .strings
                        .iter()
                        .map(|s| CString::new(s.as_str()))
                        .collect::<Result<Vec<_>, _>>()
                    else {
                        return self.fail(INVALID_VALUE);
                    };
                    let ptrs = names.iter().map(|s| s.as_ptr()).collect::<Vec<_>>();
                    let mut indices = vec![0; ptrs.len()];
                    g.GetUniformIndices(a, ptrs.len() as i32, ptrs.as_ptr(), indices.as_mut_ptr());
                    Value::Uints(indices)
                }
                GetActiveUniforms => {
                    let indices = c.words();
                    let mut out = vec![0; indices.len()];
                    g.GetActiveUniformsiv(
                        a,
                        indices.len() as i32,
                        indices.as_ptr(),
                        u(2),
                        out.as_mut_ptr(),
                    );
                    if u(2) == gl::UNIFORM_IS_ROW_MAJOR {
                        Value::Bools(out.into_iter().map(|n| n != 0).collect())
                    } else {
                        Value::Ints(out)
                    }
                }
                GetActiveUniformBlockParameter => {
                    if u(2) == gl::UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES {
                        g.GetActiveUniformBlockiv(a, b, gl::UNIFORM_BLOCK_ACTIVE_UNIFORMS, &mut p);
                        if !(1..=65536).contains(&p) {
                            return Value::Uints(vec![]);
                        }
                        let mut out = vec![0u32; p as usize];
                        g.GetActiveUniformBlockiv(a, b, u(2), out.as_mut_ptr().cast());
                        return Value::Uints(out);
                    }
                    g.GetActiveUniformBlockiv(a, b, u(2), &mut p);
                    if matches!(
                        u(2),
                        gl::UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER
                            | gl::UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER
                    ) {
                        Value::Bool(p != 0)
                    } else {
                        p.into()
                    }
                }
                CheckFramebufferStatus => g.CheckFramebufferStatus(a).into(),
                _ => self.fail(INVALID_OPERATION),
            }
        }
    }
}
