use super::*;

#[test]
fn speech_events_construct_native_payloads_and_validate_dictionaries() {
    for url in [
        "https://shell-interfaces.test/",
        "http://shell-interfaces.test/",
        "http://localhost/",
    ] {
        let mut vm = new_storage_page_task_executor_test_vm(url);
        vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
            .unwrap();
        assert_eq!(
            vm.eval(include_str!("speech_events.js")).unwrap(),
            "ok",
            "{url}"
        );
    }
}

#[test]
fn registered_speech_objects_share_utterance_options_and_synthesis_handlers() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        const utterance = new SpeechSynthesisUtterance('first');
        const synth = speechSynthesis;
        globalThis.utteranceView = new Proxy(utterance, {});
        globalThis.synthView = new Proxy(synth, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["utteranceView", "synthView"]);
    let result = vm.eval(r###"(() => {
        if (utteranceView.text !== 'first') return 'text';
        const fn = () => {};
        utteranceView.text = 'second';
        utteranceView.lang = 'fr';
        utteranceView.pitch = 1.5;
        utteranceView.onend = fn;
        if (utterance.text !== 'second' || utterance.lang !== 'fr' || utterance.pitch !== 1.5 || utterance.onend !== fn) return 'options';
        synthView.onvoiceschanged = fn;
        if (synth.onvoiceschanged !== fn || synth.pending !== synthView.pending) return 'handlers';
        const setter = Object.getOwnPropertyDescriptor(SpeechSynthesisUtterance.prototype,'text').set;
        let called = false;
        try { setter.call(synthView,{toString(){called = true; return 'value'}}); return 'brand'; }
        catch (e) { if (!(e instanceof TypeError) || called) throw e; }
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}
