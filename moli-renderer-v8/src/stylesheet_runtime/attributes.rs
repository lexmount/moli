pub(crate) fn attribute_reprocesses_connected_stylesheet(
    name: &str,
    is_inline_style: bool,
) -> bool {
    if is_inline_style {
        name == "type"
    } else {
        matches!(name, "href" | "rel" | "as" | "type" | "disabled" | "sizes")
    }
}

#[cfg(test)]
mod tests {
    use super::attribute_reprocesses_connected_stylesheet;

    #[test]
    fn media_and_blocking_update_the_current_load_without_reprocessing_it() {
        for is_inline_style in [false, true] {
            assert!(!attribute_reprocesses_connected_stylesheet(
                "media",
                is_inline_style
            ));
            assert!(!attribute_reprocesses_connected_stylesheet(
                "blocking",
                is_inline_style
            ));
        }
    }

    #[test]
    fn request_and_sheet_identity_attributes_reprocess_the_link() {
        for name in ["href", "rel", "as", "type", "disabled", "sizes"] {
            assert!(
                attribute_reprocesses_connected_stylesheet(name, false),
                "{name}"
            );
            assert_eq!(
                attribute_reprocesses_connected_stylesheet(name, true),
                name == "type",
                "{name}"
            );
        }
    }

    #[test]
    fn request_metadata_changes_do_not_restart_an_existing_link_resource() {
        for name in [
            "crossorigin",
            "referrerpolicy",
            "integrity",
            "nonce",
            "charset",
            "fetchpriority",
        ] {
            assert!(
                !attribute_reprocesses_connected_stylesheet(name, false),
                "{name}"
            );
        }
    }
}
