#[allow(
    unsafe_op_in_unsafe_fn,
    clippy::all,
    dead_code,
    non_snake_case,
    non_camel_case_types,
    non_upper_case_globals
)]
mod gl {
    include!(concat!(env!("OUT_DIR"), "/gles.rs"));
}
include!(concat!(env!("OUT_DIR"), "/constants.rs"));

mod api;
mod device;
mod egl;
mod transport;
pub use api::{Kind, METHODS, Method, Op, Param};
use serde::{Deserialize, Serialize};
pub use transport::{Client, host_configured, initialize_executable, initialize_external_helper};

pub const MAX_TRANSFER: usize = 64 * 1024 * 1024;
pub const INVALID_ENUM: u32 = 0x500;
pub const INVALID_VALUE: u32 = 0x501;
pub const INVALID_OPERATION: u32 = 0x502;
pub const OUT_OF_MEMORY: u32 = 0x505;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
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

#[derive(Default, Serialize, Deserialize, PartialEq, Debug)]
pub enum Source {
    #[default]
    Null,
    Data,
    Offset(usize),
    Image {
        width: u32,
        height: u32,
    },
}

/// Numeric arguments have already undergone Web IDL conversion. Array and
/// shader inputs are captured before leaving the calling JS turn.
#[derive(Serialize, Deserialize, Debug)]
pub struct Call {
    pub op: Op,
    pub args: [f64; 12],
    pub source: Source,
    #[serde(with = "serde_bytes")]
    pub bytes: Vec<u8>,
    pub strings: Vec<String>,
}

impl Call {
    pub fn new(op: Op) -> Self {
        Self {
            op,
            args: [0.; 12],
            source: Source::Null,
            bytes: Vec::new(),
            strings: Vec::new(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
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
    Bytes(#[serde(with = "serde_bytes")] Vec<u8>),
    Created(Config),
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
