use super::declarative_receivers::check_window_members;

#[test]
fn window_collection_backing_stores_share_their_own_intrinsic_prototype() {
    check_window_members(
        r#"
        const doc = other.document;
        const div = doc.body.appendChild(doc.createElement('div'));
        div.innerHTML = '<i></i>'.repeat(1001);
        const {NodeList, HTMLCollection} = other;
        const lists = [div.childNodes, div.querySelectorAll('i'), div.querySelectorAll(':first-child')];
        const elements = div.children;
        const first = div.firstChild;
        for (const list of lists) {
            assert(Object.getPrototypeOf(list) === NodeList.prototype, 'node prototype');
            assert(list[0] === first && list.item(0) === first, 'index');
            check(realm, list, realm.NodeList.prototype.item);
        }
        assert(Object.getPrototypeOf(elements) === HTMLCollection.prototype, 'element prototype');
        assert(lists[0] === div.childNodes && elements === div.children, 'live identity');
        first.remove();
        assert(lists[0][0] === div.firstChild && elements[0] === div.firstChild, 'live index');
        for (const snapshot of lists.slice(1)) {
            assert(snapshot[0] === first && snapshot.item(0) === first, 'snapshot after mutation');
        }
        div.remove();
        "#,
    );
}

#[test]
fn window_node_lists_keep_receiver_identity_for_every_layout() {
    check_window_members(
        r#"
        const doc = other.document;
        const form = doc.body.appendChild(doc.createElement('form'));
        form.innerHTML = '<input type="radio" name="g" value="a" checked><input type="radio" name="g" value="b">';
        const group = form.elements.namedItem('g');
        const parsed = new other.DOMParser().parseFromString('<b></b>', 'text/html');
        const many = doc.createElement('div');
        many.innerHTML = '<i></i>'.repeat(1001);
        const proto = realm.NodeList.prototype;
        const length = Object.getOwnPropertyDescriptor(proto, 'length').get;
        const value = Object.getOwnPropertyDescriptor(realm.RadioNodeList.prototype, 'value');
        assert(Object.getPrototypeOf(group) === other.RadioNodeList.prototype, 'radio prototype');
        for (const list of [form.childNodes, form.querySelectorAll('input'), group,
                            parsed.querySelectorAll('b'), many.querySelectorAll('i')]) {
            check(realm, list, length);
            check(realm, list, proto.item);
            const n = list.length;
            const first = list[0];
            Object.setPrototypeOf(list, null);
            assert(length.call(list) === n && proto.item.call(list, 0) === first, 'borrow');
            assert(proto.item.call(list, n) === null, 'bounds');
        }
        value.set.call(group, 'b');
        assert(value.get.call(group) === 'b' && form.lastChild.checked, 'radio selection');
        assert(proto.values.call({0: 12, length: 1}).next().value === 12, 'generic iterator');
        form.remove();
        "#,
    );
}

#[test]
fn window_html_collection_members_keep_distinct_form_and_option_receivers() {
    check_window_members(
        r#"
        const doc = other.document;
        const form = doc.body.appendChild(doc.createElement('form'));
        form.innerHTML = '<input id="some"><select name="field"><option>A</option><option>B</option></select>';
        const controls = form.elements;
        const field = form.lastChild;
        const options = field.options;
        const proto = realm.HTMLCollection.prototype;
        const optionProto = realm.HTMLOptionsCollection.prototype;
        const get = Object.getOwnPropertyDescriptor(proto, 'length').get;
        const named = realm.HTMLFormControlsCollection.prototype.namedItem;
        const selected = Object.getOwnPropertyDescriptor(optionProto, 'selectedIndex');
        for (const [list, kind] of [[form.children, 'HTMLCollection'],
            [controls, 'HTMLFormControlsCollection'], [options, 'HTMLOptionsCollection']]) {
            assert(Object.getPrototypeOf(list) === other[kind].prototype, kind);
            for (const fn of [get, proto.item, proto.namedItem]) check(realm, list, fn);
            if (list === controls) check(realm, list, named);
            if (list === options) {
                for (const fn of [selected.get, selected.set, optionProto.add, optionProto.remove]) check(realm, list, fn);
            }
            const first = list[0];
            Object.setPrototypeOf(list, null);
            assert(get.call(list) === 2 && proto.item.call(list, 0) === first, kind + ' index');
        }
        assert(named.call(controls, 'field') === field, 'named control');
        selected.set.call(options, 1);
        assert(selected.get.call(options) === 1 && field.selectedIndex === 1, 'selection');
        optionProto.remove.call(options, 0);
        assert(get.call(options) === 1 && options[0].text === 'B', 'remove');
        form.remove();
        "#,
    );
}

#[test]
fn window_document_all_is_still_callable_and_undetectable_with_receiver_signatures() {
    check_window_members(
        r#"
        const doc = other.document;
        const all = doc.all;
        const proto = realm.HTMLAllCollection.prototype;
        const get = Object.getOwnPropertyDescriptor(proto, 'length').get;
        assert(all === doc.all && typeof all === 'undefined' && !all && all == null && all !== undefined, 'HTMLDDA');
        assert(Object.getPrototypeOf(all) === other.HTMLAllCollection.prototype, 'all prototype');
        for (const fn of [get, proto.item, proto.namedItem]) check(realm, all, fn);
        const before = get.call(all);
        const node = doc.body.appendChild(doc.createElement('div'));
        node.id = 'all-entry';
        assert(get.call(all) === before + 1 && proto.item.call(all, 0) === doc.documentElement, 'index');
        assert(proto.namedItem.call(all, node.id) === node && all(node.id) === node, 'name');
        const original = Object.getPrototypeOf(all);
        try {
            Object.setPrototypeOf(all, null);
            assert(all(0) === doc.documentElement && all[0] === all(0), 'call');
            assert(get.call(all) === before + 1 && proto.item.call(all, node.id) === node, 'detached');
        } finally {
            Object.setPrototypeOf(all, original);
            node.remove();
        }
        assert(get.call(all) === before && all('all-entry') === null, 'live');
        "#,
    );
}

#[test]
fn window_detached_snapshots_read_length_before_any_index_access() {
    check_window_members(
        r#"
        const parser = new other.DOMParser();
        const bad = parser.parseFromString('<unclosed>', 'application/xhtml+xml');
        const errors = bad.getElementsByTagName('parsererror');
        assert(errors.length === 1, 'XML error collection length');
        assert(bad.getElementsByTagName('missing').length === 0, 'empty HTMLCollection');
        const xml = parser.parseFromString('<root><a/><a/></root>', 'application/xml');
        assert(xml.getElementsByTagName('a').length === 2, 'XML collection length');
        assert(xml.querySelectorAll('a').length === 2, 'XML NodeList length');
        assert(xml.querySelectorAll('missing').length === 0, 'empty NodeList');
        "#,
    );
}
