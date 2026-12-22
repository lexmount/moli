//! WebGPU interface and namespace declarations. No backend dependency here.
use crate::interfaces::EventTarget;
use moli_webapi_declare::WebApiInterfaceDescriptor;

macro_rules! gpu_interfaces {
    ($($name:ident $(: $parent:path)?;)+) => {
        moli_webapi_declare::declare_web_api_interfaces! {
            $(pub $name $(: $parent)?;)+
        }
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

// Iterator prototypes are realm-local and have no global constructor.
moli_webapi_declare::declare_web_api_interfaces! {
    pub WGSLLanguageFeaturesIterator = "WGSLLanguageFeatures Iterator";
    pub GPUSupportedFeaturesIterator = "GPUSupportedFeatures Iterator";
}

gpu_interfaces! {
    GPU;
    WGSLLanguageFeatures;
    GPUSupportedFeatures;
    GPUAdapter;
    GPUAdapterInfo;
    GPUSupportedLimits;
    GPUDevice: EventTarget;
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
    GPUPipelineError: crate::interfaces::DOMException;
    GPUError;
    GPUValidationError: GPUError;
    GPUOutOfMemoryError: GPUError;
    GPUInternalError: GPUError;
    GPUUncapturedErrorEvent: crate::interfaces::Event;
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
