use super::*;

fn check_cases(script: &str, expected: usize) {
    let mut vm = new_storage_page_task_executor_test_vm("https://dom-cases.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    assert_eq!(vm.eval(script).unwrap(), expected.to_string());
}

#[test]
fn node_replacement() {
    check_cases(include_str!("node_replacement.js"), 6336);
}

#[test]
fn child_node_conversion() {
    check_cases(include_str!("child_node_conversion.js"), 440);
}

#[test]
fn form_owner_changes() {
    check_cases(include_str!("form_owner_changes.js"), 20);
}

#[test]
fn option_values() {
    check_cases(include_str!("option_values.js"), 130);
}

#[test]
fn xml_markup_getters_validate_emitted_namespace_declarations() {
    check_cases(
        r#"
    (() => {
        const doc = document.implementation.createDocument(null, 'root');
        const root = () => doc.createElement('root');
        const xmlnsNS = 'http://www.w3.org/2000/xmlns/';
        const xmlNS = 'http://www.w3.org/XML/1998/namespace';
        const serializer = new XMLSerializer();
        const invalid = 'InvalidStateError';
        const cases = [
          ['namespace-character', () => doc.createElementNS('urn:\f', 'p:root'), invalid, '<p:root xmlns:p="urn:\f"/>'],
          ['prefixed-undeclaration', () => { const node = root(); node.setAttributeNS(xmlnsNS, 'xmlns:p', ''); return node; }, invalid, '<root xmlns:p=""/>'],
          ['reserved-namespace-declaration', () => { const node = root(); node.setAttributeNS(xmlnsNS, 'xmlns:p', xmlnsNS); return node; }, invalid, `<root xmlns:p="${xmlnsNS}"/>`],
          ['skipped-xml-declaration', () => { const node = root(); node.setAttributeNS(xmlnsNS, 'xmlns:p', xmlNS); return node; }, '<root/>', '<root/>'],
        ];
        function read(action) {
            try { return action(); }
            catch (error) {
                if (error instanceof DOMException && error.code === 11) return error.name;
                throw error;
            }
        }
        for (const [name, make, expected, permissive] of cases) {
            const node = make();
            const parent = root();
            parent.appendChild(node);
            if (read(() => node.outerHTML) !== expected ||
                read(() => parent.innerHTML) !== expected ||
                serializer.serializeToString(node) !== permissive) throw new Error(name);
        }
        return cases.length;
    })()
    "#,
        4,
    );
}

#[test]
fn xml_fragments() {
    check_cases(include_str!("xml_fragments.js"), 266);
}

#[test]
fn invalid_input_values() {
    check_cases(include_str!("invalid_input_values.js"), 36);
}

#[test]
fn token_list_operations() {
    check_cases(include_str!("token_list_operations.js"), 4848);
}

#[test]
fn svg_element_receivers() {
    check_cases(include_str!("svg_element_receivers.js"), 10638);
}

#[test]
fn document_node_realms() {
    check_cases(include_str!("document_node_realms.js"), 816);
}

#[test]
fn attribute_nodes() {
    check_cases(include_str!("attribute_nodes.js"), 350);
}

#[test]
fn xml_node_serialization() {
    check_cases(include_str!("xml_node_serialization.js"), 1376);
}

#[test]
fn bulk_removal_boundaries() {
    check_cases(include_str!("bulk_removal_boundaries.js"), 16);
}

#[test]
fn text_content_records() {
    check_cases(include_str!("text_content_records.js"), 8);
}

#[test]
fn text_control_values() {
    check_cases(include_str!("text_control_values.js"), 2664);
}

#[test]
fn element_method_realms() {
    check_cases(include_str!("element_method_realms.js"), 2208);
}

#[test]
fn svg_transform_lists() {
    check_cases(include_str!("svg_transform_lists.js"), 6804);
}

#[test]
fn svg_href_reflection() {
    check_cases(include_str!("svg_href_reflection.js"), 2574);
}

#[test]
fn token_list_receivers() {
    check_cases(include_str!("token_list_receivers.js"), 196);
}

#[test]
fn attribute_mutation_snapshots() {
    check_cases(include_str!("attribute_mutation_snapshots.js"), 1022);
}

#[test]
fn canvas_patterns() {
    check_cases(include_str!("canvas_patterns.js"), 288);
}

#[test]
fn canvas_gradients() {
    check_cases(include_str!("canvas_gradients.js"), 232);
}

#[test]
fn canvas_clip_arguments() {
    check_cases(include_str!("canvas_clip_arguments.js"), 168);
}

#[test]
fn canvas_draw_image() {
    check_cases(include_str!("canvas_draw_image.js"), 256);
}

#[test]
fn xml_prefix_bindings() {
    check_cases(include_str!("xml_prefix_bindings.js"), 4614);
}

#[test]
fn svg_list_operations() {
    check_cases(include_str!("svg_list_operations.js"), 5670);
}

#[test]
fn path2d_round_rect() {
    check_cases(include_str!("path2d_round_rect.js"), 72);
}

#[test]
fn canvas_context_stack() {
    check_cases(include_str!("canvas_context_stack.js"), 36);
}

#[test]
fn image_bitmap_clone_errors() {
    check_cases(include_str!("image_bitmap_clone_errors.js"), 28);
}

#[test]
fn offscreen_canvas_clone_errors() {
    check_cases(include_str!("offscreen_canvas_clone_errors.js"), 24);
}

#[test]
fn normalize_text_runs() {
    check_cases(include_str!("normalize_text_runs.js"), 109);
}

#[test]
fn xml_character_serialization() {
    check_cases(include_str!("xml_character_serialization.js"), 468);
}

#[test]
fn native_constructors() {
    check_cases(include_str!("native_constructors.js"), 171);
}

#[test]
fn html_markup_getters() {
    check_cases(include_str!("html_markup_getters.js"), 1140);
}

#[test]
fn ordinary_xmlns() {
    check_cases(include_str!("ordinary_xmlns.js"), 3760);
}

#[test]
fn input_value_modes() {
    check_cases(include_str!("input_value_modes.js"), 264);
}

#[test]
fn canvas_compositing() {
    check_cases(include_str!("canvas_compositing.js"), 680);
}

#[test]
fn canvas_clip_state() {
    check_cases(include_str!("canvas_clip_state.js"), 56);
}

#[test]
fn draw_image_arguments() {
    check_cases(include_str!("draw_image_arguments.js"), 208);
}

#[test]
fn attribute_argument_order() {
    check_cases(include_str!("attribute_argument_order.js"), 464);
}

#[test]
fn script_insertion_owners() {
    check_cases(include_str!("script_insertion_owners.js"), 168);
}

#[test]
fn media_handler_accessors() {
    check_cases(include_str!("media_handler_accessors.js"), 120);
}

#[test]
fn canvas_shadow_pixels() {
    check_cases(include_str!("canvas_shadow_pixels.js"), 32);
}

#[test]
fn svg_rotation_items() {
    check_cases(include_str!("svg_rotation_items.js"), 12);
}

#[test]
fn canvas_attribute_receivers() {
    check_cases(include_str!("canvas_attribute_receivers.js"), 16);
}

#[test]
fn attribute_observer_delivery_drains_the_old_value_queue() {
    let mut vm = new_storage_page_task_executor_test_vm("https://dom-cases.test/");
    vm.eval(
        r#"
        document.body.innerHTML = '<iframe id=child></iframe>';
        const values = ['', 'plain', '\0', '\ufffd', '😀'];
        const observed = [window, document.getElementById('child').contentWindow].map(w => {
          const delivered = [], target = w.document.createElement('div');
          const observer = new w.MutationObserver(records => delivered.push(...records));
          observer.observe(target, {attributes: true, attributeOldValue: true});
          for (const value of values) target.setAttribute('data-value', value);
          target.removeAttribute('data-value');
          return {delivered, observer};
        });
    "#,
    )
    .unwrap();
    let result = vm
        .eval(
            r#"
        observed.every(({delivered, observer}) => {
          const records = observer.takeRecords();
          observer.disconnect();
          return records.length === 0 &&
            JSON.stringify(delivered.map(r => r.oldValue)) === JSON.stringify([null, ...values]);
        })
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn active_frame_target_dispatch() {
    check_cases(include_str!("active_frame_target_dispatch.js"), 22);
}

#[test]
fn popup_window_handler_ownership() {
    check_cases(include_str!("popup_window_handler_ownership.js"), 128);
}
