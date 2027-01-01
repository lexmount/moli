use super::*;

#[test]
fn typed_om_opaque_values_preserve_snapshots_and_list_boundaries() {
    let mut vm = new_parsed_test_vm(
        "https://opaque-values.test/",
        "<!doctype html><body><div id=source></div><div id=target></div>",
    );
    assert_eq!(vm.eval(include_str!("typed_om_opaque.js")).unwrap(), "true");
}

#[test]
fn typed_om_snapshots_follow_their_wrappers_across_gc() {
    let mut vm = new_storage_page_task_executor_test_vm("https://opaque-gc.test/");
    vm.eval(
        r#"(() => {
            const source = document.createElement('div');
            source.style.color = 'red';
            const map = source.attributeStyleMap;
            globalThis.saved = map.get('color');
            globalThis.other = new WeakRef(map.get('color'));
            globalThis.image = CSSStyleValue.parse('background-image', 'url("icon.png")');
            Object.setPrototypeOf(image, CSSStyleValue.prototype);
            Object.freeze(image);
            Object.freeze(saved);
            source.style.color = 'blue';
        })()"#,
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
    assert_eq!(vm.eval(
        r#"(() => {
            const target = document.createElement('div');
            target.attributeStyleMap.set('color', saved);
            target.attributeStyleMap.set('background-image', image);
            return other.deref() === undefined && String(saved) === 'red' && target.style.color === 'red' &&
                String(image) === 'url("icon.png")' && target.style.backgroundImage === String(image);
        })()"#,
    ).unwrap(), "true");
}

#[test]
fn typed_om_snapshot_factories_keep_prototypes_local_to_each_realm() {
    let mut vm = new_parsed_test_vm(
        "https://snapshot-realms.test/",
        "<!doctype html><body><iframe></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("typed_om_snapshot_realms.js"))
            .unwrap(),
        "true"
    );
}
