//! The facade only needs the IDL attribute names. The same table binds real
//! devices' native limits and validates requestDevice.requiredLimits.
#[cfg(feature = "webgpu")]
use super::*;
#[cfg(feature = "webgpu")]
use moli_webgpu::types as t;

macro_rules! web_limits {
    ($($(#[$attr:meta])* $name:literal => $field:ident),* $(,)?) => {
        pub(super) const PROPERTIES: &[super::bindings::Member] = &[
            $($(#[$attr])* super::bindings::Member::new($name, 0)),*
        ];

        #[cfg(feature = "webgpu")]
        pub(super) fn limits_object<'s>(scope: &mut Scope<'s, '_>, limits: &t::Limits) -> Option<Obj<'s>> {
            let obj = new(scope, "GPUSupportedLimits")?;
            $(attr_num(scope, obj, $name, limits.$field as f64);)*
            Some(obj)
        }

        #[cfg(feature = "webgpu")]
        pub(super) fn required_limits(entries: Vec<(webidl::DomString, Limit)>) -> Option<t::Limits> {
            let mut limits = t::Limits::default();
            for (name, Limit(value)) in entries {
                let Some(v) = value else { continue };
                match name.0.as_str() {
                    $($name => {
                        let n = v.try_into().ok()?;
                        limits.$field = if $name.starts_with("min") {
                            if !v.is_power_of_two() { return None; }
                            limits.$field.min(n)
                        } else {
                            limits.$field.max(n)
                        };
                    })*
                    _ => return None,
                }
            }
            Some(limits)
        }
    }
}

// requiredLimits allows explicitly undefined entries.
#[cfg(feature = "webgpu")]
pub(super) struct Limit(Option<u64>);
#[cfg(feature = "webgpu")]
impl<'s> webidl::WebIdlConverter<'s> for Limit {
    type Options = ();
    fn convert(
        scope: &mut Scope<'s, '_>,
        v: Val<'s>,
        context: webidl::Context,
        _: &(),
    ) -> Result<Self, webidl::WebIdlError> {
        if v.is_undefined() {
            return Ok(Self(None));
        }
        webidl::convert::<webidl::EnforceRangeUnsignedLongLong>(scope, v, context)
            .map(|n| Self(Some(n.0)))
    }
}

web_limits! {
    "maxTextureDimension1D" => max_texture_dimension_1d,
    "maxTextureDimension2D" => max_texture_dimension_2d,
    "maxTextureDimension3D" => max_texture_dimension_3d,
    "maxTextureArrayLayers" => max_texture_array_layers,
    "maxBindGroups" => max_bind_groups,
    "maxBindGroupsPlusVertexBuffers" => max_bind_groups_plus_vertex_buffers,
    "maxBindingsPerBindGroup" => max_bindings_per_bind_group,
    "maxDynamicUniformBuffersPerPipelineLayout" => max_dynamic_uniform_buffers_per_pipeline_layout,
    "maxDynamicStorageBuffersPerPipelineLayout" => max_dynamic_storage_buffers_per_pipeline_layout,
    "maxSampledTexturesPerShaderStage" => max_sampled_textures_per_shader_stage,
    "maxSamplersPerShaderStage" => max_samplers_per_shader_stage,
    "maxStorageBuffersPerShaderStage" => max_storage_buffers_per_shader_stage,
    "maxStorageTexturesPerShaderStage" => max_storage_textures_per_shader_stage,
    #[cfg(feature = "webgpu")]
    "maxStorageBuffersInVertexStage" => max_storage_buffers_in_vertex_stage,
    #[cfg(feature = "webgpu")]
    "maxStorageBuffersInFragmentStage" => max_storage_buffers_in_fragment_stage,
    #[cfg(feature = "webgpu")]
    "maxStorageTexturesInVertexStage" => max_storage_textures_in_vertex_stage,
    #[cfg(feature = "webgpu")]
    "maxStorageTexturesInFragmentStage" => max_storage_textures_in_fragment_stage,
    #[cfg(feature = "webgpu")]
    "maxImmediateSize" => max_immediate_size,
    "maxUniformBuffersPerShaderStage" => max_uniform_buffers_per_shader_stage,
    "maxUniformBufferBindingSize" => max_uniform_buffer_binding_size,
    "maxStorageBufferBindingSize" => max_storage_buffer_binding_size,
    "minUniformBufferOffsetAlignment" => min_uniform_buffer_offset_alignment,
    "minStorageBufferOffsetAlignment" => min_storage_buffer_offset_alignment,
    "maxVertexBuffers" => max_vertex_buffers,
    "maxBufferSize" => max_buffer_size,
    "maxVertexAttributes" => max_vertex_attributes,
    "maxVertexBufferArrayStride" => max_vertex_buffer_array_stride,
    "maxInterStageShaderVariables" => max_inter_stage_shader_variables,
    "maxColorAttachments" => max_color_attachments,
    "maxColorAttachmentBytesPerSample" => max_color_attachment_bytes_per_sample,
    "maxComputeWorkgroupStorageSize" => max_compute_workgroup_storage_size,
    "maxComputeInvocationsPerWorkgroup" => max_compute_invocations_per_workgroup,
    "maxComputeWorkgroupSizeX" => max_compute_workgroup_size_x,
    "maxComputeWorkgroupSizeY" => max_compute_workgroup_size_y,
    "maxComputeWorkgroupSizeZ" => max_compute_workgroup_size_z,
    "maxComputeWorkgroupsPerDimension" => max_compute_workgroups_per_dimension,
}
