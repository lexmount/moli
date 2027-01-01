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
fn borrowed_speech_objects_share_utterance_options_and_synthesis_handlers() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const utterance = new SpeechSynthesisUtterance('first');
        const synth = speechSynthesis;
        const utteranceProto = Object.getPrototypeOf(utterance);
        const synthProto = Object.getPrototypeOf(synth);
        if (Reflect.get(utteranceProto, 'text', utterance) !== 'first') return 'text';
        const fn = () => {};
        Reflect.set(utteranceProto, 'text', 'second', utterance);
        Reflect.set(utteranceProto, 'lang', 'fr', utterance);
        Reflect.set(utteranceProto, 'pitch', 1.5, utterance);
        Reflect.set(utteranceProto, 'onend', fn, utterance);
        if (utterance.text !== 'second' || utterance.lang !== 'fr' || utterance.pitch !== 1.5 || utterance.onend !== fn) return 'options';
        Reflect.set(synthProto, 'onvoiceschanged', fn, synth);
        if (synth.onvoiceschanged !== fn || synth.pending !== Reflect.get(synthProto, 'pending', synth)) return 'handlers';
        const setter = Object.getOwnPropertyDescriptor(SpeechSynthesisUtterance.prototype,'text').set;
        let called = false;
        try { setter.call(synth,{toString(){called = true; return 'value'}}); return 'brand'; }
        catch (e) { if (!(e instanceof TypeError) || called) throw e; }
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}
