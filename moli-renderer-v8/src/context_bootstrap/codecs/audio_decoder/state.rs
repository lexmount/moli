use std::{cell::RefCell, collections::HashMap, rc::Rc};

use crate::util::{get_private_value, set_private_value};

use super::Decoder;

const STATE_SLOT: &str = "__moliAudioDecoderState";

#[derive(Default)]
pub(super) enum Active {
    #[default]
    Unconfigured,
    Configured(Decoder),
    ErrorPending,
}

pub(super) type State = Rc<RefCell<Active>>;
type Store = Rc<RefCell<States>>;

#[derive(Default)]
struct States {
    next_id: u64,
    entries: HashMap<u64, (v8::Weak<v8::Object>, State)>,
}

pub(super) fn initialize<'s>(scope: &mut v8::PinScope<'s, '_>, owner: v8::Local<'s, v8::Object>) {
    let store = if let Some(store) = scope.get_slot::<Store>() {
        store.clone()
    } else {
        let store = Store::default();
        scope.set_slot(store.clone());
        store
    };
    let id = {
        let mut store = store.borrow_mut();
        store.next_id = store
            .next_id
            .checked_add(1)
            .expect("AudioDecoder identity exhausted");
        store.next_id
    };
    let weak_store = Rc::downgrade(&store);
    let weak = v8::Weak::with_finalizer(
        scope,
        owner,
        Box::new(move |_| {
            if let Some(store) = weak_store.upgrade() {
                store.borrow_mut().entries.remove(&id);
            }
        }),
    );
    store
        .borrow_mut()
        .entries
        .insert(id, (weak, State::default()));
    set_private_value(
        scope,
        owner,
        STATE_SLOT,
        v8::BigInt::new_from_u64(scope, id).into(),
    );
}

pub(super) fn get<'s>(scope: &mut v8::PinScope<'s, '_>, owner: v8::Local<'s, v8::Object>) -> State {
    let id = get_private_value(scope, owner, STATE_SLOT)
        .and_then(|value| v8::Local::<v8::BigInt>::try_from(value).ok())
        .expect("AudioDecoder identity")
        .u64_value()
        .0;
    scope
        .get_slot::<Store>()
        .expect("AudioDecoder state store")
        .borrow()
        .entries
        .get(&id)
        .expect("live AudioDecoder state")
        .1
        .clone()
}
