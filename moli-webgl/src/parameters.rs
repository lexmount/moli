//! The WebGL object parameter surface is smaller than the GLES one. Reject
//! unsupported selectors before submitting a query and check the same table
//! on the WebGL thread before passing result storage to GLES.
use super::{Call, Op, gl::*};

fn texture_parameter(key: u32, webgl2: bool) -> bool {
    matches!(
        key,
        TEXTURE_MIN_FILTER | TEXTURE_MAG_FILTER | TEXTURE_WRAP_S | TEXTURE_WRAP_T | 0x84fe
    ) || webgl2
        && matches!(
            key,
            TEXTURE_MIN_LOD
                | TEXTURE_MAX_LOD
                | TEXTURE_WRAP_R
                | TEXTURE_COMPARE_MODE
                | TEXTURE_COMPARE_FUNC
        )
}

impl Call {
    pub fn valid_query_enums(&self, version: u8) -> bool {
        use Op::*;
        let v2 = version == 2;
        let [a, b, c] = [
            self.args[0] as u32,
            self.args[1] as u32,
            self.args[2] as u32,
        ];
        match self.op {
            GetBufferParameter => {
                (matches!(a, ARRAY_BUFFER | ELEMENT_ARRAY_BUFFER)
                    || v2
                        && matches!(
                            a,
                            COPY_READ_BUFFER
                                | COPY_WRITE_BUFFER
                                | PIXEL_PACK_BUFFER
                                | PIXEL_UNPACK_BUFFER
                                | TRANSFORM_FEEDBACK_BUFFER
                                | UNIFORM_BUFFER
                        ))
                    && matches!(b, BUFFER_SIZE | BUFFER_USAGE)
            }
            GetShaderParameter => matches!(b, SHADER_TYPE | DELETE_STATUS | COMPILE_STATUS),
            GetProgramParameter => {
                matches!(
                    b,
                    DELETE_STATUS
                        | LINK_STATUS
                        | VALIDATE_STATUS
                        | ATTACHED_SHADERS
                        | ACTIVE_ATTRIBUTES
                        | ACTIVE_UNIFORMS
                ) || v2
                    && matches!(
                        b,
                        TRANSFORM_FEEDBACK_BUFFER_MODE
                            | TRANSFORM_FEEDBACK_VARYINGS
                            | ACTIVE_UNIFORM_BLOCKS
                    )
            }
            GetFramebufferAttachmentParameter => {
                let target =
                    a == FRAMEBUFFER || v2 && matches!(a, DRAW_FRAMEBUFFER | READ_FRAMEBUFFER);
                let attachment = matches!(
                    b,
                    COLOR_ATTACHMENT0
                        | DEPTH_ATTACHMENT
                        | STENCIL_ATTACHMENT
                        | DEPTH_STENCIL_ATTACHMENT
                ) || v2
                    && matches!(
                        b,
                        BACK | DEPTH | STENCIL | COLOR_ATTACHMENT1..=COLOR_ATTACHMENT31
                    );
                let parameter = matches!(
                    c,
                    FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE
                        | FRAMEBUFFER_ATTACHMENT_OBJECT_NAME
                        | FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL
                        | FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE
                ) || v2
                    && matches!(
                        c,
                        FRAMEBUFFER_ATTACHMENT_TEXTURE_LAYER
                            | FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING
                            | FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE
                            | FRAMEBUFFER_ATTACHMENT_RED_SIZE
                            ..=FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE
                    );
                target && attachment && parameter
            }
            GetRenderbufferParameter => {
                a == RENDERBUFFER
                    && (matches!(
                        b,
                        RENDERBUFFER_WIDTH
                            | RENDERBUFFER_HEIGHT
                            | RENDERBUFFER_INTERNAL_FORMAT
                            | RENDERBUFFER_RED_SIZE
                            ..=RENDERBUFFER_STENCIL_SIZE
                    ) || v2 && b == RENDERBUFFER_SAMPLES)
            }
            GetTexParameter => {
                (matches!(a, TEXTURE_2D | TEXTURE_CUBE_MAP)
                    || v2 && matches!(a, TEXTURE_3D | TEXTURE_2D_ARRAY))
                    && (texture_parameter(b, v2)
                        || v2
                            && matches!(
                                b,
                                TEXTURE_BASE_LEVEL
                                    | TEXTURE_MAX_LEVEL
                                    | TEXTURE_IMMUTABLE_FORMAT
                                    | TEXTURE_IMMUTABLE_LEVELS
                            ))
            }
            GetSamplerParameter => texture_parameter(b, true),
            GetVertexAttrib => {
                matches!(
                    b,
                    VERTEX_ATTRIB_ARRAY_BUFFER_BINDING
                        | VERTEX_ATTRIB_ARRAY_ENABLED
                        | VERTEX_ATTRIB_ARRAY_SIZE
                        | VERTEX_ATTRIB_ARRAY_STRIDE
                        | VERTEX_ATTRIB_ARRAY_TYPE
                        | VERTEX_ATTRIB_ARRAY_NORMALIZED
                        | CURRENT_VERTEX_ATTRIB
                ) || v2 && matches!(b, VERTEX_ATTRIB_ARRAY_DIVISOR | VERTEX_ATTRIB_ARRAY_INTEGER)
            }
            GetIndexedParameter => matches!(
                a,
                UNIFORM_BUFFER_BINDING
                    | TRANSFORM_FEEDBACK_BUFFER_BINDING
                    | UNIFORM_BUFFER_START
                    | TRANSFORM_FEEDBACK_BUFFER_START
                    | UNIFORM_BUFFER_SIZE
                    | TRANSFORM_FEEDBACK_BUFFER_SIZE
            ),
            GetQueryParameter => matches!(b, QUERY_RESULT | QUERY_RESULT_AVAILABLE),
            GetSyncParameter => {
                matches!(b, OBJECT_TYPE | SYNC_STATUS | SYNC_CONDITION | SYNC_FLAGS)
            }
            GetActiveUniforms => matches!(
                c,
                UNIFORM_TYPE
                    | UNIFORM_SIZE
                    | UNIFORM_BLOCK_INDEX
                    | UNIFORM_OFFSET
                    | UNIFORM_ARRAY_STRIDE
                    | UNIFORM_MATRIX_STRIDE
                    | UNIFORM_IS_ROW_MAJOR
            ),
            GetActiveUniformBlockParameter => matches!(
                c,
                UNIFORM_BLOCK_BINDING
                    | UNIFORM_BLOCK_DATA_SIZE
                    | UNIFORM_BLOCK_ACTIVE_UNIFORMS
                    | UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES
                    | UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER
                    | UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER
            ),
            GetInternalformatParameter => {
                a == RENDERBUFFER
                    && c == SAMPLES
                    && matches!(
                        b,
                        R8 | R8_SNORM
                            | RG8
                            | RG8_SNORM
                            | RGB8
                            | RGB8_SNORM
                            | RGB565
                            | RGBA4
                            | RGB5_A1
                            | RGBA8
                            | RGBA8_SNORM
                            | RGB10_A2
                            | RGB10_A2UI
                            | SRGB8
                            | SRGB8_ALPHA8
                            | R16F
                            | RG16F
                            | RGB16F
                            | RGBA16F
                            | R32F
                            | RG32F
                            | RGB32F
                            | RGBA32F
                            | R11F_G11F_B10F
                            | RGB9_E5
                            | R8I
                            ..=RG32UI
                                | RGB8I
                                | RGB8UI
                                | RGB16I
                                | RGB16UI
                                | RGB32I
                                | RGB32UI
                                | RGBA8I
                                | RGBA8UI
                                | RGBA16I
                                | RGBA16UI
                                | RGBA32I
                                | RGBA32UI
                                | RGB
                                | RGBA
                                | DEPTH_STENCIL
                                | DEPTH_COMPONENT16
                                | DEPTH_COMPONENT24
                                | DEPTH_COMPONENT32F
                                | DEPTH24_STENCIL8
                                | DEPTH32F_STENCIL8
                                | STENCIL_INDEX8
                    )
            }
            _ => true,
        }
    }
}
