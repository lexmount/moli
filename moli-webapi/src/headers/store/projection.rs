use super::super::*;
use super::entries::{
    HEADERS_ENTRIES_SLOT, HEADERS_GUARD_SLOT, HEADERS_IMMUTABLE_SLOT, HeadersGuard,
    headers_entries_json, headers_list, normalized_header_name_or_throw, response_headers_json,
};
use crate::interfaces as web_api_interfaces;
use moli_webapi_declare::WebApiObject;

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::Headers)]
struct HeadersStorageDeclaration {
    #[webapi(slot = HEADERS_ENTRIES_SLOT)]
    entries: String,
    #[webapi(slot = HEADERS_GUARD_SLOT)]
    guard: &'static str,
    #[webapi(slot = HEADERS_IMMUTABLE_SLOT)]
    immutable: bool,
}

pub fn get_header_prop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    name: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let lower = normalized_header_name_or_throw(scope, name)?;
    let values = headers_list(scope, obj)
        .into_iter()
        .filter_map(|(entry_name, value)| entry_name.eq_ignore_ascii_case(&lower).then_some(value))
        .collect::<Vec<_>>();
    if values.is_empty() {
        None
    } else {
        v8_string(scope, &values.join(", ")).map(|value| value.into())
    }
}

pub fn build_headers_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    headers: &[(String, String)],
) -> v8::Local<'s, v8::Object> {
    build_headers_object_with_state(scope, headers, HeadersGuard::None, false)
}

pub fn build_headers_object_with_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    headers: &[(String, String)],
    guard: HeadersGuard,
    immutable: bool,
) -> v8::Local<'s, v8::Object> {
    HeadersStorageDeclaration::new(headers_entries_json(headers), guard.as_str(), immutable)
        .bind(scope)
        .expect("Headers storage declaration should bind")
}

/// Project network fields into a new immutable Headers with the response guard.
pub fn build_immutable_response_headers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    headers: &[(String, Vec<u8>)],
) -> v8::Local<'s, v8::Object> {
    HeadersStorageDeclaration::new(
        response_headers_json(headers),
        HeadersGuard::Response.as_str(),
        true,
    )
    .bind(scope)
    .expect("Headers storage declaration should bind")
}

pub fn initialize_headers_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    headers: &[(String, String)],
) {
    HeadersStorageDeclaration::new(
        headers_entries_json(headers),
        HeadersGuard::None.as_str(),
        false,
    )
    .initialize(scope, object)
    .expect("Headers storage declaration should initialize");
}
