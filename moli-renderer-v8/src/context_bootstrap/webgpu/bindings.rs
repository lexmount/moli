use super::*;
use moli_webapi::interfaces::{Navigator, WorkerNavigator};

struct Interface {
    name: &'static str,
    properties: &'static [&'static str],
    methods: &'static [(&'static str, i32)],
}

macro_rules! members {
    ($($name:literal => [$($field:literal),*], [$($method:literal : $len:literal),*];)*) => {
        const MEMBERS:&[Interface]=&[$(Interface{name:$name,properties:&[$($field),*], methods:&[$(($method,$len)),*]}),*];
    }
}
members! {
    "Navigator" => ["gpu"], [];
    "WorkerNavigator" => ["gpu"], [];
    "GPU" => ["wgslLanguageFeatures"], ["requestAdapter":0,"getPreferredCanvasFormat":0];
    "GPUAdapter" => ["features","limits","info"], ["requestDevice":0];
    "GPUAdapterInfo" => ["vendor","architecture","device","description","isFallbackAdapter","subgroupMinSize","subgroupMaxSize"], [];
    "GPUDevice" => ["label","features","limits","adapterInfo","queue","lost","onuncapturederror"], [
        "destroy":0,"createBuffer":1,"createTexture":1,"createSampler":0,"createShaderModule":1,
        "createComputePipeline":1,"createRenderPipeline":1,"createComputePipelineAsync":1,"createRenderPipelineAsync":1,
        "createBindGroupLayout":1,"createPipelineLayout":1,"createBindGroup":1,"createCommandEncoder":0,
        "pushErrorScope":1,"popErrorScope":0];
    "GPUQueue" => ["label"], ["submit":1,"writeBuffer":3,"writeTexture":4,"onSubmittedWorkDone":0,"copyExternalImageToTexture":3];
    "GPUBuffer" => ["label","size","usage","mapState"], ["mapAsync":1,"getMappedRange":0,"unmap":0,"destroy":0];
    "GPUTexture" => ["label","width","height","depthOrArrayLayers","mipLevelCount","sampleCount","dimension","format","usage"], ["createView":0,"destroy":0];
    "GPUTextureView" => ["label"], [];
    "GPUSampler" => ["label"], [];
    "GPUShaderModule" => ["label"], ["getCompilationInfo":0];
    "GPUCompilationInfo" => ["messages"], [];
    "GPUCompilationMessage" => ["message","type","lineNum","linePos","offset","length"], [];
    "GPUComputePipeline" => ["label"], ["getBindGroupLayout":1];
    "GPURenderPipeline" => ["label"], ["getBindGroupLayout":1];
    "GPUBindGroupLayout" => ["label"], [];
    "GPUPipelineLayout" => ["label"], [];
    "GPUBindGroup" => ["label"], [];
    "GPUCommandEncoder" => ["label"], [
        "beginComputePass":0,"beginRenderPass":1,"copyBufferToBuffer":2,"copyTextureToBuffer":3,
        "copyBufferToTexture":3,"copyTextureToTexture":3,"clearBuffer":1,"finish":0,
        "pushDebugGroup":1,"popDebugGroup":0,"insertDebugMarker":1];
    "GPUComputePassEncoder" => ["label"], ["setPipeline":1,"setBindGroup":2,"dispatchWorkgroups":1,"dispatchWorkgroupsIndirect":2,"end":0,
        "pushDebugGroup":1,"popDebugGroup":0,"insertDebugMarker":1];
    "GPURenderPassEncoder" => ["label"], ["setPipeline":1,"setBindGroup":2,"setIndexBuffer":2,"setVertexBuffer":2,
        "setViewport":6,"setScissorRect":4,"setBlendConstant":1,"setStencilReference":1,
        "draw":1,"drawIndexed":1,"drawIndirect":2,"drawIndexedIndirect":2,"end":0,
        "pushDebugGroup":1,"popDebugGroup":0,"insertDebugMarker":1];
    "GPUCommandBuffer" => ["label"], [];
    "GPUCanvasContext" => ["canvas"], ["configure":1,"unconfigure":0,"getConfiguration":0,"getCurrentTexture":0];
    "GPUDeviceLostInfo" => ["message","reason"], [];
    "GPUPipelineError" => ["reason"], [];
    "GPUError" => ["message"], [];
    "GPUUncapturedErrorEvent" => ["error"], [];
}

pub(crate) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    let Some((i, api)) = MEMBERS.iter().enumerate().find(|(_, d)| d.name == name) else {
        return;
    };
    let proto = template.prototype_template(scope);
    for (j, &name) in api.properties.iter().enumerate() {
        let index = v8::Integer::new(scope, ((i << 8) | j) as i32);
        let getter = v8::FunctionTemplate::builder(get)
            .data(index.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope);
        if let Some(label) = v8_string(scope, &format!("get {name}")) {
            getter.set_class_name(label);
        }
        let setter = matches!(name, "label" | "onuncapturederror").then(|| {
            v8::FunctionTemplate::builder(set)
                .length(1)
                .data(index.into())
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope)
        });
        proto.set_accessor_property(
            v8str(scope, name).into(),
            Some(getter),
            setter,
            v8::PropertyAttribute::NONE,
        );
    }
    for (j, &(name, len)) in api.methods.iter().enumerate() {
        let index = v8::Integer::new(scope, ((i << 8) | j) as i32);
        let method = v8::FunctionTemplate::builder(invoke)
            .data(index.into())
            .length(len)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope);
        method.set_class_name(v8str(scope, name));
        proto.set_with_attr(
            v8str(scope, name).into(),
            method.into(),
            v8::PropertyAttribute::NONE,
        );
    }
}

pub(crate) fn install_constants<'s>(scope: &mut Scope<'s, '_>, global: Obj<'s>) {
    for &(name, values) in api::NAMESPACES {
        let obj = v8::Object::new(scope);
        for &(name, n) in values {
            let value = v8::Integer::new_from_unsigned(scope, n);
            let _ = obj.define_own_property(
                scope,
                v8str(scope, name).into(),
                value.into(),
                v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
            );
        }
        let _ = global.define_own_property(
            scope,
            v8str(scope, name).into(),
            obj.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
}

fn member_info<'s>(
    scope: &mut Scope<'s, '_>,
    args: &Args<'s>,
) -> Option<(&'static Interface, usize)> {
    let index = args.data().uint32_value(scope)? as usize;
    let api = MEMBERS.get(index >> 8)?;
    let valid = match api.name {
        "Navigator" => Navigator::is_instance(scope, args.this()),
        "WorkerNavigator" => WorkerNavigator::is_instance(scope, args.this()),
        name => api::descriptor(name)?.is_instance(scope, args.this()),
    };
    if !valid {
        return invalid(scope, "Illegal invocation");
    }
    Some((api, index & 255))
}

fn get<'s>(scope: &mut Scope<'s, '_>, args: Args<'s>, mut rv: v8::ReturnValue<'s>) {
    let Some((api, index)) = member_info(scope, &args) else {
        return;
    };
    let name = api.properties[index];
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
            if let Some(gpu) = new(scope, "GPU") {
                let features = v8::Set::new(scope);
                attr(scope, gpu, "wgslLanguageFeatures", features.into());
                attr(scope, obj, "gpu", gpu.into());
                rv.set(gpu.into());
            }
        }
        "label" => rv.set(v8str(scope, "").into()),
        "onuncapturederror" => rv.set_null(),
        "mapState" => {
            if let Some(obj) = lookup(scope, obj)
                && let State::Buffer(buffer) = &obj.state
            {
                rv.set(v8str(scope, buffer.map_state()).into());
            }
        }
        _ => {}
    }
}

fn set<'s>(scope: &mut Scope<'s, '_>, args: Args<'s>, _rv: v8::ReturnValue<'s>) {
    let Some((api, index)) = member_info(scope, &args) else {
        return;
    };
    let name = api.properties[index];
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

fn invoke<'s>(scope: &mut Scope<'s, '_>, args: Args<'s>, mut rv: v8::ReturnValue<'s>) {
    let Some((api, index)) = member_info(scope, &args) else {
        return;
    };
    let (method, len) = api.methods[index];
    // WebIDL reports conversion failures for promise-returning operations
    // through the returned promise, including exceptions from author iterators.
    if matches!(
        method,
        "requestAdapter"
            | "requestDevice"
            | "createComputePipelineAsync"
            | "createRenderPipelineAsync"
            | "popErrorScope"
            | "mapAsync"
            | "onSubmittedWorkDone"
            | "getCompilationInfo"
    ) {
        let caught = std::pin::pin!(v8::TryCatch::new(scope));
        let mut scope = caught.init();
        if let Some(value) = dispatch(&mut scope, api, method, len, &args) {
            rv.set(value);
        } else if let Some(exception) = scope.exception() {
            scope.reset();
            if let Some(resolver) = v8::PromiseResolver::new(&scope) {
                let _ = resolver.reject(&scope, exception);
                rv.set(resolver.get_promise(&scope).into());
            }
        }
    } else if let Some(value) = dispatch(scope, api, method, len, &args) {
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
    match api.name {
        "GPU" => device::gpu(scope, method, args),
        "GPUCanvasContext" => canvas::call(scope, method, args),
        _ => {
            let Some(obj) = lookup(scope, args.this()) else {
                return invalid(scope, "Illegal invocation");
            };
            match api.name {
                "GPUAdapter" | "GPUDevice" | "GPUShaderModule" => {
                    device::call(scope, &obj, method, args)
                }
                "GPUBuffer" => buffer::call(scope, &obj, method, args),
                "GPUTexture" => texture::call(scope, &obj, method, args),
                "GPUComputePipeline" | "GPURenderPipeline" => {
                    pipeline::group_layout(scope, &obj, args)
                }
                _ => commands::call(scope, &obj, method, args),
            }
        }
    }
}
