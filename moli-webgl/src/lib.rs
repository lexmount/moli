//! Native WebGL for Moli hosts. One rendering thread owns the ANGLE display
//! and all EGL contexts in the process. Set `MOLI_WEBGL_BACKEND` before
//! startup. On Linux, `vrooom` also needs `VK_DRIVER_FILES` set to its ICD.

use moli_angle::gl;
use std::sync::atomic::{AtomicBool, Ordering};
include!(concat!(env!("OUT_DIR"), "/constants.rs"));

/// Binding points used to keep JavaScript objects reachable in the renderer.
pub mod binding {
    pub use super::gl::{
        ANY_SAMPLES_PASSED, ANY_SAMPLES_PASSED_CONSERVATIVE, ARRAY_BUFFER, COLOR_ATTACHMENT0,
        COLOR_ATTACHMENT31, COPY_READ_BUFFER, COPY_WRITE_BUFFER, DEPTH_ATTACHMENT,
        DEPTH_STENCIL_ATTACHMENT, DRAW_FRAMEBUFFER, ELEMENT_ARRAY_BUFFER, FRAMEBUFFER,
        PIXEL_PACK_BUFFER, PIXEL_UNPACK_BUFFER, QUERY_RESULT_AVAILABLE, READ_FRAMEBUFFER,
        RENDERBUFFER, SAMPLER_BINDING, STENCIL_ATTACHMENT, TEXTURE_2D, TEXTURE_2D_ARRAY,
        TEXTURE_3D, TEXTURE_CUBE_MAP, TEXTURE0, TRANSFORM_FEEDBACK, TRANSFORM_FEEDBACK_BINDING,
        TRANSFORM_FEEDBACK_BUFFER, TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN, UNIFORM_BUFFER,
        VERTEX_ARRAY_BINDING, VERTEX_ATTRIB_ARRAY_BUFFER_BINDING, VERTEX_ATTRIB_ARRAY_NORMALIZED,
    };
}

mod api;
mod client;
mod device;
mod egl;
mod parameters;
pub use api::{Kind, METHODS, Method, Op, Param};
pub use client::Client;

// Cargo can unify the renderer features of the default CLI and desktop Molio.
// Only applications requesting native WebGL should change the JS bindings.
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Opt into native bindings before creating any JavaScript realms.
pub fn enable() {
    ENABLED.store(true, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub const MAX_TRANSFER: usize = 64 * 1024 * 1024;
pub const INVALID_ENUM: u32 = 0x500;
pub const INVALID_VALUE: u32 = 0x501;
pub const INVALID_OPERATION: u32 = 0x502;
pub const OUT_OF_MEMORY: u32 = 0x505;

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub version: u8,
    pub width: u32,
    pub height: u32,
    pub alpha: bool,
    pub depth: bool,
    pub stencil: bool,
    pub antialias: bool,
    pub premultiplied_alpha: bool,
    pub preserve_drawing_buffer: bool,
    pub fail_if_major_performance_caveat: bool,
}

impl Config {
    pub fn valid_size(w: u32, h: u32) -> bool {
        w <= 16384 && h <= 16384 && u64::from(w) * u64::from(h) <= MAX_TRANSFER as u64 / 4
    }
}

#[derive(Default, PartialEq, Debug)]
pub enum Source {
    #[default]
    Null,
    Data,
    Offset(usize),
    Image {
        width: u32,
        height: u32,
        is_bitmap: bool,
    },
}

/// Numeric arguments have already undergone Web IDL conversion. Array and
/// shader inputs are captured before leaving the calling JS turn.
#[derive(Debug)]
pub struct Call {
    pub op: Op,
    pub args: [f64; 12],
    pub source: Source,
    pub bytes: Vec<u8>,
    pub canvas: Option<std::sync::Arc<moli_canvas::CanvasLayer>>,
    pub strings: Vec<String>,
}

impl Call {
    pub fn new(op: Op) -> Self {
        Self {
            op,
            args: [0.; 12],
            source: Source::Null,
            bytes: Vec::new(),
            canvas: None,
            strings: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub enum Value {
    Void,
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    Strings(Vec<String>),
    Object(Kind, u32),
    Objects(Kind, Vec<u32>),
    Active(String, i32, u32),
    Precision([i32; 3]),
    Ints(Vec<i32>),
    Uints(Vec<u32>),
    Floats(Vec<f32>),
    Bools(Vec<bool>),
    Bytes(Vec<u8>),
}

impl From<u32> for Value {
    fn from(v: u32) -> Self {
        Self::Number(v.into())
    }
}
impl From<i32> for Value {
    fn from(v: i32) -> Self {
        Self::Number(v.into())
    }
}
impl From<f32> for Value {
    fn from(v: f32) -> Self {
        Self::Number(v.into())
    }
}
