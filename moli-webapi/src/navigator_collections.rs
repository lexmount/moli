//! Native PDF plugin and MIME collections.
use crate::interfaces as web_api_interfaces;
use moli_v8_util::{get_private_object, v8_string, v8str};
use moli_webapi_declare::web_api_object_target;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
use moli_webidl as webidl;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "NavigatorPluginCollection.item")]
struct NavigatorPluginCollectionItemArgs {
    #[webidl(required)]
    index: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "NavigatorPluginCollection.namedItem")]
struct NavigatorPluginCollectionNamedItemArgs {
    #[webidl(required)]
    name: String,
}

const PDF_PLUGIN_NAMES: &[&str] = &[
    "PDF Viewer",
    "Chrome PDF Viewer",
    "Chromium PDF Viewer",
    "Microsoft Edge PDF Viewer",
    "WebKit built-in PDF",
];

const PDF_MIME_TYPES: &[(&str, &str, &str)] = &[
    ("application/pdf", "pdf", "Portable Document Format"),
    ("text/pdf", "pdf", "Portable Document Format"),
];

const COLLECTION_VALUES_SLOT: &str = "__moliNavigatorCollectionValues";
const COLLECTION_NAMES_SLOT: &str = "__moliNavigatorCollectionNames";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::MimeType)]
struct MimeTypeObjectDeclaration<'scope> {
    #[webapi(data_property)]
    r#type: v8::Local<'scope, v8::String>,

    #[webapi(data_property)]
    suffixes: v8::Local<'scope, v8::String>,

    #[webapi(data_property)]
    description: v8::Local<'scope, v8::String>,

    #[webapi(data_property)]
    enabled_plugin: v8::Local<'scope, v8::Value>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::MimeTypeArray)]
struct MimeTypeArrayObjectDeclaration {}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::PluginArray)]
struct PluginArrayObjectDeclaration {}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::Plugin)]
struct PluginObjectDeclaration<'scope> {
    #[webapi(data_property)]
    name: v8::Local<'scope, v8::String>,

    #[webapi(data_property)]
    filename: v8::Local<'scope, v8::String>,

    #[webapi(data_property)]
    description: v8::Local<'scope, v8::String>,
}

#[derive(WebApiObject)]
#[webapi(fragment)]
struct CollectionState<'s> {
    #[webapi(slot = COLLECTION_VALUES_SLOT)]
    values: v8::Local<'s, v8::Array>,
    #[webapi(slot = COLLECTION_NAMES_SLOT)]
    names: v8::Local<'s, v8::Array>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::MimeTypeArray, signature, enumerable)]
struct MimeTypeArrayPrototypeDeclaration {
    #[webapi(accessor_property, getter = collection_length_getter)]
    length: (),

    #[webapi(method, callback = collection_item_callback, length = 1)]
    item: (),

    #[webapi(method, callback = collection_named_item_callback, length = 1)]
    named_item: (),

    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::PluginArray, signature, enumerable)]
struct PluginArrayPrototypeDeclaration {
    #[webapi(accessor_property, getter = collection_length_getter)]
    length: (),

    #[webapi(method, callback = collection_item_callback, length = 1)]
    item: (),

    #[webapi(method, callback = collection_named_item_callback, length = 1)]
    named_item: (),

    #[webapi(method, callback = plugin_array_refresh_callback, length = 0)]
    refresh: (),

    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Plugin, signature, enumerable)]
struct PluginPrototypeDeclaration {
    #[webapi(accessor_property, getter = collection_length_getter)]
    length: (),

    #[webapi(method, callback = collection_item_callback, length = 1)]
    item: (),

    #[webapi(method, callback = collection_named_item_callback, length = 1)]
    named_item: (),

    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),
}

pub fn install_navigator_collection_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    let prototype = template.prototype_template(scope);
    match interface_name {
        "MimeTypeArray" => {
            MimeTypeArrayPrototypeDeclaration::initialize_prototype_template(scope, prototype)
        }
        "PluginArray" => {
            PluginArrayPrototypeDeclaration::initialize_prototype_template(scope, prototype)
        }
        "Plugin" => PluginPrototypeDeclaration::initialize_prototype_template(scope, prototype),
        _ => {}
    }
}

fn target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    web_api_object_target(scope, receiver).expect("validated native plugin receiver")
}

fn values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Array> {
    let object = target(scope, object);
    get_private_object(scope, object, COLLECTION_VALUES_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
        .expect("plugin collection has a native item list")
}

fn names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Array> {
    let object = target(scope, object);
    get_private_object(scope, object, COLLECTION_NAMES_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
        .expect("plugin collection has a native name list")
}

fn item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    index: u32,
) -> Option<v8::Local<'s, v8::Value>> {
    let values = values(scope, object);
    (index < values.length())
        .then(|| values.get_index(scope, index))
        .flatten()
}

fn named_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: v8::Local<'s, v8::Name>,
) -> Option<u32> {
    let names = names(scope, object);
    (0..names.length()).find(|index| {
        names
            .get_index(scope, *index)
            .is_some_and(|value| value.strict_equals(name.into()))
    })
}

fn collection_length_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set_uint32(values(scope, args.this()).length());
}

fn collection_item_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<NavigatorPluginCollectionItemArgs>(scope, &args) else {
        return;
    };
    rv.set(item(scope, args.this(), parsed.index).unwrap_or_else(|| v8::null(scope).into()));
}

fn collection_named_item_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<NavigatorPluginCollectionNamedItemArgs>(scope, &args)
    else {
        return;
    };
    let Some(name) = v8_string(scope, &parsed.name) else {
        return;
    };
    let value = named_index(scope, args.this(), name.into())
        .and_then(|index| item(scope, args.this(), index));
    rv.set(value.unwrap_or_else(|| v8::null(scope).into()));
}

fn plugin_array_refresh_callback<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
}

fn build_mime_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    type_name: &str,
    suffixes: &str,
    description: &str,
    enabled_plugin: Option<v8::Local<'s, v8::Object>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let enabled_plugin_value = enabled_plugin
        .map(Into::into)
        .unwrap_or_else(|| v8::null(scope).into());
    MimeTypeObjectDeclaration::new(
        v8_string(scope, type_name)?,
        v8_string(scope, suffixes)?,
        v8_string(scope, description)?,
        enabled_plugin_value,
    )
    .bind(scope)
    .ok()
}

fn build_plugin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let plugin = PluginObjectDeclaration::new(
        v8_string(scope, name)?,
        v8_string(scope, "internal-pdf-viewer")?,
        v8_string(scope, "Portable Document Format")?,
    )
    .bind(scope)
    .ok()?;

    let mut mime_types = Vec::with_capacity(PDF_MIME_TYPES.len());
    for (type_name, suffixes, description) in PDF_MIME_TYPES {
        let mime_type = build_mime_type(scope, type_name, suffixes, description, Some(plugin))?;
        mime_types.push((*type_name, mime_type));
    }
    define_collection_indices(scope, plugin, &mime_types)?;
    for (type_name, mime_type) in mime_types {
        plugin
            .define_own_property(
                scope,
                v8str(scope, type_name).into(),
                mime_type.into(),
                v8::PropertyAttribute::DONT_ENUM,
            )?
            .then_some(())?;
    }

    Some(plugin)
}

fn build_mime_type_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    enabled_plugin: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let array = MimeTypeArrayObjectDeclaration::new().bind(scope).ok()?;
    let mut mime_types = Vec::with_capacity(PDF_MIME_TYPES.len());
    for (type_name, suffixes, description) in PDF_MIME_TYPES {
        let mime_type = build_mime_type(
            scope,
            type_name,
            suffixes,
            description,
            Some(enabled_plugin),
        )?;
        mime_types.push((*type_name, mime_type));
    }
    define_collection_indices(scope, array, &mime_types)?;
    for (type_name, mime_type) in mime_types {
        array
            .define_own_property(
                scope,
                v8str(scope, type_name).into(),
                mime_type.into(),
                v8::PropertyAttribute::DONT_ENUM,
            )?
            .then_some(())?;
    }
    Some(array)
}

fn build_plugin_array<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    let array = PluginArrayObjectDeclaration::new().bind(scope).ok()?;
    let mut plugins = Vec::with_capacity(PDF_PLUGIN_NAMES.len());
    for name in PDF_PLUGIN_NAMES {
        let plugin = build_plugin(scope, name)?;
        plugins.push((*name, plugin));
    }
    define_collection_indices(scope, array, &plugins)?;
    for (name, plugin) in plugins {
        array
            .define_own_property(
                scope,
                v8str(scope, name).into(),
                plugin.into(),
                v8::PropertyAttribute::DONT_ENUM,
            )?
            .then_some(())?;
    }
    Some(array)
}

fn define_collection_indices<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    collection: v8::Local<'s, v8::Object>,
    items: &[(&'static str, v8::Local<'s, v8::Object>)],
) -> Option<()> {
    let values = items
        .iter()
        .map(|(_, value)| (*value).into())
        .collect::<Vec<_>>();
    let names = items
        .iter()
        .map(|(name, _)| v8str(scope, name).into())
        .collect::<Vec<_>>();
    CollectionState::new(
        v8::Array::new_with_elements(scope, &values),
        v8::Array::new_with_elements(scope, &names),
    )
    .initialize(scope, collection)
    .ok()?;
    for (index, &(_, item)) in items.iter().enumerate() {
        let key = v8_string(scope, &index.to_string())?;
        if collection.create_data_property(scope, key.into(), item.into()) != Some(true) {
            return None;
        }
    }
    Some(())
}

pub struct NavigatorPluginCollections<'scope> {
    pub mime_types: v8::Local<'scope, v8::Object>,
    pub plugins: v8::Local<'scope, v8::Object>,
}

pub fn build_navigator_plugin_collections<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<NavigatorPluginCollections<'s>> {
    let plugins = build_plugin_array(scope)?;
    let enabled_plugin = plugins
        .get_index(scope, 0)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())?;
    let mime_types = build_mime_type_array(scope, enabled_plugin)?;
    Some(NavigatorPluginCollections {
        mime_types,
        plugins,
    })
}
