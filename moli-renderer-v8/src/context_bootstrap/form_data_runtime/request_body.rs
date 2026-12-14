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
    form_data_entries_multipart_body(
        scope,
        &entries,
        FORM_DATA_MULTIPART_BOUNDARY_PREFIX,
        encoding_rs::UTF_8,
    )
    .map(Some)
}

pub(crate) fn form_data_entries_multipart_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entries: &[(String, v8::Global<v8::Value>)],
    boundary_prefix: &str,
    encoding: &'static encoding_rs::Encoding,
) -> Result<(moli_fetch::UploadBody, String), WebIdlError> {
    // A data-derived boundary would require synchronously scanning each file.
    let mut nonce = [0; 16];
    moli_crypto::fill_secure_random(&mut nonce)
        .map_err(|_| WebIdlError::custom_message("Failed to generate multipart boundary"))?;
    let boundary = format!(
        "{boundary_prefix}{}",
        uuid::Uuid::from_bytes(nonce).simple()
    );
    let parts = multipart_parts(scope, entries);
    let mut segments = Vec::new();
    let tail =
        moli_multipart::serialize_multipart_segments(&parts, &boundary, encoding, |bytes, data| {
            segments.push(BlobData::from(std::mem::take(bytes)));
            segments.push(data.clone());
        });
    let body = if segments.is_empty() {
        moli_fetch::UploadBody::Bytes(tail.into())
    } else {
        segments.push(tail.into());
        BlobData::concat(segments)
            .map_err(|_| WebIdlError::custom_message("Multipart body too large"))?
            .into()
    };
    Ok((body, format!("multipart/form-data; boundary={boundary}")))
}

fn multipart_parts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entries: &[(String, v8::Global<v8::Value>)],
) -> Vec<MultipartFormDataPart<BlobData>> {
    entries
        .iter()
        .map(|(name, value)| {
            let value = v8::Local::new(scope, value);
            MultipartFormDataPart {
                name: name.clone(),
                value: form_data_request_value(scope, value),
            }
        })
        .collect()
}

fn form_data_request_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> MultipartFormDataPartValue<BlobData> {
    if let Ok(object) = v8::Local::<v8::Object>::try_from(value)
        && let Some(data) = blob::blob_data_from_object(scope, object)
    {
        return MultipartFormDataPartValue::Blob {
            filename: file_api::file_relative_path_from_object(scope, object)
                .filter(|path| !path.is_empty())
                .or_else(|| file_api::file_name_from_object(scope, object))
                .unwrap_or_else(|| "blob".to_owned()),
            content_type: blob::blob_mime_type_from_object(scope, object).unwrap_or_default(),
            body: data,
        };
    }
    let text = value
        .to_string(scope)
        .map(|value| value.to_rust_string_lossy(scope))
        .unwrap_or_default();
    MultipartFormDataPartValue::Text(text)
}
