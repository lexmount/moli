use crate::brand::WebApiAllocation;
use crate::{BindError, WebApiInstance, register_web_api_interfaces, v8};
use moli_v8_util::{WebApiIntrinsicLookup, lookup_web_api_factory};

/// A generated, immutable Web IDL inheritance forest in preorder.
pub struct StaticInterfaceCatalog {
    pub(crate) entries: &'static [StaticInterface],
    pub(crate) lookup: fn(&str) -> Option<usize>,
}

#[doc(hidden)]
pub struct StaticInterface {
    pub name: &'static str,
    pub parent: Option<usize>,
    /// Exclusive end of this interface's subtree.
    pub end: usize,
}

impl StaticInterfaceCatalog {
    #[doc(hidden)]
    pub const fn new(
        entries: &'static [StaticInterface],
        lookup: fn(&str) -> Option<usize>,
    ) -> Self {
        Self { entries, lookup }
    }

    #[doc(hidden)]
    pub const fn at(&'static self, index: usize) -> WebApiInterfaceDescriptor {
        WebApiInterfaceDescriptor(Descriptor::Static(self, index))
    }

    pub(crate) fn implements(&self, id: usize, base: usize) -> bool {
        self.entries
            .get(base)
            .is_some_and(|entry| (base..entry.end).contains(&id))
    }

    pub fn descriptor(&'static self, name: &str) -> Option<WebApiInterfaceDescriptor> {
        (self.lookup)(name).map(|id| self.at(id))
    }

    pub fn interfaces(&'static self) -> impl ExactSizeIterator<Item = WebApiInterfaceDescriptor> {
        (0..self.entries.len()).map(|id| self.at(id))
    }

    /// Keep the static portion shared and register only additional declarations.
    /// An isolate that has already assigned IDs keeps its original numbering.
    pub fn install<C>(
        &'static self,
        scope: &mut v8::PinScope<'_, '_, C>,
        interfaces: impl IntoIterator<Item = WebApiInterfaceDescriptor>,
    ) -> Result<(), BindError> {
        let installed = crate::brand::install_catalog(scope, self);
        register_web_api_interfaces(
            scope,
            interfaces
                .into_iter()
                .filter(|interface| !installed || interface.index_in(self).is_none())
                .map(|interface| (interface.name(), interface.parent_name())),
        )
    }
}

#[derive(Clone, Copy)]
enum Descriptor {
    Static(&'static StaticInterfaceCatalog, usize),
    Dynamic(&'static str, Option<&'static WebApiInterfaceDescriptor>),
}

/// Native interface metadata shared by constructors, factories and receivers.
/// Public JavaScript prototypes never supply this identity or its inheritance.
#[derive(Clone, Copy)]
pub struct WebApiInterfaceDescriptor(Descriptor);

impl std::fmt::Debug for WebApiInterfaceDescriptor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebApiInterfaceDescriptor")
            .field("name", &self.name())
            .field("parent", &self.parent_name())
            .finish()
    }
}

impl WebApiInterfaceDescriptor {
    pub const fn new(name: &'static str, parent: Option<&'static Self>) -> Self {
        Self(Descriptor::Dynamic(name, parent))
    }

    pub const fn name(self) -> &'static str {
        match self.0 {
            Descriptor::Static(catalog, id) => catalog.entries[id].name,
            Descriptor::Dynamic(name, _) => name,
        }
    }

    const fn parent(self) -> Option<Self> {
        match self.0 {
            Descriptor::Static(catalog, id) => match catalog.entries[id].parent {
                Some(parent) => Some(catalog.at(parent)),
                None => None,
            },
            Descriptor::Dynamic(_, parent) => parent.copied(),
        }
    }

    pub const fn parent_name(self) -> Option<&'static str> {
        match self.parent() {
            Some(parent) => Some(parent.name()),
            None => None,
        }
    }

    pub(crate) fn index_in(self, installed: &'static StaticInterfaceCatalog) -> Option<usize> {
        match self.0 {
            Descriptor::Static(catalog, id) if std::ptr::eq(catalog, installed) => Some(id),
            _ => None,
        }
    }

    pub(crate) const fn static_identity(self) -> Option<(&'static StaticInterfaceCatalog, usize)> {
        match self.0 {
            Descriptor::Static(catalog, id) => Some((catalog, id)),
            Descriptor::Dynamic(..) => None,
        }
    }

    /// Compare two static declarations in the same inheritance tree. This
    /// requires the generated catalog, without consulting a realm or object.
    pub fn is_or_inherits(self, base: Self) -> bool {
        let Some((catalog, id)) = self.static_identity() else {
            return false;
        };
        base.index_in(catalog)
            .is_some_and(|base| catalog.implements(id, base))
    }

    /// Register the full ancestry even in a realm without exposed constructors.
    /// Each edge is validated before following it; repeated metadata is cheap,
    /// and invalid cyclic native descriptors fail rather than looping forever.
    pub fn register<C>(self, scope: &mut v8::PinScope<'_, '_, C>) -> Result<(), BindError> {
        if let Descriptor::Static(catalog, _) = self.0
            && crate::brand::install_catalog(scope, catalog)
        {
            return Ok(());
        }
        let parents = std::iter::successors(self.parent(), |p| p.parent()).map(Self::name);
        if crate::brand::has_registered_ancestry(scope, self.name(), parents) {
            return Ok(());
        }
        let mut current = Some(self);
        while let Some(interface) = current {
            register_web_api_interfaces(scope, [(interface.name(), interface.parent_name())])?;
            current = interface.parent();
        }
        Ok(())
    }

    /// Allocate a branded instance in the current realm without invoking the
    /// public constructor. The caller initializes the interface-specific state.
    pub fn new_instance<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Object>, BindError> {
        let (allocation, _) = self.allocate_for_binding(scope, true)?;
        allocation.finish(scope, self)?;
        Ok(allocation.object())
    }

    /// Allocate an object whose prototype and members are supplied by the
    /// host. This never consults an author-defined global constructor.
    pub fn new_private_instance<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Object>, BindError> {
        let object = crate::brand::fallback_instance(scope, self)?;
        self.initialize(scope, object)?;
        Ok(object)
    }

    /// Managed realms install indexed handlers on the interface template.
    /// Only standalone hosts need a private template with the same handlers.
    pub fn bind_indexed<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        fields: impl crate::WebApiObjectDeclaration<'s>,
        install: fn(v8::Local<'_, v8::ObjectTemplate>),
    ) -> Result<v8::Local<'s, v8::Object>, BindError> {
        if let Some(allocation) = self.managed_allocation(scope)? {
            fields.initialize_allocated(scope, allocation)?;
            return Ok(allocation.object());
        }
        let template = crate::web_api_object_template(scope, 1);
        install(template);
        let object = template
            .new_instance(scope)
            .ok_or_else(|| self.allocation_failed())?;
        fields.bind_into(scope, object)?;
        Ok(object)
    }

    fn allocation_failed(self) -> BindError {
        BindError::new(format!("failed to allocate `{}`", self.name()))
    }

    fn managed_allocation<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<Option<WebApiAllocation<'s>>, BindError> {
        match lookup_web_api_factory(scope, self.name()) {
            WebApiIntrinsicLookup::Unmanaged => return Ok(None),
            WebApiIntrinsicLookup::Managed(object) => object.map(WebApiAllocation::existing),
            WebApiIntrinsicLookup::InstanceTemplate(template) => {
                WebApiAllocation::from_template(scope, self, template)
            }
        }
        .map(Some)
        .ok_or_else(|| self.allocation_failed())
    }

    /// Raw factories which perform their own initialization keep the
    /// existing object API.
    #[doc(hidden)]
    pub fn allocate<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        require_prototype: bool,
    ) -> Result<(v8::Local<'s, v8::Object>, bool), BindError> {
        let (allocation, bound) = self.allocate_for_binding(scope, require_prototype)?;
        Ok((allocation.object(), bound))
    }

    /// The derive installs the declared fields before committing the brand.
    #[doc(hidden)]
    pub fn allocate_for_binding<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        require_prototype: bool,
    ) -> Result<(WebApiAllocation<'s>, bool), BindError> {
        if let Some(allocation) = self.managed_allocation(scope)? {
            return Ok((allocation, true));
        }
        let object = crate::brand::fallback_instance(scope, self)?;
        let bound = if require_prototype {
            crate::set_required_interface_prototype(scope, object, self.name())?;
            true
        } else {
            crate::set_interface_prototype(scope, object, self.name())
        };
        Ok((WebApiAllocation::existing(object), bound))
    }

    /// Build the public constructor for an interface with no Web IDL constructor.
    pub fn illegal_constructor_template<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_, ()>,
    ) -> v8::Local<'s, v8::FunctionTemplate> {
        let name = moli_v8_util::v8str(scope, self.name());
        v8::FunctionTemplate::builder(non_constructible_interface_callback)
            .data(name.into())
            .length(0)
            .build(scope)
    }

    pub fn initialize<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
    ) -> Result<(), BindError> {
        crate::brand::initialize_descriptor(scope, object, self)
    }

    /// Validate the interface and retain the target's concrete type, even
    /// when the requested interface is a base of the native object.
    pub fn resolve_instance<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
    ) -> Option<WebApiInstance<'s>> {
        WebApiInstance::resolve_descriptor(scope, object, self)
    }

    pub fn is_instance<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
    ) -> bool {
        WebApiInstance::accepts_descriptor(scope, object, self)
    }
}

fn non_constructible_interface_callback(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    // The missing `new` is reported before the illegal construction, like
    // every other interface constructor.
    let Ok(name) = v8::Local::<v8::String>::try_from(args.data()) else {
        crate::illegal_constructor_callback(scope, args, rv);
        return;
    };
    let name = name.to_rust_string_lossy(scope);
    let message = if args.is_construct_call() {
        format!("Failed to construct '{name}': Illegal constructor")
    } else {
        format!(
            "Failed to construct '{name}': Please use the 'new' operator, this DOM object constructor cannot be called as a function."
        )
    };
    moli_v8_util::throw_type_error(scope, &message);
}

/// Declare native interface identities once and refer to them from derives.
///
/// ```ignore
/// declare_web_api_interfaces! {
///     pub Event;
///     pub ProgressEvent: Event;
///     pub HeadersIterator = "Headers Iterator";
/// }
///
/// #[derive(WebApiObject)]
/// #[webapi(interface = ProgressEvent)]
/// struct ProgressEventState { /* private slots */ }
///
/// #[derive(WebApiFunctionTemplate)]
/// #[webapi(interface = Event)]
/// struct EventMethods { /* instance methods and accessors */ }
/// ```
///
/// The optional JavaScript name is for names that are not Rust identifiers.
/// A descriptor defines native ancestry; it does not install a JS prototype.
#[macro_export]
macro_rules! declare_web_api_interfaces {
    ($($visibility:vis $name:ident $(= $js_name:literal)? $(: $parent:path)?;)+) => {
        $(
            #[allow(clippy::upper_case_acronyms)]
            $visibility struct $name;
            // Generated receiver helpers are intentionally optional at each use.
            #[allow(dead_code)]
            impl $name {
                pub const NAME: &'static str = $crate::declare_web_api_interfaces!(@name $name $(, $js_name)?);

                pub const DESCRIPTOR: $crate::WebApiInterfaceDescriptor =
                    $crate::WebApiInterfaceDescriptor::new(
                        $crate::declare_web_api_interfaces!(@name $name $(, $js_name)?),
                        $crate::declare_web_api_interfaces!(@parent $($parent)?),
                    );

                pub fn is_instance<'s>(
                    scope: &mut $crate::v8::PinScope<'s, '_>,
                    object: $crate::v8::Local<'s, $crate::v8::Object>,
                ) -> bool {
                    Self::DESCRIPTOR.is_instance(scope, object)
                }
            }
        )+
    };
    (@name $name:ident) => { stringify!($name) };
    (@name $name:ident, $js_name:literal) => { $js_name };
    (@parent) => { ::std::option::Option::None };
    (@parent $parent:path) => { ::std::option::Option::Some(&<$parent>::DESCRIPTOR) };
}
