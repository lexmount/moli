//! The native slot belongs to the binding layer. Even with V8 pointer tags
//! disabled every committed API wrapper carries the same concrete Rust type.
//! Ordinary instances share one immutable binding per type in this isolate.
//! A wrapper with private data owns a binding for exactly that wrapper.

use std::{
    any::Any,
    rc::{Rc, Weak},
};

use super::{
    BindError, TYPE_ID, TypeRegistry, WebApiInstance, WebApiInterfaceDescriptor, cppgc,
    missing_field, registry, v8,
};

const BINDING_TAG: u16 = 1;

pub(super) trait Payload: cppgc::GarbageCollected + Any {}
impl<T: cppgc::GarbageCollected + Any> Payload for T {}

pub(super) struct NativeBinding {
    id: u32,
    payload: Storage,
}

pub(super) enum Storage {
    Shared,
    Private(Rc<dyn Payload>),
    // A refinement changes the interface, never the type of an existing
    // payload. Keep that data alive without exposing it as the new type.
    Refined(Rc<dyn Payload>),
}

// SAFETY: Both private variants retain the same immutable allocation in
// this isolate. Shared bindings hold no references.
unsafe impl cppgc::GarbageCollected for NativeBinding {
    fn trace(&self, visitor: &mut cppgc::Visitor) {
        match &self.payload {
            Storage::Shared => {}
            Storage::Private(payload) | Storage::Refined(payload) => payload.trace(visitor),
        }
    }

    fn get_name(&self) -> &'static std::ffi::CStr {
        match &self.payload {
            Storage::Private(payload) | Storage::Refined(payload) => payload.get_name(),
            Storage::Shared => c"WebApiIdentity",
        }
    }
}

impl NativeBinding {
    #[inline(always)]
    pub(super) fn read<'s>(
        scope: &v8::PinScope<'s, '_>,
        target: v8::Local<'s, v8::Object>,
    ) -> Option<usize> {
        Self::checked(scope, target).map(|(id, _)| id)
    }

    #[inline(always)]
    fn checked<'s>(
        scope: &v8::PinScope<'s, '_>,
        target: v8::Local<'s, v8::Object>,
    ) -> Option<(usize, cppgc::UnsafePtr<Self>)> {
        // SAFETY: This embedder reserves the native slot for Rust bindings.
        // All populated slots come from wrap_with_smi, including private
        // payloads. Replacing a materialized payload preserves that layout.
        // The Local roots the allocation throughout this read.
        let (pointer, field) =
            unsafe { v8::Object::unwrap_with_smi::<BINDING_TAG, Self>(scope, target) }?;
        let id = unsafe { pointer.as_ref().id };
        (id == field as u32).then_some((id as usize, pointer))
    }

    pub(super) fn previous<'s>(
        scope: &v8::PinScope<'s, '_>,
        target: v8::Local<'s, v8::Object>,
        existing: usize,
    ) -> Option<Storage> {
        let (id, pointer) = Self::checked(scope, target)?;
        if id != existing {
            return None;
        }
        // SAFETY: The wrapper still roots the old binding until commit.
        Some(match unsafe { &pointer.as_ref().payload } {
            Storage::Shared => Storage::Shared,
            Storage::Private(value) | Storage::Refined(value) => Storage::Refined(value.clone()),
        })
    }

    fn allocate(
        self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Result<cppgc::UnsafePtr<Self>, BindError> {
        let heap = scope
            .get_cpp_heap()
            .ok_or_else(|| BindError::new("missing Web API native heap"))?;
        // SAFETY: The caller immediately roots this stack pointer in a
        // Persistent or in the wrapper's traced slot.
        Ok(unsafe { cppgc::make_garbage_collected(heap, self) })
    }
}

// A template can outlive its isolate. Keep the root on the registry and
// cache only a weak reference alongside the allocation proof.
pub(super) struct SharedBinding {
    id: usize,
    root: Weak<cppgc::Persistent<NativeBinding>>,
}

impl SharedBinding {
    pub(super) fn id(&self) -> usize {
        self.id
    }

    pub(super) fn new(id: usize, binding: &Rc<cppgc::Persistent<NativeBinding>>) -> Self {
        Self {
            id,
            root: Rc::downgrade(binding),
        }
    }

    pub(super) fn commit<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        name: &str,
    ) -> Result<(), BindError> {
        let shared = self.root.upgrade().ok_or_else(|| missing_field(name))?;
        NativeBinding::commit(scope, object, &shared, self.id, name)
    }
}

impl TypeRegistry {
    pub(super) fn shared_binding(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        id: usize,
    ) -> Result<&Rc<cppgc::Persistent<NativeBinding>>, BindError> {
        if self.identities.len() <= id {
            self.identities.resize_with(self.types.len(), || None);
        }
        let slot = &mut self.identities[id];
        if slot.is_none() {
            let id = u32::try_from(id).map_err(|_| BindError::new("too many Web API types"))?;
            let pointer = NativeBinding {
                id,
                payload: Storage::Shared,
            }
            .allocate(scope)?;
            *slot = Some(Rc::new(cppgc::Persistent::new(&pointer)));
        }
        Ok(slot.as_ref().unwrap())
    }
}

impl NativeBinding {
    pub(super) fn commit<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        shared: &cppgc::Persistent<Self>,
        id: usize,
        name: &str,
    ) -> Result<(), BindError> {
        // SAFETY: The registry pairs each stable root with its interface.
        if unsafe {
            v8::Object::wrap_with_smi::<BINDING_TAG, Self>(scope, object, shared, id as i32)
        } {
            return Ok(());
        }
        // Some legacy hosts reserve fields on non-API objects. Those
        // objects always go through the full, unsigned ownership path.
        if !object.is_api_wrapper() {
            let value = v8::Integer::new_from_unsigned(scope, id as u32);
            if object.set_internal_field(TYPE_ID, value.into()) {
                return Ok(());
            }
        }
        Err(missing_field(name))
    }

    pub(super) fn commit_private<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        id: usize,
        name: &str,
        payload: Storage,
    ) -> Result<(), BindError> {
        let id = u32::try_from(id).map_err(|_| BindError::new("too many Web API types"))?;
        let binding = Self { id, payload }.allocate(scope)?;
        // SAFETY: The same ownership proof and reserved slot apply to a
        // wrapper with private state. The allocation stays on the stack.
        unsafe {
            v8::Object::wrap_with_smi::<BINDING_TAG, Self>(scope, object, &binding, id as i32)
        }
        .then_some(())
        .ok_or_else(|| missing_field(name))
    }
}

impl WebApiInterfaceDescriptor {
    /// Allocate a fresh API wrapper with immutable native data. The payload
    /// cannot supply an identity or be installed on a caller-provided object.
    pub fn new_instance_with_payload<'s, T: cppgc::GarbageCollected + 'static>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        payload: T,
    ) -> Result<v8::Local<'s, v8::Object>, BindError> {
        let (object, _) = self.allocate(scope, true)?;
        self.register(scope)?;
        super::initialize_binding(scope, object, self, Storage::Private(Rc::new(payload)))?;
        Ok(object)
    }
}

impl<'s> WebApiInstance<'s> {
    /// Borrow this wrapper's payload without leaking a reference into the VM.
    pub fn with_native_payload<T: 'static, R>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        read: impl FnOnce(&T) -> R,
    ) -> Option<R> {
        // SAFETY: A resolved instance belongs to the binding layer. The
        // rooted target keeps the pointer alive throughout the borrow.
        let (id, pointer) = NativeBinding::checked(scope, self.target)?;
        if id != self.id {
            return None;
        }
        let Storage::Private(value) = (unsafe { &pointer.as_ref().payload }) else {
            return None;
        };
        let payload: &dyn Any = value.as_ref();
        Some(read(payload.downcast_ref()?))
    }

    /// Release a materialized payload without invalidating the JS wrapper.
    pub fn clear_native_payload<T: 'static>(self, scope: &mut v8::PinScope<'s, '_>) -> Option<()> {
        self.with_native_payload::<T, _>(scope, |_| ())?;
        let registry = registry(scope);
        let mut registry = registry.borrow_mut();
        let shared = registry.shared_binding(scope, self.id).ok()?;
        // SAFETY: The checked private binding and this isolate's shared
        // binding have the same type and ID. V8 supplies the write barrier.
        unsafe {
            v8::Object::wrap::<BINDING_TAG, NativeBinding>(scope, self.target, shared.as_ref())
        };
        Some(())
    }
}
