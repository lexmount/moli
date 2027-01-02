use std::{
    cell::{Cell, OnceCell, RefCell},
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

enum ReceiverFilter<'a> {
    Any,
    Named(&'a str),
    Interface(WebApiInterfaceDescriptor),
    OneOf(&'a [WebApiInterfaceDescriptor]),
}

impl<'s> WebApiInstance<'s> {
    /// Resolve a branded object for dispatch when the interface is not yet known.
    pub fn from_object(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
    ) -> Option<Self> {
        Self::resolve_matching(scope, object, ReceiverFilter::Any)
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
        Self::resolve_matching(scope, object, ReceiverFilter::OneOf(interfaces))
    }

    pub(crate) fn accepts_descriptor(
        scope: &v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        interface: WebApiInterfaceDescriptor,
    ) -> bool {
        #[cfg(test)]
        signature_tests::RESOLVED.update(|n| n + 1);
        let Some(registry) = scope.get_slot::<Rc<RefCell<TypeRegistry>>>() else {
            return false;
        };
        let registry = registry.borrow();
        let types = &registry.types;
        let Some(base) = types
            .catalog
            .and_then(|c| interface.index_in(c))
            .or_else(|| types.lookup(interface.name()))
        else {
            return false;
        };
        if let Some(id) = registry.payload_id(scope, object, Some(base)) {
            return types.implements_index(id, base);
        }
        if let Some(value) = read_identity_field(scope, object) {
            // A typed argument needs only its declared interface. Check a
            // ready reflector against the native base without resolving its
            // concrete class. Guarded descendants can still carry an ID.
            if let Some(owner) = registry.constructors.get(base)
                && owner.identity == Identity::Handle
                && object.internal_field_count() == 1
                && handle_ready(value)
            {
                return v8::Local::new(scope, &owner.exact[0]).has_instance(object.into());
            }
            if let Some(id) = type_id(value) {
                return types.implements_index(id, base) && registry.owns_field(scope, object, id);
            }
            if object.internal_field_count() != 1 || !handle_ready(value) {
                return false;
            }
        }
        if object.internal_field_count() == 0 {
            return registry.owns_template(scope, object, base);
        }
        registry.template_id(scope, object, Some(base)).is_some()
    }

    pub(crate) fn resolve_descriptor(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        expected: WebApiInterfaceDescriptor,
    ) -> Option<Self> {
        #[cfg(test)]
        signature_tests::RESOLVED.update(|n| n + 1);
        Self::resolve_matching(scope, object, ReceiverFilter::Interface(expected))
    }

    pub(crate) fn resolve(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        expected: &str,
    ) -> Option<Self> {
        Self::resolve_matching(scope, object, ReceiverFilter::Named(expected))
    }

    #[inline]
    fn resolve_matching(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        filter: ReceiverFilter<'_>,
    ) -> Option<Self> {
        // A Proxy has no Web IDL fields. Read only the receiver itself, without
        // consulting its JavaScript prototype, target or handler.
        let registry = scope.get_slot::<Rc<RefCell<TypeRegistry>>>()?.borrow();
        let types = &registry.types;
        // The receiver does not change during native lookup. Inspect its
        // single slot once even when a union tries several interfaces.
        let slot = single_slot(scope, object);
        let id = if let Some(id) = registry.field_id(scope, object, slot) {
            let accepts = |&interface| types.implements_descriptor(id, interface);
            match filter {
                ReceiverFilter::Any => true,
                ReceiverFilter::Named(name) => types.implements(id, name),
                ReceiverFilter::Interface(interface) => accepts(&interface),
                ReceiverFilter::OneOf(interfaces) => interfaces.iter().any(accepts),
            }
            .then_some(id)?
        } else {
            let by_index = |id| registry.match_template(scope, object, id, slot);
            let by_interface = |interface: &WebApiInterfaceDescriptor| {
                let id = types
                    .catalog
                    .and_then(|c| interface.index_in(c))
                    .or_else(|| types.lookup(interface.name()))?;
                by_index(Some(id))
            };
            match filter {
                ReceiverFilter::Any => by_index(None),
                ReceiverFilter::Named(name) => by_index(Some(types.lookup(name)?)),
                ReceiverFilter::Interface(interface) => by_interface(&interface),
                ReceiverFilter::OneOf(interfaces) => interfaces.iter().find_map(by_interface),
            }?
        };
        let ty = match types.catalog {
            Some(catalog) if id < catalog.entries.len() => InstanceType::Catalog(catalog),
            _ => InstanceType::Dynamic(WebApiType {
                name: types.entry(id)?.name,
            }),
        };
        Some(Self {
            target: object,
            ty,
            id,
        })
    }
}

#[derive(Clone, Copy)]
struct TypeEntry {
    name: &'static str,
    parent: Option<usize>,
    declared: bool,
}

// Positive host indices are represented by negative Numbers to keep them
// disjoint from legacy Uint32 type IDs. No bits encode an interface.
const MAX_HANDLE: u64 = (1 << 53) - 1;
const TYPE_ID: usize = 0;

#[inline]
fn decode_handle(value: v8::Local<'_, v8::Data>) -> Option<u64> {
    let n = -v8::Local::<v8::Number>::try_from(value).ok()?.value();
    // Converting back rules out fractions without a separate truncation.
    // The bounds also exclude saturated conversions, infinities and NaN.
    let id = n as i64;
    (id > 0 && id <= MAX_HANDLE as i64 && id as f64 == n).then_some(id as u64)
}

fn handle_ready(value: v8::Local<'_, v8::Value>) -> bool {
    decode_handle(value.into()).is_some() || value.is_null()
}

/// Read the payload of a native wrapper. This does not check its type or
/// authorize access to a host. The caller must use its owning realm.
#[inline]
pub fn web_api_object_handle(
    scope: &v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> Option<u64> {
    let field = object.get_internal_field(scope, 0)?;
    decode_handle(field)
}

#[inline]
fn single_slot<'s>(
    scope: &v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    if object.internal_field_count() != 1 {
        return None;
    }
    #[cfg(test)]
    signature_tests::SINGLE_READS.update(|n| n + 1);
    let field = object.get_internal_field(scope, 0)?;
    v8::Local::<v8::Value>::try_from(field).ok()
}

#[inline]
fn read_identity_field<'s>(
    scope: &v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    #[cfg(test)]
    signature_tests::READ_IDS.update(|n| n + 1);
    let field = object.get_internal_field(scope, TYPE_ID)?;
    v8::Local::<v8::Value>::try_from(field).ok()
}

#[inline]
fn read_id<'s>(scope: &v8::PinScope<'s, '_>, object: v8::Local<'s, v8::Object>) -> Option<usize> {
    // The Data -> Uint32 cast also calls IsNumber. Once we have a Value,
    // IsUint32 alone checks the exact type without coercing the field.
    type_id(read_identity_field(scope, object)?)
}

#[inline]
fn type_id(value: v8::Local<'_, v8::Value>) -> Option<usize> {
    Some(v8::Local::<v8::Uint32>::try_from(value).ok()?.value() as usize)
}

// Only guarded and concrete callbacks need an ID. An embedded coordinate
// or other numeric datum can be a valid Uint32, even a sibling's ID.
#[inline]
fn signed_id<'s>(
    scope: &v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    expected: usize,
) -> Option<usize> {
    if object.internal_field_count() != 0
        && let Some(registry) = scope.get_slot::<Rc<RefCell<TypeRegistry>>>()
        && let Some(id) = registry.borrow().payload_id(scope, object, Some(expected))
    {
        return Some(id);
    }
    read_id(scope, object)
}

// The choice of receiver adapter is fixed together with its V8 signature.
// No isolate lookup or publication branch is needed on a call.
#[derive(Clone, Copy)]
pub struct MemberSignature<'s> {
    pub signature: v8::Local<'s, v8::Signature>,
    receiver: SignedReceiver,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SignedReceiver {
    Guarded,
    Native,
    ExactFactory,
}

impl MemberSignature<'_> {
    pub fn is_direct(self) -> bool {
        self.receiver != SignedReceiver::Guarded
    }

    pub fn is_exact_factory(self) -> bool {
        self.receiver == SignedReceiver::ExactFactory
    }
}

pub(super) fn member_signature<'s>(
    scope: &v8::PinScope<'s, '_, ()>,
    interface: WebApiInterfaceDescriptor,
    matches: impl FnOnce(v8::Local<'s, v8::FunctionTemplate>) -> bool,
) -> Option<MemberSignature<'s>> {
    let registry = scope.get_slot::<Rc<RefCell<TypeRegistry>>>()?.borrow();
    let catalog = registry.signature_catalog()?;
    let id = interface.index_in(catalog)?;
    let constructors = registry.constructors.get(id)?;
    let [registered] = constructors.exact.as_slice() else {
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
    let owner = v8::Local::new(scope, registered);
    if !matches(owner) {
        return None;
    }
    // Registration order must not affect the decision for mixed trees.
    let receiver = if constructors.has_native_identity()
        && constructors
            .descendants
            .iter()
            .all(|&child| registry.constructors[child].has_native_identity())
    {
        // V8 cannot revoke a direct adapter. Freeze only this subtree
        // against later provisional constructors.
        constructors.sealed.set(true);
        if constructors.identity == Identity::Template && end == id + 1 {
            SignedReceiver::ExactFactory
        } else {
            SignedReceiver::Native
        }
    } else {
        SignedReceiver::Guarded
    };
    Some(MemberSignature {
        signature: v8::Signature::new(scope, owner),
        receiver,
    })
}

/// Enable signature declarations after installing this isolate's catalog
/// and before building any member templates. Each installation must have a
/// unique native owner and compatible receiver templates.
pub fn enable_web_api_signatures<C>(scope: &mut v8::PinScope<'_, '_, C>) {
    if let Some(registry) = scope.get_slot::<Rc<RefCell<TypeRegistry>>>() {
        registry.borrow_mut().signatures_enabled = true;
    }
}

// Never infer ownership from a JS constructor or an interface name. Private
// templates can install the same declaration on a different prototype.
pub fn prototype_signature<'s>(
    scope: &v8::PinScope<'s, '_, ()>,
    interface: WebApiInterfaceDescriptor,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) -> Option<v8::Local<'s, v8::Signature>> {
    prototype_member_signature(scope, interface, prototype).map(|member| member.signature)
}

pub fn prototype_member_signature<'s>(
    scope: &v8::PinScope<'s, '_, ()>,
    interface: WebApiInterfaceDescriptor,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) -> Option<MemberSignature<'s>> {
    member_signature(scope, interface, |owner| {
        owner.prototype_template(scope) == prototype
    })
}

// A signature proves the declared interface even on a derived template. A
// constructor can still reenter before it has committed the receiver. Use the
// field only to reject incomplete or incompatible initialization. Never grant
// a concrete subtype from this check.
#[inline(always)]
pub fn signed_receiver_ready<'s>(
    scope: &v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    interface: WebApiInterfaceDescriptor,
) -> bool {
    let Some((catalog, expected)) = interface.static_identity() else {
        return false;
    };
    let Some(id) = signed_id(scope, target, expected) else {
        return signed_template_id(scope, target, expected).is_some();
    };
    if id == expected || catalog.implements(id, expected) {
        return true;
    }
    id >= catalog.entries.len() && signed_extension_type(scope, target, id, expected).is_some()
}

// A signed factory leaf has no dynamic descendants or refinements. Its
// declared interface is already the exact type, even for a resolved callback.
#[inline(never)]
pub fn invoke_factory_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
    interface: WebApiInterfaceDescriptor,
    callback: for<'i> fn(
        &mut v8::PinScope<'s, 'i>,
        WebApiInstance<'s>,
        v8::FunctionCallbackArguments<'s>,
        v8::ReturnValue<'s>,
    ),
) {
    let (catalog, id) = interface
        .static_identity()
        .expect("static factory signature");
    debug_assert_eq!(catalog.entries[id].end, id + 1);
    let receiver = WebApiInstance {
        target: args.this(),
        ty: InstanceType::Catalog(catalog),
        id,
    };
    moli_v8_util::js::invoke_native(scope, |scope| callback(scope, receiver, args, rv));
}

// Only resolved handlers receive a concrete type. The signature by itself
// cannot distinguish siblings, so these still check ownership of a subtype.
#[inline(always)]
pub fn signed_instance<'s>(
    scope: &v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    interface: WebApiInterfaceDescriptor,
) -> Option<WebApiInstance<'s>> {
    #[cfg(test)]
    signature_tests::SIGNED.update(|n| n + 1);
    let (catalog, expected) = interface.static_identity()?;
    let Some(id) = signed_id(scope, target, expected) else {
        return Some(WebApiInstance {
            target,
            id: signed_template_id(scope, target, expected)?,
            ty: InstanceType::Catalog(catalog),
        });
    };
    let ty = if id == expected {
        if target.internal_field_count() == 1
            && scope
                .get_slot::<Rc<RefCell<TypeRegistry>>>()?
                .borrow()
                .reserved_handle_slot(scope, target, id)
        {
            return None;
        }
        InstanceType::Catalog(catalog)
    } else if catalog.implements(id, expected) {
        if !owns_signed_subtype(scope, target, expected, id) {
            return None;
        }
        InstanceType::Catalog(catalog)
    } else {
        InstanceType::Dynamic(signed_extension_type(scope, target, id, expected)?)
    };
    Some(WebApiInstance { target, ty, id })
}

// V8 already checked the registered signature. A factory with no subclasses
// can use that exact identity directly. An inherited member can ask for the
// concrete factory under its own base.
fn signed_template_id(
    scope: &v8::PinScope<'_, '_>,
    target: v8::Local<'_, v8::Object>,
    base: usize,
) -> Option<usize> {
    let registry = scope.get_slot::<Rc<RefCell<TypeRegistry>>>()?.borrow();
    if registry.constructors.get(base)?.identity == Identity::Template
        && registry.types.catalog?.entries.get(base)?.end == base + 1
    {
        return (target.internal_field_count() == 0).then_some(base);
    }
    registry.template_id(scope, target, Some(base))
}

// Dynamic descendants may be registered after the signature is installed.
// V8 checked the base template. Verify the dynamic type's ancestry and
// ownership of its committed field against the current registry.
#[cold]
fn signed_extension_type<'s>(
    scope: &v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    id: usize,
    base: usize,
) -> Option<WebApiType> {
    let registry = scope.get_slot::<Rc<RefCell<TypeRegistry>>>()?.borrow();
    let name = registry.types.entry(id)?.name;
    (registry.types.implements_index(id, base) && registry.owns_field(scope, target, id))
        .then_some(WebApiType { name })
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
    registry.constructors.get(base).is_some_and(|set| {
        set.descendants == [id] && !registry.reserved_handle_slot(scope, target, id)
    }) || registry.owns_field(scope, target, id)
}

// Concrete identity is needed only by untyped callers and resolved callbacks.
// Typed callers can check their base directly, without walking this index.
#[derive(Default)]
struct NativeTemplates {
    ids: Vec<usize>,
    last_leaf: Cell<Option<usize>>,
}

impl NativeTemplates {
    fn insert(&mut self, id: usize) {
        // The catalog is in depth-first order. Descendants must be tested
        // before their ancestors, independently of lazy registration order.
        let position = self.ids.partition_point(|&other| other > id);
        self.ids.insert(position, id);
    }

    fn resolve(
        &self,
        registry: &TypeRegistry,
        scope: &v8::PinScope<'_, '_>,
        object: v8::Local<'_, v8::Object>,
        base: Option<usize>,
    ) -> Option<usize> {
        let catalog = registry.types.catalog?;
        let matches = |&id: &usize| {
            v8::Local::new(scope, &registry.constructors[id].exact[0]).has_instance(object.into())
        };
        let candidates = match base {
            Some(base) => {
                let end = catalog.entries.get(base)?.end;
                let first = self.ids.partition_point(|&id| id >= end);
                let limit = self.ids.partition_point(|&id| id >= base);
                &self.ids[first..limit]
            }
            None => &self.ids[..],
        };
        if let [id] = candidates {
            return matches(id).then_some(*id);
        }
        if let Some(id) = self.last_leaf.get()
            && base.is_none_or(|base| catalog.implements(id, base))
            && matches(&id)
        {
            return Some(id);
        }
        let id = candidates.iter().copied().find(matches)?;
        // Cache no object handles. A native base would accept subtypes, so
        // only try a leaf out of order and always verify it with V8.
        if catalog.entries[id].end == id + 1 {
            self.last_leaf.set(Some(id));
        }
        Some(id)
    }
}

struct TypeRegistry {
    signatures_enabled: bool,
    types: RegisteredTypes,
    families: Vec<(usize, v8::Global<v8::FunctionTemplate>)>,
    shells: OnceCell<v8::Global<v8::FunctionTemplate>>,
    constructors: Vec<ConstructorTemplates>,
    factories: NativeTemplates,
    private: Vec<PrivateTemplate>,
    payloads: Vec<(usize, NativeTemplates)>,
    handles: NativeTemplates,
    handle_roots: Vec<usize>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Identity {
    #[default]
    TypeField,
    Template,
    Handle,
}

#[derive(Default)]
struct ConstructorTemplates {
    // Set on the concrete interface and its ancestors. Avoid checking
    // unrelated one-field templates on ordinary Node and guarded receivers.
    single_payload: bool,
    sealed: Cell<bool>,
    identity: Identity,
    exact: Vec<v8::Global<v8::FunctionTemplate>>,
    // Index a derived constructor from its bases without retaining another
    // persistent V8 handle for every edge in the inheritance chain.
    descendants: Vec<usize>,
}

impl ConstructorTemplates {
    // A single canonical template or a native reflector owns the identity.
    // A field-backed constructor or an alias still needs a guarded adapter.
    fn has_native_identity(&self) -> bool {
        self.identity != Identity::TypeField && self.exact.len() == 1
    }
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
    registry(scope).borrow_mut().types.install(catalog)
}

fn registry<C>(scope: &mut v8::PinScope<'_, '_, C>) -> Rc<RefCell<TypeRegistry>> {
    if let Some(registry) = scope.get_slot::<Rc<RefCell<TypeRegistry>>>() {
        return registry.clone();
    }
    let registry = Rc::new(RefCell::new(TypeRegistry {
        signatures_enabled: false,
        families: Vec::new(),
        shells: OnceCell::new(),
        constructors: Vec::new(),
        factories: NativeTemplates::default(),
        private: Vec::new(),
        payloads: Vec::new(),
        handles: NativeTemplates::default(),
        handle_roots: Vec::new(),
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
        // A dynamic branch can join the static catalog at any depth, even
        // through a class whose own template has not been materialized.
        let mut base = parent.and_then(|p| types.lookup(p));
        while let Some(id) = base.filter(|&id| id < types.static_len()) {
            if registry
                .constructors
                .get(id)
                .is_some_and(|owner| owner.sealed.get())
            {
                return Err(BindError::new(format!(
                    "cannot add `{name}` below a direct receiver signature"
                )));
            }
            base = types.entry(id).and_then(|entry| entry.parent);
        }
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

/// A fixed block of business fields on a native template. Install the
/// layout before publishing members or allocating instances. A canonical
/// template owns its type. Guarded and standalone templates keep the type
/// field ahead of the same payload.
#[derive(Clone, Copy)]
pub struct WebApiPayload(usize);

impl WebApiPayload {
    /// A single field can hold an owner or an opaque record. Only use
    /// that layout for templates with no generic one-field fallback.
    pub const fn new(fields: usize) -> Self {
        assert!(fields >= 1 && fields < i32::MAX as usize);
        Self(fields)
    }

    pub fn install(
        self,
        scope: &mut v8::PinScope<'_, '_, ()>,
        interface: WebApiInterfaceDescriptor,
        template: v8::Local<'_, v8::FunctionTemplate>,
    ) -> Result<(), BindError> {
        let instance = template.instance_template(scope);
        let conflict = || {
            BindError::new(format!(
                "conflicting payload layout for {}",
                interface.name()
            ))
        };
        let guarded = || {
            let width = instance.internal_field_count();
            if width == self.0 + 1 || (width <= 1 && instance.set_internal_field_count(self.0 + 1))
            {
                Ok(())
            } else {
                Err(conflict())
            }
        };
        let Some(registry) = scope.get_slot::<Rc<RefCell<TypeRegistry>>>() else {
            return guarded();
        };
        let mut registry = registry.borrow_mut();
        let canonical = registry
            .types
            .catalog
            .and_then(|catalog| interface.index_in(catalog))
            .filter(|&id| {
                registry.constructors.get(id).is_some_and(|owner| {
                    owner.identity == Identity::Template
                        && owner.exact.first().is_some_and(|t| *t == template)
                })
            });
        let Some(id) = canonical else {
            // Never resize a registered template for another interface or
            // replace the sole field of a native reflector.
            for (id, owner) in registry.constructors.iter().enumerate() {
                if owner.exact.iter().any(|t| *t == template)
                    && (owner.identity == Identity::Handle
                        || registry
                            .types
                            .entry(id)
                            .is_none_or(|ty| ty.name != interface.name()))
                {
                    return Err(conflict());
                }
            }
            return guarded();
        };
        if let Some((width, _)) = registry
            .payloads
            .iter()
            .find(|(_, set)| set.ids.contains(&id))
        {
            return (*width == self.0 && instance.internal_field_count() == self.0)
                .then_some(())
                .ok_or_else(conflict);
        }
        if instance.internal_field_count() != 0 || !instance.set_internal_field_count(self.0) {
            return Err(conflict());
        }
        registry.factories.ids.retain(|&factory| factory != id);
        registry.factories.last_leaf.set(None);
        self.record(&mut registry, id);
        Ok(())
    }

    fn record(self, registry: &mut TypeRegistry, id: usize) {
        if self.0 == 1 {
            let mut current = Some(id);
            while let Some(index) = current {
                registry.constructors[index].single_payload = true;
                current = registry.types.entry(index).and_then(|entry| entry.parent);
            }
        }
        if let Some((_, set)) = registry
            .payloads
            .iter_mut()
            .find(|(width, _)| *width == self.0)
        {
            if !set.ids.contains(&id) {
                set.insert(id);
            }
        } else {
            let mut set = NativeTemplates::default();
            set.insert(id);
            registry.payloads.push((self.0, set));
        }
    }

    /// Allocate a private child of a registered template for an alternate
    /// layout or interceptor set. Only the public owner supplies the brand.
    /// A private child cannot be used to claim a different interface.
    pub fn private_template<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        interface: WebApiInterfaceDescriptor,
        parent: v8::Local<'s, v8::FunctionTemplate>,
    ) -> Result<v8::Local<'s, v8::ObjectTemplate>, BindError> {
        let child = v8::FunctionTemplate::new(scope, crate::illegal_constructor_callback);
        child.inherit(parent);
        let template = child.instance_template(scope);
        let registry = registry(scope);
        let mut registry = registry.borrow_mut();
        let invalid = || BindError::new(format!("unknown payload owner for {}", interface.name()));
        let id = registry
            .types
            .lookup(interface.name())
            .ok_or_else(invalid)?;
        let owner = registry.constructors.get(id).ok_or_else(invalid)?;
        let ordinal = owner
            .exact
            .iter()
            .position(|t| *t == parent)
            .ok_or_else(invalid)?;
        if owner.identity == Identity::Handle {
            return Err(invalid());
        }
        if owner.identity == Identity::Template && ordinal == 0 {
            if registry
                .types
                .catalog
                .and_then(|catalog| interface.index_in(catalog))
                != Some(id)
                || !registry
                    .payloads
                    .iter()
                    .any(|(_, set)| set.ids.contains(&id))
            {
                return Err(invalid());
            }
            assert!(template.set_internal_field_count(self.0));
            self.record(&mut registry, id);
        } else {
            assert!(template.set_internal_field_count(self.0 + 1));
        }
        Ok(template)
    }

    /// Start of the payload on an authenticated receiver with this installed
    /// layout. Width alone never identifies a wrapper or a generic shell.
    #[inline]
    pub fn offset(self, object: v8::Local<'_, v8::Object>) -> Option<usize> {
        object
            .internal_field_count()
            .checked_sub(self.0)
            .filter(|&offset| offset <= 1)
    }
}

/// The construction contract travels with the template. A plain V8 callback
/// can run script with its uninitialized receiver, even on an exception path.
/// Only a native initializer that owns construction until publication may
/// supply the stronger contract. This is independent of signature enablement.
#[derive(Clone, Copy)]
pub enum WebApiConstructor<'s> {
    /// Wait for the type field to be committed after a successful callback.
    Callback(v8::Local<'s, v8::FunctionTemplate>),
    /// A native reflector allocated by [`WebApiObjectTemplate`]. Its only
    /// field stores the host handle. Install the handle or a detached
    /// marker before exposing this object, including on failure.
    Handle(v8::Local<'s, v8::FunctionTemplate>),
    /// Every result has its own canonical native template, including
    /// derived and factory-created objects. Never expose a provisional
    /// receiver, even on failure. Use a callback for type refinements.
    Canonical(v8::Local<'s, v8::FunctionTemplate>),
}

impl<'s> From<v8::Local<'s, v8::FunctionTemplate>> for WebApiConstructor<'s> {
    fn from(template: v8::Local<'s, v8::FunctionTemplate>) -> Self {
        Self::Callback(template)
    }
}

impl<'s> WebApiConstructor<'s> {
    pub fn template(self) -> v8::Local<'s, v8::FunctionTemplate> {
        match self {
            Self::Callback(template) | Self::Handle(template) | Self::Canonical(template) => {
                template
            }
        }
    }
}

/// Register the owner before installing any members. Existing registrations
/// are idempotent. A template registered by a callback adapter can never be
/// promoted by another installer after the fact.
pub fn register_web_api_constructor<'s>(
    scope: &mut v8::PinScope<'_, '_, ()>,
    interface: WebApiInterfaceDescriptor,
    constructor: impl Into<WebApiConstructor<'s>>,
) -> Result<(), BindError> {
    let constructor = constructor.into();
    let template = constructor.template();
    interface.register(scope)?;
    let registry = registry(scope);
    let mut registry = registry.borrow_mut();
    let id = registry.types.interface_id(interface);
    let size = registry.types.len();
    registry
        .constructors
        .resize_with(size, ConstructorTemplates::default);
    if registry.constructors[id]
        .exact
        .iter()
        .any(|registered| *registered == template)
    {
        return Ok(());
    }

    let instance = template.instance_template(scope);
    let identity = if matches!(constructor, WebApiConstructor::Handle(_)) {
        if instance.internal_field_count() > 1
            || registry.types.catalog.and_then(|c| interface.index_in(c)) != Some(id)
            || !registry.constructors[id].exact.is_empty()
        {
            return Err(BindError::new(
                "native handles require a unique static template",
            ));
        }
        registry.handles.insert(id);
        // Only keep the outermost templates for layout checks. A base can
        // be registered after its children.
        let catalog = registry.types.catalog.unwrap();
        if !registry
            .handle_roots
            .iter()
            .any(|&root| catalog.implements(id, root))
        {
            registry
                .handle_roots
                .retain(|&root| !catalog.implements(root, id));
            registry.handle_roots.push(id);
        }
        Identity::Handle
    } else if matches!(constructor, WebApiConstructor::Canonical(_)) {
        if instance.internal_field_count() == 0
            && registry.types.catalog.is_some_and(|catalog| {
                interface.index_in(catalog) == Some(id)
                    && !registry
                        .types
                        .entries
                        .iter()
                        .any(|ty| ty.parent.is_some_and(|p| catalog.implements(p, id)))
            })
            && registry.constructors[id].exact.is_empty()
        {
            registry.factories.insert(id);
            Identity::Template
        } else {
            Identity::TypeField
        }
    } else {
        Identity::TypeField
    };
    // A direct adapter cannot be replaced. Check the actual layout before
    // reserving a field or recording a new template. A canonical request
    // can also fall back to a field if the layout is already occupied.
    if identity == Identity::TypeField {
        let mut current = Some(id);
        while let Some(base) = current {
            if registry.constructors[base].sealed.get() {
                return Err(BindError::new(format!(
                    "cannot register a field-backed `{}` below a direct receiver signature",
                    interface.name()
                )));
            }
            current = registry.types.entry(base).and_then(|entry| entry.parent);
        }
    }
    if identity != Identity::Template && instance.internal_field_count() == 0 {
        assert!(instance.set_internal_field_count(1));
    }
    let owner = &mut registry.constructors[id];
    let exact = &mut owner.exact;
    if exact.is_empty() {
        owner.identity = identity;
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
    let template = constructor.instance_template(scope);
    assert!(template.set_internal_field_count(1));
    use_object_prototype(scope, constructor);
    template
}

fn use_object_prototype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    constructor: v8::Local<'s, v8::FunctionTemplate>,
) {
    // Set the hidden constructor's prototype once, before the first
    // allocation. Keep the realm's intrinsic even if JS replaces Object.
    let function = constructor
        .get_function(scope)
        .expect("Web API constructor");
    let prototype = v8::Object::new(scope)
        .get_prototype(scope)
        .expect("Object prototype");
    let key = v8::String::new(scope, "prototype").unwrap();
    assert_eq!(function.set(scope, key.into(), prototype), Some(true));
}

// An explicit Object.prototype does not imply that all such instances have
// the same native type. Share a private template per static interface and
// native parent across the isolate. Never add it to the public constructors.
// For example, a fallback ProgressEvent inherits Event's signature, but
// must not acquire ProgressEvent.prototype's signed accessors.
struct PrivateTemplate {
    id: usize,
    parent: Option<usize>,
    constructor: v8::Global<v8::FunctionTemplate>,
}

#[derive(Default)]
struct PrivatePrototypes(RefCell<Vec<bool>>);

fn private_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: usize,
    parent: Option<usize>,
) -> Result<v8::Local<'s, v8::Object>, BindError> {
    let registry = registry(scope);
    let (index, constructor) = {
        let mut registry = registry.borrow_mut();
        if let Some((index, entry)) = registry
            .private
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.id == id && entry.parent == parent)
        {
            (index, v8::Local::new(scope, &entry.constructor))
        } else {
            let constructor = v8::FunctionTemplate::new(scope, crate::illegal_constructor_callback);
            if let Some(base) = parent {
                constructor.inherit(v8::Local::new(scope, &registry.constructors[base].exact[0]));
            }
            let index = registry.private.len();
            registry.private.push(PrivateTemplate {
                id,
                parent,
                constructor: v8::Global::new(scope, constructor),
            });
            (index, constructor)
        }
    };
    // The template is shared, but each realm has its own intrinsic prototype.
    // Only the realm remembers initialization. Do not retain any object here.
    let context = scope.get_current_context();
    let prototypes = context.get_slot::<PrivatePrototypes>().unwrap_or_else(|| {
        let state = Rc::new(PrivatePrototypes::default());
        context.set_slot(state.clone());
        state
    });
    if !prototypes.0.borrow().get(index).copied().unwrap_or(false) {
        use_object_prototype(scope, constructor);
        let mut initialized = prototypes.0.borrow_mut();
        if initialized.len() <= index {
            initialized.resize(index + 1, false);
        }
        initialized[index] = true;
    }
    constructor
        .instance_template(scope)
        .new_instance(scope)
        .ok_or_else(|| BindError::new("failed to allocate private Web API instance"))
}

/// An allocation proof is scoped to one freshly created object. Only
/// this module can associate a static identity with the result. Arbitrary
/// host objects still pass through the complete initialization check.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct WebApiAllocation<'s> {
    object: v8::Local<'s, v8::Object>,
    owner: Option<(&'static StaticInterfaceCatalog, usize)>,
}

impl<'s> WebApiAllocation<'s> {
    pub fn existing(object: v8::Local<'s, v8::Object>) -> Self {
        Self {
            object,
            owner: None,
        }
    }

    pub fn object(self) -> v8::Local<'s, v8::Object> {
        self.object
    }

    pub(crate) fn from_template(
        scope: &mut v8::PinScope<'s, '_>,
        interface: WebApiInterfaceDescriptor,
        template: v8::Local<'s, v8::FunctionTemplate>,
    ) -> Option<Self> {
        let object = template.instance_template(scope).new_instance(scope)?;
        let owner = scope
            .get_slot::<Rc<RefCell<TypeRegistry>>>()
            .and_then(|registry| {
                let registry = registry.borrow();
                let catalog = registry.types.catalog?;
                let id = interface.index_in(catalog)?;
                let constructors = registry.constructors.get(id)?;
                let [registered] = constructors.exact.as_slice() else {
                    return None;
                };
                (constructors.identity == Identity::Template && *registered == template)
                    .then_some((catalog, id))
            });
        Some(Self { object, owner })
    }

    pub fn finish(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        interface: WebApiInterfaceDescriptor,
    ) -> Result<(), BindError> {
        if self
            .owner
            .is_some_and(|(catalog, id)| interface.index_in(catalog) == Some(id))
        {
            return Ok(());
        }
        interface.initialize(scope, self.object)
    }
}

/// A canonical hidden template can describe a static fallback without
/// consuming a field. Dynamic or standalone hosts may still refine a shell.
pub(crate) fn fallback_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    interface: WebApiInterfaceDescriptor,
) -> Result<v8::Local<'s, v8::Object>, BindError> {
    let id = scope
        .get_slot::<Rc<RefCell<TypeRegistry>>>()
        .and_then(|registry| registry.borrow().private_index(interface));
    match id {
        Some(id) => private_instance(scope, id, None),
        None => Ok(web_api_object(scope)),
    }
}

type PrepareTemplate = fn(&mut v8::PinScope<'_, '_>) -> Result<(), BindError>;

struct PlainReceiver {
    catalog: &'static StaticInterfaceCatalog,
    base: usize,
    prepare: Option<PrepareTemplate>,
    template: OnceCell<v8::Global<v8::ObjectTemplate>>,
}

#[derive(Default)]
struct PlainReceivers(RefCell<Vec<PlainReceiver>>);

/// Fallback objects keep Object.prototype and their own fields. Build a
/// hidden subclass on first use so borrowed base methods accept them without
/// forcing lazy interfaces during bootstrap. The closest registered ancestor
/// with a native template wins, regardless of registration order.
pub fn register_plain_receiver(
    scope: &mut v8::PinScope<'_, '_>,
    interface: WebApiInterfaceDescriptor,
    prepare: Option<PrepareTemplate>,
) {
    // Dynamic interfaces can inherit a signature but never own one.
    let Some((catalog, base)) = interface.static_identity() else {
        return;
    };
    let context = scope.get_current_context();
    let receivers = context.get_slot::<PlainReceivers>().unwrap_or_else(|| {
        let receivers = Rc::new(PlainReceivers::default());
        context.set_slot(receivers.clone());
        receivers
    });
    // Catalog IDs are in preorder. Keep descendants ahead of their bases
    // so allocation can stop at the first compatible template.
    let mut receivers = receivers.0.borrow_mut();
    let index = receivers.partition_point(|receiver| receiver.base > base);
    receivers.insert(
        index,
        PlainReceiver {
            catalog,
            base,
            prepare,
            template: OnceCell::new(),
        },
    );
}

pub fn plain_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    interface: WebApiInterfaceDescriptor,
) -> Result<v8::Local<'s, v8::Object>, BindError> {
    let Some(receivers) = scope.get_current_context().get_slot::<PlainReceivers>() else {
        return fallback_instance(scope, interface);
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
    for receiver in receivers.0.borrow().iter() {
        if !std::ptr::eq(receiver.catalog, catalog)
            || !registry.borrow().types.implements_index(id, receiver.base)
        {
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
                .signature_base(receiver.base)
                .map(|owner| v8::Local::new(scope, owner))
            else {
                continue;
            };
            let canonical = {
                let registry = registry.borrow();
                registry.constructors[receiver.base].identity == Identity::Template
                    && registry.private_index(interface) == Some(id)
            };
            if canonical {
                return private_instance(scope, id, Some(receiver.base));
            }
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
    fallback_instance(scope, interface)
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
    fn private_index(&self, interface: WebApiInterfaceDescriptor) -> Option<usize> {
        let catalog = self.signature_catalog()?;
        let id = interface.index_in(catalog)?;
        let end = catalog.entries[id].end;
        (!self
            .types
            .entries
            .iter()
            .any(|ty| ty.parent.is_some_and(|p| (id..end).contains(&p))))
        .then_some(id)
    }

    fn private_id(
        &self,
        scope: &v8::PinScope<'_, '_>,
        object: v8::Local<'_, v8::Object>,
        base: Option<usize>,
        public: Option<usize>,
    ) -> Option<usize> {
        self.private.iter().find_map(|entry| {
            if public.is_some() && public != entry.parent {
                return None;
            }
            if base.is_some_and(|base| !self.types.implements_index(entry.id, base)) {
                return None;
            }
            v8::Local::new(scope, &entry.constructor)
                .has_instance(object.into())
                .then_some(entry.id)
        })
    }

    fn signature_catalog(&self) -> Option<&'static StaticInterfaceCatalog> {
        self.types.catalog.filter(|_| self.signatures_enabled)
    }

    // New descendants or constructors can prevent further signatures, but
    // already installed callbacks keep their original owner. Only the first
    // template could have been the unique owner at installation.
    fn signature_base(&self, id: usize) -> Option<&v8::Global<v8::FunctionTemplate>> {
        self.constructors.get(id)?.exact.first()
    }

    // A malformed handle must not be accepted as a legacy ID, even if
    // the number names the template itself or one of its ancestors.
    fn reserved_handle_slot(
        &self,
        scope: &v8::PinScope<'_, '_>,
        object: v8::Local<'_, v8::Object>,
        id: usize,
    ) -> bool {
        if self.handle_roots.is_empty() || object.internal_field_count() != 1 {
            return false;
        }
        let handle = self
            .constructors
            .get(id)
            .is_some_and(|owner| owner.identity == Identity::Handle);
        self.handle_roots.iter().any(|&root| {
            (handle || self.types.implements_index(root, id))
                && v8::Local::new(scope, &self.constructors[root].exact[0])
                    .has_instance(object.into())
        })
    }

    fn owns_field(
        &self,
        scope: &v8::PinScope<'_, '_>,
        object: v8::Local<'_, v8::Object>,
        id: usize,
    ) -> bool {
        #[cfg(test)]
        signature_tests::OWNERSHIP_CHECKS.update(|n| n + 1);
        if self.reserved_handle_slot(scope, object, id) {
            return false;
        }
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

    fn owns_template(
        &self,
        scope: &v8::PinScope<'_, '_>,
        object: v8::Local<'_, v8::Object>,
        base: usize,
    ) -> bool {
        if let Some(owner) = self.constructors.get(base)
            && owner.identity == Identity::Template
        {
            return v8::Local::new(scope, &owner.exact[0]).has_instance(object.into())
                || self.private_id(scope, object, Some(base), None).is_some();
        }
        self.template_id(scope, object, Some(base)).is_some()
    }

    // Native factories own the identity themselves. A JS prototype,
    // constructor name or field count never proves template membership.
    fn template_id(
        &self,
        scope: &v8::PinScope<'_, '_>,
        object: v8::Local<'_, v8::Object>,
        base: Option<usize>,
    ) -> Option<usize> {
        let slot = single_slot(scope, object);
        self.match_template(scope, object, base, slot)
    }

    #[inline]
    fn match_template(
        &self,
        scope: &v8::PinScope<'_, '_>,
        object: v8::Local<'_, v8::Object>,
        base: Option<usize>,
        slot: Option<v8::Local<'_, v8::Value>>,
    ) -> Option<usize> {
        if !object.is_api_wrapper() {
            return None;
        }
        match object.internal_field_count() {
            0 => {
                let public = self.factories.resolve(self, scope, object, base);
                self.private_id(scope, object, base, public).or(public)
            }
            1 => {
                handle_ready(slot?).then_some(())?;
                self.handles.resolve(self, scope, object, base).or_else(|| {
                    self.payload_id(scope, object, base)
                        .filter(|&id| base.is_none_or(|base| self.types.implements_index(id, base)))
                })
            }
            _ => None,
        }
    }

    // Never interpret a payload as an ID, including in generic lookups and
    // attempts to reinitialize an existing object. Width only selects a set
    // of candidates. The concrete native template provides the identity.
    #[inline]
    fn payload_id(
        &self,
        scope: &v8::PinScope<'_, '_>,
        object: v8::Local<'_, v8::Object>,
        expected: Option<usize>,
    ) -> Option<usize> {
        let width = object.internal_field_count();
        if width == 0
            || (width == 1
                && expected.is_some_and(|id| {
                    !self
                        .constructors
                        .get(id)
                        .is_some_and(|owner| owner.single_payload)
                }))
        {
            return None;
        }
        let (_, templates) = self.payloads.iter().find(|(fields, _)| *fields == width)?;
        templates.resolve(self, scope, object, None)
    }

    #[inline]
    fn field_id<'s>(
        &self,
        scope: &v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        slot: Option<v8::Local<'s, v8::Value>>,
    ) -> Option<usize> {
        // Encoded handles are disjoint from Uint32. Resolve the handle
        // hierarchy first, without scanning unrelated payload templates.
        if slot.is_some_and(handle_ready) {
            return None;
        }
        if let Some(id) = self.payload_id(scope, object, None) {
            return Some(id);
        }
        // The number alone never confers identity. Verify the native template
        // before using it as a type, even if the JS prototype was replaced.
        let id = if object.internal_field_count() == 1 {
            #[cfg(test)]
            signature_tests::READ_IDS.update(|n| n + 1);
            type_id(slot?)?
        } else {
            read_id(scope, object)?
        };
        (id < self.types.len() && self.owns_field(scope, object, id)).then_some(id)
    }
}

fn missing_field(interface: &str) -> BindError {
    BindError::new(format!(
        "`{interface}` requires a native Web API template with a reserved type field"
    ))
}

fn write_id<'s>(
    scope: &v8::PinScope<'s, '_>,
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

/// Reads the receiver's own native identity. Prototype inheritance, proxies
/// and JavaScript properties cannot supply identity or trigger traps.
pub fn web_api_object_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<WebApiType> {
    WebApiInstance::from_object(scope, object).map(WebApiInstance::ty)
}

/// Returns the object itself if it has a valid native Web IDL identity.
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

#[derive(Clone, Copy)]
enum Initialization {
    NativeTemplate,
    Handle,
    TypeField(u32),
}

/// A native template and its isolate-local interface identity. A fresh
/// instance has no previous brand to refine. Keep this path limited to
/// allocation so existing objects always go through normal brand validation.
pub struct WebApiObjectTemplate {
    template: v8::Global<v8::ObjectTemplate>,
    interface: crate::WebApiInterfaceDescriptor,
    initialization: OnceCell<Initialization>,
}

impl WebApiObjectTemplate {
    pub fn new(
        template: v8::Global<v8::ObjectTemplate>,
        interface: crate::WebApiInterfaceDescriptor,
    ) -> Self {
        Self {
            template,
            interface,
            initialization: OnceCell::new(),
        }
    }

    pub fn template(&self) -> &v8::Global<v8::ObjectTemplate> {
        &self.template
    }

    pub fn new_instance<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Object>, BindError> {
        self.new_instance_with_handle(scope, None)
    }

    /// Allocate a wrapper and publish its host handle before returning it.
    /// A detached wrapper has no live handle. Its null field is distinct
    /// from V8's provisional undefined field.
    pub fn new_instance_with_handle<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        handle: Option<u64>,
    ) -> Result<v8::Local<'s, v8::Object>, BindError> {
        // Opening the template checks its isolate. The registry belongs to
        // that isolate, while the object belongs to the current realm.
        let template = v8::Local::new(scope, &self.template);
        let name = self.interface.name();
        let object = template
            .new_instance(scope)
            .ok_or_else(|| BindError::new(format!("failed to allocate `{name}`")))?;
        // Only an allocation from this exact ObjectTemplate shares the proof.
        // Existing receivers must pass the ownership check in initialize_descriptor.
        let initialization = match self.initialization.get() {
            Some(initialization) => *initialization,
            None => {
                self.interface.register(scope)?;
                let registry = registry(scope);
                let id = registry.borrow_mut().types.interface_id(self.interface);
                let registry = registry.borrow();
                let initialization = if let Some(concrete) =
                    registry.payload_id(scope, object, None)
                {
                    if !registry.types.implements_index(concrete, id) {
                        return Err(missing_field(name));
                    }
                    Initialization::NativeTemplate
                } else if object.internal_field_count() == 0 {
                    if !registry.owns_template(scope, object, id) {
                        return Err(missing_field(name));
                    }
                    Initialization::NativeTemplate
                } else if object.internal_field_count() == 1
                    && registry.constructors.get(id).is_some_and(|owner| {
                        owner.identity == Identity::Handle
                            && v8::Local::new(scope, &owner.exact[0]).has_instance(object.into())
                    })
                {
                    Initialization::Handle
                } else {
                    if !registry.owns_field(scope, object, id) {
                        return Err(missing_field(name));
                    }
                    Initialization::TypeField(
                        u32::try_from(id).map_err(|_| BindError::new("too many Web API types"))?,
                    )
                };
                *self.initialization.get_or_init(|| initialization)
            }
        };
        match (initialization, handle) {
            (Initialization::Handle, handle) => {
                let value: v8::Local<v8::Value> = match handle {
                    None => v8::null(scope).into(),
                    Some(id @ 1..=MAX_HANDLE) => v8::Number::new(scope, -(id as f64)).into(),
                    _ => return Err(BindError::new("invalid native handle")),
                };
                if !object.set_internal_field(0, value.into()) {
                    return Err(missing_field(name));
                }
            }
            (Initialization::TypeField(id), None) => write_id(scope, object, id, name)?,
            (Initialization::NativeTemplate, None) => {}
            (_, Some(_)) => return Err(BindError::new("unexpected native handle")),
        }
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
    ensure_brandable(object, interface)?;
    let registry = registry(scope);
    let id = registry.borrow_mut().types.intern(interface);
    commit_identity(scope, object, &registry.borrow(), id, interface)
}

pub(crate) fn initialize_descriptor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    descriptor: WebApiInterfaceDescriptor,
) -> Result<(), BindError> {
    // A matching catalog installs the entire static prefix at once. Reuse the
    // same registry borrow for the template check and the identity commit.
    if let Some(registry) = scope.get_slot::<Rc<RefCell<TypeRegistry>>>() {
        let registry = registry.borrow();
        if let Some(id) = registry
            .types
            .catalog
            .and_then(|catalog| descriptor.index_in(catalog))
        {
            let interface = descriptor.name();
            ensure_brandable(object, interface)?;
            return commit_identity(scope, object, &registry, id, interface);
        }
    }
    // First use, a different catalog or a dynamic descriptor still requires
    // registration and the isolate's own numbering.
    descriptor.register(scope)?;
    initialize_web_api_object(scope, object, descriptor.name())
}

fn ensure_brandable(object: v8::Local<'_, v8::Object>, interface: &str) -> Result<(), BindError> {
    if interface == "Object" {
        return Err(BindError::new(
            "platform identity requires a native interface instance",
        ));
    }
    if object.is_proxy() {
        return Err(BindError::new("proxies cannot carry platform identity"));
    }
    Ok(())
}

fn commit_identity<'s>(
    scope: &v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    registry: &TypeRegistry,
    id: usize,
    interface: &str,
) -> Result<(), BindError> {
    #[cfg(test)]
    signature_tests::COMMITS.update(|n| n + 1);
    if let Some(concrete) = registry.payload_id(scope, object, None) {
        return registry
            .types
            .implements_index(concrete, id)
            .then_some(())
            .ok_or_else(|| missing_field(interface));
    }
    let Some(field) = object.get_internal_field(scope, TYPE_ID) else {
        return registry
            .owns_template(scope, object, id)
            .then_some(())
            .ok_or_else(|| missing_field(interface));
    };
    let field = v8::Local::<v8::Value>::try_from(field).map_err(|_| missing_field(interface))?;
    if object.internal_field_count() == 1 && handle_ready(field) {
        return registry
            .handles
            .resolve(registry, scope, object, Some(id))
            .map(|_| ())
            .ok_or_else(|| missing_field(interface));
    }
    // Only an empty slot can begin initialization. A populated but invalid
    // slot must not be silently overwritten by a later constructor or factory.
    if !field.is_undefined() {
        let existing = type_id(field)
            .filter(|&existing| {
                existing < registry.types.len() && registry.owns_field(scope, object, existing)
            })
            .ok_or_else(|| {
                BindError::new(format!(
                    "invalid existing native identity for `{interface}`"
                ))
            })?;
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
