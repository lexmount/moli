use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use moli_v8_util::v8str;

use crate::{BindError, v8};

/// The primary Web IDL interface of a native platform object.
///
/// Names come from Rust declarations, never from JavaScript constructors or
/// prototypes. The numeric representation in V8 is isolate-local and must not
/// be persisted or used as a structured-clone wire tag.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct WebApiType {
    name: &'static str,
}

impl WebApiType {
    pub const fn name(self) -> &'static str {
        self.name
    }
}

/// A native target and its most-derived Web IDL type from the same lookup.
#[derive(Clone, Copy)]
pub struct WebApiInstance<'s> {
    target: v8::Local<'s, v8::Object>,
    ty: WebApiType,
}

impl<'s> WebApiInstance<'s> {
    /// Resolve a branded object for dispatch when the interface is not yet known.
    pub fn from_object(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
    ) -> Option<Self> {
        Self::resolve_matching(scope, object, |_, _| true)
    }

    /// Check ancestry without inspecting the V8 object or unwrapping it again.
    pub fn implements(
        self,
        scope: &v8::PinScope<'s, '_>,
        interface: crate::WebApiInterfaceDescriptor,
    ) -> bool {
        let name = self.ty.name();
        if name == interface.name() {
            return true;
        }
        let Some(registry) = scope.get_slot::<Rc<RefCell<TypeRegistry>>>() else {
            return false;
        };
        let registry = registry.borrow();
        registry
            .names
            .get(name)
            .is_some_and(|&id| registry.implements(id, interface.name()))
    }

    pub fn target(self) -> v8::Local<'s, v8::Object> {
        self.target
    }

    pub fn ty(self) -> WebApiType {
        self.ty
    }

    /// Resolve a member shared by multiple interfaces. Read the native target
    /// and type once, even when only the last interface accepts the receiver.
    pub fn resolve_any(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        interfaces: &[crate::WebApiInterfaceDescriptor],
    ) -> Option<Self> {
        Self::resolve_matching(scope, object, |registry, id| {
            interfaces
                .iter()
                .any(|interface| registry.implements(id, interface.name()))
        })
    }

    pub(crate) fn resolve(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        expected: &str,
    ) -> Option<Self> {
        Self::resolve_matching(scope, object, |registry, id| {
            registry.implements(id, expected)
        })
    }

    fn resolve_matching(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        accepts: impl FnOnce(&TypeRegistry, usize) -> bool,
    ) -> Option<Self> {
        let registry = scope.get_slot::<Rc<RefCell<TypeRegistry>>>().cloned()?;
        let target = native_identity_target(scope, object, &registry)?;
        let id = target_type_id(scope, target, &registry)?;
        let registry = registry.borrow();
        if !accepts(&registry, id) {
            return None;
        }
        let ty = WebApiType {
            name: registry.entries[id].name,
        };
        Some(Self { target, ty })
    }
}

#[derive(Clone)]
struct TypeEntry {
    name: &'static str,
    parent: Option<usize>,
    declared: bool,
}

struct TypeRegistry {
    key: v8::Global<v8::Private>,
    proxy_key: v8::Global<v8::Private>,
    entries: Vec<TypeEntry>,
    names: HashMap<&'static str, usize>,
}

impl TypeRegistry {
    fn intern(&mut self, name: &'static str) -> usize {
        if let Some(id) = self.names.get(name) {
            return *id;
        }
        let id = self.entries.len();
        self.entries.push(TypeEntry {
            name,
            parent: None,
            declared: false,
        });
        self.names.insert(name, id);
        id
    }

    fn implements(&self, mut id: usize, expected: &str) -> bool {
        // The receiver already identifies its entry. Compare names along the
        // short ancestry chain to avoid hashing the interface on every access.
        // Registration rejects cycles. The bound also makes incomplete native
        // metadata harmless while a batch of interfaces is being registered.
        for _ in 0..self.entries.len() {
            let Some(entry) = self.entries.get(id) else {
                return false;
            };
            if entry.name == expected {
                return true;
            }
            let Some(parent) = entry.parent else {
                return false;
            };
            id = parent;
        }
        false
    }
}

fn registry(scope: &mut v8::PinScope<'_, '_, ()>) -> Rc<RefCell<TypeRegistry>> {
    if let Some(registry) = scope.get_slot::<Rc<RefCell<TypeRegistry>>>() {
        return registry.clone();
    }
    let name = v8str(scope, "__moliWebApiType");
    let key = v8::Private::new(scope, Some(name));
    let proxy_key = v8::Private::new(scope, None);
    let registry = Rc::new(RefCell::new(TypeRegistry {
        proxy_key: v8::Global::new(scope, proxy_key),
        key: v8::Global::new(scope, key),
        entries: Vec::new(),
        names: HashMap::new(),
    }));
    scope.as_mut().set_slot(registry.clone());
    registry
}

/// Follow only validated registry edges, so a cyclic descriptor cannot loop
/// here. A matching leaf alone does not establish its complete ancestry.
pub(crate) fn has_registered_ancestry<C>(
    scope: &v8::PinScope<'_, '_, C>,
    name: &str,
    mut parents: impl Iterator<Item = &'static str>,
) -> bool {
    let Some(registry) = scope.get_slot::<Rc<RefCell<TypeRegistry>>>() else {
        return false;
    };
    let registry = registry.borrow();
    let Some(&id) = registry.names.get(name) else {
        return false;
    };
    let mut entry = &registry.entries[id];
    while entry.declared {
        let Some(parent) = entry.parent else {
            return parents.next().is_none();
        };
        entry = &registry.entries[parent];
        if parents.next() != Some(entry.name) {
            return false;
        }
    }
    false
}

/// Registers interface inheritance from the same metadata used to declare
/// interfaces. This does not materialize constructors or depend on exposure in
/// the current realm. Repeated declarations must agree.
pub fn register_web_api_interfaces<C>(
    scope: &mut v8::PinScope<'_, '_, C>,
    interfaces: impl IntoIterator<Item = (&'static str, Option<&'static str>)>,
) -> Result<(), BindError> {
    v8::scope!(let scope, scope.as_mut());
    let registry = registry(scope);
    let mut registry = registry.borrow_mut();
    // Object declarations can register their parent on every construction.
    // Repeated metadata needs no copies or cycle validation of the whole graph.
    let mut changes = interfaces.into_iter().filter(|(name, parent)| {
        !registry.names.get(name).is_some_and(|id| {
            let entry = &registry.entries[*id];
            entry.declared && entry.parent.map(|id| registry.entries[id].name) == *parent
        })
    });
    let Some(first) = changes.next() else {
        return Ok(());
    };
    // Validate the whole batch before publishing any inheritance changes.
    let mut entries = registry.entries.clone();
    let mut names = registry.names.clone();
    for (name, parent) in std::iter::once(first).chain(changes) {
        if name == "Object" || parent == Some("Object") {
            return Err(BindError::new("Object is not a Web IDL interface"));
        }
        let mut intern = |name| {
            *names.entry(name).or_insert_with(|| {
                let id = entries.len();
                entries.push(TypeEntry {
                    name,
                    parent: None,
                    declared: false,
                });
                id
            })
        };
        let id = intern(name);
        let parent = parent.map(intern);
        let entry = &mut entries[id];
        if entry.declared && entry.parent != parent {
            return Err(BindError::new(format!("conflicting parents for `{name}`")));
        }
        entry.parent = parent;
        entry.declared = true;
    }
    for entry in &entries {
        let mut parent = entry.parent;
        for depth in 0..=entries.len() {
            let Some(id) = parent else { break };
            if depth == entries.len() {
                return Err(BindError::new(format!(
                    "interface inheritance cycle at `{}`",
                    entry.name
                )));
            }
            parent = entries[id].parent;
        }
    }
    registry.entries = entries;
    registry.names = names;
    Ok(())
}

// Callers have already unwrapped a registered proxy or rejected proxies.
fn target_type_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    registry: &Rc<RefCell<TypeRegistry>>,
) -> Option<usize> {
    let key = v8::Local::new(scope, &registry.borrow().key);
    let value = target.get_private(scope, key)?;
    let id = v8::Local::<v8::Uint32>::try_from(value).ok()?.value() as usize;
    (id < registry.borrow().entries.len()).then_some(id)
}

/// Reads the object's own native identity, or the target identity of an
/// explicitly registered native Proxy. Prototype inheritance and JavaScript
/// properties (including symbols) cannot supply identity or invoke author code.
pub fn web_api_object_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<WebApiType> {
    WebApiInstance::from_object(scope, object).map(WebApiInstance::ty)
}

/// Returns the native backing object for a branded instance. Only explicitly
/// registered native Proxies share their target; author and revoked Proxies
/// are rejected without invoking traps.
pub fn web_api_object_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebApiInstance::from_object(scope, object).map(WebApiInstance::target)
}

pub fn implements_interface<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    expected: &str,
) -> bool {
    WebApiInstance::resolve(scope, object, expected).is_some()
}

/// A native template and its isolate-local interface identity. A fresh
/// instance has no previous brand to refine. Keep this path limited to
/// allocation so existing objects always go through normal brand validation.
pub struct WebApiObjectTemplate {
    template: v8::Global<v8::ObjectTemplate>,
    interface: crate::WebApiInterfaceDescriptor,
    brand: OnceCell<(Rc<RefCell<TypeRegistry>>, u32)>,
}

impl WebApiObjectTemplate {
    pub fn new(
        template: v8::Global<v8::ObjectTemplate>,
        interface: crate::WebApiInterfaceDescriptor,
    ) -> Self {
        Self {
            template,
            interface,
            brand: OnceCell::new(),
        }
    }

    pub fn template(&self) -> &v8::Global<v8::ObjectTemplate> {
        &self.template
    }

    pub fn new_instance<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Object>, BindError> {
        // Opening the template checks its isolate. The registry belongs to
        // that isolate, while the object belongs to the current realm.
        let template = v8::Local::new(scope, &self.template);
        let name = self.interface.name();
        let (registry, id) = match self.brand.get() {
            Some(brand) => brand,
            None => {
                self.interface.register(scope)?;
                let registry = registry(scope);
                let id = registry.borrow_mut().intern(name);
                let id = u32::try_from(id).map_err(|_| BindError::new("too many Web API types"))?;
                self.brand.get_or_init(|| (registry, id))
            }
        };
        let object = template
            .new_instance(scope)
            .ok_or_else(|| BindError::new(format!("failed to allocate `{name}`")))?;
        set_identity(scope, object, registry, *id, name)?;
        Ok(object)
    }
}

/// Attaches identity to an initialized native instance. Generated declarations
/// call this automatically; native wrapper factories use the same entry point.
/// Base initialization preserves a derived type, and derived initialization can
/// refine a base type. Unrelated declarations cannot rebrand an existing object.
pub fn initialize_web_api_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    interface: &'static str,
) -> Result<(), BindError> {
    if interface == "Object" {
        return Err(BindError::new(
            "platform identity requires a native interface instance",
        ));
    }
    let registry = registry(scope);
    let object = native_identity_target(scope, object, &registry)
        .ok_or_else(|| BindError::new("author proxies cannot carry platform identity"))?;
    let id = registry.borrow_mut().intern(interface);
    if let Some(existing) = target_type_id(scope, object, &registry) {
        let registry = registry.borrow();
        if registry.implements(existing, interface) {
            return Ok(());
        }
        let existing_name = registry.entries[existing].name;
        if !registry.implements(id, existing_name) {
            return Err(BindError::new(format!(
                "cannot change `{existing_name}` identity to `{interface}`"
            )));
        }
    }
    let id = u32::try_from(id).map_err(|_| BindError::new("too many Web API types"))?;
    set_identity(scope, object, &registry, id, interface)
}

fn set_identity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    registry: &RefCell<TypeRegistry>,
    id: u32,
    interface: &'static str,
) -> Result<(), BindError> {
    let key = v8::Local::new(scope, &registry.borrow().key);
    let value = v8::Integer::new_from_unsigned(scope, id);
    if object.set_private(scope, key, value.into()) != Some(true) {
        return Err(BindError::new(format!(
            "failed to initialize `{interface}` identity"
        )));
    }
    Ok(())
}

// A small number of native DOM wrappers use a JS Proxy to implement named
// properties. Only the factory can register one: the private handler value
// must be the very same proxy, so author proxies never inherit this permission.
fn native_identity_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    registry: &Rc<RefCell<TypeRegistry>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let Ok(proxy) = v8::Local::<v8::Proxy>::try_from(object) else {
        return Some(object);
    };
    if proxy.is_revoked() {
        return None;
    }
    let handler = v8::Local::<v8::Object>::try_from(proxy.get_handler(scope)).ok()?;
    if handler.is_proxy() {
        return None;
    }
    let key = v8::Local::new(scope, &registry.borrow().proxy_key);
    if !handler.get_private(scope, key)?.strict_equals(proxy.into()) {
        return None;
    }
    let target = v8::Local::<v8::Object>::try_from(proxy.get_target(scope)).ok()?;
    (!target.is_proxy()).then_some(target)
}

/// Registers a Proxy created by a native wrapper factory. The target must
/// already have native identity and the handler must be a private ordinary
/// object. This never invokes traps or accepts a Proxy wrapping another Proxy.
pub fn register_web_api_proxy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    proxy: v8::Local<'s, v8::Proxy>,
) -> Result<(), BindError> {
    let registry = registry(scope);
    let target = v8::Local::<v8::Object>::try_from(proxy.get_target(scope))
        .map_err(|_| BindError::new("native proxy requires an object target"))?;
    if target.is_proxy() || target_type_id(scope, target, &registry).is_none() {
        return Err(BindError::new("native proxy requires a branded target"));
    }
    let handler = v8::Local::<v8::Object>::try_from(proxy.get_handler(scope))
        .map_err(|_| BindError::new("native proxy requires an object handler"))?;
    if handler.is_proxy() {
        return Err(BindError::new("native proxy requires an ordinary handler"));
    }
    let key = v8::Local::new(scope, &registry.borrow().proxy_key);
    if handler.set_private(scope, key, proxy.into()) != Some(true) {
        return Err(BindError::new("failed to register native proxy"));
    }
    Ok(())
}
