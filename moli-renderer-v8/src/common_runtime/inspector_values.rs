/// Construct the Inspector result for a previously branded platform object.
pub(crate) fn opaque_platform_object<'s>() -> Option<v8::inspector::DeepSerializationResult<'s>> {
    let kind = v8::inspector::StringBuffer::create(v8::inspector::StringView::from(
        b"platformobject".as_slice(),
    ))
    .take()?;
    Some(v8::inspector::DeepSerializationResult::Value { kind, value: None })
}
