use super::*;
use crate::dom::native::DocumentReadyState;

#[test]
fn reporting_loading_for_another_parser_script_preserves_readiness_promises() {
    let mut vm = new_storage_test_vm("https://document-readiness.test/");
    vm.set_document_ready_state(DocumentReadyState::Loading)
        .unwrap();
    vm.eval("const pending = [document.parsed, document.contentLoaded, document.loaded]")
        .expect("observe loading document");
    vm.set_document_ready_state(DocumentReadyState::Loading)
        .unwrap();
    assert_eq!(
        vm.eval("pending[0] === document.parsed && pending[1] === document.contentLoaded && pending[2] === document.loaded")
            .unwrap(),
        "true"
    );
}

#[test]
fn windowless_document_readiness_is_stable_until_each_open() {
    let mut vm = new_parsed_test_vm("https://document-readiness.test/", "<!doctype html><body>");
    vm.eval(
        r#"
        const doc = document.implementation.createHTMLDocument('');
        const names = ['parsed', 'contentLoaded', 'loaded'];
        const log = [];
        function observe(label) {
            return names.map(name => {
                const promise = doc[name];
                if (!(promise instanceof Promise) || doc[name] !== promise ||
                    !Document.prototype[Symbol.unscopables][name]) throw new Error(name);
                promise.then(value => log.push(value === undefined ? label + name : 'wrong result'));
                return promise;
            });
        }
        const complete = observe('initial-');
        doc.open();
        const abandoned = observe('abandoned-');
        doc.open();
        const current = observe('current-');
        if (new Set([...complete, ...abandoned, ...current]).size !== 9)
            throw new Error('each open must replace all three promises');
        doc.dispatchEvent(new Event('DOMContentLoaded'));
        doc.dispatchEvent(new Event('load'));
        "#,
    )
    .expect("observe successive input streams");
    assert_eq!(
        vm.eval("log.join(',')").unwrap(),
        "initial-parsed,initial-contentLoaded,initial-loaded"
    );
    vm.eval("doc.close()").expect("close the last stream");
    assert_eq!(
        vm.eval("log.slice(3).join(',')").unwrap(),
        "current-parsed,current-contentLoaded,current-loaded"
    );
}

#[test]
fn reading_parsed_without_a_reaction_keeps_child_close_synchronous() {
    let mut vm = new_storage_test_vm("https://child-document-readiness.test/");
    let result = vm
        .eval(
            r#"
            const frame = document.createElement('iframe');
            (document.body || document.documentElement || document).appendChild(frame);
            const doc = frame.contentDocument;
            doc.open();
            const parsed = doc.parsed;
            let state;
            doc.addEventListener('DOMContentLoaded', () => { state = doc.readyState; });
            doc.close();
            [parsed === doc.parsed, state, doc.readyState].join(',')
            "#,
        )
        .unwrap();
    assert_eq!(result, "true,interactive,complete");
}

#[tokio::test]
async fn child_document_readiness_survives_reopening_inside_dom_content_loaded() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_page_task_executor_test_vm_with_loader(
        "https://child-document-readiness.test/",
        &loader,
    );
    vm.eval(
        r#"
        const frame = document.createElement('iframe');
        const log = [];
        function observe(doc, label) {
            for (const name of ['parsed', 'contentLoaded', 'loaded']) {
                const getter = Object.getOwnPropertyDescriptor(Document.prototype, name).get;
                const promise = getter.call(doc);
                if (!(promise instanceof frame.contentWindow.Promise) || promise !== doc[name])
                    throw new Error('wrong promise realm or identity for ' + name);
                promise.then(() => log.push(label + name));
            }
        }
        (document.body || document.documentElement || document).appendChild(frame);
        const doc = frame.contentDocument;
        doc.open();
        observe(doc, 'first-');
        doc.addEventListener('DOMContentLoaded', () => {
            log.push('listener:' + doc.readyState);
            doc.open();
            observe(doc, 'second-');
        }, {once: true});
        doc.close();
        log.push('returned:' + doc.readyState);
        "#,
    )
    .expect("start the child parser");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(log.includes('first-contentLoaded'))",
        "true",
        "first DOMContentLoaded",
    )
    .await;
    assert_eq!(
        vm.eval("log.join(',')").unwrap(),
        "returned:interactive,first-parsed,listener:interactive,first-contentLoaded"
    );
    assert_eq!(vm.eval("doc.readyState").unwrap(), "loading");
    vm.eval("frame.contentDocument.close()")
        .expect("finish the replacement document");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(log.includes('second-loaded'))",
        "true",
        "replacement document completion",
    )
    .await;
    assert_eq!(
        vm.eval("log.join(',')").unwrap(),
        "returned:interactive,first-parsed,listener:interactive,first-contentLoaded,\
         second-parsed,second-contentLoaded,second-loaded"
    );
}
