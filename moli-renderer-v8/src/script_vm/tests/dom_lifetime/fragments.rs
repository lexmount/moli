use super::*;

#[test]
fn oilpan_fragment_splice_preserves_old_snapshots_and_all_reparented_pages() {
    let mut vm = detached_vm();
    vm.eval(
        r#"
        document.body.innerHTML = '<section><b></b><i></i></section>';
        globalThis.fragment = document.createDocumentFragment();
        for (let i = 0; i < 600; i++) fragment.appendChild(document.createElement('span'));
        globalThis.mid = fragment.firstChild;
        for (let i = 0; i < 300; i++) mid = mid.nextSibling;
        mid.marker = 42;
        "#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    let before = vm._context_host.borrow().dom_host().dom().clone();
    let source = before
        .nodes()
        .find(|node| node.is_document_fragment() && node.first_child().is_some())
        .unwrap()
        .id();
    let rows = before.child_ids(source).collect::<Vec<_>>();
    assert_eq!(rows.len(), 600);
    let parent = before
        .nodes()
        .find(|node| node.is_html_element_named("section"))
        .unwrap()
        .id();
    let first = before.first_child(parent).unwrap();
    let last = before.last_child(parent).unwrap();
    vm.eval(
        r#"
        const target = document.body.firstChild;
        target.insertBefore(fragment, target.lastChild);
        "#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    let after = vm._context_host.borrow().dom_host().dom().clone();
    assert!(after.first_child(source).is_none());
    assert!(after.last_child(source).is_none());
    let expected = std::iter::once(first)
        .chain(rows.iter().copied())
        .chain([last]);
    assert!(after.child_ids(parent).eq(expected.clone()));
    assert!(after.child_ids_reversed(parent).eq(expected.rev()));
    for row in rows {
        assert_eq!(before.parent_node(row), Some(source));
        assert_eq!(after.parent_node(row), Some(parent));
    }
    assert!(before.child_ids(parent).eq([first, last]));
    assert_eq!(
        vm.eval("mid.parentNode === target && mid.marker === 42")
            .unwrap(),
        "true"
    );
}
