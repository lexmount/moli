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
    check_cases(include_str!("xml_fragments.js"), 252);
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
    check_cases(include_str!("xml_node_serialization.js"), 1100);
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
    check_cases(include_str!("svg_href_reflection.js"), 2508);
}

#[test]
fn token_list_receivers() {
    check_cases(include_str!("token_list_receivers.js"), 196);
}

#[test]
fn attribute_mutation_snapshots() {
    check_cases(include_str!("attribute_mutation_snapshots.js"), 1020);
}

#[test]
fn canvas_patterns() {
    check_cases(include_str!("canvas_patterns.js"), 288);
}

#[test]
fn canvas_gradients() {
    check_cases(include_str!("canvas_gradients.js"), 192);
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
