//! A live wrapper keeps its own native object alive. Associations live in
//! the animation model and in the V8 object graph for GC reachability.
use crate::{
    animation_model::{Animation, Effect},
    common_runtime::CommonRuntimeState,
    native_bridge::{IsolatedWindowWorldId, isolated_window_world_for_context},
    util::{get_private_value, set_private_value},
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

const ANIMATION_INSTANCE: &str = "__moliAnimationInstance";
const EFFECT_INSTANCE: &str = "__moliKeyframeEffectInstance";

struct WrapperBinding {
    id: u64,
    world: Option<IsolatedWindowWorldId>,
    wrapper: v8::Weak<v8::Object>,
}

struct Bindings<T> {
    instance: T,
    wrappers: Vec<WrapperBinding>,
}

impl<T> Bindings<T> {
    fn wrapper<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
        let world = isolated_window_world_for_context(scope.get_current_context());
        self.wrappers
            .iter()
            .find(|binding| binding.world == world)?
            .wrapper
            .to_local(scope)
    }
}

type InstanceTable<T> = RefCell<HashMap<u64, Bindings<T>>>;

pub(crate) struct AnimationBindings {
    pub(crate) origin: std::time::Instant,
    script_time: Rc<Cell<Option<std::time::Instant>>>,
    next_binding_id: Cell<u64>,
    instances: InstanceTable<Animation>,
    effects: InstanceTable<Effect>,
}

impl Default for AnimationBindings {
    fn default() -> Self {
        Self {
            origin: std::time::Instant::now(),
            script_time: Rc::default(),
            next_binding_id: Cell::new(1),
            instances: RefCell::default(),
            effects: RefCell::default(),
        }
    }
}

impl AnimationBindings {
    pub(crate) fn sample_time(&self) -> std::time::Instant {
        self.script_time
            .get()
            .unwrap_or_else(std::time::Instant::now)
    }

    pub(crate) fn enter_script_time(&self, now: std::time::Instant) -> AnimationScriptTimeGuard {
        let previous = self.script_time.get();
        self.script_time.set(Some(previous.unwrap_or(now)));
        AnimationScriptTimeGuard {
            time: Rc::clone(&self.script_time),
            previous,
        }
    }

    pub(crate) fn wrapper<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        instance: &Animation,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.instances
            .borrow()
            .get(&instance.borrow().playback.id().0)?
            .wrapper(scope)
    }

    pub(crate) fn wrappers<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        instance: &Animation,
    ) -> Vec<v8::Local<'s, v8::Object>> {
        self.instances
            .borrow()
            .get(&instance.borrow().playback.id().0)
            .map(|binding| {
                binding
                    .wrappers
                    .iter()
                    .filter_map(|binding| binding.wrapper.to_local(scope))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn effect_wrapper<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        effect: &Effect,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.effects
            .borrow()
            .get(&effect_id(effect))?
            .wrapper(scope)
    }

    fn next_binding_id(&self) -> u64 {
        let id = self.next_binding_id.get();
        self.next_binding_id.set(
            id.checked_add(1)
                .expect("animation wrapper identity exhausted"),
        );
        id
    }
}

/// Nested realm entry and callbacks use the enclosing task's sample. The
/// guard holds the sample cell independently of the host borrow.
pub(crate) struct AnimationScriptTimeGuard {
    time: Rc<Cell<Option<std::time::Instant>>>,
    previous: Option<std::time::Instant>,
}

impl Drop for AnimationScriptTimeGuard {
    fn drop(&mut self) {
        self.time.set(self.previous);
    }
}

pub(crate) fn bind_animation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    instance: Animation,
) {
    let id = instance.borrow().playback.id().0;
    bind(
        scope,
        object,
        id,
        instance,
        ANIMATION_INSTANCE,
        |bindings| &bindings.instances,
    );
}

pub(crate) fn bind_effect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    effect: Effect,
) {
    bind(
        scope,
        object,
        effect_id(&effect),
        effect,
        EFFECT_INSTANCE,
        |bindings| &bindings.effects,
    );
}

fn effect_id(effect: &Effect) -> u64 {
    Rc::as_ptr(effect) as usize as u64
}

fn bind<'s, T: 'static>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    id: u64,
    instance: T,
    slot: &'static str,
    table: fn(&AnimationBindings) -> &InstanceTable<T>,
) {
    let Some(context) = object.get_creation_context(scope) else {
        return;
    };
    let Some(common) = CommonRuntimeState::from_context(context) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let value = v8::BigInt::new_from_u64(scope, id);
    set_private_value(scope, object, slot, value.into());
    let binding_id = common.animations.next_binding_id();
    let world = isolated_window_world_for_context(context);
    let wrapper = v8::Weak::new(scope, object);
    {
        let mut instances = table(&common.animations).borrow_mut();
        let bindings = instances.entry(id).or_insert_with(|| Bindings {
            instance,
            wrappers: Vec::new(),
        });
        bindings.wrappers.retain(|binding| binding.world != world);
        bindings.wrappers.push(WrapperBinding {
            id: binding_id,
            world,
            wrapper,
        });
    }
    let common = Rc::downgrade(&common);
    crate::v8_finalizer::track_context_owned_v8_finalizer(scope, object, move || {
        if let Some(common) = common.upgrade() {
            let mut instances = table(&common.animations).borrow_mut();
            if let Some(bindings) = instances.get_mut(&id) {
                bindings.wrappers.retain(|binding| binding.id != binding_id);
                if bindings.wrappers.is_empty() {
                    instances.remove(&id);
                }
            }
        }
    });
}

fn binding_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
) -> Option<u64> {
    let value = get_private_value(scope, object, slot)?;
    let (id, lossless) = v8::Local::<v8::BigInt>::try_from(value).ok()?.u64_value();
    lossless.then_some(id)
}

pub(crate) fn instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<Animation> {
    let id = binding_id(scope, object, ANIMATION_INSTANCE)?;
    let realm = object.get_creation_context(scope)?;
    let common = CommonRuntimeState::from_context(realm)?;
    let instance = common
        .animations
        .instances
        .borrow()
        .get(&id)?
        .instance
        .clone();
    let scope = &mut v8::ContextScope::new(scope, realm);
    if let Some((_, crate::common_runtime::RuntimeExecutionContext::Window(host))) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)
    {
        crate::native_bridge::element::refresh_animation_timeline(unsafe { &*host }, &instance);
    }
    Some(instance)
}

pub(crate) fn effect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<Effect> {
    let id = binding_id(scope, object, EFFECT_INSTANCE)?;
    let common = CommonRuntimeState::from_context(object.get_creation_context(scope)?)?;
    common
        .animations
        .effects
        .borrow()
        .get(&id)
        .map(|binding| binding.instance.clone())
}
