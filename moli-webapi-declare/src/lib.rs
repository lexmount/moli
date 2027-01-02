//! Declarative Web API object and interface helpers.
//!
//! This crate is the Rust declaration layer that future WebIDL codegen can
//! target. It intentionally keeps conversion/parsing concerns in
//! `moli-webidl` and focuses on constructing V8 interface objects,
//! prototypes, and branded object instances.
//!
//! `#[derive(WebApiCrossOrigin)]` describes a stateless cross-origin property
//! table for native access-check handlers. Methods use ordinary V8 callbacks;
//! accessors use native value callbacks returning `Option`, with receiver
//! predicates checked before either invocation. Function templates are cached
//! per isolate and produce a unique function in each accessing context. The
//! table and templates never capture a target Window or an observer context.
//! Runtime V8 failures propagate to the script execution boundary.
//!
//! # Object declaration model
//!
//! A `#[derive(WebApiObject)]` struct describes the JavaScript surface that must
//! be installed on a V8 object. Field annotations decide whether a Rust field is
//! installed:
//!
//! - `#[webapi(data_property)]` defines a JavaScript own data property. It is
//!   non-enumerable by default and can opt into `enumerable`, `readonly`, or
//!   `dont_delete`. Rust slices, arrays, and vectors whose items implement
//!   `WebApiValue` are converted into V8 arrays, so fixed-shape object records
//!   can declare array-valued fields without hand-building `v8::Array`.
//! - `#[webapi(constant)]` defines a WebIDL constant own property. Constants
//!   are enumerable, read-only, and non-configurable, and must provide
//!   `value = ...`. The declaration installs the same descriptor shape used by
//!   WebIDL constants on constructors and prototypes.
//! - `#[webapi(method)]` defines a JavaScript own function property. Its
//!   `callback = ...` is the V8 callback, and optional `data = ...` is evaluated
//!   while binding the object so callbacks can receive precomputed state.
//!   Methods are non-enumerable, writable, and configurable by default; use
//!   `enumerable`, `readonly`, or `dont_delete` when the target Web API requires
//!   a different value descriptor.
//!   `symbol = "iterator"`, `symbol = "asyncIterator"`, and
//!   `symbol = "toStringTag"` use the matching well-known symbols as the
//!   property key instead of deriving a string key from the Rust field name. A
//!   method field typed as `Option<()>` is installed
//!   only when it is `Some(())`; this is intended for runtime-selected fixed own
//!   methods whose descriptors still belong to the declaration when present.
//! - `#[webapi(alias = "sourceName")]` defines an own data property whose value
//!   is copied from another already-declared own property on the same object.
//!   This is useful when Web APIs expose the same function through multiple
//!   keys, such as a string-named method and a well-known symbol, and JavaScript
//!   must observe the two properties as the exact same function object.
//! - `#[webapi(accessor_property)]` defines a JavaScript accessor property. Its
//!   `getter = ...` and optional `setter = ...` are V8 function callbacks, and
//!   optional `data = ...` follows the same callback-data model as declared
//!   methods. Accessors with different setter callback data can use
//!   `setter_data = ...`; otherwise the setter receives the same data as the
//!   getter. Use `getter_value = ...` instead of `getter = ...` only when the
//!   getter function object is already built or cached by surrounding runtime
//!   code. Accessors also support the same `symbol = ...` keys when the
//!   getter/setter pair represents a symbol-keyed Web API member.
//! - `#[webapi(native_data_property)]` defines a callback-backed V8 native data
//!   property through `Object::set_native_data_property_with_configuration`.
//!   Its `getter = ...` and optional `setter = ...` are V8 property callbacks,
//!   not JavaScript function callbacks. Reserve this for surfaces whose
//!   semantics intentionally operate on `PropertyCallbackArguments::holder()`.
//! - `#[webapi(hidden)]` defines a non-enumerable, string-named own property.
//!   This is useful for legacy bookkeeping, but it is still an own property and
//!   can be found by reflection that asks for all own property names.
//! - `#[webapi(slot)]` stores data in a V8 private slot through
//!   `moli-v8-util`. Use this for internal state that must not appear as a
//!   JavaScript own property.
//! - `#[webapi(prototype)]` and `#[webapi(to_string_tag)]` install runtime
//!   prototype and `Symbol.toStringTag` metadata from field values.
//!   `to_string_tag` fields are non-enumerable by default and can opt into
//!   `readonly` or `dont_delete` descriptor bits.
//! - `#[webapi(init = ...)]` can initialize fixed default values without a
//!   Rust value field: `null`, `undefined`, `object`, `null_object`, `array`,
//!   `true`, `false`, `0`, `""`, or `string("...")`. Object-valued defaults
//!   use named string forms such as `init = "array"`; primitive defaults use
//!   literal or typed initializer syntax.
//!
//! Field names are converted to WebIDL-style camelCase by default. Use
//! struct-level `rename_all = "none"` only for declarations that intentionally
//! expose Rust field spelling. Struct-level `#[webapi(enumerable)]` makes
//! explicitly declared string-keyed data properties, methods, accessor
//! properties, native data properties, and aliases enumerable by default. It
//! can be used with `#[webapi(data_properties)]` for plain objects,
//! or by itself for WebIDL prototype declarations where every operation and
//! attribute should inherit WebIDL's enumerable prototype-member default.
//! Well-known symbol keys remain non-enumerable unless the field itself
//! declares `enumerable`.
//!
//! Fields without one of those installation annotations are declaration-only
//! inputs. The derive skips them completely, so they do not become properties or
//! private slots. They can still be referenced by method attributes such as
//! `data = self.some_field`, which lets a declaration carry callback data
//! without expanding the object reflection surface.
//!
//! Object declarations choose one role:
//!
//! - `#[webapi(interface = interfaces::Event)]` binds a native instance.
//!   `bind` uses the realm's original instance template without calling the
//!   public constructor. An unmanaged interface can use a standalone prototype.
//!   An explicit `prototype` selects a native holder with the requested shape.
//!   `bind`, `bind_into` and `initialize` all commit the native identity only
//!   after the declared fields initialize successfully.
//! - `#[webapi(plain)]` describes an ordinary unbranded object, defaulting to
//!   `Object.prototype`. Field annotations and `data_properties` still control
//!   which Rust fields become JavaScript properties.
//! - `#[webapi(fragment)]` installs shared state or members on an existing
//!   target. It has no allocating `bind` method or implicit value conversion.
//!   `bind_into` applies any explicit prototype and tags. `initialize` installs
//!   only the declared fields. Both preserve the existing native identity.
//!
//! Empty declarations need no special opt-in: creating an empty plain object,
//! branding a native instance and installing prototype metadata all have defined roles.
//! A single lifetime parameter is inferred as the V8 scope lifetime; use
//! `scope_lifetime` only when a declaration has multiple lifetimes. Payload slots
//! hold data, ownership and lifecycle state, not additional boolean brands.
//! Explicit prototype and tag expressions can use `Type::DESCRIPTOR.name()`
//! to share names with generated interface metadata.
//!
//! Implementation sharing does not imply interface inheritance. For example,
//! encoding streams share TransformStream internals but have distinct native
//! interfaces. Their factory assigns the concrete type while the shared state
//! declaration uses `fragment`. Do not turn actual native instances into plain
//! objects to make them pass structured clone.
//!
//! Declare each interface once with `declare_web_api_interfaces!` and reference
//! it using `#[webapi(interface = interfaces::ProgressEvent)]`. The generated
//! descriptor supplies the name and parent to constructor specs, factories and
//! receiver predicates. Initialization registers the full ancestry, including
//! when public constructors are absent. Do not repeat `parent` on object state
//! declarations. A template's optional `name` is only its display name and must
//! not be used to infer the identity of a shared implementation fragment.
//!
//! # Native identity
//!
//! A guarded object stores its isolate-local interface number in field zero.
//! The field records successful initialization. Raw receiver checks also
//! verify its native template, since unrelated objects may contain the same
//! number. Ordinary JS dictionaries cannot acquire a platform identity.
//!
//! Register hand-written constructors with [`register_web_api_constructor`]
//! before creating instances. Custom holders can use [`web_api_object`] or
//! [`web_api_object_template`]. A replacement result must likewise have
//! a native identity. Native allocators which always use the concrete
//! template can use [`WebApiConstructor::Canonical`]. V8 supplies the
//! identity without a type field. Publish only fully initialized objects.
//!
//! [`WebApiConstructor::Handle`] identifies a native reflector
//! by its template. Its only field holds an encoded negative handle or
//! null for a detached wrapper. Allocate it through
//! [`WebApiObjectTemplate::new_instance_with_handle`] to keep uninitialized
//! objects distinct from detached wrappers.
//!
//! For a fixed block of native data, install [`WebApiPayload`] before
//! creating objects. Its offset distinguishes a canonical block starting at
//! zero from a guarded block starting at one. Read the offset only after
//! checking the receiver. The data itself never proves an interface.
//!
//! Identity is independent of realm exposure and mutable JavaScript prototypes.
//! Use `web_api_object_type` for the primary interface. Native factories can use
//! `Interface::DESCRIPTOR.initialize(scope, object)`; dynamic factories resolve
//! their selected name through the same native catalog. JavaScript subclasses
//! retain the interface implemented by their native constructor, and base
//! initialization never downgrades a derived object. Inconsistent parents,
//! cycles and unrelated rebranding fail.
//!
//! `WebApiFunctionTemplate` adapts native constructor
//! callbacks automatically. Hand-written templates can use
//! `web_api_constructor!(interfaces::Interface, callback)` when construction does not
//! already go through a named object declaration. Only successful construction
//! brands the resulting native object; constructors and prototypes are not
//! instances. A JavaScript Proxy has no Web IDL identity, including one
//! created by the host. Its target is never consulted during a brand check.
//! Native factories select names from their descriptors, independent of
//! JavaScript properties such as `new.target.name`. Include detached nodes,
//! workers, iterators, fallback events and deserialization when adding a
//! factory. Receiver identity does not replace resource or realm authorization.
//!
//! # JavaScript identity
//!
//! [`WebApiInstance::target`] returns the validated object itself. Preserve
//! its identity for returned arguments, cached objects and DOM relations.
//! Different worlds may still have distinct wrappers for the same Rust object.
//! Keep native state on its owner and select the wrapper for the caller's realm.
//!
//! Identity alone grants neither serialization nor transfer capability.
//! Structured-clone serializers route every identified object through their
//! explicit codecs and reject unsupported types, including nested instances.
//! Both message serialization and IndexedDB dispatch on the primary interface,
//! as required by the [HTML serialization and transfer rules]. A native derived
//! interface does not implicitly inherit a base interface's codec. The numeric
//! type IDs are isolate-local and must never be persisted or used as wire tags;
//! deserializers use their existing wire tags and native construction paths to
//! assign identity in the receiving isolate.
//!
//! [HTML serialization and transfer rules]: https://html.spec.whatwg.org/multipage/structured-data.html#serializable-objects
//!
//! The derive generates a Rust-side `new(...)` constructor by default. The
//! generated constructor takes every non-`()` declaration field as a named
//! argument and fills `()` declaration fields with `()`. If every field is
//! `()`, the generated constructor is `new()`. This keeps dynamic state
//! explicit while removing boilerplate for fixed initialized slots or
//! accessor/method declaration fields. A field can declare
//! `#[webapi(constructor_default = expr)]`, or bare
//! `#[webapi(constructor_default)]` for `Default::default()`, to keep a
//! Rust-side default out of the generated constructor while still installing
//! the field normally; this is distinct from `init = ...`, which creates a
//! JavaScript/V8-side default for a `()` field. Use
//! `#[webapi(no_dynamic_constructor)]` when the declaration already has a
//! hand-written constructor with narrower semantics.
//!
//! # Receiver checks and Promise-returning members
//!
//! `#[webapi(interface = interfaces::Event)]` checks instance methods
//! and accessors against the declared interface before argument conversion.
//! Invalid receivers throw `TypeError("Illegal invocation")`. Native subtypes
//! and cross-realm objects are accepted even after their JavaScript prototypes
//! change. Forged prototypes, public properties, and author Proxies cannot pass.
//!
//! Both derives infer this check from the interface descriptor. A declaration
//! or member can use `receiver = path` for a custom check or `receiver = false`
//! for a callback that handles its own receiver semantics. Static methods and
//! data properties, including holder-based native properties, are outside this
//! policy. An already-built `getter_value` requires an unchecked declaration
//! or member because the macro cannot adapt the existing function.
//!
//! Use `resolved_getter`, `resolved_setter` or `resolved_callback` in place of
//! `getter`, `setter` or `callback` to receive the checked [`WebApiInstance`]
//! immediately after the scope argument. The original `args.this()` remains
//! available for JavaScript identity. Each half of an accessor can opt in.
//! A shared member can name the accepted interfaces explicitly with
//! `receiver = [interfaces::A, interfaces::B]`. The binding resolves the
//! target once, accepts inherited interfaces, and preserves the concrete type.
//! A fragment can use a one-element list. Custom predicates and unchecked
//! receivers cannot supply a resolved instance.
//! Resolve mutable host state after any argument conversions that can run JS.
//!
//! Put `signature` on an audited function template declaration to allow V8
//! to check synchronous instance methods and accessors. This also requires
//! [`enable_web_api_signatures`] before installing members on the exact
//! registered prototype. Declare signatures only where all valid receivers
//! belong to that native template hierarchy. V8 rejects other templates
//! before entering Rust, including generic shells.
//! Realm-specific members installed after template construction can use
//! `#[webapi(fragment, receiver = [interfaces::Crypto], signature)]` when
//! they have a single audited receiver. The realm still controls exposure.
//! For own methods and accessors of an audited native instance, use
//! `#[webapi(interface = interfaces::Worker, signature)]`. The installer
//! shares one signature for the declaration and keeps checks on generic
//! shells. The same template requirement applies to borrowed functions.
//! Install mixin members separately for each including interface. A member's
//! signature checks the interface whose prototype exposes that member.
//! A member can opt out with `signature = false`. Per-member receiver overrides,
//! access policies, receiver access checks, Promise callbacks and exported
//! callbacks retain their regular checks. A setter is evaluated separately.
//! The registered storage layout determines the adapter at installation.
//! With a unique canonical template or a native reflector throughout the
//! hierarchy, ordinary signed callbacks and snapshots proceed directly from
//! V8 to the implementation. A provisional constructor in that hierarchy
//! requires an initialization check even on inherited members.
//! A constructor with a reserved type field also needs this check. Register
//! such constructors before installing inherited members. Once an ancestor
//! has a direct adapter, the registry rejects incompatible layouts.
//! Choose a `resolved_*` handler when the implementation needs a
//! [`WebApiInstance`]. A signed factory leaf already has an exact type.
//! Other resolved callbacks verify subtype ownership before returning a
//! concrete receiver. Guarded owners support late
//! dynamic subtypes. Declare dynamic descendants before installation in an
//! opted-in hierarchy so its callbacks retain their initialization checks.
//! Ambiguous templates and isolate-local numbering disable new signatures.
//! Registering another constructor cannot revoke a signature already installed.
//! Hosts with independent templates for one interface must leave signatures disabled.
//!
//! A synchronous, read-only getter or zero-argument method on such a
//! declaration can use `snapshot = VALUE` with a [`WebApiSnapshot`] constant.
//! Use this only for immutable results that require no JS execution, argument
//! conversion or access policy. Receiver checks still apply without a signature.
//! Native payloads start at field zero. Guarded factories fill snapshot
//! fields before committing the type ID. A missing field reads the private slot.
//!
//! Custom native predicates have signature
//! `fn(&mut v8::PinScope, v8::Local<v8::Object>) -> bool`. Use them for checks
//! that require a different native brand or additional native resource state.
//! Keep them free of JavaScript execution and exceptions.
//!
//! `receiver_access_check` enables V8's receiver access check before invoking
//! native methods and accessor callbacks. Window bindings use it to reject
//! cross-origin borrowed calls before argument conversion or a realm switch.
//! It can be a struct default or a member policy. A member can use `false` to
//! allow cross-origin calls, or `"getter"` / `"setter"` to check only that half
//! of an accessor. Interface brand checks remain a separate policy.
//!
//! A member can instead declare `access_policy = path` to authorize its
//! receiver in the native callback's realm. The policy has signature
//! `fn(&mut v8::PinScope, v8::Local<v8::Object>) -> bool`: it returns `true` to
//! invoke the callback, or throws the appropriate exception and returns `false`
//! to stop. It runs after the interface brand check and before the callback or
//! argument conversion. It applies to instance methods and both halves of
//! `accessor_property` callbacks in either derive, including Promise adapters.
//! This replaces the inherited V8 receiver access check; explicitly enabling
//! `receiver_access_check` on the same member is rejected. Already-built
//! `getter_value` functions and holder-based native data properties cannot use it.
//! The embedding runtime supplies policies such as same-origin Window access;
//! this crate does not implement an origin model or depend on a renderer.
//!
//! `returns_promise` on a method (including a static method) or accessor getter
//! converts synchronous exceptions from both the receiver check and the callback
//! into rejected Promises in the callback's realm. Successful return values are
//! unchanged, so cached Promise identity is preserved. An accessor setter still
//! throws synchronously. Callback data and native function descriptors are
//! unchanged: these adapters are Rust callbacks, not JavaScript wrappers.
//!
//! # Function-template declaration model
//!
//! A `#[derive(WebApiFunctionTemplate)]` struct describes a constructor-backed
//! V8 `FunctionTemplate`, its constructor-template static methods, and its
//! prototype-template methods. This is the declaration path for bootstrap
//! surfaces that install onto `FunctionTemplate` and
//! `FunctionTemplate::prototype_template()` instead of an already-created V8
//! object. Template methods are non-enumerable by default, and can opt into
//! `enumerable`, `readonly`, or `dont_delete`; struct-level
//! `#[webapi(enumerable)]` applies the WebIDL operation default to string-keyed
//! methods while leaving well-known symbols explicit. Template
//! `#[webapi(accessor_property)]` creates getter/setter `FunctionTemplate`
//! values through `ObjectTemplate::set_accessor_property`, so callbacks receive
//! the actual JavaScript receiver through `FunctionCallbackArguments::this()`.
//! `#[webapi(native_data_property)]` is the explicit spelling for the
//! holder-based `ObjectTemplate::set_native_data_property_with_configuration`
//! path and should be reserved for internal properties that intentionally
//! operate on the native holder.
//! `#[webapi(intrinsic_data_property = v8::Intrinsic::...)]` installs a
//! realm-correct V8 intrinsic directly on the prototype template. This
//! template-only path avoids reading mutable public builtins such as
//! `globalThis.Array.prototype` and supports the normal descriptor flags and
//! well-known symbol keys.
//! Struct-level
//! `#[webapi(intrinsic_prototype_parent = v8::Intrinsic::...)]` creates the
//! hidden parent template required by V8 and links the declared prototype to a
//! realm-correct intrinsic prototype. This is intended for WebIDL iterator
//! prototypes and special interfaces such as `DOMException`; it does not read
//! public constructors such as `globalThis.Error`.
//! WebIDL iterator templates can pair this with struct-level
//! `readonly_prototype` and `prototype_to_string_tag = "..."`; the latter
//! installs the read-only, non-enumerable `Symbol.toStringTag` required by the
//! iterator prototype algorithms.
//! `#[webapi(constant)]` installs WebIDL constants on both the constructor
//! template and prototype template.
//!
//! Global interface exposure is deliberately outside either derive. The
//! renderer's aggregate exposed-interface installer uses V8 lazy data
//! properties so one complete interface—not an individual declaration
//! fragment—owns first-read materialization.

extern crate self as moli_webapi_declare;

mod brand;
mod callback;
mod cross_origin;
mod declaration;
mod error;
mod interface;
mod property;
mod prototype;
mod reflect;
mod snapshot;
mod value;

pub mod __private;

#[doc(hidden)]
pub use interface::StaticInterface;
pub use interface::{StaticInterfaceCatalog, WebApiInterfaceDescriptor};
pub use moli_webapi_declare_derive::declare_web_api_catalog;
pub use moli_webapi_declare_derive::{WebApiCrossOrigin, WebApiFunctionTemplate, WebApiObject};
pub use reflect::{
    capture_web_api_reflect_methods, web_api_reflect_define_property, web_api_reflect_get,
    web_api_reflect_set,
};
pub use v8;

/// Adapts a manual native constructor to the same identity initialization used
/// by interface derives. The interface must be a generated native identity type,
/// never a name obtained from `new.target` or another JavaScript property.
#[macro_export]
macro_rules! web_api_constructor {
    ($interface:path, $callback:path) => {{
        fn __moli_native_constructor_adapter<'s>(
            scope: &mut $crate::v8::PinScope<'s, '_>,
            args: $crate::v8::FunctionCallbackArguments<'s>,
            rv: $crate::v8::ReturnValue<'s>,
        ) {
            $crate::__private::invoke_web_api_constructor(
                scope,
                args,
                rv,
                <$interface>::DESCRIPTOR,
                $callback,
            );
        }
        __moli_native_constructor_adapter
    }};
}

pub use brand::{
    WebApiConstructor, WebApiInstance, WebApiObjectTemplate, WebApiPayload, WebApiType,
    enable_web_api_signatures, implements_interface, initialize_web_api_object,
    register_plain_receiver, register_web_api_constructor, register_web_api_interfaces,
    register_web_api_type_field, web_api_object, web_api_object_handle, web_api_object_target,
    web_api_object_template, web_api_object_type, web_api_object_with_prototype,
};

pub use cross_origin::{
    CrossOriginFunction, CrossOriginGetter, CrossOriginProperty, CrossOriginSetter,
    WebApiCrossOriginDeclaration,
};
pub use declaration::{
    DataPropertyDescriptorDeclaration, ObjectLiteralDeclaration, WebApiFunctionTemplateDeclaration,
    WebApiObjectDeclaration,
};
pub use error::BindError;
pub use property::{
    define_bool_property, define_declared_accessor_property,
    define_declared_accessor_property_by_key, define_declared_constant_property,
    define_declared_data_property, define_declared_data_property_with_attributes,
    define_declared_enumerable_data_property, define_declared_hidden_property,
    define_declared_hidden_property_with_descriptor, define_declared_private_slot,
    define_enumerable_value_property, define_hidden_property, define_number_property,
    define_private_slot, define_string_property, define_value_property,
    illegal_constructor_callback, webidl_constant_property_attributes,
};
pub use prototype::{
    define_declared_to_string_tag, define_declared_to_string_tag_with_attributes,
    define_to_string_tag, define_to_string_tag_with_attributes, set_declared_prototype,
    set_interface_prototype, set_required_interface_prototype,
};
pub use snapshot::WebApiSnapshot;
pub use value::{WebApiTemplateValue, WebApiValue, define_array_data_property};

pub use value::{serialize_v8_array, serialize_v8_iter_array};
