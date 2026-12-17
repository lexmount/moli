use super::*;

#[test]
fn event_prototype_attributes_use_native_interface_brands_and_private_state() {
    let mut vm = new_storage_html_test_vm("https://event-prototype-webidl.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>';")
        .unwrap();
    let result = vm
        .eval(include_str!("event_prototype_attributes.js"))
        .unwrap();
    assert_eq!(
        result,
        "true",
        "{}",
        vm.eval("JSON.stringify(__uiEventResults.rows.filter(row=>!row.passed))")
            .unwrap()
    );
}

#[test]
fn interaction_events_keep_sources_and_strings_behind_native_prototype_getters() {
    let mut vm = new_storage_html_test_vm("https://interaction-event-attributes.test/");
    let result = vm.eval(r##"
        (() => {
            const source = document.createElement('button');
            for (const [Ctor, fields] of [
              [CommandEvent, {command:'--open\ud800', source}],
              [ToggleEvent, {oldState:'closed', newState:'open\udfff', source}]
            ]) {
              const event = new Ctor('action', fields);
              const empty = new Ctor('empty');
              for (const [name, value] of Object.entries(fields)) {
                const d = Object.getOwnPropertyDescriptor(Ctor.prototype, name);
                if (!d?.enumerable || !d.configurable || d.set || Object.hasOwn(event, name)) return name;
                if (d.get.call(event) !== value || Reflect.set(event, name, null)) return name + ' value';
                if (d.get.call(empty) !== (name === 'source' ? null : '')) return name + ' default';
                try { d.get.call(new Event('x')); return name + ' accepted'; }
                catch (e) { if (!(e instanceof TypeError)) return e.name; }
              }
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}
