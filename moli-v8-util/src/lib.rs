mod buffers;
mod callbacks;
mod constructors;
mod exceptions;
mod finalizers;
pub mod js;
mod json;
mod microtasks;
mod object_readers;
mod promises;
mod properties;
mod regexp;
mod strings;
mod symbols;

pub use buffers::*;
pub use callbacks::*;
pub use constructors::*;
pub use exceptions::*;
pub use finalizers::*;
pub use json::*;
pub use microtasks::*;
pub use object_readers::*;
pub use promises::*;
pub use properties::*;
pub use regexp::NativeRegExp;
pub use strings::*;
pub use symbols::*;

/// Tagged V8 Context embedder-data slots reserved by Moli.
pub mod context_slots {
    use std::rc::{Rc, Weak};

    /// Shortcut for an immutable slot on a frequently entered context.
    /// Neither the realm nor the slot is rooted by the isolate. The context
    /// must not rebind T while the old value is still reachable.
    pub struct WeakSlot<T> {
        context: v8::Weak<v8::Context>,
        slot: Weak<T>,
    }

    impl<T: 'static> WeakSlot<T> {
        pub fn remember(isolate: &mut v8::Isolate, context: v8::Local<'_, v8::Context>) {
            if let Some(slot) = context.get_slot::<T>() {
                let context = v8::Weak::new(isolate, context);
                isolate.set_slot(Rc::new(Self {
                    context,
                    slot: Rc::downgrade(&slot),
                }));
            }
        }

        /// Borrow the hint separately when one isolate entry may look up the
        /// same context many times. Neither weak reference roots the owner.
        #[inline]
        pub fn remembered(isolate: &v8::Isolate) -> Option<&Rc<Self>> {
            isolate.get_slot::<Rc<Self>>()
        }

        /// A different realm or a retired registration is always a miss.
        #[inline]
        pub fn resolve(&self, context: v8::Local<'_, v8::Context>) -> Option<Rc<T>> {
            if self.context == context {
                self.slot.upgrade()
            } else {
                None
            }
        }

        #[inline]
        pub fn get(isolate: &v8::Isolate, context: v8::Local<'_, v8::Context>) -> Option<Rc<T>> {
            Self::remembered(isolate)
                .and_then(|hint| hint.resolve(context))
                .or_else(|| context.get_slot::<T>())
        }
    }

    pub const INTRINSIC_OBJECTS: i32 = 0;
    pub const MEMORY_INFO_PROTOTYPE: i32 = 1;
    pub const PRIMARY_CHILDREN_TEMPLATE: i32 = 2;
    pub const PRIMARY_CHILD_NODES_TEMPLATE: i32 = 3;

    /// Final variable-sized range. Only ordinary Node interfaces whose
    /// factory has run in this context have an initialized entry.
    pub fn node_wrapper_template(index: usize) -> i32 {
        i32::try_from(index).expect("node template index") + 4
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;

    use super::{
        get_own_property, get_own_static_property, indexed_callback_data, object_own_bool_property,
        object_own_number_property, object_own_property_as_array, object_own_property_as_object,
        object_own_static_number_property, object_own_static_string_property,
        object_own_string_property, set_static_property, v8str,
    };
    use moli_v8_test_util::ensure_v8;

    #[test]
    fn weak_slot_hint_tracks_the_original_realm_without_retaining_its_slot() {
        use super::context_slots::WeakSlot;
        use std::rc::Rc;

        struct Registration;
        ensure_v8();
        let mut isolate = v8::Isolate::new(v8::CreateParams::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let first = v8::Context::new(scope, Default::default());
        let second = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, first);
        assert!(WeakSlot::<Registration>::remembered(scope).is_none());
        let slot = Rc::new(Registration);
        let weak = Rc::downgrade(&slot);
        first.set_slot(slot);
        second.set_slot(Rc::new(Registration));
        WeakSlot::<Registration>::remember(scope, first);
        let hint = WeakSlot::<Registration>::remembered(scope).unwrap().clone();
        assert!(hint.resolve(second).is_none());
        WeakSlot::<Registration>::remember(scope, second);
        assert!(Rc::ptr_eq(
            &hint.resolve(first).unwrap(),
            &weak.upgrade().unwrap()
        ));
        first.remove_slot::<Registration>();
        assert!(weak.upgrade().is_none());
        first.set_slot(Rc::new(Registration));
        assert!(hint.resolve(first).is_none());
        assert!(WeakSlot::<Registration>::get(scope, first).is_some());
    }

    #[test]
    fn indexed_callback_data_returns_expected_item() {
        assert_eq!(
            indexed_callback_data(&["alpha", "beta"], 1, "test slots"),
            Some("beta")
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "callback data index 2 out of bounds for test slots")]
    fn indexed_callback_data_debug_panics_on_out_of_bounds_index() {
        let _ = indexed_callback_data(&["alpha"], 2, "test slots");
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn indexed_callback_data_returns_none_on_out_of_bounds_index() {
        assert_eq!(indexed_callback_data(&["alpha"], 2, "test slots"), None);
    }

    #[test]
    fn own_property_readers_ignore_prototype_properties() {
        ensure_v8();
        let mut isolate = v8::Isolate::new(v8::CreateParams::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);

        let prototype = v8::Object::new(scope);
        let prototype_slot = v8::Number::new(scope, 99.0);
        set_static_property(scope, prototype, "__moliSlot", prototype_slot.into());
        let object = v8::Object::new(scope);
        let _ = object.set_prototype(scope, prototype.into());

        assert!(get_own_static_property(scope, object, "__moliSlot").is_none());
        assert!(get_own_property(scope, object, "__moliSlot").is_none());
        assert!(object_own_static_number_property(scope, object, "__moliSlot").is_none());

        let object_slot = v8::Number::new(scope, 7.0);
        set_static_property(scope, object, "__moliSlot", object_slot.into());
        assert_eq!(
            object_own_static_number_property(scope, object, "__moliSlot"),
            Some(7.0)
        );
        assert_eq!(
            get_own_property(scope, object, "__moliSlot")
                .and_then(|value| value.number_value(scope)),
            Some(7.0)
        );
        assert!(
            object
                .get(scope, v8str(scope, "__moliSlot").into())
                .is_some()
        );
    }

    #[test]
    fn own_dynamic_property_readers_are_typed_and_own_only() {
        ensure_v8();
        let mut isolate = v8::Isolate::new(v8::CreateParams::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);

        let prototype = v8::Object::new(scope);
        let inherited_name = v8::String::new(scope, "inherited").unwrap();
        set_static_property(scope, prototype, "name", inherited_name.into());
        let object = v8::Object::new(scope);
        let _ = object.set_prototype(scope, prototype.into());

        assert_eq!(object_own_string_property(scope, object, "name"), None);
        assert_eq!(
            object_own_static_string_property(scope, object, "name"),
            None
        );
        assert_eq!(object_own_number_property(scope, object, "count"), None);
        assert_eq!(object_own_bool_property(scope, object, "enabled"), None);
        assert!(object_own_property_as_object(scope, object, "child").is_none());
        assert!(object_own_property_as_array(scope, object, "items").is_none());

        let name = v8::String::new(scope, "own").unwrap();
        set_static_property(scope, object, "name", name.into());
        let count = v8::Number::new(scope, 3.0);
        set_static_property(scope, object, "count", count.into());
        let enabled = v8::Boolean::new(scope, true);
        set_static_property(scope, object, "enabled", enabled.into());
        let child = v8::Object::new(scope);
        set_static_property(scope, object, "child", child.into());
        let items = v8::Array::new(scope, 0);
        set_static_property(scope, object, "items", items.into());

        assert_eq!(
            object_own_string_property(scope, object, "name"),
            Some("own".into())
        );
        assert_eq!(
            object_own_static_string_property(scope, object, "name"),
            Some("own".into())
        );
        assert_eq!(
            object_own_number_property(scope, object, "count"),
            Some(3.0)
        );
        assert_eq!(
            object_own_bool_property(scope, object, "enabled"),
            Some(true)
        );
        assert!(object_own_property_as_object(scope, object, "child").is_some());
        assert!(object_own_property_as_array(scope, object, "items").is_some());
    }
}
