//! Immutable native values keyed by a private ID on their JS wrapper.
//! Store only owned data, never V8 roots or pointers into a document. A
//! wrapper may outlive its frame when retained in another realm.

use std::{cell::RefCell, collections::HashMap, marker::PhantomData, rc::Rc};

use crate::util::{get_private_value, set_private_value};

pub(crate) struct NativeValueSlot<T> {
    key: &'static str,
    value: PhantomData<fn() -> T>,
}

type Store<T> = Rc<RefCell<Values<T>>>;

struct Values<T> {
    next_id: u64,
    entries: HashMap<u64, (v8::Weak<v8::Object>, T)>,
}

impl<T: Clone + 'static> NativeValueSlot<T> {
    pub(crate) const fn new(key: &'static str) -> Self {
        Self {
            key,
            value: PhantomData,
        }
    }

    pub(crate) fn set<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        value: T,
    ) {
        let store = if let Some(store) = scope.get_slot::<Store<T>>() {
            store.clone()
        } else {
            let store = Rc::new(RefCell::new(Values::<T> {
                next_id: 0,
                entries: HashMap::new(),
            }));
            scope.set_slot(store.clone());
            store
        };
        // V8 can collect other wrappers at any allocation. Release the
        // mutable borrow before creating the BigInt or the weak handle.
        let id = {
            let mut store = store.borrow_mut();
            store.next_id = store
                .next_id
                .checked_add(1)
                .expect("native value identity exhausted");
            store.next_id
        };
        set_private_value(
            scope,
            object,
            self.key,
            v8::BigInt::new_from_u64(scope, id).into(),
        );
        let weak_store = Rc::downgrade(&store);
        let weak = v8::Weak::with_finalizer(
            scope,
            object,
            Box::new(move |_| {
                if let Some(store) = weak_store.upgrade() {
                    store.borrow_mut().entries.remove(&id);
                }
            }),
        );
        store.borrow_mut().entries.insert(id, (weak, value));
    }

    pub(crate) fn get<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
    ) -> Option<T> {
        let value = get_private_value(scope, object, self.key)?;
        let (id, lossless) = v8::Local::<v8::BigInt>::try_from(value).ok()?.u64_value();
        if !lossless {
            return None;
        }
        scope
            .get_slot::<Store<T>>()?
            .borrow()
            .entries
            .get(&id)
            .map(|(_, value)| value.clone())
    }
}
