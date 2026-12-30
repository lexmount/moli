//! Optional WebGL bindings. Canvas mode selection and JS objects stay in the
//! renderer. A single WebGL thread owns all EGL contexts.
mod args;
mod loss;
mod objects;
mod resources;

use super::{
    CanvasContextKind,
    backing_store::{canvas_like_dimensions, canvas_owner_from_context, html_canvas_identity},
};
use crate::util::{
    get_private_object, get_private_value, set_private_value, throw_type_error, v8_string, v8str,
};
use crate::web_api_interfaces::{WebGL2RenderingContext, WebGLRenderingContext};
use moli_webapi_declare::{__private::prototype_signature, WebApiInterfaceDescriptor};
use moli_webgl::{Call, Client, Config, INVALID_OPERATION, Kind, METHODS, Op, Param, Value};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

const STATE: &str = "__moliWebGLNative";
const CANVAS_GL: &str = "__moliWebGLContext";
const OBJECTS: &str = "__moliWebGLResources";
const PROGRAM: &str = "__moliWebGLProgram";
const GENERATION: &str = "__moliWebGLGeneration";
type Registry = Rc<RefCell<HashMap<usize, Weak<State>>>>;

pub(crate) struct State {
    cfg: Cell<Config>,
    client: RefCell<Client>,
    error: Cell<u32>,
    phase: Cell<loss::Phase>,
    resources: resources::Resources,
    draw_framebuffer: Cell<u32>,
    dirty: Cell<bool>,
}

impl State {
    fn error(&self, code: u32) {
        if self.error.get() == 0 {
            self.error.set(code)
        }
    }

    pub(crate) fn display(&self) -> Option<Vec<u8>> {
        let frame = self.client.borrow_mut().present()?;
        self.dirty.set(false);
        Some(frame)
    }

    pub(super) fn pixels(&self) -> Option<Vec<u8>> {
        self.client.borrow_mut().snapshot()
    }

    fn changed<'s>(
        self: &Rc<Self>,
        scope: &mut v8::PinScope<'s, '_>,
        canvas: v8::Local<'s, v8::Object>,
    ) {
        let cfg = self.cfg.get();
        // The capture observer samples lazily, only when a track wants a frame.
        crate::context_bootstrap::media_streams::note_canvas_write(
            scope,
            canvas,
            cfg.width,
            cfg.height,
            || self.client.borrow_mut().snapshot(),
        );
        if self.dirty.replace(true) {
            return;
        }
        let Some((host, handle)) = html_canvas_identity(scope, canvas) else {
            #[cfg(feature = "webgpu")]
            crate::context_bootstrap::webgpu::canvas::queue_bitmap(scope, canvas);
            return;
        };
        unsafe { &mut *host }.replace_webgl_pixels(
            handle,
            cfg.width,
            cfg.height,
            Rc::downgrade(self),
        );
    }

    pub(super) fn reset<'s>(
        self: &Rc<Self>,
        scope: &mut v8::PinScope<'s, '_>,
        canvas: v8::Local<'s, v8::Object>,
    ) {
        let (width, height) = canvas_like_dimensions(scope, canvas).unwrap_or_default();
        let mut cfg = self.cfg.get();
        cfg.width = width;
        cfg.height = height;
        self.cfg.set(cfg);
        self.client.borrow_mut().resize(width, height);
        self.dirty.set(false);
        self.changed(scope, canvas)
    }
}

fn state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx: v8::Local<'s, v8::Object>,
) -> Option<Rc<State>> {
    let key = get_private_value(scope, ctx, STATE)?
        .try_cast::<v8::External>()
        .ok()?
        .value() as usize;
    scope
        .get_slot::<Registry>()?
        .borrow()
        .get(&key)
        .and_then(Weak::upgrade)
}

pub(super) fn for_canvas<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
) -> Option<Rc<State>> {
    let context = get_private_object(scope, canvas, CANVAS_GL)?;
    state(scope, context)
}

pub(crate) fn options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: CanvasContextKind,
    value: v8::Local<'s, v8::Value>,
) -> Option<Option<Config>> {
    let version = match kind {
        CanvasContextKind::WebGl => 1,
        CanvasContextKind::WebGl2 => 2,
        _ => return Some(None),
    };
    if !super::native_webgl_enabled() {
        return Some(None);
    }
    let attrs = value.try_cast::<v8::Object>().ok();
    let option = |name, default| {
        let Some(obj) = attrs else {
            return Some(default);
        };
        let val = obj.get(scope, v8str(scope, name).into())?;
        Some(if val.is_undefined() {
            default
        } else {
            val.boolean_value(scope)
        })
    };
    Some(Some(Config {
        version,
        width: 0,
        height: 0,
        alpha: option("alpha", true)?,
        antialias: option("antialias", true)?,
        depth: option("depth", true)?,
        fail_if_major_performance_caveat: option("failIfMajorPerformanceCaveat", false)?,
        premultiplied_alpha: option("premultipliedAlpha", true)?,
        preserve_drawing_buffer: option("preserveDrawingBuffer", false)?,
        stencil: option("stencil", false)?,
    }))
}

pub(crate) fn open<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    ctx: v8::Local<'s, v8::Object>,
    mut cfg: Config,
) -> bool {
    (cfg.width, cfg.height) = canvas_like_dimensions(scope, canvas).unwrap_or_default();
    let Some(client) = Client::open(&mut cfg) else {
        dispatch_context_event(
            scope,
            canvas,
            "webglcontextcreationerror",
            "Could not create an ANGLE context",
        );
        return false;
    };
    let state = Rc::new(State {
        cfg: Cell::new(cfg),
        client: RefCell::new(client),
        error: Cell::new(0),
        phase: Cell::new(loss::Phase::Active),
        resources: Default::default(),
        dirty: Cell::new(false),
        draw_framebuffer: Cell::new(0),
    });
    let registry = if let Some(r) = scope.get_slot::<Registry>() {
        Rc::clone(r)
    } else {
        let r = Registry::default();
        scope.set_slot(Rc::clone(&r));
        r
    };
    let key = Rc::as_ptr(&state) as usize;
    registry.borrow_mut().insert(key, Rc::downgrade(&state));
    let external = v8::External::new(scope, key as *mut std::ffi::c_void);
    set_private_value(scope, ctx, STATE, external.into());
    set_private_value(scope, canvas, CANVAS_GL, ctx.into());
    let objects = v8::Object::new(scope);
    set_private_value(scope, ctx, OBJECTS, objects.into());
    crate::v8_finalizer::track_context_owned_v8_finalizer(scope, ctx, move || {
        registry.borrow_mut().remove(&key);
        drop(state);
    });
    true
}

fn dispatch_context_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas: v8::Local<'s, v8::Object>,
    name: &str,
    message: &str,
) -> bool {
    let Some(event) =
        moli_webapi::events::value::construct_native_webgl_context_event(scope, name, message)
    else {
        return false;
    };
    crate::context_bootstrap::events::mark_event_trusted(scope, event);
    if let Some((host, handle)) = html_canvas_identity(scope, canvas) {
        !crate::native_bridge::element::dispatch_public_event(scope, host, handle, event)
            .allows_default()
    } else {
        !crate::context_bootstrap::dispatch_simple_event_target_event(scope, canvas, name, event)
    }
}

pub(super) fn install_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface: &str,
) {
    if !super::native_webgl_enabled() {
        return moli_webapi::webgl::install_template_bindings(scope, template, interface);
    }
    moli_webapi::webgl_values::install_value_template_bindings(scope, template, interface);
    match interface {
        "WebGLRenderingContext" => {
            install_context::<1>(scope, template, WebGLRenderingContext::DESCRIPTOR)
        }
        "WebGL2RenderingContext" => {
            install_context::<2>(scope, template, WebGL2RenderingContext::DESCRIPTOR)
        }
        _ => {}
    }
}

fn install_context<'s, const VERSION: u8>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface: WebApiInterfaceDescriptor,
) {
    let proto = template.prototype_template(scope);
    let signature = prototype_signature(scope, interface, proto);
    let member = |builder: v8::FunctionBuilder<'s, v8::FunctionTemplate>| match signature {
        Some(signature) => builder.signature(signature),
        None => builder,
    };
    // The minimum version controls exposure. Each installed member belongs
    // to exactly one interface, including when signatures are disabled.
    for method in METHODS.iter().filter(|m| m.version <= VERSION) {
        let key = v8str(scope, method.name);
        let fun = member(v8::FunctionTemplate::builder(invoke::<VERSION>))
            .data(v8::Integer::new(scope, method.op as i32).into())
            .length(method.params.len() as i32)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope);
        fun.set_class_name(key);
        proto.set(key.into(), fun.into());
    }
    for name in [
        "drawingBufferWidth",
        "drawingBufferHeight",
        "drawingBufferColorSpace",
        "unpackColorSpace",
    ] {
        let key = v8str(scope, name);
        let accessor =
            || member(v8::FunctionTemplate::builder(attribute::<VERSION>)).data(key.into());
        let get = accessor().build(scope);
        let set = name
            .ends_with("ColorSpace")
            .then(|| accessor().length(1).build(scope));
        proto.set_accessor_property(key.into(), Some(get), set, v8::PropertyAttribute::NONE);
    }
    for &(name, val) in moli_webgl::WEBGL
        .iter()
        .chain(moli_webgl::WEBGL2.iter().filter(|_| VERSION == 2))
    {
        let known = |list: &[(&str, u32)]| list.iter().any(|&(n, _)| n == name);
        if known(moli_webapi::webgl::WEBGL_CONSTANTS)
            || (VERSION == 2 && known(moli_webapi::webgl::WEBGL2_CONSTANTS))
        {
            continue;
        }
        let value = v8::Number::new(scope, val as f64);
        let key = v8str(scope, name);
        let attrs = || v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE;
        template.set_with_attr(key.into(), value.into(), attrs());
        proto.set_with_attr(key.into(), value.into(), attrs());
    }
}

fn attribute<'s, const VERSION: u8>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(state) = state(scope, args.this()).filter(|s| s.cfg.get().version == VERSION) else {
        return throw_type_error(scope, "Illegal invocation");
    };
    let key = args.data().to_rust_string_lossy(scope);
    let cfg = state.cfg.get();
    // EGL backs an empty canvas with a one-pixel pbuffer.
    let extent = |n: u32| {
        if state.client.borrow().lost() {
            0
        } else {
            n.max(1)
        }
    };
    match key.as_str() {
        "drawingBufferWidth" => rv.set_uint32(extent(cfg.width)),
        "drawingBufferHeight" => rv.set_uint32(extent(cfg.height)),
        _ if args.length() == 0 => rv.set(v8str(scope, "srgb").into()),
        _ => {
            let _ = args.get(0).to_string(scope);
        }
    }
}

fn queue_canvas_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx: v8::Local<'s, v8::Object>,
    task: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let Some(realm) = ctx.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    let Some(callback) = v8::Function::builder(task).data(ctx.into()).build(scope) else {
        return;
    };
    if crate::worker::get_worker_state(scope).is_some() {
        crate::worker::queue_worker_networking_task(scope, callback);
    } else if let Some(host) = crate::util::context_host_ptr_from_global_bridge(scope) {
        unsafe { &mut *host }.queue_internal_task(scope, callback);
    }
}

fn invoke<'s, const VERSION: u8>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    invoke_method(scope, args, rv, Some(VERSION));
}

fn invoke_vao_extension<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    // OES_vertex_array_object invokes WebGL 2 operations on a WebGL 1 context.
    invoke_method(scope, args, rv, None);
}

fn invoke_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
    version: Option<u8>,
) {
    let Some(index) = args.data().uint32_value(scope) else {
        return;
    };
    let m = &METHODS[index as usize];
    let receiver = args.this();
    let extension = version.is_none();
    let ctx = if extension {
        let Some(ctx) = get_private_object(scope, receiver, objects::EXTENSION_CONTEXT) else {
            return throw_type_error(scope, "Illegal invocation");
        };
        ctx
    } else {
        receiver
    };
    let Some(state) =
        state(scope, ctx).filter(|s| version.is_none_or(|v| s.cfg.get().version == v))
    else {
        return throw_type_error(scope, "Illegal invocation");
    };
    if args.length() < m.params.len() as i32 {
        return throw_type_error(
            scope,
            &format!("{} requires {} arguments", m.name, m.params.len()),
        );
    }
    let Some(canvas) = canvas_owner_from_context(scope, ctx) else {
        return;
    };
    use Op::*;
    if state.client.borrow().lost() {
        loss::notify(scope, ctx, &state, false);
    }
    if m.op == IsContextLost {
        rv.set_bool(state.client.borrow().lost());
        return;
    }
    if m.op == GetError && state.error.get() != 0 {
        rv.set_uint32(state.error.replace(0));
        return;
    }
    if state.client.borrow().lost() || (extension && !objects::current_owner(scope, receiver, ctx))
    {
        return loss::result(scope, m.op, rv);
    }
    if m.op == GetContextAttributes {
        rv.set(objects::attributes(scope, state.cfg.get()).into());
        return;
    }
    state.resources.sweep(&state.client);
    let Some((call, output)) = args::convert(scope, &args, ctx, &state, m) else {
        if m.name.starts_with("is") {
            rv.set_bool(false);
        } else if m.query {
            rv.set_null();
        }
        return;
    };
    let op = call.op;
    let a = call.args;
    // A JS conversion can reenter this context. Borrow the client only after
    // all argument and image-source conversions have finished.
    if state.client.borrow().lost() {
        return loss::result(scope, op, rv);
    }
    if let Err(code) = state
        .resources
        .bind(scope, ctx, &args, &call, state.cfg.get().version)
    {
        state.error(code);
        if m.query {
            rv.set_null();
        }
        return;
    }
    if op == BindFramebuffer && matches!(a[0] as u32, 0x8d40 | 0x8ca9) {
        state.draw_framebuffer.set(a[1] as u32);
    } else if op == DeleteFramebuffer && state.draw_framebuffer.get() == a[0] as u32 {
        state.draw_framebuffer.set(0);
    }
    if op == UseProgram {
        set_private_value(scope, ctx, PROGRAM, args.get(0))
    }
    if op == LinkProgram
        && let Ok(program) = args.get(0).try_cast::<v8::Object>()
    {
        let token = v8::Object::new(scope);
        set_private_value(scope, program, GENERATION, token.into());
    }
    let changes = matches!(
        op,
        Clear
            | ClearBufferfv
            | ClearBufferuiv
            | ClearBufferiv
            | ClearBufferfi
            | DrawArrays
            | DrawElements
            | DrawArraysInstanced
            | DrawElementsInstanced
            | DrawRangeElements
            | BlitFramebuffer
    );
    let result = if op == GetQueryParameter {
        resources::query_parameter(scope, ctx, &state, args.get(0), call)
    } else {
        state.client.borrow_mut().call(call)
    };
    if state.client.borrow().lost() {
        loss::notify(scope, ctx, &state, false);
        return loss::result(scope, op, rv);
    } else if changes && state.draw_framebuffer.get() == 0 {
        state.changed(scope, canvas)
    }
    if let Some((out, start)) = output
        && let Value::Bytes(bytes) = &result
    {
        if !out.write_bytes_at(scope, start, bytes) {
            state.error(INVALID_OPERATION)
        }
        return;
    }
    if op == GetVertexAttrib
        && a[1] as u32 == moli_webgl::binding::VERTEX_ATTRIB_ARRAY_NORMALIZED
        && matches!(result, Value::Bool(_))
        && let Some(value) = resources::normalized(scope, ctx, a[0] as u32)
    {
        rv.set_bool(value);
        return;
    }
    if m.query
        && let Some(value) = objects::result(scope, ctx, &args, op, result)
    {
        rv.set(value)
    }
}
