//! Published ServiceWorker objects for a Window environment.
//!
//! The Page's ordered tasks own the values. Each JS realm has its own weakly
//! cached views of these records, including when a borrowed method returns a
//! Promise to a different realm.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{Arc, Weak},
};

use crate::{
    service_worker_runtime::{
        ServiceWorkerRegistrationId, ServiceWorkerRegistrationSnapshot, ServiceWorkerVersionId,
        ServiceWorkerVersionLifecycleState, ServiceWorkerVersionSnapshot,
    },
    util::{get_private_value, set_private_value},
};

use parking_lot::Mutex;

const OBJECT_SLOT: &str = "__moliPublishedServiceWorkerObject";

#[derive(Default)]
pub(crate) struct WindowObjects {
    storage_key: Option<String>,
    registrations: RefCell<HashMap<ServiceWorkerRegistrationId, Rc<Registration>>>,
    workers: RefCell<HashMap<ServiceWorkerVersionId, WorkerEntry>>,
    pub(super) controller: RefCell<Option<Rc<Worker>>>,
}

pub(super) struct Registration {
    pub(super) storage_key: String,
    pub(super) attributes: RefCell<RegistrationAttributes>,
    pub(super) views: Views,
}

pub(super) struct RegistrationAttributes {
    pub(super) update_via_cache: &'static str,
    pub(super) installing: Option<Rc<Worker>>,
    pub(super) waiting: Option<Rc<Worker>>,
    pub(super) active: Option<Rc<Worker>>,
}

#[derive(Debug)]
pub(crate) struct PublishedWorker {
    version_id: Option<ServiceWorkerVersionId>,
    script_url: String,
    initial_state: ServiceWorkerVersionLifecycleState,
    state: Mutex<ServiceWorkerVersionLifecycleState>,
}

impl PublishedWorker {
    fn new(
        version_id: Option<ServiceWorkerVersionId>,
        script_url: &str,
        state: ServiceWorkerVersionLifecycleState,
    ) -> Self {
        Self {
            version_id,
            script_url: script_url.to_owned(),
            initial_state: state,
            state: Mutex::new(state),
        }
    }

    pub(super) fn version_id(&self) -> Option<ServiceWorkerVersionId> {
        self.version_id
    }

    pub(super) fn script_url(&self) -> &str {
        &self.script_url
    }

    pub(super) fn state(&self) -> ServiceWorkerVersionLifecycleState {
        *self.state.lock()
    }

    pub(super) fn advance_state(&self, state: ServiceWorkerVersionLifecycleState) {
        let mut current = self.state.lock();
        *current = (*current).max(state);
    }

    pub(super) fn observes_state_change(&self, state: ServiceWorkerVersionLifecycleState) -> bool {
        // A navigation can first expose a controller while older lifecycle
        // tasks for its retained Window are still queued. Those transitions
        // precede the creation of this object and have no statechange to deliver.
        state > self.initial_state && self.state() == state
    }
}

struct WorkerEntry {
    record: Weak<PublishedWorker>,
    views: Rc<Views>,
}

pub(super) struct Worker {
    pub(super) record: Arc<PublishedWorker>,
    pub(super) views: Rc<Views>,
}

impl Worker {
    pub(super) fn standalone(script_url: &str, state: ServiceWorkerVersionLifecycleState) -> Self {
        Self {
            record: Arc::new(PublishedWorker::new(None, script_url, state)),
            views: Rc::new(Views::default()),
        }
    }
}

impl WindowObjects {
    pub(crate) fn for_storage_key(storage_key: String) -> Self {
        Self {
            storage_key: Some(storage_key),
            ..Self::default()
        }
    }

    pub(crate) fn storage_key(&self) -> Option<&str> {
        self.storage_key.as_deref()
    }

    pub(crate) fn set_controller(&self, controller: Option<&ServiceWorkerVersionSnapshot>) {
        *self.controller.borrow_mut() = controller.map(|version| {
            self.initialize_worker(
                version.version_id(),
                version.script_url().as_str(),
                version.lifecycle_state(),
            )
        });
    }

    pub(super) fn registration(&self, id: ServiceWorkerRegistrationId) -> Option<Rc<Registration>> {
        self.registrations.borrow().get(&id).cloned()
    }

    pub(crate) fn accepts_registration_change(
        &self,
        id: ServiceWorkerRegistrationId,
        storage_key: &str,
    ) -> bool {
        // A borrowed lookup can expose a registration from the receiver's
        // partition here. Its ordered result establishes that association.
        if let Some(registration) = self.registrations.borrow().get(&id) {
            registration.storage_key == storage_key
        } else {
            self.storage_key() == Some(storage_key)
        }
    }

    pub(super) fn initialize_registration(
        &self,
        snapshot: &ServiceWorkerRegistrationSnapshot,
    ) -> Rc<Registration> {
        self.registrations
            .borrow_mut()
            .entry(snapshot.registration_id())
            .or_insert_with(|| {
                Rc::new(Registration {
                    storage_key: snapshot.storage_key().to_owned(),
                    attributes: RefCell::new(self.registration_attributes(snapshot)),
                    views: Views::default(),
                })
            })
            .clone()
    }

    pub(super) fn registration_attributes(
        &self,
        snapshot: &ServiceWorkerRegistrationSnapshot,
    ) -> RegistrationAttributes {
        let worker = |version: &ServiceWorkerVersionSnapshot| {
            self.initialize_worker(
                version.version_id(),
                version.script_url().as_str(),
                version.lifecycle_state(),
            )
        };
        RegistrationAttributes {
            update_via_cache: snapshot.update_via_cache().as_str(),
            installing: snapshot.installing().map(worker),
            waiting: snapshot.waiting().map(worker),
            active: snapshot.active().map(worker),
        }
    }

    pub(super) fn refresh_registration(
        &self,
        registration: &Registration,
        snapshot: Option<&ServiceWorkerRegistrationSnapshot>,
    ) {
        let mut attributes = registration.attributes.borrow_mut();
        if let Some(snapshot) = snapshot {
            *attributes = self.registration_attributes(snapshot);
        } else {
            attributes.installing = None;
            attributes.waiting = None;
            attributes.active = None;
        }
    }

    pub(super) fn worker(&self, id: ServiceWorkerVersionId) -> Option<Rc<Worker>> {
        let workers = self.workers.borrow();
        let entry = workers.get(&id)?;
        Some(Rc::new(Worker {
            record: entry.record.upgrade()?,
            views: entry.views.clone(),
        }))
    }

    pub(super) fn initialize_worker(
        &self,
        version_id: ServiceWorkerVersionId,
        script_url: &str,
        state: ServiceWorkerVersionLifecycleState,
    ) -> Rc<Worker> {
        if let Some(worker) = self.worker(version_id) {
            return worker;
        }
        let record = Arc::new(PublishedWorker::new(Some(version_id), script_url, state));
        let views = Rc::new(Views::default());
        self.workers.borrow_mut().insert(
            version_id,
            WorkerEntry {
                record: Arc::downgrade(&record),
                views: views.clone(),
            },
        );
        Rc::new(Worker { record, views })
    }

    pub(super) fn forget_registration(&self, id: ServiceWorkerRegistrationId) {
        self.registrations.borrow_mut().remove(&id);
    }

    pub(super) fn forget_unused_workers(&self) {
        self.workers
            .borrow_mut()
            .retain(|_, entry| entry.record.strong_count() != 0);
    }
}

#[derive(Default)]
pub(super) struct Views(RefCell<Vec<Rc<v8::Weak<v8::Object>>>>);

impl Views {
    pub(super) fn in_realm<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Context>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.0.borrow().iter().find_map(|view| {
            let view = view.to_local(scope)?;
            (view.get_creation_context(scope) == Some(context)).then_some(view)
        })
    }

    pub(super) fn attach<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        wrapper: v8::Local<'s, v8::Object>,
        object: Binding,
    ) {
        let view = attach(scope, wrapper, object);
        let mut views = self.0.borrow_mut();
        views.retain(|view| !view.is_empty());
        views.push(view);
    }
}

#[derive(Clone)]
pub(super) enum Binding {
    Container(Rc<WindowObjects>),
    Registration(Rc<Registration>),
    Worker(Rc<Worker>),
}

#[derive(Default)]
struct Bindings {
    next_id: u64,
    objects: HashMap<u64, (Binding, Rc<v8::Weak<v8::Object>>)>,
}

type Store = Rc<RefCell<Bindings>>;

fn binding_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
) -> Option<u64> {
    get_private_value(scope, wrapper, OBJECT_SLOT)
        .and_then(|value| v8::Local::<v8::BigInt>::try_from(value).ok())
        .map(|value| value.u64_value().0)
}

pub(super) fn binding<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
) -> Option<Binding> {
    let id = binding_id(scope, wrapper)?;
    Some(
        scope
            .get_slot::<Store>()?
            .borrow()
            .objects
            .get(&id)?
            .0
            .clone(),
    )
}

fn attach<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
    object: Binding,
) -> Rc<v8::Weak<v8::Object>> {
    let store = if let Some(store) = scope.get_slot::<Store>() {
        store.clone()
    } else {
        let store = Store::default();
        scope.set_slot(store.clone());
        store
    };
    if let Some(id) = binding_id(scope, wrapper)
        && let Some(binding) = store.borrow_mut().objects.get_mut(&id)
    {
        binding.0 = object;
        return binding.1.clone();
    }
    let id = {
        let mut store = store.borrow_mut();
        store.next_id = store
            .next_id
            .checked_add(1)
            .expect("ServiceWorker binding id exhausted");
        store.next_id
    };
    let weak_store = Rc::downgrade(&store);
    let view = Rc::new(v8::Weak::with_finalizer(
        scope,
        wrapper,
        Box::new(move |_| {
            if let Some(store) = weak_store.upgrade() {
                store.borrow_mut().objects.remove(&id);
            }
        }),
    ));
    store
        .borrow_mut()
        .objects
        .insert(id, (object, view.clone()));
    let value = v8::BigInt::new_from_u64(scope, id);
    set_private_value(scope, wrapper, OBJECT_SLOT, value.into());
    view
}

pub(super) fn container_objects<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    container: v8::Local<'s, v8::Object>,
) -> Option<Rc<WindowObjects>> {
    match binding(scope, container)? {
        Binding::Container(objects) => Some(objects),
        _ => None,
    }
}

pub(super) fn bind_container<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    container: v8::Local<'s, v8::Object>,
    objects: Rc<WindowObjects>,
) {
    attach(scope, container, Binding::Container(objects));
}
