//! Media Session values. The host supplies the current document base URL after
//! Web IDL conversion, since dictionary getters can change the document's base.

use crate::interfaces;
use moli_v8_util::{
    apply_webidl_constructor_prototype_fallback, get_private_object, set_private_value,
    throw_type_error, v8str,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiInstance, WebApiObject};
use moli_webidl::{
    self as webidl, SnapshotKind, SnapshotPrototype, WebIdlDictionarySerialize,
    WebIdlDictionarySnapshot,
};

const STATE: &str = "__moliMediaMetadataState";
const ARTWORK_SOURCE: &str = "__moliMediaArtworkSource";
const ARTWORK: &str = "__moliMediaArtwork";
const CHAPTERS: &str = "__moliMediaChapters";

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "MediaImage", snapshot)]
struct MediaImage {
    #[webidl(converter = "raw", default = webidl::DomString16(Vec::new()))]
    sizes: webidl::DomString16,
    #[webidl(required, converter = "usv_string")]
    src: String,
    #[webidl(name = "type", converter = "raw", default = webidl::DomString16(Vec::new()))]
    mime_type: webidl::DomString16,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "ChapterInformationInit", snapshot)]
struct ChapterInit {
    #[webidl(sequence, converter = "dictionary", default = Vec::new())]
    artwork: Vec<MediaImage>,
    #[webidl(converter = "double", default = 0.0)]
    start_time: f64,
    #[webidl(converter = "raw", default = webidl::DomString16(Vec::new()))]
    title: webidl::DomString16,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "MediaMetadataInit", snapshot)]
struct MetadataInit {
    #[webidl(converter = "raw", default = webidl::DomString16(Vec::new()))]
    album: webidl::DomString16,
    #[webidl(converter = "raw", default = webidl::DomString16(Vec::new()))]
    artist: webidl::DomString16,
    #[webidl(sequence, converter = "dictionary", default = Vec::new())]
    artwork: Vec<MediaImage>,
    #[webidl(sequence, converter = "dictionary", default = Vec::new())]
    chapter_info: Vec<ChapterInit>,
    #[webidl(converter = "raw", default = webidl::DomString16(Vec::new()))]
    title: webidl::DomString16,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "MediaMetadata")]
struct MetadataArgs {
    #[webidl(dictionary)]
    init: MetadataInit,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "MediaMetadata.artwork")]
struct ArtworkArgs<'s> {
    #[webidl(required, sequence)]
    artwork: Vec<v8::Local<'s, v8::Object>>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "MediaSession.metadata")]
pub struct SessionMetadataArgs<'s> {
    #[webidl(required, nullable, interface = interfaces::MediaMetadata)]
    pub value: Option<v8::Local<'s, v8::Object>>,
}

// The private snapshot contains only converted dictionary data. Each wrapper
// world materializes its own public arrays, image records and chapter objects.
#[derive(WebApiObject)]
#[webapi(interface = interfaces::MediaMetadata, require_prototype)]
struct Metadata<'s> {
    #[webapi(slot = STATE)]
    state: v8::Local<'s, v8::Object>,
}

#[derive(WebApiObject)]
#[webapi(interface = interfaces::ChapterInformation, require_prototype)]
struct Chapter<'s> {
    #[webapi(slot = STATE)]
    state: v8::Local<'s, v8::Object>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = interfaces::ChapterInformation, signature, enumerable)]
pub struct ChapterPrototype {
    #[webapi(accessor_property, resolved_getter = attribute, data = v8str(scope, "title"))]
    title: (),
    #[webapi(accessor_property, resolved_getter = attribute, data = v8str(scope, "startTime"))]
    start_time: (),
    #[webapi(accessor_property, resolved_getter = artwork)]
    artwork: (),
}

fn resolve_images(
    scope: &mut v8::PinScope<'_, '_>,
    images: &mut [MediaImage],
    base: Option<&url::Url>,
) -> Option<()> {
    for image in images {
        let Ok(src) = url::Url::options().base_url(base).parse(&image.src) else {
            throw_type_error(scope, "MediaImage.src is not a valid URL.");
            return None;
        };
        image.src = src.into();
    }
    Some(())
}

pub fn construct<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    base_url: fn(&mut v8::PinScope<'_, '_>) -> Option<url::Url>,
) -> Option<v8::Local<'s, v8::Object>> {
    if !args.is_construct_call() {
        throw_type_error(scope, "MediaMetadata requires the 'new' operator.");
        return None;
    }
    let MetadataArgs { mut init } = webidl::parse_args(scope, &args)?;
    let base =
        if !init.artwork.is_empty() || init.chapter_info.iter().any(|c| !c.artwork.is_empty()) {
            base_url(scope)
        } else {
            None
        };
    resolve_images(scope, &mut init.artwork, base.as_ref())?;
    for chapter in &mut init.chapter_info {
        if chapter.start_time < 0.0 {
            throw_type_error(scope, "Chapter start time must be nonnegative.");
            return None;
        }
        resolve_images(scope, &mut chapter.artwork, base.as_ref())?;
    }
    let state = init.to_js_snapshot(scope, SnapshotPrototype::Null)?;
    let object = args.this();
    Metadata::new(state).initialize(scope, object).ok()?;
    apply_webidl_constructor_prototype_fallback(scope, object, args.new_target(), "MediaMetadata");
    Some(object)
}

pub fn world_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = get_private_object(scope, owner, STATE)?;
    Metadata::new(state).bind(scope).ok()
}

fn state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> v8::Local<'s, v8::Object> {
    get_private_object(scope, instance.target(), STATE).expect("native media metadata snapshot")
}

pub fn attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if let Some(value) = state(scope, instance).get(scope, args.data()) {
        rv.set(value);
    }
}

pub fn set_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    let Some(value) = args.get(0).to_string(scope) else {
        return;
    };
    let _ = state(scope, instance).set(scope, args.data(), value.into());
}

pub fn set_artwork<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    base_url: fn(&mut v8::PinScope<'_, '_>) -> Option<url::Url>,
) -> Option<()> {
    // The setter accepts FrozenArray<object>. Consume the iterator before
    // converting the objects to MediaImage dictionaries.
    let ArtworkArgs { artwork } = webidl::parse_args(scope, &args)?;
    let mut artwork = artwork
        .into_iter()
        .map(|object| webidl::parse_dictionary_object::<MediaImage>(scope, object))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| webidl::throw_error(scope, &error))
        .ok()?;
    let base = base_url(scope);
    resolve_images(scope, &mut artwork, base.as_ref())?;
    // A setter borrowed by an isolated world must not retain that world
    // through the shared snapshot's arrays or image objects.
    let snapshot = state(scope, instance);
    let context = snapshot.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let images = artwork
        .iter()
        .map(|image| {
            image
                .to_js_snapshot(scope, SnapshotPrototype::Null)
                .map(Into::into)
        })
        .collect::<Option<Vec<_>>>()?;
    let source = v8::Array::new_with_elements(scope, &images);
    let key = v8str(scope, "artwork");
    snapshot
        .set(scope, key.into(), source.into())?
        .then_some(())
}

pub fn artwork<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let object = instance.target();
    let key = v8str(scope, "artwork");
    let Some(source) = state(scope, instance).get(scope, key.into()) else {
        return;
    };
    if get_private_object(scope, object, ARTWORK_SOURCE)
        .is_some_and(|prev| prev.strict_equals(source))
        && let Some(cached) = get_private_object(scope, object, ARTWORK)
    {
        rv.set(cached.into());
        return;
    }
    let Some(context) = object.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    const IMAGES: SnapshotKind =
        SnapshotKind::FrozenSequence(&SnapshotKind::Dictionary(&MediaImage::SNAPSHOT_SCHEMA));
    let Some(value) = IMAGES.copy(scope, source, SnapshotPrototype::Ordinary) else {
        return;
    };
    let images = v8::Local::<v8::Array>::try_from(value).expect("artwork sequence");
    for index in 0..images.length() {
        let Some(image) = images
            .get_index(scope, index)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        else {
            return;
        };
        if image.set_integrity_level(scope, v8::IntegrityLevel::Frozen) != Some(true) {
            return;
        }
    }
    set_private_value(scope, object, ARTWORK_SOURCE, source);
    set_private_value(scope, object, ARTWORK, value);
    rv.set(value);
}

pub fn chapter_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let object = instance.target();
    if let Some(value) = get_private_object(scope, object, CHAPTERS) {
        rv.set(value.into());
        return;
    }
    let key = v8str(scope, "chapterInfo");
    let Some(source) = state(scope, instance)
        .get(scope, key.into())
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    else {
        return;
    };
    let Some(context) = object.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let mut values = Vec::with_capacity(source.length() as usize);
    for index in 0..source.length() {
        let Some(init) = source
            .get_index(scope, index)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        else {
            return;
        };
        let Ok(chapter) = Chapter::new(init).bind(scope) else {
            return;
        };
        if chapter.set_integrity_level(scope, v8::IntegrityLevel::Frozen) != Some(true) {
            return;
        }
        values.push(chapter.into());
    }
    let chapters = v8::Array::new_with_elements(scope, &values);
    if chapters.set_integrity_level(scope, v8::IntegrityLevel::Frozen) == Some(true) {
        set_private_value(scope, object, CHAPTERS, chapters.into());
        rv.set(chapters.into());
    }
}
