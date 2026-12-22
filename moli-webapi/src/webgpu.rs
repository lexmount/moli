//! WebGPU interface and namespace declarations. No backend dependency here.
pub use crate::interfaces::{GPUSupportedFeaturesIterator, WGSLLanguageFeaturesIterator};
use moli_webapi_declare::WebApiInterfaceDescriptor;

macro_rules! gpu_interfaces {
    ($($name:ident;)+) => {
        pub use crate::interfaces::{$($name,)+};
        pub const INTERFACES: &[WebApiInterfaceDescriptor] = &[$($name::DESCRIPTOR,)+];
        pub fn descriptor(name: &str) -> Option<WebApiInterfaceDescriptor> {
            match name {
                $($name::NAME => Some($name::DESCRIPTOR),)+
                WGSLLanguageFeaturesIterator::NAME => Some(WGSLLanguageFeaturesIterator::DESCRIPTOR),
                GPUSupportedFeaturesIterator::NAME => Some(GPUSupportedFeaturesIterator::DESCRIPTOR),
                _ => None,
            }
        }
    };
}

// These are the WebGPU interfaces exposed on the global object. The
// native catalog also includes iterator prototypes with no constructor.
gpu_interfaces! {
    GPU;
    WGSLLanguageFeatures;
    GPUSupportedFeatures;
    GPUAdapter;
    GPUAdapterInfo;
    GPUSupportedLimits;
    GPUDevice;
    GPUQueue;
    GPUBuffer;
    GPUTexture;
    GPUTextureView;
    GPUExternalTexture;
    GPUQuerySet;
    GPURenderBundle;
    GPURenderBundleEncoder;
    GPUSampler;
    GPUShaderModule;
    GPUCompilationInfo;
    GPUCompilationMessage;
    GPUBindGroupLayout;
    GPUPipelineLayout;
    GPUBindGroup;
    GPUComputePipeline;
    GPURenderPipeline;
    GPUCommandEncoder;
    GPUComputePassEncoder;
    GPURenderPassEncoder;
    GPUCommandBuffer;
    GPUCanvasContext;
    GPUDeviceLostInfo;
    GPUPipelineError;
    GPUError;
    GPUValidationError;
    GPUOutOfMemoryError;
    GPUInternalError;
    GPUUncapturedErrorEvent;
}

pub const NAMESPACES: &[(&str, &[(&str, u32)])] = &[
    (
        "GPUBufferUsage",
        &[
            ("MAP_READ", 1),
            ("MAP_WRITE", 2),
            ("COPY_SRC", 4),
            ("COPY_DST", 8),
            ("INDEX", 16),
            ("VERTEX", 32),
            ("UNIFORM", 64),
            ("STORAGE", 128),
            ("INDIRECT", 256),
            ("QUERY_RESOLVE", 512),
        ],
    ),
    ("GPUMapMode", &[("READ", 1), ("WRITE", 2)]),
    (
        "GPUShaderStage",
        &[("VERTEX", 1), ("FRAGMENT", 2), ("COMPUTE", 4)],
    ),
    (
        "GPUTextureUsage",
        &[
            ("COPY_SRC", 1),
            ("COPY_DST", 2),
            ("TEXTURE_BINDING", 4),
            ("STORAGE_BINDING", 8),
            ("RENDER_ATTACHMENT", 16),
        ],
    ),
    (
        "GPUColorWrite",
        &[
            ("RED", 1),
            ("GREEN", 2),
            ("BLUE", 4),
            ("ALPHA", 8),
            ("ALL", 15),
        ],
    ),
];
