use super::*;

// A namespaced attribute can have the same qualified name as an HTML attribute.
// Insert it first so a lookup by qualified name would pick the wrong value.
#[track_caller]
fn check_attributes(script: &str) {
    let mut vm = new_storage_html_test_vm("https://attribute-namespaces.test/");
    vm.eval(
        r#"
        const foreign = 'urn:other';
        function check(condition, message) {
            if (!condition) throw new Error(message);
        }
    "#,
    )
    .unwrap();
    vm.eval(script).unwrap();
}

#[test]
fn button_type_and_value_ignore_foreign_attributes() {
    check_attributes(
        r#"
        const form = document.body.appendChild(document.createElement('form'));
        const button = form.appendChild(document.createElement('button'));
        const seen = [];
        for (const name of ['submit', 'reset']) {
            form.addEventListener(name, e => { seen.push(e.type); e.preventDefault(); });
        }
        button.setAttributeNS(foreign, 'type', 'reset');
        button.setAttributeNS(foreign, 'value', 'foreign');
        check(button.type === 'submit' && button.value === '', 'button defaults');
        button.click();
        button.type = 'button';
        button.value = 'local';
        check(button.type === 'button' && button.value === 'local', 'local reflection');
        button.click();
        button.removeAttributeNS(null, 'type');
        button.removeAttributeNS(null, 'value');
        button.click();
        check(button.type === 'submit' && button.value === '', 'restored defaults');
        check(seen.join() === 'submit,submit', 'activation events ' + seen);
        check(button.getAttributeNS(foreign, 'type') === 'reset' &&
              button.getAttributeNS(foreign, 'value') === 'foreign', 'foreign values preserved');
    "#,
    );
}

#[test]
fn text_control_reflection_ignores_foreign_attribute_values() {
    check_attributes(
        r#"
        for (const [tag, type, fields] of [
            ['input', 'text', ['alt', 'accept', 'min', 'max', 'step', 'pattern', 'dirName', 'placeholder']],
            ['textarea', '', ['wrap', 'dirName', 'placeholder']],
            ['input', 'image', ['width', 'height']],
        ]) {
            const el = document.createElement(tag);
            if (type) el.type = type;
            for (const field of fields) {
                const attr = field.toLowerCase();
                const label = tag + '.' + field;
                const initial = el[field];
                el.setAttributeNS(foreign, attr, '17');
                check(el.getAttribute(attr) === '17' && el[field] === initial, label + ' default');
                el[field] = '22';
                check(String(el[field]) === '22' && el.getAttributeNS(null, attr) === '22', label + ' write');
                el.removeAttributeNS(null, attr);
                check(el[field] === initial && el.getAttributeNS(foreign, attr) === '17', label + ' removal');
            }
        }
    "#,
    );
}

#[test]
fn constraint_validation_uses_only_unqualified_attributes() {
    check_attributes(
        r#"
        for (const [tag, type, attr, rule, value, flag, initial] of [
            ['input', 'number', 'min', '20', '4', 'rangeUnderflow', false],
            ['input', 'number', 'max', '3', '4', 'rangeOverflow', false],
            ['input', 'number', 'step', '3', '4', 'stepMismatch', false],
            ['input', 'text', 'pattern', '[a-z]+', '4', 'patternMismatch', false],
            ['input', 'text', 'required', '', '', 'valueMissing', false],
            ['textarea', '', 'required', '', '', 'valueMissing', false],
            ['input', 'email', 'multiple', '', 'a@b,c@d', 'typeMismatch', true],
            ['input', 'text', 'readonly', '', '', 'willValidate', true],
            ['textarea', '', 'readonly', '', '', 'willValidate', true],
        ]) {
            const control = document.createElement(tag);
            if (type) control.type = type;
            control.value = value;
            const label = tag + ' ' + attr;
            const read = () => flag === 'willValidate' ? control.willValidate : control.validity[flag];
            check(read() === initial, label + ' initial');
            control.setAttributeNS(foreign, attr, rule);
            check(read() === initial, label + ' foreign');
            control.setAttributeNS(null, attr, rule);
            check(read() === !initial, label + ' local');
            control.removeAttributeNS(null, attr);
            check(read() === initial && control.getAttributeNS(foreign, attr) === rule, label + ' removal');
        }
    "#,
    );
}

#[tokio::test(flavor = "current_thread")]
async fn submission_action_ignores_foreign_attributes_on_form_and_submitter() {
    for (mutation, expected) in [
        ("", "https://action-source.test/form?"),
        (
            "button.formAction = '/override'",
            "https://action-source.test/override?",
        ),
        ("button.formAction = ''", "https://action-source.test/page?"),
    ] {
        let mut vm = new_storage_page_task_executor_test_vm("https://action-source.test/page");
        vm.eval(
            r#"
            const form = document.body.appendChild(document.createElement('form'));
            const button = form.appendChild(document.createElement('button'));
            form.setAttributeNS('urn:other', 'action', '');
            form.action = '/form';
            button.setAttributeNS('urn:other', 'formaction', '/foreign');
        "#,
        )
        .unwrap();
        vm.eval(mutation).unwrap();
        vm.eval("form.requestSubmit(button)").unwrap();
        assert!(vm.take_pending_location_navigation_with_seed().is_none());
        assert!(
            vm.run_one_dom_manipulation_body_for_test(
                crate::runtime::PageDomManipulationTestFamily::FormNavigation,
            )
            .await
            .unwrap()
        );
        let pending = vm
            .take_pending_location_navigation_with_seed()
            .expect("form navigation");
        assert_eq!(pending.url.as_str(), expected, "{mutation}");
    }
}

#[test]
fn form_owners_and_listed_controls_ignore_namespaced_form_attributes() {
    check_attributes(
        r#"
        class OwnerControl extends HTMLElement {
            static formAssociated = true;
            constructor() {
                super();
                this.internals = this.attachInternals();
            }
        }
        customElements.define('owner-control', OwnerControl);
        const outer = document.createElement('form');
        const other = document.createElement('form');
        other.id = 'explicit';
        document.body.append(outer, other);
        for (const tag of ['input', 'owner-control']) {
            const field = document.createElement(tag);
            const api = field.internals || field;
            function belongsTo(owner) {
                return api.form === owner &&
                    Array.from(outer.elements).includes(field) === (owner === outer) &&
                    Array.from(other.elements).includes(field) === (owner === other);
            }
            field.setAttributeNS(foreign, 'form', 'explicit');
            outer.append(field);
            check(belongsTo(outer), tag + ' implicit owner');
            field.setAttributeNS(null, 'form', 'explicit');
            check(belongsTo(other), tag + ' explicit owner');
            field.setAttributeNS(null, 'form', '');
            check(belongsTo(null), tag + ' empty form');
            field.removeAttributeNS(null, 'form');
            check(belongsTo(outer), tag + ' restored owner');
        }
    "#,
    );
}

#[test]
fn reset_restores_only_html_value_checked_and_selected_defaults() {
    check_attributes(
        r#"
        const form = document.body.appendChild(document.createElement('form'));
        form.innerHTML = '<input><input type="checkbox"><select><option>A</option><option>B</option></select>';
        const [text, box, select] = form.elements;
        text.setAttributeNS(foreign, 'value', 'foreign');
        text.setAttributeNS(null, 'value', 'original');
        box.setAttributeNS(foreign, 'checked', '');
        select.lastChild.setAttributeNS(foreign, 'selected', '');
        text.value = 'edited';
        box.checked = true;
        select.selectedIndex = 1;
        form.reset();
        check(text.value === 'original' && !box.checked && select.selectedIndex === 0, 'first reset');
        text.removeAttributeNS(null, 'value');
        box.setAttributeNS(null, 'checked', '');
        select.lastChild.setAttributeNS(null, 'selected', '');
        text.value = 'changed';
        box.checked = false;
        select.selectedIndex = 0;
        form.reset();
        check(text.value === '' && box.checked && select.selectedIndex === 1, 'reset after changes');
    "#,
    );
}

#[test]
fn input_stepping_uses_html_bounds_step_and_value_base() {
    check_attributes(
        r#"
        for (const [name, other, html, expected] of [
            ['step', '7', '2', '6'],
            ['min', '10', '0', '5'],
            ['max', '1', '20', '5'],
            ['value', '3', '2', '6'],
        ]) {
            const item = document.createElement('input');
            item.type = 'number';
            item.setAttributeNS(foreign, name, other);
            item.setAttributeNS(null, name, html);
            if (name === 'value') item.step = '2';
            item.value = '4';
            item.stepUp();
            check(item.value === expected, 'stepUp with ' + name);
            item.stepDown();
            check(item.value === '4', 'stepDown with ' + name);
        }
    "#,
    );
}

#[test]
fn label_control_and_click_follow_only_the_html_for_attribute() {
    check_attributes(
        r#"
        const label = document.createElement('label');
        const nested = document.createElement('input');
        const other = document.createElement('input');
        nested.type = other.type = 'checkbox';
        other.id = 'explicit';
        label.append(nested);
        document.body.append(label, other);
        label.setAttributeNS(foreign, 'for', other.id);
        label.click();
        check(label.control === nested && nested.labels[0] === label &&
              !other.labels.length && nested.checked && !other.checked, 'implicit activation');
        label.setAttributeNS(null, 'for', '');
        label.click();
        check(label.control === null && !nested.labels.length && !other.labels.length &&
              nested.checked && !other.checked, 'empty target');
        label.setAttributeNS(null, 'for', other.id);
        label.click();
        check(label.control === other && other.labels[0] === label && other.checked, 'explicit activation');
        label.removeAttributeNS(null, 'for');
        check(label.control === nested && nested.labels[0] === label && !other.labels.length, 'implicit target');
    "#,
    );
}

#[test]
fn input_list_uses_the_html_attribute_within_its_own_tree_scope() {
    check_attributes(
        r#"
        const host = document.body.appendChild(document.createElement('div'));
        const outer = document.body.appendChild(document.createElement('datalist'));
        outer.id = 'choices';
        const root = host.attachShadow({ mode: 'open' });
        root.innerHTML = '<input><datalist id="wrong"></datalist><datalist id="choices"></datalist>';
        const field = root.firstChild;
        const choices = root.lastChild;
        field.setAttributeNS(foreign, 'list', 'wrong');
        check(field.list === null, 'foreign list');
        field.setAttributeNS(null, 'list', 'choices');
        check(field.list === choices, 'shadow-local association');
        field.type = 'password';
        check(field.list === null, 'password field');
        field.type = 'text';
        choices.remove();
        check(field.list === null, 'no fallback to outer document');
        root.append(choices);
        check(field.list === choices, 'restored association');
        field.removeAttributeNS(null, 'list');
        check(field.list === null, 'removed list');
    "#,
    );
}

#[test]
fn slot_name_lookup_ignores_foreign_attributes_during_redistribution() {
    check_attributes(
        r#"
        const host = document.body.appendChild(document.createElement('div'));
        const root = host.attachShadow({ mode: 'open' });
        root.innerHTML = '<slot></slot><slot name="named"></slot>';
        const [first, second] = root.children;
        const a = document.createElement('i');
        const b = document.createElement('b');
        b.slot = 'named';
        host.append(a, b);
        function initial() {
            return a.assignedSlot === first && b.assignedSlot === second &&
                first.assignedNodes()[0] === a && second.assignedElements()[0] === b;
        }
        first.setAttributeNS(foreign, 'name', 'named');
        check(initial(), 'foreign name');
        first.setAttributeNS(null, 'name', 'named');
        check(a.assignedSlot === null && b.assignedSlot === first &&
              first.assignedElements()[0] === b && !second.assignedNodes().length, 'duplicate slot names');
        first.removeAttributeNS(null, 'name');
        check(initial(), 'restored slot names');
    "#,
    );
}

#[test]
fn id_indexes_and_selector_matching_ignore_foreign_ids() {
    check_attributes(
        r#"
        for (const root of [document, document.createDocumentFragment()]) {
            const element = document.createElement('div');
            element.setAttributeNS(foreign, 'id', 'foreign');
            (root.body || root).append(element);
            check(!root.getElementById('foreign') && !element.matches('#foreign'), 'foreign ID');
            element.setAttributeNS(null, 'id', 'real');
            check(element.id === 'real' && root.getElementById('real') === element &&
                  element.matches('#real') && !root.querySelector('#foreign'), 'local ID');
            element.id = 'updated';
            check(!root.getElementById('real') && root.getElementById('updated') === element, 'updated ID');
            element.removeAttributeNS(null, 'id');
            check(!root.getElementById('updated') && !root.getElementById('foreign') &&
                  element.getAttributeNS(foreign, 'id') === 'foreign', 'removed ID');
            element.remove();
        }
    "#,
    );
}

#[test]
fn file_chooser_multiplicity_tracks_the_html_attribute_only() {
    let mut vm = new_parsed_test_vm(
        "https://file-input-multiple.test/",
        r#"<html><body><input id="picker" type="file"></body></html>"#,
    );
    let lifecycle = crate::runtime::RendererDocumentLifecycleJournalHandle::new_initial(
        crate::runtime::PageId::new_for_testing(93),
    );
    vm.set_root_document_lifecycle(lifecycle);
    for (mutation, expected) in [
        ("field.setAttributeNS('urn:other', 'multiple', '')", false),
        ("field.setAttributeNS(null, 'multiple', '')", true),
        ("field.removeAttributeNS(null, 'multiple')", false),
    ] {
        vm.eval(&format!(
            "(() => {{ const field = document.getElementById('picker'); {mutation}; field.click(); }})()"
        )).unwrap();
        let requests = vm.take_pending_file_chooser_activations();
        assert_eq!(requests.len(), 1, "{mutation}");
        assert_eq!(requests[0].allow_multiple(), expected, "{mutation}");
    }
}
