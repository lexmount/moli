use super::storage::{form_data_entries, form_data_is_object};
use super::*;
use crate::blob;
use crate::webidl::WebIdlError;
use moli_file_api::BlobData;
use moli_multipart::{MultipartFormDataPart, MultipartFormDataPartValue};

const FORM_DATA_MULTIPART_BOUNDARY_PREFIX: &str = "----MoliFormDataBoundary";

pub(crate) fn form_data_request_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Result<Option<(moli_fetch::UploadBody, String)>, WebIdlError> {
    if !form_data_is_object(scope, object) {
        return Ok(None);
    }
    let entries = form_data_entries(scope, object);
    if entries
        .iter()
        .all(|(_, value)| v8::Local::new(scope, value).is_string())
    {
        let (bytes, mime) = form_data_entries_multipart_body(
            scope,
            &entries,
            FORM_DATA_MULTIPART_BOUNDARY_PREFIX,
            encoding_rs::UTF_8,
        )?;
        return Ok(Some((moli_fetch::UploadBody::Bytes(bytes.into()), mime)));
    }

    // A data-derived boundary would require synchronously scanning each file.
    let mut nonce = [0; 16];
    moli_crypto::fill_secure_random(&mut nonce)
        .map_err(|_| WebIdlError::custom_message("Failed to generate multipart boundary"))?;
    let boundary = format!(
        "{FORM_DATA_MULTIPART_BOUNDARY_PREFIX}{}",
        uuid::Uuid::from_bytes(nonce).simple()
    );
    let parts = multipart_parts(scope, &entries, Ok)?;
    let mut segments = Vec::new();
    let tail = moli_multipart::serialize_multipart_segments(
        &parts,
        &boundary,
        encoding_rs::UTF_8,
        |bytes, data| {
            segments.push(BlobData::from(std::mem::take(bytes)));
            segments.push(data.clone());
        },
    );
    segments.push(tail.into());
    let data = BlobData::concat(segments)
        .map_err(|_| WebIdlError::custom_message("Multipart body too large"))?;
    Ok(Some((
        data.into(),
        format!("multipart/form-data; boundary={boundary}"),
    )))
}

pub(crate) fn form_data_entries_multipart_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entries: &[(String, v8::Global<v8::Value>)],
    boundary_prefix: &str,
    encoding: &'static encoding_rs::Encoding,
) -> Result<(Vec<u8>, String), WebIdlError> {
    let parts = multipart_parts(scope, entries, |data| {
        data.read_blocking()
            .map_err(|_| WebIdlError::custom_message("Failed to read Blob body"))
    })?;
    Ok(moli_multipart::serialize_multipart_form_data_with_encoding(
        &parts,
        boundary_prefix,
        encoding,
    ))
}

fn multipart_parts<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    entries: &[(String, v8::Global<v8::Value>)],
    file: impl Fn(BlobData) -> Result<T, WebIdlError>,
) -> Result<Vec<MultipartFormDataPart<T>>, WebIdlError> {
    entries
        .iter()
        .map(|(name, value)| {
            let value = v8::Local::new(scope, value);
            Ok(MultipartFormDataPart {
                name: name.clone(),
                value: form_data_request_value(scope, value, &file)?,
            })
        })
        .collect()
}

fn form_data_request_value<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    file: impl FnOnce(BlobData) -> Result<T, WebIdlError>,
) -> Result<MultipartFormDataPartValue<T>, WebIdlError> {
    if let Ok(object) = v8::Local::<v8::Object>::try_from(value)
        && let Some(data) = blob::blob_data_from_object(scope, object)
    {
        return Ok(MultipartFormDataPartValue::Blob {
            filename: file_api::file_relative_path_from_object(scope, object)
                .filter(|path| !path.is_empty())
                .or_else(|| file_api::file_name_from_object(scope, object))
                .unwrap_or_else(|| "blob".to_owned()),
            content_type: blob::blob_mime_type_from_object(scope, object).unwrap_or_default(),
            body: file(data)?,
        });
    }
    let text = value
        .to_string(scope)
        .map(|value| value.to_rust_string_lossy(scope))
        .unwrap_or_default();
    Ok(MultipartFormDataPartValue::Text(text))
}
