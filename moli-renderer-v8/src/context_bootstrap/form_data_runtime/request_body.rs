use super::storage::form_data_entries;
use super::*;
use crate::blob;
use crate::webidl::WebIdlError;
use moli_multipart::{MultipartFormDataPart, MultipartFormDataPartValue};

const FORM_DATA_MULTIPART_BOUNDARY_PREFIX: &str = "----MoliFormDataBoundary";

pub(crate) struct EncodedSubmissionBody {
    pub body: Vec<u8>,
    pub content_type: String,
    pub has_blob_upload: bool,
}

pub(crate) fn form_data_request_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
) -> Result<Option<EncodedSubmissionBody>, WebIdlError> {
    if !instance.implements(scope, web_api_interfaces::FormData::DESCRIPTOR) {
        return Ok(None);
    }
    let entries = form_data_entries(scope, instance.target());
    Ok(Some(form_data_entries_multipart_body(
        scope,
        &entries,
        FORM_DATA_MULTIPART_BOUNDARY_PREFIX,
        encoding_rs::UTF_8,
    )?))
}

pub(crate) fn form_data_entries_multipart_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entries: &[(String, v8::Global<v8::Value>)],
    boundary_prefix: &str,
    encoding: &'static encoding_rs::Encoding,
) -> Result<EncodedSubmissionBody, WebIdlError> {
    let parts = entries
        .iter()
        .map(|(name, value)| {
            let value = v8::Local::new(scope, value);
            Ok(MultipartFormDataPart {
                name: name.clone(),
                value: form_data_request_value(scope, value)?,
            })
        })
        .collect::<Result<Vec<_>, WebIdlError>>()?;
    let has_blob_upload = parts
        .iter()
        .any(|part| matches!(part.value, MultipartFormDataPartValue::Blob { .. }));
    let (body, content_type) = moli_multipart::serialize_multipart_form_data_with_encoding(
        &parts,
        boundary_prefix,
        encoding,
    );
    Ok(EncodedSubmissionBody {
        body,
        content_type,
        has_blob_upload,
    })
}

fn form_data_request_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Result<MultipartFormDataPartValue, WebIdlError> {
    if let Ok(object) = v8::Local::<v8::Object>::try_from(value)
        && let Some(data) = blob::blob_data_from_object(scope, object)
    {
        let bytes = data
            .read_blocking()
            .map_err(|_| WebIdlError::custom_message("Failed to read Blob body"))?;
        return Ok(MultipartFormDataPartValue::Blob {
            filename: file_api::file_relative_path_from_object(scope, object)
                .filter(|path| !path.is_empty())
                .or_else(|| file_api::file_name_from_object(scope, object))
                .unwrap_or_else(|| "blob".to_owned()),
            content_type: blob::blob_mime_type_from_object(scope, object).unwrap_or_default(),
            body: bytes,
        });
    }
    let text = value
        .to_string(scope)
        .map(|value| value.to_rust_string_lossy(scope))
        .unwrap_or_default();
    Ok(MultipartFormDataPartValue::Text(text))
}
