use super::native_blob_line_ending;
use crate::interfaces as web_api_interfaces;
use moli_file_api::{BlobLineEndings, normalize_blob_line_endings_with_native_ending};
use moli_webidl as webidl;

// Large ArrayBuffers can use anonymous mappings, but a snapshot in a Vec
// goes through the process allocator. Stay below PartitionAlloc's direct-map
// limit, where oversized allocations abort instead of returning an error.
// This bounds a single buffer copy, not a Blob assembled from shared parts.
const MAX_BUFFER_PART_BYTES: usize = 1 << 30;

pub(crate) struct BlobParts<'s>(Vec<BlobPart<'s>>);

enum BlobPart<'s> {
    Blob(moli_webapi_declare::WebApiInstance<'s>),
    Buffer(webidl::NonSharedBufferSource<'s>),
    Text(String),
}

impl<'s> webidl::WebIdlConverter<'s> for BlobPart<'s> {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        _options: &Self::Options,
    ) -> Result<Self, webidl::WebIdlError> {
        if let Ok(object) = v8::Local::<v8::Object>::try_from(value)
            && let Some(blob) = web_api_interfaces::Blob::DESCRIPTOR.resolve_instance(scope, object)
        {
            return Ok(Self::Blob(blob));
        }
        if value.is_array_buffer() || value.is_shared_array_buffer() || value.is_array_buffer_view()
        {
            return webidl::convert::<webidl::NonSharedBufferSource>(scope, value, context)
                .map(Self::Buffer);
        }
        webidl::convert::<webidl::UsvString>(scope, value, context).map(|text| Self::Text(text.0))
    }
}

impl<'s> BlobParts<'s> {
    pub(crate) fn into_data(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        endings: BlobLineEndings,
    ) -> Result<moli_file_api::BlobData, webidl::WebIdlError> {
        let mut bytes = Vec::new();
        for part in self.0 {
            match part {
                BlobPart::Blob(object) => {
                    let data = super::blob_data_from_receiver(scope, object.target()).ok_or_else(
                        || {
                            webidl::WebIdlError::cannot_convert(
                                webidl::Context::member("BlobPart", "value"),
                                "Blob",
                            )
                        },
                    )?;
                    bytes.push(data);
                }
                BlobPart::Buffer(source) => {
                    // Later argument conversions may have detached this buffer.
                    if source.byte_length() > MAX_BUFFER_PART_BYTES {
                        moli_v8_util::throw_range_error(scope, "Blob buffer part is too large.");
                        return Err(webidl::WebIdlError::pending_exception(
                            webidl::Context::member("BlobPart", "value"),
                        ));
                    }
                    bytes.push(source.to_vec(scope).into());
                }
                BlobPart::Text(text) => bytes.push(
                    normalize_blob_line_endings_with_native_ending(
                        &text,
                        endings,
                        native_blob_line_ending(),
                    )
                    .into_bytes()
                    .into(),
                ),
            }
        }
        moli_file_api::BlobData::concat(bytes).map_err(|_| {
            webidl::WebIdlError::cannot_convert(
                webidl::Context::member("BlobPart", "value"),
                "Blob with supported size",
            )
        })
    }
}

pub(crate) fn optional_blob_parts_argument<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Result<BlobParts<'s>, webidl::WebIdlError> {
    let value = args.get(index);
    if value.is_undefined() {
        return Ok(BlobParts(Vec::new()));
    }
    let parts = webidl::convert::<webidl::Sequence<BlobPart>>(
        scope,
        value,
        webidl::Context::argument("Blob", index as usize + 1),
    )?;
    Ok(BlobParts(parts.0))
}

pub(crate) fn required_blob_parts_argument<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Result<BlobParts<'s>, webidl::WebIdlError> {
    let parts = webidl::convert::<webidl::Sequence<BlobPart>>(
        scope,
        args.get(index),
        webidl::Context::argument("File", index as usize + 1),
    )?;
    Ok(BlobParts(parts.0))
}

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "BlobPropertyBag")]
pub(crate) struct BlobPropertyBag {
    #[webidl(converter = "enum", default = BlobLineEndingsWebIdl::Transparent)]
    endings: BlobLineEndingsWebIdl,
    #[webidl(default = String::new())]
    pub(crate) r#type: String,
}

impl BlobPropertyBag {
    pub(crate) fn line_endings(&self) -> BlobLineEndings {
        match self.endings {
            BlobLineEndingsWebIdl::Transparent => BlobLineEndings::Transparent,
            BlobLineEndingsWebIdl::Native => BlobLineEndings::Native,
        }
    }
}

#[derive(Clone, Copy, Default, webidl::WebIdlEnum)]
#[webidl(name = "EndingType")]
enum BlobLineEndingsWebIdl {
    #[default]
    Transparent,
    Native,
}
