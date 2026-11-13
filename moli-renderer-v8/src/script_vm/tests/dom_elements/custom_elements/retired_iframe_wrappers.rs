use super::*;

#[test]
fn wrappers_created_after_iframe_teardown_are_weakly_cached() {
    for loaded_srcdoc in [false, true] {
        let mut vm = inactive_document_test_vm(loaded_srcdoc);
        vm.eval(
            r#"
            globalThis.retainedDocument = registryFrame.contentDocument;
            globalThis.retainedBody = retainedDocument.body;
            globalThis.retainedChildren = retainedBody.children;
            globalThis.retainedNode = retainedDocument.createElement('div');
            retainedNode.marker = {};
            globalThis.retainedMarker = retainedNode.marker;
            retainedBody.appendChild(retainedNode);
            registryFrame.remove();
            "#,
        )
        .unwrap();
        vm.drain_pending_child_frame_work_for_test();
        vm.eval(
            r#"
            globalThis.afterRemoval = retainedDocument.createElement('section');
            globalThis.afterChildren = afterRemoval.children;
            afterRemoval.appendChild(retainedDocument.createElement('span'));
            globalThis.weakAfterRemoval = new WeakRef(afterChildren[0]);
            globalThis.weakCollection = new WeakRef(afterRemoval.childNodes);
            "#,
        )
        .unwrap();
        vm.renderer_document_isolate
            .clone()
            .with_entered_renderer_document_isolate(|isolate| {
                isolate.clear_kept_objects();
                isolate.low_memory_notification();
                Ok(())
            })
            .unwrap();
        assert_eq!(
            vm.eval(
                r#"JSON.stringify({
                  document: retainedNode.ownerDocument === retainedDocument,
                  body: retainedDocument.body === retainedBody,
                  children: retainedBody.children === retainedChildren,
                  node: retainedChildren[0] === retainedNode,
                  expando: retainedChildren[0].marker === retainedMarker,
                  liveCollection: afterRemoval.children === afterChildren,
                  collected: weakAfterRemoval.deref() === undefined && weakCollection.deref() === undefined,
                  recreated: afterChildren[0] === afterRemoval.childNodes[0] &&
                             afterChildren[0].localName === 'span'

                })"#,
            )
            .unwrap(),
            r#"{"document":true,"body":true,"children":true,"node":true,"expando":true,"liveCollection":true,"collected":true,"recreated":true}"#,
            "loaded_srcdoc={loaded_srcdoc}"
        );
    }
}
