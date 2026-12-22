use crate::{
    BindError, WebApiInstance, initialize_web_api_object, register_web_api_interfaces, v8,
};

/// Native interface metadata shared by constructors, factories and receivers.
/// Public JavaScript prototypes never supply this identity or its inheritance.
#[derive(Clone, Copy, Debug)]
pub struct WebApiInterfaceDescriptor {
    name: &'static str,
    parent: Option<&'static Self>,
}

impl WebApiInterfaceDescriptor {
    pub const fn new(name: &'static str, parent: Option<&'static Self>) -> Self {
        Self { name, parent }
    }

    pub const fn name(self) -> &'static str {
        self.name
    }

    pub const fn parent_name(self) -> Option<&'static str> {
        match self.parent {
            Some(parent) => Some(parent.name),
            None => None,
        }
    }

    /// Register the full ancestry even in a realm without exposed constructors.
    /// Each edge is validated before following it; repeated metadata is cheap,
    /// and invalid cyclic native descriptors fail rather than looping forever.
    pub fn register<C>(self, scope: &mut v8::PinScope<'_, '_, C>) -> Result<(), BindError> {
        let parents = std::iter::successors(self.parent, |p| p.parent).map(|p| p.name);
        if crate::brand::has_registered_ancestry(scope, self.name, parents) {
            return Ok(());
        }
        let mut current = Some(self);
        while let Some(interface) = current {
            register_web_api_interfaces(scope, [(interface.name, interface.parent_name())])?;
            current = interface.parent.copied();
        }
        Ok(())
    }

    /// Allocate a branded instance in the current realm without invoking the
    /// public constructor. The caller initializes the interface-specific state.
    pub fn new_instance<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<v8::Local<'s, v8::Object>, BindError> {
        let (object, _) = self.allocate(scope, true)?;
        self.initialize(scope, object)?;
        Ok(object)
    }

    /// The derive installs the declared fields before committing the brand.
    #[doc(hidden)]
    pub fn allocate<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        require_prototype: bool,
    ) -> Result<(v8::Local<'s, v8::Object>, bool), BindError> {
        use moli_v8_util::{WebApiIntrinsicKind, WebApiIntrinsicLookup, lookup_web_api_intrinsic};
        match lookup_web_api_intrinsic(scope, self.name, WebApiIntrinsicKind::Instance) {
            WebApiIntrinsicLookup::Managed(Some(instance)) => Ok((instance, true)),
            WebApiIntrinsicLookup::Managed(None) => Err(BindError::new(format!(
                "failed to allocate `{}`",
                self.name
            ))),
            WebApiIntrinsicLookup::Unmanaged => {
                let object = v8::Object::new(scope);
                let bound = if require_prototype {
                    crate::set_required_interface_prototype(scope, object, self.name)?;
                    true
                } else {
                    crate::set_interface_prototype(scope, object, self.name)
                };
                Ok((object, bound))
            }
        }
    }

    /// Build the public constructor for an interface with no Web IDL constructor.
    pub fn illegal_constructor_template<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_, ()>,
    ) -> v8::Local<'s, v8::FunctionTemplate> {
        let name = moli_v8_util::v8str(scope, self.name);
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
        self.register(scope)?;
        initialize_web_api_object(scope, object, self.name)
    }

    /// Validate the interface and retain the target's concrete type, even
    /// when the requested interface is a base of the native object.
    pub fn resolve_instance<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
    ) -> Option<WebApiInstance<'s>> {
        WebApiInstance::resolve(scope, object, self.name)
    }

    pub fn is_instance<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
    ) -> bool {
        self.resolve_instance(scope, object).is_some()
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
