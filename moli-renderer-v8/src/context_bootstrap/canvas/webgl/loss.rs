//! Losing the drawing buffer is synchronous. Event delivery and restoring
//! the context are separate tasks in the canvas's realm.
use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Phase {
    Active,
    Notify { explicit: bool },
    Lost,
    Restorable,
    RestoreQueued,
}

fn queue<'s>(scope: &mut v8::PinScope<'s, '_>, ctx: v8::Local<'s, v8::Object>) {
    let Some(realm) = ctx.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    let Some(callback) = v8::Function::builder(run_task)
        .data(ctx.into())
        .build(scope)
    else {
        return;
    };
    if crate::worker::get_worker_state(scope).is_some() {
        crate::worker::queue_worker_networking_task(scope, callback);
    } else if let Some(host) = crate::util::context_host_ptr_from_global_bridge(scope) {
        unsafe { &mut *host }.queue_internal_task(scope, callback);
    }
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
        queue(scope, ctx);
    }
}

pub(super) fn lose_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue<'s>,
) {
    if let Ok(ctx) = args.data().try_cast::<v8::Object>()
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

pub(super) fn restore_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue<'s>,
) {
    if let Ok(ctx) = args.data().try_cast::<v8::Object>()
        && let Some(s) = state(scope, ctx)
    {
        match s.phase.get() {
            Phase::Restorable => {
                s.phase.set(Phase::RestoreQueued);
                queue(scope, ctx);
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
                "Graphics process unavailable"
            };
            if dispatch_context_event(scope, canvas, "webglcontextlost", message) {
                if explicit {
                    s.phase.set(Phase::Restorable);
                } else {
                    s.phase.set(Phase::RestoreQueued);
                    queue(scope, ctx);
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
            s.discard_before_use.set(false);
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
