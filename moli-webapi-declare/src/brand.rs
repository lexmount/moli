use std::{
    cell::{Cell, OnceCell, RefCell},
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

    #[inline]
    fn resolve_matching(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        accepts: impl FnOnce(&RegisteredTypes, usize) -> bool,
    ) -> Option<Self> {
        let registry = scope.get_slot::<Rc<RefCell<TypeRegistry>>>()?;
        // The native template check and the field read cannot invoke script.
        // On this path one borrow covers classification, bounds and ancestry.
        let proxy = v8::Local::<v8::Proxy>::try_from(object).ok();
        if proxy.is_none() {
            let registry = registry.borrow();
            if let Some(slot) = registry.type_field(scope, object) {
                let id = field_type_id(scope, object, slot)?;
                return Self::checked(object, id, &registry.types, accepts);
            }
        }

        // Keep an owned registry across private property access. In particular
        // no reference into the isolate slot table may span embedder callbacks.
        let registry = registry.clone();
        let (target, id) = resolve_private_or_proxy(scope, object, proxy, &registry)?;
        Self::checked(target, id, &registry.borrow().types, accepts)
    }

    #[inline]
    fn checked(
        target: v8::Local<'s, v8::Object>,
        id: usize,
        types: &RegisteredTypes,
        accepts: impl FnOnce(&RegisteredTypes, usize) -> bool,
    ) -> Option<Self> {
        if id >= types.len() || !accepts(types, id) {
            return None;
        }
        let ty = match types.catalog {
            Some(catalog) if id < catalog.entries.len() => InstanceType::Catalog(catalog),
            _ => InstanceType::Dynamic(WebApiType {
                name: types.entry(id)?.name,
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

struct FieldLayout {
    count: usize,
    slot: usize,
    root: v8::Global<v8::FunctionTemplate>,
    // Preserve the first root as the direct path for ordinary DOM Nodes.
    additional_roots: Vec<v8::Global<v8::FunctionTemplate>>,
}

struct TypeRegistry {
    key: v8::Global<v8::Private>,
    proxy_key: v8::Global<v8::Private>,
    // A field count selects a candidate layout. Only the registered V8
    // template ancestry authorizes access to the indicated type slot.
    layouts: Vec<FieldLayout>,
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
        layouts: Vec::new(),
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
/// template family. Other embedders use the same field count for unrelated
/// data, so only V8's native template ancestry can opt an object in.
pub fn register_web_api_type_field(
    scope: &mut v8::PinScope<'_, '_, ()>,
    root: v8::Local<'_, v8::FunctionTemplate>,
) -> Result<(), BindError> {
    register_web_api_type_layout(scope, root, 2, 0)
}

/// Native families can share a layout when they reserve the same field.
/// Adding a root never changes the slot of a published template. An object
/// of the same size outside every registered family still uses a private key.
pub fn register_web_api_type_layout(
    scope: &mut v8::PinScope<'_, '_, ()>,
    root: v8::Local<'_, v8::FunctionTemplate>,
    count: usize,
    slot: usize,
) -> Result<(), BindError> {
    if slot >= count {
        return Err(BindError::new(
            "Web API identity field is outside the template layout",
        ));
    }
    let registry = registry(scope);
    let mut registry = registry.borrow_mut();
    if let Some(layout) = registry
        .layouts
        .iter_mut()
        .find(|layout| layout.count == count)
    {
        if slot != layout.slot {
            return Err(BindError::new("conflicting Web API identity field layout"));
        }
        if layout.root == root || layout.additional_roots.iter().any(|prior| *prior == root) {
            return Err(BindError::new(
                "Web API identity field template is already registered",
            ));
        }
        layout.additional_roots.push(v8::Global::new(scope, root));
        return Ok(());
    }
    registry.layouts.push(FieldLayout {
        count,
        slot,
        root: v8::Global::new(scope, root),
        additional_roots: Vec::new(),
    });
    Ok(())
}

impl TypeRegistry {
    #[inline]
    fn type_field(
        &self,
        scope: &v8::PinScope<'_, '_>,
        object: v8::Local<'_, v8::Object>,
    ) -> Option<usize> {
        let count = object.internal_field_count();
        let layout = self.layouts.iter().find(|layout| layout.count == count)?;
        if v8::Local::new(scope, &layout.root).has_instance(object.into()) {
            return Some(layout.slot);
        }
        layout
            .additional_roots
            .iter()
            .any(|root| v8::Local::new(scope, root).has_instance(object.into()))
            .then_some(layout.slot)
    }
}

#[inline]
fn field_type_id<'s>(
    scope: &v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    slot: usize,
) -> Option<usize> {
    let value = v8::Local::<v8::Uint32>::try_from(target.get_internal_field(scope, slot)?).ok()?;
    Some(value.value() as usize)
}

// Direct receivers reaching this function already failed the template check.
// A registered proxy's target still needs the full check.
#[inline(never)]
fn resolve_private_or_proxy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    proxy: Option<v8::Local<'s, v8::Proxy>>,
    registry: &RefCell<TypeRegistry>,
) -> Option<(v8::Local<'s, v8::Object>, usize)> {
    let (target, slot) = if let Some(proxy) = proxy {
        let target = native_proxy_target(scope, proxy, registry)?;
        (target, TypeSlot::of(scope, target, registry))
    } else {
        let key = v8::Local::new(scope, &registry.borrow().key);
        (object, TypeSlot::Private(key))
    };
    Some((target, slot.read(scope, target)?))
}

#[derive(Clone, Copy)]
enum TypeSlot<'s> {
    Field(usize),
    Private(v8::Local<'s, v8::Private>),
}

impl<'s> TypeSlot<'s> {
    // Callers have already unwrapped a registered proxy or rejected proxies.
    fn of(
        scope: &v8::PinScope<'s, '_>,
        target: v8::Local<'s, v8::Object>,
        registry: &RefCell<TypeRegistry>,
    ) -> Self {
        let registry = registry.borrow();
        if let Some(slot) = registry.type_field(scope, target) {
            Self::Field(slot)
        } else {
            Self::Private(v8::Local::new(scope, &registry.key))
        }
    }

    fn read(
        self,
        scope: &v8::PinScope<'s, '_>,
        target: v8::Local<'s, v8::Object>,
    ) -> Option<usize> {
        match self {
            Self::Field(slot) => field_type_id(scope, target, slot),
            Self::Private(key) => {
                let value =
                    v8::Local::<v8::Uint32>::try_from(target.get_private(scope, key)?).ok()?;
                Some(value.value() as usize)
            }
        }
    }

    fn registered_id(
        self,
        scope: &v8::PinScope<'s, '_>,
        target: v8::Local<'s, v8::Object>,
        registry: &RefCell<TypeRegistry>,
    ) -> Option<usize> {
        let id = self.read(scope, target)?;
        (id < registry.borrow().types.len()).then_some(id)
    }

    fn write(
        self,
        scope: &v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        id: u32,
        interface: &'static str,
    ) -> Result<(), BindError> {
        let value = v8::Integer::new_from_unsigned(scope, id);
        let installed = match self {
            Self::Field(slot) => object.set_internal_field(slot, value.into()),
            Self::Private(key) => object.set_private(scope, key, value.into()) == Some(true),
        };
        if !installed {
            return Err(BindError::new(format!(
                "failed to initialize `{interface}` identity"
            )));
        }
        Ok(())
    }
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
    verified_field: Cell<Option<usize>>,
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
            verified_field: Cell::new(None),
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
        // A published ObjectTemplate fixes the native family and field
        // layout of its own fresh allocations across realms. Only cache a
        // positive result: the root may be registered after the first use.
        // Never apply this proof to a receiver provided by a caller.
        let slot = if let Some(field) = self.verified_field.get() {
            TypeSlot::Field(field)
        } else {
            TypeSlot::of(scope, object, registry)
        };
        slot.write(scope, object, *id, name)?;
        if let TypeSlot::Field(field) = slot {
            self.verified_field.set(Some(field));
        }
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
    let object = if let Ok(proxy) = v8::Local::<v8::Proxy>::try_from(object) {
        native_proxy_target(scope, proxy, &registry)
            .ok_or_else(|| BindError::new("author proxies cannot carry platform identity"))?
    } else {
        object
    };
    let id = registry.borrow_mut().types.interface_id(descriptor);
    let slot = TypeSlot::of(scope, object, &registry);
    if let Some(existing) = slot.registered_id(scope, object, &registry) {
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
    // Private property access may run an embedder callback which registers
    // the native family. Never write through a stale choice of storage.
    let slot = if matches!(slot, TypeSlot::Private(_))
        && let Some(field) = registry.borrow().type_field(scope, object)
    {
        TypeSlot::Field(field)
    } else {
        slot
    };
    slot.write(scope, object, id, interface)
}

// A small number of native DOM wrappers use a JS Proxy to implement named
// properties. Only the factory can register one: the private handler value
// must be the very same proxy, so author proxies never inherit this permission.
fn native_proxy_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    proxy: v8::Local<'s, v8::Proxy>,
    registry: &RefCell<TypeRegistry>,
) -> Option<v8::Local<'s, v8::Object>> {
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
    if target.is_proxy()
        || TypeSlot::of(scope, target, &registry)
            .registered_id(scope, target, &registry)
            .is_none()
    {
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
