pub(in crate::native_bridge::document) fn qualified_name_parts(
    qualified_name: &str,
) -> (Option<String>, String) {
    match qualified_name.split_once(':') {
        Some((prefix, local_name)) => (Some(prefix.to_owned()), local_name.to_owned()),
        None => (None, qualified_name.to_owned()),
    }
}
