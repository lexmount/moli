use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use moli_v8_util::v8str;

use crate::{BindError, StaticInterfaceCatalog, WebApiInterfaceDescriptor, v8};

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
    ty: InstanceType,
    id: usize,
}

// A resolved static receiver can answer further typed checks without even
// looking up the isolate registry. Dynamic types keep their registered name.
#[derive(Clone, Copy)]
enum InstanceType {
    Catalog(&'static StaticInterfaceCatalog),
    Dynamic(WebApiType),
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
        if let InstanceType::Catalog(catalog) = self.ty
            && let Some(base) = interface.index_in(catalog)
        {
            return catalog.implements(self.id, base);
        }
        if self.ty().name() == interface.name() {
            return true;
        }
        let Some(registry) = scope.get_slot::<Rc<RefCell<TypeRegistry>>>() else {
            return false;
        };
        registry
            .borrow()
            .types
            .implements_descriptor(self.id, interface)
    }

    pub fn target(self) -> v8::Local<'s, v8::Object> {
        self.target
    }

    pub fn ty(self) -> WebApiType {
        match self.ty {
            InstanceType::Catalog(catalog) => WebApiType {
                name: catalog.entries[self.id].name,
            },
            InstanceType::Dynamic(ty) => ty,
        }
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
                .any(|interface| registry.implements_descriptor(id, *interface))
        })
    }

    pub(crate) fn resolve_descriptor(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        expected: WebApiInterfaceDescriptor,
    ) -> Option<Self> {
        Self::resolve_matching(scope, object, |types, id| {
            types.implements_descriptor(id, expected)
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
        accepts: impl FnOnce(&RegisteredTypes, usize) -> bool,
    ) -> Option<Self> {
        let registry = scope.get_slot::<Rc<RefCell<TypeRegistry>>>().cloned()?;
        let target = native_identity_target(scope, object, &registry)?;
        let id = target_type_id(scope, target, &registry)?;
        let registry = registry.borrow();
        if !accepts(&registry.types, id) {
            return None;
        }
        let ty = match registry.types.catalog {
            Some(catalog) if id < catalog.entries.len() => InstanceType::Catalog(catalog),
            _ => InstanceType::Dynamic(WebApiType {
                name: registry.types.entry(id)?.name,
            }),
        };
        Some(Self { target, ty, id })
    }
}

#[derive(Clone, Copy)]
struct TypeEntry {
    name: &'static str,
    parent: Option<usize>,
    declared: bool,
}

struct TypeField {
    root: v8::Global<v8::FunctionTemplate>,
    index: usize,
}

struct TypeRegistry {
    key: v8::Global<v8::Private>,
    proxy_key: v8::Global<v8::Private>,
    type_fields: Vec<Option<TypeField>>,
    types: RegisteredTypes,
}

// Static IDs index an immutable, process-wide prefix. Only additional types
// and unresolved parents occupy the per-isolate vectors and hash table.
#[derive(Clone, Default)]
struct RegisteredTypes {
    catalog: Option<&'static StaticInterfaceCatalog>,
    entries: Vec<TypeEntry>,
    names: HashMap<&'static str, usize>,
}

impl RegisteredTypes {
    fn install(&mut self, catalog: &'static StaticInterfaceCatalog) -> bool {
        if let Some(current) = self.catalog {
            return std::ptr::eq(current, catalog);
        }
        // A standalone embedder can attach types before installing a catalog.
        // Leave those objects' numbers intact and use dynamic registration.
        if !self.entries.is_empty() {
            return false;
        }
        self.catalog = Some(catalog);
        true
    }

    fn static_len(&self) -> usize {
        self.catalog.map_or(0, |catalog| catalog.entries.len())
    }

    fn len(&self) -> usize {
        self.static_len() + self.entries.len()
    }

    fn entry(&self, id: usize) -> Option<TypeEntry> {
        if let Some(entry) = self.catalog.and_then(|catalog| catalog.entries.get(id)) {
            return Some(TypeEntry {
                name: entry.name,
                parent: entry.parent,
                declared: true,
            });
        }
        self.entries.get(id - self.static_len()).copied()
    }

    fn lookup(&self, name: &str) -> Option<usize> {
        self.catalog
            .and_then(|catalog| (catalog.lookup)(name))
            .or_else(|| self.names.get(name).copied())
    }

    fn intern(&mut self, name: &'static str) -> usize {
        if let Some(id) = self.lookup(name) {
            return id;
        }
        let id = self.len();
        self.entries.push(TypeEntry {
            name,
            parent: None,
            declared: false,
        });
        self.names.insert(name, id);
        id
    }

    fn interface_id(&mut self, descriptor: WebApiInterfaceDescriptor) -> usize {
        self.catalog
            .and_then(|catalog| descriptor.index_in(catalog))
            .unwrap_or_else(|| self.intern(descriptor.name()))
    }

    fn implements_descriptor(&self, id: usize, expected: WebApiInterfaceDescriptor) -> bool {
        if let Some(catalog) = self.catalog
            && let Some(base) = expected.index_in(catalog)
        {
            return self.implements_index(id, base);
        }
        self.implements(id, expected.name())
    }

    fn implements_index(&self, mut id: usize, base: usize) -> bool {
        // Dynamic subclasses can enter the static tree through any parent.
        // A static type can never inherit a dynamically declared interface.
        let prefix = self.static_len();
        while id >= prefix {
            if id == base {
                return true;
            }
            let Some(parent) = self.entries.get(id - prefix).and_then(|entry| entry.parent) else {
                return false;
            };
            id = parent;
        }
        self.catalog
            .is_some_and(|catalog| catalog.implements(id, base))
    }

    fn implements(&self, id: usize, expected: &str) -> bool {
        self.lookup(expected)
            .is_some_and(|base| self.implements_index(id, base))
    }

    fn register(
        &mut self,
        name: &'static str,
        parent: Option<&'static str>,
    ) -> Result<(), BindError> {
        if name == "Object" || parent == Some("Object") {
            return Err(BindError::new("Object is not a Web IDL interface"));
        }
        let id = self.intern(name);
        let parent = parent.map(|name| self.intern(name));
        let existing = self.entry(id).unwrap();
        if existing.declared {
            if existing.parent != parent {
                return Err(BindError::new(format!("conflicting parents for `{name}`")));
            }
            return Ok(());
        }
        let local = id - self.static_len();
        self.entries[local] = TypeEntry {
            name,
            parent,
            declared: true,
        };
        Ok(())
    }
}

pub(crate) fn install_catalog<C>(
    scope: &mut v8::PinScope<'_, '_, C>,
    catalog: &'static StaticInterfaceCatalog,
) -> bool {
    if let Some(registry) = scope.get_slot::<Rc<RefCell<TypeRegistry>>>() {
        return registry.borrow_mut().types.install(catalog);
    }
    v8::scope!(let scope, scope.as_mut());
    registry(scope).borrow_mut().types.install(catalog)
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
        type_fields: Vec::new(),
        types: RegisteredTypes::default(),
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
    let types = &registry.types;
    let Some(mut entry) = types.lookup(name).and_then(|id| types.entry(id)) else {
        return false;
    };
    while entry.declared {
        let Some(parent) = entry.parent else {
            return parents.next().is_none();
        };
        entry = types.entry(parent).unwrap();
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
    let types = &registry.types;
    let mut changes = interfaces.into_iter().filter(|(name, parent)| {
        !types
            .lookup(name)
            .and_then(|id| types.entry(id))
            .is_some_and(|entry| {
                entry.declared && entry.parent.map(|id| types.entry(id).unwrap().name) == *parent
            })
    });
    let Some(first) = changes.next() else {
        return Ok(());
    };

    // Publish atomically. Generated edges were validated at compile time,
    // so only new dynamic edges need cycle checks.
    let mut next = types.clone();
    for (name, parent) in std::iter::once(first).chain(changes) {
        next.register(name, parent)?;
    }
    let prefix = next.static_len();
    for entry in &next.entries {
        let mut parent = entry.parent;
        for depth in 0..=next.entries.len() {
            let Some(id) = parent.filter(|&id| id >= prefix) else {
                break;
            };
            if depth == next.entries.len() {
                return Err(BindError::new(format!(
                    "interface inheritance cycle at `{}`",
                    entry.name
                )));
            }
            parent = next.entries[id - prefix].parent;
        }
    }
    registry.types = next;
    Ok(())
}

/// Reserve field zero for identity on two-field instances of one native
/// template family. The root may be registered before its fields are set.
pub fn register_web_api_type_field(
    scope: &mut v8::PinScope<'_, '_, ()>,
    root: v8::Local<'_, v8::FunctionTemplate>,
) -> Result<(), BindError> {
    register_type_field(scope, root, 2, 0)
}

/// Reserve a type ID field on a fully configured native template. Each
/// instance size selects at most one candidate family per isolate.
pub fn register_web_api_type_field_at(
    scope: &mut v8::PinScope<'_, '_, ()>,
    root: v8::Local<'_, v8::FunctionTemplate>,
    index: usize,
) -> Result<(), BindError> {
    let count = root.instance_template(scope).internal_field_count();
    if index >= count {
        return Err(BindError::new(
            "Web API identity field is outside the template",
        ));
    }
    register_type_field(scope, root, count, index)
}

fn register_type_field(
    scope: &mut v8::PinScope<'_, '_, ()>,
    root: v8::Local<'_, v8::FunctionTemplate>,
    count: usize,
    index: usize,
) -> Result<(), BindError> {
    let registry = registry(scope);
    let mut registry = registry.borrow_mut();
    let fields = &mut registry.type_fields;
    if fields.len() <= count {
        fields.resize_with(count + 1, || None);
    }
    if fields[count].is_some() {
        return Err(BindError::new(
            "Web API identity field template is already registered",
        ));
    }
    fields[count] = Some(TypeField {
        root: v8::Global::new(scope, root),
        index,
    });
    Ok(())
}

fn type_field(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    registry: &RefCell<TypeRegistry>,
) -> Option<usize> {
    // Field counts and contents are shared with unrelated wrappers. Only
    // V8's native template ancestry can opt an object into this layout.
    let count = object.internal_field_count();
    if count == 0 {
        return None;
    }
    let registry = registry.borrow();
    let field = registry.type_fields.get(count)?.as_ref()?;
    v8::Local::new(scope, &field.root)
        .has_instance(object.into())
        .then_some(field.index)
}

// Callers have already unwrapped a registered proxy or rejected proxies.
fn target_type_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    registry: &Rc<RefCell<TypeRegistry>>,
) -> Option<usize> {
    let value = if let Some(field) = type_field(scope, target, registry) {
        v8::Local::<v8::Uint32>::try_from(target.get_internal_field(scope, field)?).ok()?
    } else {
        let key = v8::Local::new(scope, &registry.borrow().key);
        v8::Local::<v8::Uint32>::try_from(target.get_private(scope, key)?).ok()?
    };
    let id = value.value() as usize;
    (id < registry.borrow().types.len()).then_some(id)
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
                let id = registry.borrow_mut().types.interface_id(self.interface);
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
    initialize_descriptor(
        scope,
        object,
        WebApiInterfaceDescriptor::new(interface, None),
    )
}

pub(crate) fn initialize_descriptor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    descriptor: WebApiInterfaceDescriptor,
) -> Result<(), BindError> {
    let interface = descriptor.name();
    if interface == "Object" {
        return Err(BindError::new(
            "platform identity requires a native interface instance",
        ));
    }
    let registry = registry(scope);
    let object = native_identity_target(scope, object, &registry)
        .ok_or_else(|| BindError::new("author proxies cannot carry platform identity"))?;
    let id = registry.borrow_mut().types.interface_id(descriptor);
    if let Some(existing) = target_type_id(scope, object, &registry) {
        let registry = registry.borrow();
        if registry.types.implements_index(existing, id) {
            return Ok(());
        }
        if !registry.types.implements_index(id, existing) {
            let existing_name = registry.types.entry(existing).unwrap().name;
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
    let value = v8::Integer::new_from_unsigned(scope, id);
    let installed = if let Some(field) = type_field(scope, object, registry) {
        object.set_internal_field(field, value.into())
    } else {
        let key = v8::Local::new(scope, &registry.borrow().key);
        object.set_private(scope, key, value.into()) == Some(true)
    };
    if !installed {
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
