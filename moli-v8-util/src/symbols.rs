use std::marker::PhantomData;
use v8::{Global, Local, Object, PinScope, Private, PropertyAttribute, Symbol};

use crate::strings::{v8_string, v8str};

pub fn define_symbol_to_string_tag(
    scope: &mut PinScope<'_, '_>,
    object: Local<'_, Object>,
    tag: &str,
    attributes: PropertyAttribute,
) {
    let Some(tag) = v8_string(scope, tag) else {
        return;
    };
    let _ = object.define_own_property(
        scope,
        Symbol::get_to_string_tag(scope).into(),
        tag.into(),
        attributes,
    );
}

pub fn define_static_symbol_to_string_tag(
    scope: &mut PinScope<'_, '_>,
    object: Local<'_, Object>,
    tag: &'static str,
    attributes: PropertyAttribute,
) {
    let _ = object.define_own_property(
        scope,
        Symbol::get_to_string_tag(scope).into(),
        v8str(scope, tag).into(),
        attributes,
    );
}

pub fn set_symbol_to_string_tag(
    scope: &mut PinScope<'_, '_>,
    object: Local<'_, Object>,
    tag: &str,
) {
    define_symbol_to_string_tag(scope, object, tag, PropertyAttribute::DONT_ENUM);
}

pub fn private_key<'s>(scope: &mut PinScope<'s, '_>, name: &str) -> Option<Local<'s, Private>> {
    // for_api interns its name anyway. Start with that canonical string rather
    // than allocate and hash a fresh ordinary string on every slot lookup.
    let name = v8::String::new_from_utf8(scope, name.as_bytes(), v8::NewStringType::Internalized)?;
    // V8 named API private symbols are isolate-wide, not context-local. They
    // are still invisible to JavaScript reflection, but native code must treat
    // the slot name as an isolate-level contract when objects cross contexts.
    Some(Private::for_api(scope, Some(name)))
}

/// Opt in for a fixed, frequently accessed API private symbol. Each marker
/// type names one key. The isolate owns only the symbol, never a receiver
/// or slot value. Dynamic names continue to use private_key directly.
pub trait CachedPrivateSlot: Sized + 'static {
    const NAME: &'static str;

    /// A missing cache entry only rules out a value if all writers use
    /// this marker in the current isolate. Named API keys may also be
    /// populated independently or come from a V8 snapshot.
    #[inline]
    fn cached_key<'s>(scope: &PinScope<'s, '_>) -> Option<Local<'s, Private>> {
        let key = scope.get_slot::<CachedKey<Self>>()?;
        Some(Local::new(scope, &key.0))
    }

    /// Resolve the symbol once for a read followed by a write in the same scope.
    #[inline]
    fn key<'s>(scope: &mut PinScope<'s, '_>) -> Option<Local<'s, Private>> {
        if let Some(key) = Self::cached_key(scope) {
            return Some(key);
        }
        let key = private_key(scope, Self::NAME)?;
        let cached = CachedKey::<Self>(Global::new(scope, key), PhantomData);
        scope.set_slot(cached);
        Some(key)
    }

    #[inline]
    fn get<'s>(
        scope: &mut PinScope<'s, '_>,
        object: Local<'s, Object>,
    ) -> Option<Local<'s, v8::Value>> {
        let key = Self::key(scope)?;
        let value = object.get_private(scope, key)?;
        (!value.is_undefined()).then_some(value)
    }

    #[inline]
    fn get_object<'s>(
        scope: &mut PinScope<'s, '_>,
        object: Local<'s, Object>,
    ) -> Option<Local<'s, Object>> {
        Local::<Object>::try_from(Self::get(scope, object)?).ok()
    }

    #[inline]
    fn set(scope: &mut PinScope<'_, '_>, object: Local<'_, Object>, value: Local<'_, v8::Value>) {
        if let Some(key) = Self::key(scope) {
            let _ = object.set_private(scope, key, value);
        }
    }
}

struct CachedKey<S>(Global<Private>, PhantomData<S>);

pub fn set_private_value(
    scope: &mut PinScope<'_, '_>,
    object: Local<'_, Object>,
    slot: &str,
    value: Local<'_, v8::Value>,
) {
    let Some(key) = private_key(scope, slot) else {
        return;
    };
    let _ = object.set_private(scope, key, value);
}

pub fn get_private_value<'s>(
    scope: &mut PinScope<'s, '_>,
    object: Local<'s, Object>,
    slot: &str,
) -> Option<Local<'s, v8::Value>> {
    let key = private_key(scope, slot)?;
    let value = object.get_private(scope, key)?;
    if value.is_undefined() {
        None
    } else {
        Some(value)
    }
}

pub fn get_private_object<'s>(
    scope: &mut PinScope<'s, '_>,
    object: Local<'s, Object>,
    slot: &str,
) -> Option<Local<'s, Object>> {
    get_private_value(scope, object, slot).and_then(|value| Local::<Object>::try_from(value).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use moli_v8_test_util::ensure_v8;
    use std::pin::pin;

    struct TestSlot;
    impl CachedPrivateSlot for TestSlot {
        const NAME: &'static str = "__moliEventFlags";
    }

    #[test]
    fn cached_private_slot_shares_a_symbol_across_realms_but_never_shares_values() {
        ensure_v8();
        for _ in 0..2 {
            let mut isolate = v8::Isolate::new(v8::CreateParams::default());
            assert!(isolate.get_slot::<CachedKey<TestSlot>>().is_none());
            let scope = pin!(v8::HandleScope::new(&mut isolate));
            let scope = &mut scope.init();
            let first = v8::Context::new(scope, Default::default());
            let second = v8::Context::new(scope, Default::default());
            let scope = &mut v8::ContextScope::new(scope, first);
            let receiver = Object::new(scope);
            let stored = Object::new(scope);
            set_private_value(scope, receiver, TestSlot::NAME, stored.into());
            assert!(TestSlot::cached_key(scope).is_none());
            assert_eq!(TestSlot::get_object(scope, receiver), Some(stored));
            assert!(scope.get_slot::<CachedKey<TestSlot>>().is_some());
            let scope = &mut v8::ContextScope::new(scope, second);
            assert_eq!(TestSlot::get_object(scope, receiver), Some(stored));
            assert!(TestSlot::get(scope, stored).is_none());
            let value = v8::Boolean::new(scope, false);
            TestSlot::set(scope, receiver, value.into());
            assert!(
                get_private_value(scope, receiver, TestSlot::NAME)
                    .unwrap()
                    .is_false()
            );
            assert!(TestSlot::get_object(scope, receiver).is_none());
            let undefined = v8::undefined(scope);
            TestSlot::set(scope, receiver, undefined.into());
            assert!(TestSlot::get(scope, receiver).is_none());
        }
    }

    #[test]
    fn snapshot_drops_the_cached_global_and_restores_a_cold_isolate() {
        ensure_v8();
        let mut creator = v8::Isolate::snapshot_creator(None, None);
        {
            let scope = pin!(v8::HandleScope::new(&mut creator));
            let scope = &mut scope.init();
            let context = v8::Context::new(scope, Default::default());
            {
                let scope = &mut v8::ContextScope::new(scope, context);
                let object = Object::new(scope);
                assert!(TestSlot::get(scope, object).is_none());
                assert!(scope.get_slot::<CachedKey<TestSlot>>().is_some());
            }
            scope.set_default_context(context);
        }
        let blob = creator
            .create_blob(v8::FunctionCodeHandling::Clear)
            .unwrap();
        let mut restored = v8::Isolate::new(v8::CreateParams::default().snapshot_blob(blob));
        assert!(restored.get_slot::<CachedKey<TestSlot>>().is_none());
        let scope = pin!(v8::HandleScope::new(&mut restored));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let key = private_key(scope, TestSlot::NAME).unwrap();
        assert_eq!(TestSlot::key(scope), Some(key));
    }

    #[test]
    fn internalized_slot_names_preserve_legacy_private_symbols_across_contexts() {
        ensure_v8();
        let mut isolate = v8::Isolate::new(v8::CreateParams::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let first_context = v8::Context::new(scope, Default::default());
        let second_context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, first_context);
        for name in ["", "__moliDetachedNativeHandle", "slot\0雪🙂"] {
            let object = Object::new(scope);
            let legacy_name = v8_string(scope, name).unwrap();
            let legacy_key = Private::for_api(scope, Some(legacy_name));
            let value = v8::Number::new(scope, 7.0);
            assert_eq!(
                object.set_private(scope, legacy_key, value.into()),
                Some(true)
            );
            let dynamic_name = name.to_owned();
            assert_eq!(private_key(scope, &dynamic_name), Some(legacy_key));
            assert!(
                object
                    .get(scope, legacy_name.into())
                    .unwrap()
                    .is_undefined()
            );
            let scope = &mut v8::ContextScope::new(scope, second_context);
            assert_eq!(
                get_private_value(scope, object, name).and_then(|value| value.number_value(scope)),
                Some(7.0)
            );
        }
    }
}
