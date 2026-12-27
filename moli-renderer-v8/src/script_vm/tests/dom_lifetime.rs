use super::*;
use crate::native_bridge::build_static_handle_node_list_wrapper;
use std::sync::Arc;

#[test]
fn child_collections_survive_gc_with_their_owner_and_keep_expandos() {
    let mut vm = new_parsed_test_vm("https://children.test/", "<!doctype html><body></body>");
    vm.eval(
        r#"
        const parentElement = document.createElement('div');
        parentElement.innerHTML = 'text<span></span>';
        document.body.append(parentElement);
        parentElement.children.mark = 'elements';
        parentElement.childNodes.mark = 'nodes';
        const elements = new WeakRef(parentElement.children);
        const nodes = new WeakRef(parentElement.childNodes);
        parentElement.remove();
    "#,
    )
    .unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    let result = vm
        .eval(
            r#"(() => {
        document.body.append(parentElement);
        parentElement.append(document.createElement('a'));
        const frozen = Object.freeze(document.createElement('div'));
        return [
            parentElement.children === elements.deref(),
            parentElement.childNodes === nodes.deref(),
            parentElement.children.mark, parentElement.childNodes.mark,
            parentElement.children.length, parentElement.childNodes.length,
            frozen.children === frozen.children, frozen.childNodes === frozen.childNodes
        ].join('|');
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "true|true|elements|nodes|2|3|true|true");
}

#[test]
fn static_node_list_owns_the_original_snapshot_until_gc_or_shutdown() {
    for collect in [true, false] {
        let weak = {
            let mut vm = new_parsed_test_vm(
                "https://snapshot.test/",
                "<!doctype html><body><span></span></body>",
            );
            let weak = vm
                .with_default_context_scope_and_checkpoint_for_test(|scope, host| {
                    let body = unsafe { &*host }.dom_host().document_body_handle().unwrap();
                    let document = unsafe { &*host }.dom_host().document_handle();
                    let nodes: Arc<[DomHandle]> = Arc::from([body, document]);
                    let weak = Arc::downgrade(&nodes);
                    let runtime =
                        crate::common_runtime::CommonRuntimeState::from_scope(scope).unwrap();
                    let before = runtime.finalizer_count();
                    let one: Arc<[DomHandle]> = Arc::from([body]);
                    let single = build_static_handle_node_list_wrapper(scope, host, Some(&one));
                    assert_eq!(Arc::strong_count(&one), 1);
                    let empty = build_static_handle_node_list_wrapper(scope, host, None);
                    assert_ne!(single, empty);
                    assert_eq!(runtime.finalizer_count(), before);
                    let list = build_static_handle_node_list_wrapper(scope, host, Some(&nodes));
                    drop(nodes);
                    assert_eq!(runtime.finalizer_count(), before + 1);
                    assert_ne!(list, empty);
                    assert_eq!(weak.strong_count(), 1);
                    let global = scope.get_current_context().global(scope);
                    let name = crate::util::v8str(scope, "saved");
                    assert_eq!(global.set(scope, name.into(), list.into()), Some(true));
                    Ok(weak)
                })
                .unwrap();
            vm.collect_renderer_document_isolate_garbage().unwrap();
            assert_eq!(weak.strong_count(), 1);
            assert_eq!(
                vm.eval("saved.item(0) === document.body && saved[1] === document")
                    .unwrap(),
                "true"
            );
            if collect {
                vm.eval("saved = null").unwrap();
                vm.collect_renderer_document_isolate_garbage().unwrap();
                assert!(
                    weak.upgrade().is_none(),
                    "GC must release the backing slice"
                );
            }
            weak
        };
        assert!(
            weak.upgrade().is_none(),
            "isolate teardown must release the backing slice"
        );
    }
}

#[test]
fn unread_snapshot_keeps_removed_nodes_across_collection_and_reattachment() {
    let mut vm = new_parsed_test_vm("https://snapshot.test/", "<!doctype html><body></body>");
    vm.eval(
        r#"(() => {
        const observer = new MutationObserver(() => {});
        const tree = document.createElement("section");
        const node = document.createElement("span");
        tree.appendChild(node);
        node.tag = 37;
        document.body.append(tree, document.createElement("b"));
        observer.observe(document.body, {childList:true});
        document.body.replaceChildren();
        globalThis.list = observer.takeRecords()[0].removedNodes;
        observer.disconnect();
    })()"#,
    )
    .unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
        const node = list.item(0);
        document.body.appendChild(node);
        return node === list[0] && node === document.body.firstChild &&
            node.firstChild.tag === 37 && list.length === 2 &&
            list[1].localName === "b" && list.item(2) === null;
    })()"#
        )
        .unwrap(),
        "true"
    );
}
