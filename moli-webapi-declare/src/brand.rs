use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use crate::{BindError, StaticInterfaceCatalog, WebApiInterfaceDescriptor, v8};

#[cfg(test)]
mod signature_tests;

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
    #[inline]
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
        #[cfg(test)]
        signature_tests::RESOLVED.update(|n| n + 1);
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
        if let Ok(proxy) = v8::Local::<v8::Proxy>::try_from(object) {
            let registry = registry.clone();
            let target = native_proxy_target(scope, proxy, &registry)?;
            return Self::checked(scope, target, &registry.borrow(), accepts);
        }
        Self::checked(scope, object, &registry.borrow(), accepts)
    }

    #[inline]
    fn checked(
        scope: &v8::PinScope<'s, '_>,
        target: v8::Local<'s, v8::Object>,
        registry: &TypeRegistry,
        accepts: impl FnOnce(&RegisteredTypes, usize) -> bool,
    ) -> Option<Self> {
        let id = registry.field_id(scope, target)?;
        let types = &registry.types;
        if !accepts(types, id) {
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

// Only our native templates reserve the first field. An unrelated V8
// embedder can store the same number in a field of its own.
const TYPE_ID: usize = 0;

#[inline]
fn read_id<'s>(scope: &v8::PinScope<'s, '_>, object: v8::Local<'s, v8::Object>) -> Option<usize> {
    // The Data -> Uint32 cast also calls IsNumber. Once we have a Value,
    // IsUint32 alone checks the exact type without coercing the field.
    let field = object.get_internal_field(scope, TYPE_ID)?;
    let value = v8::Local::<v8::Value>::try_from(field).ok()?;
    Some(v8::Local::<v8::Uint32>::try_from(value).ok()?.value() as usize)
}

pub(super) fn signature_owner<'s>(
    scope: &v8::PinScope<'s, '_, ()>,
    interface: WebApiInterfaceDescriptor,
) -> Option<v8::Local<'s, v8::FunctionTemplate>> {
    let registry = scope.get_slot::<Rc<RefCell<TypeRegistry>>>()?.borrow();
    let catalog = registry.signature_catalog()?;
    let id = interface.index_in(catalog)?;
    let [registered] = registry.constructors.get(id)?.exact.as_slice() else {
        return None;
    };
    // A dynamic descendant may lack native template inheritance. New
    // installations use full checks once such a descendant is registered.
    let end = catalog.entries[id].end;
    if registry
        .types
        .entries
        .iter()
        .any(|ty| ty.parent.is_some_and(|p| (id..end).contains(&p)))
    {
        return None;
    }
    Some(v8::Local::new(scope, registered))
}

/// Permit audited declarations to use signatures in this isolate. Enable
/// only after catalog installation, when all realms share templates with
/// Web IDL inheritance and every valid receiver of a selected member comes
/// from that hierarchy. Generic shells and native proxies do not qualify.
pub fn enable_web_api_signatures<C>(scope: &mut v8::PinScope<'_, '_, C>) {
    if let Some(registry) = scope.get_slot::<Rc<RefCell<TypeRegistry>>>() {
        registry.borrow_mut().signatures = true;
    }
}

// Never infer ownership from a JS constructor or an interface name. Private
// templates can install the same declaration on a different prototype.
pub fn prototype_signature<'s>(
    scope: &v8::PinScope<'s, '_, ()>,
    interface: WebApiInterfaceDescriptor,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) -> Option<v8::Local<'s, v8::Signature>> {
    let owner = signature_owner(scope, interface)?;
    (owner.prototype_template(scope) == prototype).then(|| v8::Signature::new(scope, owner))
}

/// True only for a constructor linked to a private parent by
/// [`register_shared_receiver`]. The parent must stay out of the JS prototype chain.
pub fn has_shared_receiver_parent(
    scope: &v8::PinScope<'_, '_>,
    owner: v8::Local<'_, v8::FunctionTemplate>,
) -> bool {
    let Some(registry) = scope.get_slot::<Rc<RefCell<TypeRegistry>>>() else {
        return false;
    };
    let registry = registry.borrow();
    registry.shared_parents.keys().any(|&[id, _]| {
        registry
            .signature_base(id)
            .is_some_and(|registered| *registered == owner)
    })
}

/// Link two otherwise unrelated root templates to a private V8 parent for
/// shared methods. Call once per constructor before installing its members.
/// The embedder must omit this parent from the public prototype chain.
pub fn register_shared_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    owner: v8::Local<'s, v8::FunctionTemplate>,
    interfaces: [WebApiInterfaceDescriptor; 2],
) {
    let Some([id, other]) = shared_ids(scope, interfaces, owner.prototype_template(scope)) else {
        return;
    };
    let registry = registry(scope);
    let mut registry = registry.borrow_mut();
    let parents = &mut registry.shared_parents;
    if parents.contains_key(&[id, other]) {
        return;
    }
    let parent = match parents.get(&[other, id]) {
        Some(root) => v8::Local::new(scope, root),
        None => v8::FunctionTemplate::new(scope, crate::illegal_constructor_callback),
    };
    owner.inherit(parent);
    parents.insert([id, other], v8::Global::new(scope, parent));
}

// Key by the installing interface first, so only a template that actually
// inherited the private parent can select its signed adapter.
fn shared_ids<'s>(
    scope: &v8::PinScope<'s, '_, ()>,
    [a, b]: [WebApiInterfaceDescriptor; 2],
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) -> Option<[usize; 2]> {
    let registry = scope.get_slot::<Rc<RefCell<TypeRegistry>>>()?.borrow();
    let catalog = registry.signature_catalog()?;
    let first = a.index_in(catalog)?;
    let second = b.index_in(catalog)?;
    if first == second
        || [first, second].iter().any(|&id| {
            let entry = &catalog.entries[id];
            entry.parent.is_some() || entry.end != id + 1
        })
    {
        return None;
    }
    // Keep the two templates linked even when a dynamic extension now
    // prevents new signatures. The other prototype may already have one.
    let matches = |id: usize| {
        registry.constructors.get(id).is_some_and(|set| {
            matches!(set.exact.as_slice(), [owner] if v8::Local::new(scope, owner).prototype_template(scope) == prototype)
        })
    };
    if matches(first) {
        Some([first, second])
    } else {
        matches(second).then_some([second, first])
    }
}

pub fn shared_prototype_signature<'s>(
    scope: &v8::PinScope<'s, '_, ()>,
    interfaces: [WebApiInterfaceDescriptor; 2],
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) -> Option<v8::Local<'s, v8::Signature>> {
    let ids = shared_ids(scope, interfaces, prototype)?;
    let registry = scope.get_slot::<Rc<RefCell<TypeRegistry>>>()?.borrow();
    let root = registry.shared_parents.get(&ids)?;
    if registry
        .types
        .entries
        .iter()
        .any(|ty| ty.parent.is_some_and(|p| ids.contains(&p)))
        || registry
            .constructors
            .get(ids[1])
            .is_some_and(|set| set.exact.len() > 1)
    {
        return None;
    }
    Some(v8::Signature::new(scope, v8::Local::new(scope, root)))
}

/// A shared signature proves membership in the pair. Check the committed
/// concrete identity as well, including during partial initialization.
#[inline(always)]
pub fn signed_shared_instance<'s>(
    scope: &v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    [a, b]: [WebApiInterfaceDescriptor; 2],
) -> Option<WebApiInstance<'s>> {
    let (catalog, first) = a.static_identity()?;
    let second = b.index_in(catalog)?;
    let id = read_id(scope, target)?;
    let ty = if id == first || id == second {
        let registry = scope.get_slot::<Rc<RefCell<TypeRegistry>>>()?.borrow();
        let owner = registry.signature_base(id)?;
        if !v8::Local::new(scope, owner).has_instance(target.into()) {
            return None;
        }
        InstanceType::Catalog(catalog)
    } else {
        InstanceType::Dynamic(signed_extension_type(scope, target, id, &[first, second])?)
    };
    Some(WebApiInstance { target, ty, id })
}

// Only valid in the paired signed adapter. V8 already checked the template,
// but the factory may not yet have committed the object's identity.
// Keep the expected ID constant and let target-only getters drop the metadata.
#[inline(always)]
pub fn signed_instance<'s>(
    scope: &v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    interface: WebApiInterfaceDescriptor,
) -> Option<WebApiInstance<'s>> {
    #[cfg(test)]
    signature_tests::SIGNED.update(|n| n + 1);
    let (catalog, expected) = interface.static_identity()?;
    let id = read_id(scope, target)?;
    let ty = if id == expected {
        InstanceType::Catalog(catalog)
    } else if catalog.implements(id, expected) {
        if !owns_signed_subtype(scope, target, expected, id) {
            return None;
        }
        InstanceType::Catalog(catalog)
    } else {
        InstanceType::Dynamic(signed_extension_type(scope, target, id, &[expected])?)
    };
    Some(WebApiInstance { target, ty, id })
}

// Dynamic descendants may be registered after the signature is installed.
// Resolve only the missing type. The adapter already has the target and ID,
// and can construct its instance once on every path. A shared signature only
// proves the private parent, so verify the public branch too.
#[cold]
fn signed_extension_type<'s>(
    scope: &v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    id: usize,
    bases: &[usize],
) -> Option<WebApiType> {
    let registry = scope.get_slot::<Rc<RefCell<TypeRegistry>>>()?.borrow();
    let name = registry.types.entry(id)?.name;
    let valid_base = bases.iter().any(|&base| {
        registry.types.implements_index(id, base)
            && registry
                .signature_base(base)
                .is_some_and(|owner| v8::Local::new(scope, owner).has_instance(target.into()))
    });
    (valid_base && registry.owns_field(scope, target, id)).then_some(WebApiType { name })
}

// Keep the registry lookup out of exact-type callbacks. V8 already proved
// ownership by the base template. As in owns_field's base-factory case, the
// only remaining ambiguity is a different registered descendant. Consult the
// live index because constructors can be registered after the callback.
#[inline(never)]
fn owns_signed_subtype(
    scope: &v8::PinScope<'_, '_>,
    target: v8::Local<'_, v8::Object>,
    base: usize,
    id: usize,
) -> bool {
    let Some(registry) = scope.get_slot::<Rc<RefCell<TypeRegistry>>>() else {
        return false;
    };
    let registry = registry.borrow();
    registry
        .constructors
        .get(base)
        .is_some_and(|set| set.descendants == [id])
        || registry.owns_field(scope, target, id)
}

struct TypeRegistry {
    signatures: bool,
    shared_parents: HashMap<[usize; 2], v8::Global<v8::FunctionTemplate>>,
    proxy_key: v8::Global<v8::Private>,
    types: RegisteredTypes,
    families: Vec<(usize, v8::Global<v8::FunctionTemplate>)>,
    shells: OnceCell<v8::Global<v8::FunctionTemplate>>,
    constructors: Vec<ConstructorTemplates>,
}

#[derive(Default)]
struct ConstructorTemplates {
    exact: Vec<v8::Global<v8::FunctionTemplate>>,
    // Index a derived constructor from its bases without retaining another
    // persistent V8 handle for every edge in the inheritance chain.
    descendants: Vec<usize>,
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

    #[inline]
    fn implements_descriptor(&self, id: usize, expected: WebApiInterfaceDescriptor) -> bool {
        if let Some(catalog) = self.catalog
            && let Some(base) = expected.index_in(catalog)
        {
            return id == base || self.implements_index(id, base);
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
    let proxy_key = v8::Private::new(scope, None);
    let registry = Rc::new(RefCell::new(TypeRegistry {
        signatures: false,
        shared_parents: HashMap::new(),
        proxy_key: v8::Global::new(scope, proxy_key),
        families: Vec::new(),
        shells: OnceCell::new(),
        constructors: Vec::new(),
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

/// A native family reserves field zero. Its width is used only to exclude
/// descendants that replace the instance layout with a different payload.
pub fn register_web_api_type_field(
    scope: &mut v8::PinScope<'_, '_, ()>,
    root: v8::Local<'_, v8::FunctionTemplate>,
) -> Result<(), BindError> {
    let instance = root.instance_template(scope);
    let count = instance.internal_field_count();
    if count == 0 {
        return Err(BindError::new("Web API template has no type field"));
    }
    let registry = registry(scope);
    let mut registry = registry.borrow_mut();
    if registry
        .families
        .iter()
        .any(|(_, previous)| *previous == root)
    {
        return Err(BindError::new(
            "Web API identity template is already registered",
        ));
    }
    registry
        .families
        .push((count, v8::Global::new(scope, root)));
    Ok(())
}

/// Reserve field zero before publishing a Web IDL constructor. The existing
/// interface ID indexes its template, so a read never scans all interfaces.
pub fn register_web_api_constructor(
    scope: &mut v8::PinScope<'_, '_, ()>,
    interface: WebApiInterfaceDescriptor,
    template: v8::Local<'_, v8::FunctionTemplate>,
) -> Result<(), BindError> {
    let instance = template.instance_template(scope);
    if instance.internal_field_count() == 0 {
        assert!(instance.set_internal_field_count(1));
    }
    interface.register(scope)?;
    let registry = registry(scope);
    let mut registry = registry.borrow_mut();
    let id = registry.types.interface_id(interface);
    let size = registry.types.len();
    registry
        .constructors
        .resize_with(size, ConstructorTemplates::default);
    let exact = &mut registry.constructors[id].exact;
    if exact.iter().any(|registered| *registered == template) {
        return Ok(());
    }
    exact.push(v8::Global::new(scope, template));
    // Multiple realms can install different templates for the same interface.
    // Each base needs the interface in its index only once.
    if exact.len() == 1 {
        let catalog = registry.types.catalog;
        let mut current = registry.types.entry(id).and_then(|entry| entry.parent);
        while let Some(base) = current {
            let descendants = &mut registry.constructors[base].descendants;
            if descendants.is_empty()
                && let Some(entry) = catalog.and_then(|catalog| catalog.entries.get(base))
            {
                // The first element can grow the Node and EventTarget lists
                // past 4 and 8 IDs. Avoid those reallocations, but don't reserve
                // the entire DOM subtree in isolates that use only a few types.
                let count = entry.end.saturating_sub(base + 1);
                descendants.reserve_exact(count.min(16));
            }
            descendants.push(id);
            current = registry.types.entry(base).and_then(|entry| entry.parent);
        }
    }
    Ok(())
}

fn holder_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    let registry = registry(scope);
    let root = {
        let registry = registry.borrow();
        let root = registry.shells.get_or_init(|| {
            let root = v8::FunctionTemplate::new(scope, crate::illegal_constructor_callback);
            v8::Global::new(scope, root)
        });
        v8::Local::new(scope, root)
    };
    let constructor = v8::FunctionTemplate::new(scope, crate::illegal_constructor_callback);
    constructor.inherit(root);
    constructor
}

/// Build a private Web IDL holder. V8's native inheritance is independent of
/// the JavaScript prototype subsequently installed by the binding.
pub fn web_api_object_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    fields: usize,
) -> v8::Local<'s, v8::ObjectTemplate> {
    let instance = holder_constructor(scope).instance_template(scope);
    assert!(fields > 0 && instance.set_internal_field_count(fields));
    instance
}

/// Allocate a platform object preserving this realm's ordinary Object prototype.
pub fn web_api_object<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    struct Shell(v8::Global<v8::ObjectTemplate>);
    let context = scope.get_current_context();
    let template = if let Some(shell) = context.get_slot::<Shell>() {
        v8::Local::new(scope, &shell.0)
    } else {
        let constructor = holder_constructor(scope);
        let template = plain_template(scope, constructor);
        context.set_slot(Rc::new(Shell(v8::Global::new(scope, template))));
        template
    };
    template.new_instance(scope).expect("Web API instance")
}

fn plain_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    constructor: v8::Local<'s, v8::FunctionTemplate>,
) -> v8::Local<'s, v8::ObjectTemplate> {
    // Set the hidden constructor's prototype once, before the first
    // allocation. Keep the realm's intrinsic even if JS replaces Object.
    let template = constructor.instance_template(scope);
    assert!(template.set_internal_field_count(1));
    let function = constructor
        .get_function(scope)
        .expect("Web API constructor");
    let prototype = v8::Object::new(scope)
        .get_prototype(scope)
        .expect("Object prototype");
    let key = v8::String::new(scope, "prototype").unwrap();
    assert_eq!(function.set(scope, key.into(), prototype), Some(true));
    template
}

type PrepareTemplate = fn(&mut v8::PinScope<'_, '_>) -> Result<(), BindError>;

struct PlainReceiver {
    interface: WebApiInterfaceDescriptor,
    prepare: Option<PrepareTemplate>,
    template: OnceCell<v8::Global<v8::ObjectTemplate>>,
}

#[derive(Default)]
struct PlainReceivers(RefCell<Vec<PlainReceiver>>);

/// Fallback objects keep Object.prototype and their own fields. Build a
/// hidden subclass on first use so borrowed base methods accept them without
/// forcing lazy interfaces during bootstrap. Register bases before subclasses.
pub fn register_plain_receiver(
    scope: &mut v8::PinScope<'_, '_>,
    interface: WebApiInterfaceDescriptor,
    prepare: Option<PrepareTemplate>,
) {
    let context = scope.get_current_context();
    let receivers = context.get_slot::<PlainReceivers>().unwrap_or_else(|| {
        let receivers = Rc::new(PlainReceivers::default());
        context.set_slot(receivers.clone());
        receivers
    });
    receivers.0.borrow_mut().push(PlainReceiver {
        interface,
        prepare,
        template: OnceCell::new(),
    });
}

pub fn plain_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    interface: WebApiInterfaceDescriptor,
) -> Result<v8::Local<'s, v8::Object>, BindError> {
    let Some(receivers) = scope.get_current_context().get_slot::<PlainReceivers>() else {
        return Ok(web_api_object(scope));
    };
    let registry = registry(scope);
    let Some(catalog) = registry.borrow().signature_catalog() else {
        return Ok(web_api_object(scope));
    };
    let id = if let Some(id) = interface.index_in(catalog) {
        id
    } else {
        interface.register(scope)?;
        registry.borrow_mut().types.interface_id(interface)
    };
    for receiver in receivers.0.borrow().iter().rev() {
        let Some(base) = receiver.interface.index_in(catalog) else {
            continue;
        };
        if !registry.borrow().types.implements_index(id, base) {
            continue;
        }
        let template = if let Some(template) = receiver.template.get() {
            v8::Local::new(scope, template)
        } else {
            if let Some(prepare) = receiver.prepare {
                prepare(scope)?;
            }
            let Some(parent) = registry
                .borrow()
                .signature_base(base)
                .map(|owner| v8::Local::new(scope, owner))
            else {
                continue;
            };
            let constructor = v8::FunctionTemplate::new(scope, crate::illegal_constructor_callback);
            constructor.inherit(parent);
            let template = plain_template(scope, constructor);
            receiver
                .template
                .get_or_init(|| v8::Global::new(scope, template));
            template
        };
        return template
            .new_instance(scope)
            .ok_or_else(|| BindError::new("failed to allocate Web API instance"));
    }
    Ok(web_api_object(scope))
}

/// Use the caller's prototype directly for private state and custom wrappers.
pub fn web_api_object_with_prototype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    prototype: v8::Local<'s, v8::Value>,
) -> v8::Local<'s, v8::Object> {
    let object = web_api_object(scope);
    assert_eq!(object.set_prototype(scope, prototype), Some(true));
    object
}

impl TypeRegistry {
    fn signature_catalog(&self) -> Option<&'static StaticInterfaceCatalog> {
        self.types.catalog.filter(|_| self.signatures)
    }

    // New descendants or constructors can prevent further signatures, but
    // already installed callbacks keep their original owner. Only the first
    // template could have been the unique owner at installation.
    fn signature_base(&self, id: usize) -> Option<&v8::Global<v8::FunctionTemplate>> {
        self.constructors.get(id)?.exact.first()
    }

    fn owns_field(
        &self,
        scope: &v8::PinScope<'_, '_>,
        object: v8::Local<'_, v8::Object>,
        id: usize,
    ) -> bool {
        #[cfg(test)]
        signature_tests::OWNERSHIP_CHECKS.update(|n| n + 1);
        let matches = |root: &v8::Global<v8::FunctionTemplate>| {
            v8::Local::new(scope, root).has_instance(object.into())
        };
        let exact = |index: usize| {
            self.constructors
                .get(index)
                .is_some_and(|set| set.exact.iter().any(matches))
        };
        if exact(id) || self.shells.get().is_some_and(matches) {
            return true;
        }
        if self
            .families
            .iter()
            .any(|(width, root)| *width == object.internal_field_count() && matches(root))
        {
            return true;
        }

        // A derived constructor may initialize its base first, even when
        // the JS prototype chain has no corresponding V8 template chain.
        if self
            .constructors
            .get(id)
            .is_some_and(|set| set.descendants.iter().copied().any(exact))
        {
            return true;
        }
        // A base factory may then refine a wrapper (e.g. CSSRule). Matching
        // a common base must not let a sibling's constructor claim the slot.
        let mut current = self.types.entry(id).and_then(|entry| entry.parent);
        while let Some(base) = current {
            if exact(base) {
                return !self.constructors[base]
                    .descendants
                    .iter()
                    .any(|&child| !self.types.implements_index(id, child) && exact(child));
            }
            current = self.types.entry(base).and_then(|entry| entry.parent);
        }
        false
    }

    #[inline]
    fn field_id<'s>(
        &self,
        scope: &v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
    ) -> Option<usize> {
        // The number alone never confers identity. Verify the native template
        // before using it as a type, even if the JS prototype was replaced.
        let id = read_id(scope, object)?;
        (id < self.types.len() && self.owns_field(scope, object, id)).then_some(id)
    }
}

fn missing_field(interface: &str) -> BindError {
    BindError::new(format!(
        "`{interface}` requires a native Web API template with a reserved type field"
    ))
}

fn write_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    id: u32,
    interface: &str,
) -> Result<(), BindError> {
    let value = v8::Integer::new_from_unsigned(scope, id);
    if !object.set_internal_field(TYPE_ID, value.into()) {
        return Err(missing_field(interface));
    }
    Ok(())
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
    brand: OnceCell<u32>,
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
        let object = template
            .new_instance(scope)
            .ok_or_else(|| BindError::new(format!("failed to allocate `{name}`")))?;
        // Only an allocation from this exact ObjectTemplate shares the proof.
        // Existing receivers, including proxies, always validate their target.
        let id = match self.brand.get() {
            Some(id) => *id,
            None => {
                self.interface.register(scope)?;
                let registry = registry(scope);
                let id = registry.borrow_mut().types.interface_id(self.interface);
                if !registry.borrow().owns_field(scope, object, id) {
                    return Err(missing_field(name));
                }
                let id = u32::try_from(id).map_err(|_| BindError::new("too many Web API types"))?;
                *self.brand.get_or_init(|| id)
            }
        };
        write_id(scope, object, id, name)?;
        Ok(object)
    }
}

/// Attaches identity to an initialized native instance. Generated declarations
/// call this automatically. Native factories must use a registered template or
/// [`web_api_object`]. A plain JS object cannot acquire an internal field later.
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
    let mut registry = registry.borrow_mut();
    let id = registry.types.interface_id(descriptor);
    if let Some(existing) = registry.field_id(scope, object) {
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
    if !registry.owns_field(scope, object, id) {
        return Err(missing_field(interface));
    }
    let id = u32::try_from(id).map_err(|_| BindError::new("too many Web API types"))?;
    write_id(scope, object, id, interface)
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
    if target.is_proxy() || WebApiInstance::from_object(scope, target).is_none() {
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
