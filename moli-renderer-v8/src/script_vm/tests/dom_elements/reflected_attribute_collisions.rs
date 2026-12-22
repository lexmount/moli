use super::*;

#[test]
fn reflection_keeps_foreign_attribute_identity_across_documents() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm.eval(r##"
        (() => {
            const failures = [];
            for (const [label, doc] of [
                ['live', document],
                ['windowless', document.implementation.createHTMLDocument('')],
                ['parsed', new DOMParser().parseFromString('<body></body>', 'text/html')],
            ]) {
                const ns = 'urn:reflection-test';
                for (const [tag, property, attr, value] of [
                    ['ol','start','start', -4], ['textarea','cols','cols', 11],
                    ['input','size','size', 17], ['select','size','size', 5],
                    ['td','colSpan','colspan', 1400], ['td','rowSpan','rowspan', 0],
                    ['canvas','width','width', 13], ['marquee','vspace','vspace', 8],
                    ['div','hidden','hidden', true], ['button','disabled','disabled', true],
                    ['form','noValidate','novalidate', true], ['option','defaultSelected','selected', true],
                ]) {
                    const node = doc.createElement(tag), reference = doc.createElement(tag);
                    const key = label + ':' + tag + '.' + property;
                    node.setAttributeNS(ns, attr, '23');
                    const foreign = node.getAttributeNodeNS(ns, attr);
                    if (node.getAttribute(attr) !== '23' || node[property] !== reference[property]) {
                        failures.push(key + ':lookup');
                    }
                    const observer = new MutationObserver(() => {});
                    observer.observe(node, {attributes:true, attributeOldValue:true});
                    node[property] = value;
                    reference[property] = value;
                    if (node[property] !== reference[property] || node.getAttributeNS(null,attr) === null ||
                        node.getAttributeNS(null,attr) !== reference.getAttributeNS(null,attr)) {
                        failures.push(key + ':set');
                    }
                    const records = observer.takeRecords();
                    if (records.length !== 1 || records[0].attributeName !== attr ||
                        records[0].attributeNamespace !== null || records[0].oldValue !== null) {
                        failures.push(key + ':mutation');
                    }
                    observer.disconnect();
                    if (value === true) {
                        node[property] = false;
                        if (node[property] || node.hasAttributeNS(null,attr)) failures.push(key + ':remove');
                    }
                    if (foreign !== node.getAttributeNodeNS(ns, attr) || foreign.value !== '23') {
                        failures.push(key + ':identity');
                    }
                }
            }
            return failures.join(',');
        })()
    "##).unwrap();
    assert_eq!(result, "");
}

#[test]
fn boolean_reflection_uses_html_presence_across_lists_and_controls() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm.eval(r##"
        (() => {
            for (const [tag, key, attr] of [['ol','reversed','reversed'],['optgroup','disabled','disabled'],
                    ['input','readOnly','readonly'],['textarea','required','required'],
                    ['button','disabled','disabled'],['select','multiple','multiple'],['option','defaultSelected','selected']]) {
                const node = document.createElement(tag);
                node.setAttributeNS('urn:example', 'x:' + attr, 'true');
                if (node[key]) return false;
                node.setAttribute(attr, 'false');
                if (!node[key]) return false;
                node[key] = false;
                if (node.hasAttributeNS(null, attr) || !node.hasAttributeNS('urn:example', attr)) return false;
            }
            return true;
        })()
    "##).unwrap();
    assert_eq!(result, "true");
}
