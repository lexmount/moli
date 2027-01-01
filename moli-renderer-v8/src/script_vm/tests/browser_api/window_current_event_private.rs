use super::*;

#[test]
fn window_current_events_ignore_author_slot_names_and_public_replacements() {
    let mut vm = new_storage_html_test_vm("https://private-window-event.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'; 'ready'")
        .unwrap();
    vm.eval(include_str!("window_current_event_private.js"))
        .unwrap();
    let facts: serde_json::Value =
        serde_json::from_str(&vm.eval("JSON.stringify(__uiEventResults)").unwrap()).unwrap();
    assert_eq!(facts["rows"].as_array().unwrap().len(), 12);
    assert_eq!(facts["total"], 378);
    assert_eq!(facts["complete"], true, "{facts}");
}

#[test]
fn window_current_events_use_private_state_in_each_listener_world() {
    let mut vm = new_storage_html_test_vm("https://private-window-event-worlds.test/");
    vm.eval(
        r#"
        document.body.innerHTML = '<div id=target></div>';
        globalThis.target = document.getElementById('target');
        globalThis.facts = [];
        Object.defineProperty(globalThis, '__moliWindowEvent', {
            get() { throw new Error('author slot getter'); },
            set() { throw new Error('author slot setter'); }
        });
        target.addEventListener('outer', event => {
            facts.push(window.event === event);
            target.dispatchEvent(new Event('inner'));
            facts.push(window.event === event);
        });
        'ready'
        "#,
    )
    .unwrap();
    let isolated = vm
        .create_isolated_world("private-current-event", false)
        .unwrap();
    vm.eval_in_isolated_context(
        isolated,
        r#"
        globalThis.target = document.getElementById('target');
        globalThis.facts = [];
        Object.defineProperty(globalThis, '__moliWindowEvent', {
            get() { throw new Error('isolated author slot getter'); },
            set() { throw new Error('isolated author slot setter'); }
        });
        target.addEventListener('inner', event => {
            facts.push(window.event === event, event instanceof Event,
                event.currentTarget === target);
        });
        'ready'
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval("target.dispatchEvent(new Event('outer')); JSON.stringify([facts, window.event === undefined])")
            .unwrap(),
        "[[true,true],true]"
    );
    assert_eq!(
        vm.eval_in_isolated_context(
            isolated,
            "JSON.stringify([facts, window.event === undefined])"
        )
        .unwrap(),
        "[[true,true,true],true]"
    );
}

#[test]
fn dom_event_worlds_preserve_default_world_foreign_document_identity() {
    let mut vm = new_storage_html_test_vm("https://event-worlds.test/");
    assert_eq!(
        vm.eval(
            r#"
        const frame = document.body.appendChild(document.createElement('iframe'));
        const child = frame.contentWindow;
        const target = child.document.createElement('button');
        child.document.body.appendChild(target);
        const original = new child.MouseEvent('probe', {view: child, bubbles: true});
        const facts = [];
        target.addEventListener('probe', function(event) {
            facts.push(event === original, event instanceof child.MouseEvent,
                !(event instanceof MouseEvent), this === target, event.target === target,
                event.view === child, event.composedPath().at(-1) === child,
                window.event === event);
        });
        target.dispatchEvent(original);
        facts.push(window.event === undefined, child.event === undefined);
        JSON.stringify(facts)
    "#
        )
        .unwrap(),
        "[true,true,true,true,true,true,true,true,true,true]"
    );
}
