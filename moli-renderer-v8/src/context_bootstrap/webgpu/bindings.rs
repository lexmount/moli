use super::*;
use moli_webapi_declare::{
    __private::{invoke_promise_callback, member_adapter, prototype_signature, signed_instance},
    WebApiInterfaceDescriptor,
};

struct Interface {
    interface: WebApiInterfaceDescriptor,
    properties: &'static [Member],
    methods: &'static [Member],
}

pub(super) struct Member {
    name: &'static str,
    length: i32,
    returns_promise: bool,
}

impl Member {
    pub(super) const fn new(name: &'static str, length: i32) -> Self {
        Self {
            name,
            length,
            returns_promise: false,
        }
    }

    const fn promise(self) -> Self {
        Self {
            returns_promise: true,
            ..self
        }
    }
}

macro_rules! members {
    (@properties limits) => { limits::PROPERTIES };
    (@properties [$($name:literal $(=> $kind:ident)?),*]) => {
        &[$(Member::new($name, 0)$(.$kind())?),*]
    };
    ($($name:ident => $fields:tt, [$($method:literal : $len:literal $(=> $kind:ident)?),*];)*) => {
        const MEMBERS: &[Interface] = &[$(Interface {
            interface: crate::web_api_interfaces::$name::DESCRIPTOR,
            properties: members!(@properties $fields),
            methods: &[$(Member::new($method, $len)$(.$kind())?),*],
        }),*];
    }
}
members! {
    Navigator => ["gpu"], [];
    WorkerNavigator => ["gpu"], [];
    GPU => ["wgslLanguageFeatures"], ["getPreferredCanvasFormat":0, "requestAdapter":0 => promise];
    WGSLLanguageFeatures => ["size"], ["entries":0, "forEach":1, "has":1, "keys":0, "values":0];
    GPUSupportedFeatures => ["size"], ["entries":0, "forEach":1, "has":1, "keys":0, "values":0];
    GPUSupportedLimits => limits, [];
    GPUAdapter => ["features", "limits", "info"], ["requestDevice":0 => promise];
    GPUAdapterInfo => ["vendor", "architecture", "device", "description", "subgroupMinSize", "subgroupMaxSize", "isFallbackAdapter"], [];
    GPUDevice => ["features", "limits", "adapterInfo", "lost" => promise, "queue", "onuncapturederror", "label"], [
        "createBindGroup":1, "createBindGroupLayout":1, "createBuffer":1,
        "createCommandEncoder":0, "createComputePipeline":1, "createComputePipelineAsync":1 => promise,
        "createPipelineLayout":1, "createQuerySet":1, "createRenderBundleEncoder":1,
        "createRenderPipeline":1, "createRenderPipelineAsync":1 => promise,
        "createSampler":0, "createShaderModule":1, "createTexture":1,
        "destroy":0, "importExternalTexture":1, "popErrorScope":0 => promise, "pushErrorScope":1
    ];
    GPUQueue => ["label"], [
        "copyExternalImageToTexture":3, "onSubmittedWorkDone":0 => promise, "submit":1,
        "writeBuffer":3, "writeTexture":4
    ];
    GPUBuffer => ["size", "usage", "mapState", "label"], [
        "destroy":0, "getMappedRange":0, "mapAsync":1 => promise,
        "unmap":0
    ];
    GPUTexture => ["width", "height", "depthOrArrayLayers", "mipLevelCount", "sampleCount", "dimension", "format", "usage", "label"], [
        "createView":0, "destroy":0
    ];
    GPUExternalTexture => ["label"], [];
    GPUQuerySet => ["type", "count", "label"], ["destroy":0];
    GPURenderBundle => ["label"], [];
    GPURenderBundleEncoder => ["label"], [
        "finish":0, "insertDebugMarker":1, "pushDebugGroup":1, "setIndexBuffer":2,
        "draw":1, "drawIndexed":1, "drawIndexedIndirect":2, "drawIndirect":2,
        "popDebugGroup":0, "setBindGroup":2, "setPipeline":1, "setVertexBuffer":2
    ];
    GPUTextureView => ["label"], [];
    GPUSampler => ["label"], [];
    GPUShaderModule => ["label"], ["getCompilationInfo":0 => promise];
    GPUCompilationInfo => ["messages"], [];
    GPUCompilationMessage => ["message", "type", "lineNum", "linePos", "offset", "length"], [];
    GPUComputePipeline => ["label"], ["getBindGroupLayout":1];
    GPURenderPipeline => ["label"], ["getBindGroupLayout":1];
    GPUBindGroupLayout => ["label"], [];
    GPUPipelineLayout => ["label"], [];
    GPUBindGroup => ["label"], [];
    GPUCommandEncoder => ["label"], [
        "beginComputePass":0, "beginRenderPass":1, "copyBufferToTexture":3,
        "copyTextureToBuffer":3, "copyTextureToTexture":3, "finish":0,
        "insertDebugMarker":1, "pushDebugGroup":1, "clearBuffer":1,
        "copyBufferToBuffer":2, "popDebugGroup":0, "resolveQuerySet":5
    ];
    GPUComputePassEncoder => ["label"], [
        "insertDebugMarker":1, "pushDebugGroup":1, "dispatchWorkgroups":1,
        "dispatchWorkgroupsIndirect":2, "end":0, "popDebugGroup":0,
        "setBindGroup":2, "setPipeline":1, "writeTimestamp":2
    ];
    GPURenderPassEncoder => ["label"], [
        "executeBundles":1, "insertDebugMarker":1, "pushDebugGroup":1, "setBlendConstant":1,
        "setIndexBuffer":2, "beginOcclusionQuery":1, "draw":1, "drawIndexed":1,
        "drawIndexedIndirect":2, "drawIndirect":2, "end":0, "endOcclusionQuery":0,
        "popDebugGroup":0, "setBindGroup":2, "setPipeline":1,
        "setScissorRect":4, "setStencilReference":1, "setVertexBuffer":2,
        "setViewport":6, "writeTimestamp":2
    ];
    GPUCommandBuffer => ["label"], [];
    GPUCanvasContext => ["canvas"], [
        "configure":1, "getConfiguration":0, "getCurrentTexture":0,
        "unconfigure":0
    ];
    GPUDeviceLostInfo => ["reason", "message"], [];
    GPUPipelineError => ["reason"], [];
    GPUError => ["message"], [];
    GPUUncapturedErrorEvent => ["error"], [];
}

fn sync_member<'s>(
    signature: Option<v8::Local<'s, v8::Signature>>,
    checked: impl v8::MapFnTo<v8::FunctionCallback>,
    signed: impl v8::MapFnTo<v8::FunctionCallback>,
) -> v8::FunctionBuilder<'s, v8::FunctionTemplate> {
    match signature {
        Some(signature) => v8::FunctionTemplate::builder(signed).signature(signature),
        None => v8::FunctionTemplate::builder(checked),
    }
}

fn member_template<'s>(
    scope: &v8::PinScope<'s, '_, ()>,
    data: v8::Local<'s, v8::Integer>,
    length: i32,
    builder: v8::FunctionBuilder<'s, v8::FunctionTemplate>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    builder
        .data(data.into())
        .length(length)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
}

pub(crate) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    let Some((i, api)) = MEMBERS
        .iter()
        .enumerate()
        .find(|(_, d)| d.interface.name() == name)
    else {
        return;
    };
    let proto = template.prototype_template(scope);
    let signature = prototype_signature(scope, api.interface, proto);
    for (j, property) in api.properties.iter().enumerate() {
        let name = property.name;
        let index = v8::Integer::new(scope, ((i << 8) | j) as i32);
        // Promise members must check the receiver inside the rejection boundary.
        // A V8 signature would throw before the callback runs.
        let getter = if property.returns_promise {
            v8::FunctionTemplate::builder(member_adapter(|scope, args, rv| {
                invoke_promise_callback(scope, args, rv, get::<false>)
            }))
        } else {
            sync_member(signature, get::<false>, get::<true>)
        };
        let getter = member_template(scope, index, 0, getter);
        if let Some(label) = v8_string(scope, &format!("get {name}")) {
            getter.set_class_name(label);
        }
        let setter = matches!(name, "label" | "onuncapturederror").then(|| {
            let setter = sync_member(signature, set::<false>, set::<true>);
            let setter = member_template(scope, index, 1, setter);
            if let Some(label) = v8_string(scope, &format!("set {name}")) {
                setter.set_class_name(label);
            }
            setter
        });
        proto.set_accessor_property(
            v8str(scope, name).into(),
            Some(getter),
            setter,
            v8::PropertyAttribute::NONE,
        );
    }
    for (j, operation) in api.methods.iter().enumerate() {
        let name = operation.name;
        let index = v8::Integer::new(scope, ((i << 8) | j) as i32);
        let method = if operation.returns_promise {
            v8::FunctionTemplate::builder(member_adapter(|scope, args, rv| {
                invoke_promise_callback(scope, args, rv, invoke::<false>)
            }))
        } else {
            sync_member(signature, invoke::<false>, invoke::<true>)
        };
        let method = member_template(scope, index, operation.length, method);
        method.set_class_name(v8str(scope, name));
        proto.set_with_attr(
            v8str(scope, name).into(),
            method.into(),
            v8::PropertyAttribute::NONE,
        );
        if name == "values" {
            proto.set_with_attr(
                v8::Symbol::get_iterator(scope).into(),
                method.into(),
                v8::PropertyAttribute::DONT_ENUM,
            );
        }
    }
}

pub(crate) fn namespace_getter<'s>(
    scope: &mut Scope<'s, '_>,
    _: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(index) = args.data().uint32_value(scope) else {
        return;
    };
    let Some(context) = args.holder().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let (name, values) = api::NAMESPACES[index as usize];
    let obj = v8::Object::new(scope);
    let _ = obj.define_own_property(
        scope,
        v8::Symbol::get_to_string_tag(scope).into(),
        v8str(scope, name).into(),
        v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
    );
    for &(name, n) in values {
        let value = v8::Integer::new_from_unsigned(scope, n);
        let _ = obj.define_own_property(
            scope,
            v8str(scope, name).into(),
            value.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
        );
    }
    rv.set(obj.into());
}

fn member_info<'s, const SIGNED: bool>(
    scope: &mut Scope<'s, '_>,
    args: &Args<'s>,
) -> Option<(&'static Interface, usize)> {
    let index = args.data().uint32_value(scope)? as usize;
    let api = MEMBERS.get(index >> 8)?;
    let valid = if SIGNED {
        signed_instance(scope, args.this(), api.interface).is_some()
    } else {
        api.interface.is_instance(scope, args.this())
    };
    if !valid {
        return invalid(scope, "Illegal invocation");
    }
    Some((api, index & 255))
}

fn get<'s, const SIGNED: bool>(
    scope: &mut Scope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some((api, index)) = member_info::<SIGNED>(scope, &args) else {
        return;
    };
    let name = api.properties[index].name;
    let obj = args.this();
    if let Some(v) = get_private_value(scope, obj, name) {
        rv.set(v);
        return;
    }
    match name {
        "gpu" => {
            if !super::super::exposed_interfaces::is_realm_interface_exposed(scope, "GPU") {
                return;
            }
            if let Some(gpu) = new(scope, "GPU")
                && let Some(features) = feature_set::create(
                    scope,
                    "WGSLLanguageFeatures",
                    feature_set::language_features(),
                )
            {
                attr(scope, gpu, "wgslLanguageFeatures", features.into());
                attr(scope, obj, "gpu", gpu.into());
                rv.set(gpu.into());
            }
        }
        "label" => rv.set(v8str(scope, "").into()),
        "onuncapturederror" => rv.set_null(),
        #[cfg(feature = "webgpu")]
        "mapState" => {
            if let Some(state) = backend::map_state(scope, obj) {
                rv.set(v8str(scope, state).into());
            }
        }
        _ => {}
    }
}

fn set<'s, const SIGNED: bool>(
    scope: &mut Scope<'s, '_>,
    args: Args<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    let Some((api, index)) = member_info::<SIGNED>(scope, &args) else {
        return;
    };
    let name = api.properties[index].name;
    if name == "label" {
        if let Some(label) = args.get(0).to_string(scope) {
            attr(scope, args.this(), name, label.into());
        }
    } else {
        super::super::simple_object_event_set_handler(
            scope,
            args.this(),
            "uncapturederror",
            "onuncapturederror",
            args.get(0),
        );
    }
}

fn invoke<'s, const SIGNED: bool>(
    scope: &mut Scope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some((api, index)) = member_info::<SIGNED>(scope, &args) else {
        return;
    };
    let method = &api.methods[index];
    if let Some(value) = dispatch(scope, api, method.name, method.length, &args) {
        rv.set(value);
    }
}

fn dispatch<'s>(
    scope: &mut Scope<'s, '_>,
    api: &Interface,
    method: &'static str,
    len: i32,
    args: &Args<'s>,
) -> Option<Val<'s>> {
    if args.length() < len {
        return invalid(scope, "Not enough arguments for WebGPU method");
    }
    match (api.interface.name(), method) {
        ("GPU", "getPreferredCanvasFormat") => Some(
            v8str(
                scope,
                if cfg!(target_vendor = "apple") {
                    "bgra8unorm"
                } else {
                    "rgba8unorm"
                },
            )
            .into(),
        ),
        ("GPU", "requestAdapter") => request_adapter(scope, args.get(0)),
        ("WGSLLanguageFeatures" | "GPUSupportedFeatures", _) => {
            feature_set::call(scope, api.interface.name(), method, args)
        }
        ("GPUCanvasContext", _) => backend::canvas::call(scope, method, args),
        _ => backend::dispatch(scope, api.interface.name(), method, args),
    }
}

fn request_adapter<'s>(scope: &mut Scope<'s, '_>, value: Val<'s>) -> Option<Val<'s>> {
    // Perform the same WebIDL conversions before returning a promise in both builds.
    let opts = dict(scope, value)?;
    let level = text(scope, opts, "featureLevel", "core")?;
    let fallback = flag(scope, opts, "forceFallbackAdapter")?;
    let preference = field(scope, opts, "powerPreference")?;
    let power = if preference.is_undefined() {
        None
    } else {
        let power = string(scope, preference)?;
        if !matches!(power.as_str(), "low-power" | "high-performance") {
            return invalid(scope, "Invalid powerPreference");
        }
        Some(power)
    };
    if !matches!(level.as_str(), "core" | "compatibility") {
        return unavailable(scope);
    }
    backend::request_adapter(scope, power.as_deref(), fallback)
}
