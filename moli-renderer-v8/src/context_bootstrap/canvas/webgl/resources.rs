//! Native names do not own JS objects. Only live GL bindings and attachments
//! keep wrappers reachable, through private edges on the corresponding V8
//! owner. This also lets V8 collect cycles involving a canvas or an expando.
use super::*;

type Name = (Kind, u32);

struct Resource {
    wrapper: v8::Weak<v8::Object>,
    deleted: bool,
}

#[derive(Default)]
pub(super) struct Resources {
    names: RefCell<HashMap<Name, Resource>>,
    retired: Rc<RefCell<Vec<Name>>>,
    texture_unit: Cell<u32>,
}

impl Resources {
    pub fn register(&self, scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, name: Name) {
        let retired = self.retired.clone();
        let wrapper = v8::Weak::with_finalizer(
            scope,
            obj,
            Box::new(move |_| {
                retired.borrow_mut().push(name);
            }),
        );
        self.names.borrow_mut().insert(
            name,
            Resource {
                wrapper,
                deleted: false,
            },
        );
    }

    pub fn get<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        name: Name,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.names.borrow().get(&name)?.wrapper.to_local(scope)
    }

    pub fn deleted(&self, name: Name) {
        if let Some(resource) = self.names.borrow_mut().get_mut(&name) {
            resource.deleted = true;
        }
    }

    // Finalizers only enqueue names. Submit deletions in order on the next GL
    // call. A recycled name or a new context must never receive a stale delete.
    pub fn sweep(&self, client: &RefCell<Client>) {
        if self.retired.borrow().is_empty() {
            return;
        }
        let mut names = self.names.borrow_mut();
        let mut client = client.borrow_mut();
        for name @ (kind, id) in self.retired.borrow_mut().drain(..) {
            if names.get(&name).is_none_or(|r| !r.wrapper.is_empty()) {
                continue;
            }
            if names.remove(&name).unwrap().deleted {
                continue;
            }
            let mut call = Call::new(match kind {
                Kind::Buffer => Op::DeleteBuffer,
                Kind::Framebuffer => Op::DeleteFramebuffer,
                Kind::Program => Op::DeleteProgram,
                Kind::Query => Op::DeleteQuery,
                Kind::Renderbuffer => Op::DeleteRenderbuffer,
                Kind::Sampler => Op::DeleteSampler,
                Kind::Shader => Op::DeleteShader,
                Kind::Sync => Op::DeleteSync,
                Kind::Texture => Op::DeleteTexture,
                Kind::TransformFeedback => Op::DeleteTransformFeedback,
                Kind::VertexArrayObject => Op::DeleteVertexArray,
                Kind::UniformLocation => continue,
            });
            call.args[0] = id.into();
            client.call(call);
        }
    }

    pub fn reset(&self) {
        self.names.borrow_mut().clear();
        self.retired.borrow_mut().clear();
        self.texture_unit.set(0);
    }
}

const QUERY_TARGET: &str = "__moliGLQueryTarget";
const QUERY_TURN: &str = "__moliGLQueryTurn";
const LINKS: &str = "__moliGLBindings";
const BUFFER_ELEMENT: &str = "__moliGLElementArray";
const TEXTURE_TARGET: &str = "__moliGLTextureTarget";

use moli_webgl::binding::*;

// Store each set of references on its actual owner. For example, switching
// VAOs must not release buffers still attached to the unbound VAO.
#[derive(Clone, Copy)]
struct Links<'s>(v8::Local<'s, v8::Map>);

impl<'s> Links<'s> {
    fn of(scope: &mut v8::PinScope<'s, '_>, owner: v8::Local<'s, v8::Object>) -> Self {
        if let Some(map) = get_private_value(scope, owner, LINKS).and_then(|v| v.try_cast().ok()) {
            return Self(map);
        }
        let map = v8::Map::new(scope);
        set_private_value(scope, owner, LINKS, map.into());
        Self(map)
    }

    fn set(self, scope: &mut v8::PinScope<'s, '_>, key: u32, value: v8::Local<'s, v8::Value>) {
        let key = v8::Integer::new_from_unsigned(scope, key).into();
        if value.is_null_or_undefined() {
            self.0.delete(scope, key);
        } else {
            self.0.set(scope, key, value);
        }
    }

    fn get(self, scope: &mut v8::PinScope<'s, '_>, key: u32) -> Option<v8::Local<'s, v8::Object>> {
        let key = v8::Integer::new_from_unsigned(scope, key).into();
        self.0.get(scope, key)?.try_cast().ok()
    }

    fn nested(self, scope: &mut v8::PinScope<'s, '_>, key: u32) -> Self {
        self.get(scope, key)
            .map_or(self, |obj| Self::of(scope, obj))
    }

    fn unbind(self, scope: &mut v8::PinScope<'s, '_>, value: v8::Local<'s, v8::Value>) {
        let pairs = self.0.as_array(scope);
        for i in (0..pairs.length()).step_by(2) {
            if pairs
                .get_index(scope, i + 1)
                .is_some_and(|v| v.strict_equals(value))
                && let Some(key) = pairs.get_index(scope, i)
            {
                self.0.delete(scope, key);
            }
        }
    }
}

fn indexed(target: u32, index: u32) -> u32 {
    // All GL binding enums and supported binding indices fit in 16 bits.
    (target << 16) | index
}

pub(super) fn clear_links(scope: &mut v8::PinScope, ctx: v8::Local<v8::Object>) {
    set_private_value(scope, ctx, LINKS, v8::undefined(scope).into());
    set_private_value(scope, ctx, PROGRAM, v8::null(scope).into());
}

impl Resources {
    pub fn bind<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        ctx: v8::Local<'s, v8::Object>,
        args: &v8::FunctionCallbackArguments<'s>,
        call: &Call,
        version: u8,
    ) -> Result<(), u32> {
        use Op::*;
        let a = call.args[0] as u32;
        let b = call.args[1] as u32;
        let root = |scope: &mut v8::PinScope<'s, '_>| Links::of(scope, ctx);
        match call.op {
            BindTexture if version == 1 && matches!(a, TEXTURE_3D | TEXTURE_2D_ARRAY) => {
                return Err(moli_webgl::INVALID_ENUM);
            }
            BindBuffer if version == 1 && !matches!(a, ARRAY_BUFFER | ELEMENT_ARRAY_BUFFER) => {
                return Err(moli_webgl::INVALID_ENUM);
            }
            BindBuffer | BindBufferBase | BindBufferRange => {
                let indexed_binding = call.op != BindBuffer;
                if !matches!(a, UNIFORM_BUFFER | TRANSFORM_FEEDBACK_BUFFER)
                    && (indexed_binding
                        || !matches!(
                            a,
                            ARRAY_BUFFER
                                | ELEMENT_ARRAY_BUFFER
                                | COPY_READ_BUFFER
                                | COPY_WRITE_BUFFER
                                | PIXEL_PACK_BUFFER
                                | PIXEL_UNPACK_BUFFER
                        ))
                {
                    return Err(moli_webgl::INVALID_ENUM);
                }
                let obj = args.get(if indexed_binding { 2 } else { 1 });
                if let Ok(buffer) = obj.try_cast::<v8::Object>() {
                    // The initial target fixes the WebGL buffer's data class.
                    // COPY targets allow either class but cannot change it.
                    let element = a == ELEMENT_ARRAY_BUFFER;
                    if let Some(class) = get_private_value(scope, buffer, BUFFER_ELEMENT) {
                        if !matches!(a, COPY_READ_BUFFER | COPY_WRITE_BUFFER)
                            && class.boolean_value(scope) != element
                        {
                            return Err(INVALID_OPERATION);
                        }
                    } else {
                        set_private_value(
                            scope,
                            buffer,
                            BUFFER_ELEMENT,
                            v8::Boolean::new(scope, element).into(),
                        );
                    }
                }
                let links = root(scope);
                if a == ELEMENT_ARRAY_BUFFER {
                    links.nested(scope, VERTEX_ARRAY_BINDING).set(scope, a, obj);
                } else {
                    if indexed_binding {
                        if b > u16::MAX as u32 {
                            return Err(moli_webgl::INVALID_VALUE);
                        }
                        let owner = if a == TRANSFORM_FEEDBACK_BUFFER {
                            links.nested(scope, TRANSFORM_FEEDBACK_BINDING)
                        } else {
                            links
                        };
                        owner.set(scope, indexed(a, b), obj);
                    }
                    links.set(scope, a, obj);
                }
            }
            CopyBufferSubData => {
                let links = root(scope);
                let mut class = |target| {
                    let owner = if target == ELEMENT_ARRAY_BUFFER {
                        links.nested(scope, VERTEX_ARRAY_BINDING)
                    } else {
                        links
                    };
                    let buffer = owner.get(scope, target)?;
                    get_private_value(scope, buffer, BUFFER_ELEMENT).map(|v| v.boolean_value(scope))
                };
                if let (Some(src), Some(dst)) = (class(a), class(b))
                    && src != dst
                {
                    return Err(INVALID_OPERATION);
                }
            }
            BindVertexArray => root(scope).set(scope, VERTEX_ARRAY_BINDING, args.get(0)),
            VertexAttribPointer | VertexAttribIPointer => {
                if a > u16::MAX as u32 {
                    return Err(moli_webgl::INVALID_VALUE);
                }
                let links = root(scope);
                if let Some(buffer) = links.get(scope, ARRAY_BUFFER) {
                    let vao = links.nested(scope, VERTEX_ARRAY_BINDING);
                    vao.set(
                        scope,
                        indexed(VERTEX_ATTRIB_ARRAY_BUFFER_BINDING, a),
                        buffer.into(),
                    );
                    let normalized = call.op == VertexAttribPointer && call.args[3] != 0.;
                    vao.set(
                        scope,
                        indexed(VERTEX_ATTRIB_ARRAY_NORMALIZED, a),
                        v8::Boolean::new(scope, normalized).into(),
                    );
                }
            }
            ActiveTexture if (TEXTURE0..TEXTURE0 + 65536).contains(&a) => {
                self.texture_unit.set(a - TEXTURE0)
            }
            BindTexture
                if matches!(
                    a,
                    TEXTURE_2D | TEXTURE_3D | TEXTURE_2D_ARRAY | TEXTURE_CUBE_MAP
                ) =>
            {
                let obj = args.get(1);
                if let Ok(texture) = obj.try_cast::<v8::Object>() {
                    if let Some(old) = get_private_value(scope, texture, TEXTURE_TARGET) {
                        if old.uint32_value(scope) != Some(a) {
                            return Err(INVALID_OPERATION);
                        }
                    } else {
                        set_private_value(
                            scope,
                            texture,
                            TEXTURE_TARGET,
                            v8::Integer::new_from_unsigned(scope, a).into(),
                        );
                    }
                }
                root(scope).set(scope, indexed(a, self.texture_unit.get()), obj);
            }
            BindSampler if a <= u16::MAX as u32 => {
                root(scope).set(scope, indexed(SAMPLER_BINDING, a), args.get(1))
            }
            BindTransformFeedback if a == TRANSFORM_FEEDBACK => {
                root(scope).set(scope, TRANSFORM_FEEDBACK_BINDING, args.get(1))
            }
            BindRenderbuffer if a == RENDERBUFFER => root(scope).set(scope, a, args.get(1)),
            BindFramebuffer => {
                let links = root(scope);
                if a == FRAMEBUFFER || a == DRAW_FRAMEBUFFER {
                    links.set(scope, DRAW_FRAMEBUFFER, args.get(1));
                }
                if a == FRAMEBUFFER || a == READ_FRAMEBUFFER {
                    links.set(scope, READ_FRAMEBUFFER, args.get(1));
                }
            }
            FramebufferTexture2D | FramebufferTextureLayer | FramebufferRenderbuffer => {
                let target = if a == FRAMEBUFFER {
                    DRAW_FRAMEBUFFER
                } else {
                    a
                };
                if matches!(target, DRAW_FRAMEBUFFER | READ_FRAMEBUFFER)
                    && let Some(fb) = root(scope).get(scope, target)
                {
                    let obj = args.get(if call.op == FramebufferTextureLayer {
                        2
                    } else {
                        3
                    });
                    let links = Links::of(scope, fb);
                    if b == DEPTH_STENCIL_ATTACHMENT {
                        links.set(scope, DEPTH_ATTACHMENT, obj);
                        links.set(scope, STENCIL_ATTACHMENT, obj);
                    } else if matches!(
                        b,
                        DEPTH_ATTACHMENT | STENCIL_ATTACHMENT | COLOR_ATTACHMENT0
                            ..=COLOR_ATTACHMENT31
                    ) {
                        links.set(scope, b, obj);
                    }
                }
            }
            AttachShader | DetachShader => {
                if let Ok(program) = args.get(0).try_cast::<v8::Object>() {
                    let links = Links::of(scope, program);
                    let shader = args.get(1);
                    if call.op == AttachShader {
                        links.set(scope, b, shader);
                    } else {
                        links.unbind(scope, shader);
                    }
                }
            }
            BeginQuery | EndQuery
                if matches!(
                    a,
                    ANY_SAMPLES_PASSED
                        | ANY_SAMPLES_PASSED_CONSERVATIVE
                        | TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN
                ) =>
            {
                let target = if a == ANY_SAMPLES_PASSED_CONSERVATIVE {
                    ANY_SAMPLES_PASSED
                } else {
                    a
                };
                let links = root(scope);
                let current = links.get(scope, target);
                let query_target = |scope: &mut v8::PinScope<'s, '_>, query| {
                    get_private_value(scope, query, QUERY_TARGET)
                        .and_then(|v| v.uint32_value(scope))
                };
                if call.op == BeginQuery {
                    let query = args
                        .get(1)
                        .try_cast::<v8::Object>()
                        .map_err(|_| INVALID_OPERATION)?;
                    if current.is_some() || query_target(scope, query).is_some_and(|t| t != a) {
                        return Err(INVALID_OPERATION);
                    }
                    let number = v8::Integer::new_from_unsigned(scope, a);
                    set_private_value(scope, query, QUERY_TARGET, number.into());
                    set_private_value(scope, query, QUERY_TURN, v8::undefined(scope).into());
                    links.set(scope, target, query.into());
                } else {
                    let query = current.ok_or(INVALID_OPERATION)?;
                    if query_target(scope, query) != Some(a) {
                        return Err(INVALID_OPERATION);
                    }
                    defer_query(scope, ctx, query);
                    links.set(scope, target, v8::null(scope).into());
                }
            }
            DeleteBuffer
            | DeleteTexture
            | DeleteRenderbuffer
            | DeleteVertexArray
            | DeleteFramebuffer
            | DeleteTransformFeedback
            | DeleteSampler
            | DeleteQuery
                if a != 0 =>
            {
                let links = root(scope);
                let value = args.get(0);
                links.unbind(scope, value);
                // Only detach from currently bound containers. Other VAOs
                // and framebuffers keep their existing attachments alive.
                let owners: &[u32] = match call.op {
                    DeleteBuffer => &[VERTEX_ARRAY_BINDING, TRANSFORM_FEEDBACK_BINDING],
                    DeleteTexture | DeleteRenderbuffer => &[DRAW_FRAMEBUFFER, READ_FRAMEBUFFER],
                    _ => &[],
                };
                for &owner in owners {
                    if let Some(obj) = links.get(scope, owner) {
                        Links::of(scope, obj).unbind(scope, value);
                    }
                }
                if let Ok(obj) = value.try_cast::<v8::Object>() {
                    clear_links(scope, obj);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

// ANGLE ignores normalization for float inputs. WebGL exposes the supplied
// bit even when the vertex fetch performs no normalization.
pub(super) fn normalized<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx: v8::Local<'s, v8::Object>,
    index: u32,
) -> Option<bool> {
    let vao = Links::of(scope, ctx).nested(scope, VERTEX_ARRAY_BINDING);
    let key = v8::Integer::new_from_unsigned(scope, indexed(VERTEX_ATTRIB_ARRAY_NORMALIZED, index));
    let val = vao.0.get(scope, key.into())?;
    val.is_boolean().then(|| val.boolean_value(scope))
}

fn next_query_turn<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue<'s>,
) {
    if let Ok(ctx) = args.data().try_cast::<v8::Object>() {
        set_private_value(scope, ctx, QUERY_TURN, v8::undefined(scope).into());
    }
}

// WebGL 2 query objects. Ended and still-unavailable queries cannot become
// available within a script turn. Share one task and token per context,
// without keeping finished query wrappers alive until that task runs.
fn defer_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx: v8::Local<'s, v8::Object>,
    query: v8::Local<'s, v8::Object>,
) {
    let turn = get_private_object(scope, ctx, QUERY_TURN).unwrap_or_else(|| {
        let token = v8::Object::new(scope);
        set_private_value(scope, ctx, QUERY_TURN, token.into());
        queue_canvas_task(scope, ctx, next_query_turn);
        token
    });
    set_private_value(scope, query, QUERY_TURN, turn.into());
}

pub(super) fn query_parameter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx: v8::Local<'s, v8::Object>,
    state: &State,
    value: v8::Local<'s, v8::Value>,
    call: Call,
) -> Value {
    let Ok(query) = value.try_cast::<v8::Object>() else {
        return Value::Null;
    };
    let blocked = get_private_object(scope, ctx, QUERY_TURN)
        .zip(get_private_object(scope, query, QUERY_TURN))
        .is_some_and(|(turn, token)| turn.strict_equals(token.into()));
    let availability = call.args[1] as u32 == QUERY_RESULT_AVAILABLE;
    if !blocked {
        let result = state.client.borrow_mut().call(call);
        if !matches!(result, Value::Bool(false)) {
            return result;
        }
        defer_query(scope, ctx, query);
    }
    if availability {
        Value::Bool(false)
    } else {
        0u32.into()
    }
}
