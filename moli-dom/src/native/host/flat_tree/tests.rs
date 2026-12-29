use super::*;

fn test_host() -> DomHost {
    DomHost::from_dom(NativeDom::new_html(
        Url::parse("https://dialog.test/").unwrap(),
    ))
}

#[test]
fn select_button_inertness_tracks_the_first_element_child() {
    let mut host = test_host();
    let select = host.create_element("select");
    let text = host.create_text_node("label");
    let comment = host.create_comment("comment");
    let first = host.create_element("button");
    let second = host.create_element("button");
    let child = host.create_element("span");
    assert!(host.append_child(host.document_handle(), select));
    for node in [text, comment, first, second] {
        assert!(host.append_child(select, node));
    }
    assert!(host.append_child(first, child));
    assert!(!host.is_inert_in_document(select));
    assert!(host.is_inert_in_document(first));
    assert!(host.is_inert_in_document(child));
    assert!(!host.is_inert_in_document(second));

    let option = host.create_element("option");
    assert!(host.insert_before(select, option, Some(first)));
    assert!(!host.is_inert_in_document(first));
    assert!(!host.is_inert_in_document(child));
    assert!(host.insert_before(select, second, Some(option)));
    assert!(host.is_inert_in_document(second));
    assert!(!host.is_inert_in_document(first));
}

#[test]
fn top_layer_tracks_popover_reopening_and_implicit_removal_alongside_dialogs() {
    let mut host = test_host();
    let document = host.document_handle();
    let other = host.create_detached_html_document();
    host.mark_subtree_connected_preserving_owner_document(other);
    let dialog = host.create_element("dialog");
    let tip = host.create_element("div");
    assert!(host.append_child(document, dialog));
    assert!(host.append_child(document, tip));
    host.set_attribute(tip, "popover", "manual");
    host.set_attribute(dialog, "open", "");
    let layer = |host: &DomHost| {
        host.node(document)
            .unwrap()
            .as_document()
            .unwrap()
            .top_layer()
            .to_vec()
    };

    host.set_popover_open(tip, true);
    host.set_dialog_modal(dialog, true);
    assert_eq!(layer(&host), [tip, dialog]);
    host.set_popover_open(tip, false);
    host.set_popover_open(tip, true);
    assert_eq!(layer(&host), [dialog, tip]);
    assert_eq!(
        host.active_modal_dialog_for_document(document),
        Some(dialog)
    );

    host.set_attribute(tip, "popover", "MANUAL");
    host.set_attribute_ns(tip, Some("urn:test"), Some("x"), "popover", "auto");
    assert_eq!(layer(&host), [dialog, tip]);
    host.set_attribute(tip, "popover", "auto");
    assert_eq!(layer(&host), [dialog]);
    assert!(!host.is_in_top_layer(tip));
    host.set_popover_open(tip, true);
    assert!(host.remove_attribute_ns(tip, None, "popover"));
    assert_eq!(layer(&host), [dialog]);
    host.set_attribute(tip, "popover", "auto");
    host.set_popover_open(tip, true);
    assert!(host.append_child(other, tip));
    assert_eq!(layer(&host), [dialog]);
    assert!(!host.is_in_top_layer(tip));
}

#[test]
fn removing_modal_subtrees_clears_registration_and_inertness() {
    for shadow in [false, true] {
        let mut host = test_host();
        let document = host.document_handle();
        let container = host.create_element("div");
        assert!(host.append_child(document, container));
        let parent = if shadow {
            host.attach_shadow_root(container, "open").unwrap()
        } else {
            container
        };
        let dialog = host.create_element("dialog");
        let background = host.create_element("button");
        assert!(host.append_child(parent, dialog));
        assert!(host.append_child(parent, background));
        host.set_attribute(dialog, "open", "");
        assert!(host.set_dialog_modal(dialog, true));
        assert_eq!(
            host.active_modal_dialog_for_document(document),
            Some(dialog)
        );
        assert!(host.is_inert_in_document(background));

        assert!(host.remove_child(document, container));
        assert!(
            !host
                .node(dialog)
                .unwrap()
                .as_element()
                .unwrap()
                .dialog_modal()
        );
        assert!(
            host.node(dialog)
                .unwrap()
                .as_element()
                .unwrap()
                .has_attribute("open")
        );
        assert!(
            host.node(document)
                .unwrap()
                .as_document()
                .unwrap()
                .top_layer()
                .is_empty()
        );
        assert_eq!(host.active_modal_dialog_for_document(document), None);
        assert!(!host.is_inert_in_document(background));
    }
}

#[test]
fn modal_adoption_reopens_only_in_destination_document() {
    for explicit_removal in [false, true] {
        let mut host = test_host();
        let source = host.document_handle();
        let destination = host.create_detached_html_document();
        host.mark_subtree_connected_preserving_owner_document(destination);
        let dialog = host.create_element("dialog");
        let background = host.create_element("button");
        assert!(host.append_child(source, dialog));
        assert!(host.append_child(destination, background));
        host.set_attribute(dialog, "open", "");
        host.set_dialog_modal(dialog, true);
        if explicit_removal {
            assert!(host.remove_child(source, dialog));
        }
        assert!(host.append_child(destination, dialog));
        assert!(
            !host
                .node(dialog)
                .unwrap()
                .as_element()
                .unwrap()
                .dialog_modal()
        );
        assert!(
            host.node(source)
                .unwrap()
                .as_document()
                .unwrap()
                .top_layer()
                .is_empty()
        );
        assert_eq!(host.active_modal_dialog_for_document(destination), None);

        host.remove_attribute(dialog, "open");
        host.set_attribute(dialog, "open", "");
        host.set_dialog_modal(dialog, true);
        assert_eq!(host.active_modal_dialog_for_document(source), None);
        assert_eq!(
            host.active_modal_dialog_for_document(destination),
            Some(dialog)
        );
        assert!(host.is_inert_in_document(background));
    }
}

#[test]
fn atomic_move_preserves_modal_opening_and_priority() {
    for shadow in [false, true] {
        let mut host = test_host();
        let document = host.document_handle();
        let container = host.create_element("div");
        let destination = host.create_element("section");
        assert!(host.append_child(document, container));
        assert!(host.append_child(document, destination));
        let parent = if shadow {
            host.attach_shadow_root(container, "open").unwrap()
        } else {
            container
        };
        let dialog = host.create_element("dialog");
        assert!(host.append_child(parent, dialog));
        host.set_attribute(dialog, "open", "");
        host.set_dialog_modal(dialog, true);
        let opening = host
            .node(dialog)
            .unwrap()
            .as_element()
            .unwrap()
            .dialog_modal_generation();
        let top = host.create_element("dialog");
        assert!(host.append_child(document, top));
        host.set_attribute(top, "open", "");
        host.set_dialog_modal(top, true);

        assert!(
            host.insert_before_preserving_state_effects(destination, container, None)
                .did_change()
        );
        assert_eq!(
            host.node(dialog)
                .unwrap()
                .as_element()
                .unwrap()
                .dialog_modal_generation(),
            opening
        );
        assert!(
            host.node(dialog)
                .unwrap()
                .as_element()
                .unwrap()
                .dialog_modal()
        );
        assert_eq!(host.active_modal_dialog_for_document(document), Some(top));
        host.set_dialog_modal(top, false);
        assert_eq!(
            host.active_modal_dialog_for_document(document),
            Some(dialog)
        );

        // appendChild is an ordinary remove/insert, even within one Document.
        assert!(host.append_child(document, container));
        assert!(
            !host
                .node(dialog)
                .unwrap()
                .as_element()
                .unwrap()
                .dialog_modal()
        );
        assert_eq!(host.active_modal_dialog_for_document(document), None);
    }
}

#[test]
fn removing_only_open_attribute_does_not_run_dialog_removing_steps() {
    let mut host = test_host();
    let document = host.document_handle();
    let dialog = host.create_element("dialog");
    assert!(host.append_child(document, dialog));
    host.set_attribute(dialog, "open", "");
    host.set_dialog_modal(dialog, true);
    host.remove_attribute(dialog, "open");
    assert_eq!(host.last_open_dialog(document), None);
    assert_eq!(
        host.active_modal_dialog_for_document(document),
        Some(dialog)
    );
    assert!(
        host.node(dialog)
            .unwrap()
            .as_element()
            .unwrap()
            .dialog_modal()
    );
    assert_eq!(
        host.node(document)
            .unwrap()
            .as_document()
            .unwrap()
            .top_layer(),
        &[dialog]
    );
}
