//! Losing the drawing buffer is synchronous. Event delivery and restoring
//! the context are separate tasks in the canvas's realm.
use super::*;
use moli_v8_util::CachedPrivateSlot;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiInstance};

struct LossContext;
impl CachedPrivateSlot for LossContext {
    const NAME: &'static str = "__moliWebGLLossContext";
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = crate::web_api_interfaces::WEBGLLoseContext, enumerable, signature)]
struct LossMethods {
    #[webapi(method, length = 0, resolved_callback = lose_context)]
    lose_context: (),
    #[webapi(method, length = 0, resolved_callback = restore_context)]
    restore_context: (),
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    LossMethods::initialize_prototype_template(scope, template.prototype_template(scope));
}

pub(super) fn extension<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let extension = moli_webapi::webgl::build_webgl_lose_context_object(scope)?;
    LossContext::set(scope, extension, context.into());
    Some(extension)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Phase {
    Active,
    Notify { explicit: bool },
    Lost,
    Restorable,
    RestoreQueued,
}

pub(super) fn notify<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx: v8::Local<'s, v8::Object>,
    s: &State,
    explicit: bool,
) {
    if s.phase.get() == Phase::Active {
        s.phase.set(Phase::Notify { explicit });
        s.resources.reset();
        resources::clear_links(scope, ctx);
        s.error.set(0x9242); // CONTEXT_LOST_WEBGL, reported once.
        queue_canvas_task(scope, ctx, run_task);
    }
}

fn lose_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(ctx) = LossContext::get_object(scope, instance.target())
        && let Some(s) = state(scope, ctx)
    {
        if s.client.borrow().lost() {
            s.error(INVALID_OPERATION);
            return;
        }
        s.client.borrow_mut().lose();
        notify(scope, ctx, &s, true);
    }
}

fn restore_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(ctx) = LossContext::get_object(scope, instance.target())
        && let Some(s) = state(scope, ctx)
    {
        match s.phase.get() {
            Phase::Restorable => {
                s.phase.set(Phase::RestoreQueued);
                queue_canvas_task(scope, ctx, run_task);
            }
            Phase::RestoreQueued => {}
            _ => s.error(INVALID_OPERATION),
        }
    }
}

fn run_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue<'s>,
) {
    let Ok(ctx) = args.data().try_cast::<v8::Object>() else {
        return;
    };
    let Some(s) = state(scope, ctx) else { return };
    let Some(canvas) = canvas_owner_from_context(scope, ctx) else {
        return;
    };
    match s.phase.get() {
        Phase::Notify { explicit } => {
            s.phase.set(Phase::Lost);
            let message = if explicit {
                ""
            } else {
                "WebGL context unavailable"
            };
            if dispatch_context_event(scope, canvas, "webglcontextlost", message) {
                if explicit {
                    s.phase.set(Phase::Restorable);
                } else {
                    s.phase.set(Phase::RestoreQueued);
                    queue_canvas_task(scope, ctx, run_task);
                }
            }
        }
        Phase::RestoreQueued => {
            let mut cfg = s.cfg.get();
            let Some(client) = Client::open(&mut cfg) else {
                s.phase.set(Phase::Restorable);
                return;
            };
            s.client.replace(client);
            s.cfg.set(cfg);
            s.error.set(0);
            s.draw_framebuffer.set(0);
            s.dirty.set(false);
            s.phase.set(Phase::Active);
            let registry = v8::Object::new(scope);
            set_private_value(scope, ctx, OBJECTS, registry.into());
            s.changed(scope, canvas);
            dispatch_context_event(scope, canvas, "webglcontextrestored", "");
        }
        _ => {}
    }
}

pub(super) fn result<'s>(scope: &mut v8::PinScope<'s, '_>, op: Op, mut rv: v8::ReturnValue<'s>) {
    use Op::*;
    let kind = match op {
        CreateBuffer => Kind::Buffer,
        CreateTexture => Kind::Texture,
        CreateShader => Kind::Shader,
        CreateProgram => Kind::Program,
        CreateFramebuffer => Kind::Framebuffer,
        CreateRenderbuffer => Kind::Renderbuffer,
        CreateVertexArray => Kind::VertexArrayObject,
        CreateSampler => Kind::Sampler,
        CreateQuery => Kind::Query,
        CreateTransformFeedback => Kind::TransformFeedback,
        FenceSync => Kind::Sync,
        _ => {
            let m = &METHODS[op as usize];
            match op {
                CheckFramebufferStatus => rv.set_uint32(0x8cdd),
                GetAttribLocation | GetFragDataLocation => rv.set_int32(-1),
                GetUniformBlockIndex => rv.set_uint32(u32::MAX),
                ClientWaitSync => rv.set_uint32(0x911d),
                GetError | GetVertexAttribOffset => rv.set_uint32(0),
                _ if m.name.starts_with("is") => rv.set_bool(false),
                _ if m.query => rv.set_null(),
                _ => {}
            }
            return;
        }
    };
    // A lost context can return inert wrappers. They have no live owner.
    if let Some(obj) = objects::wrapper(scope, kind, 0) {
        rv.set(obj.into());
    }
}
