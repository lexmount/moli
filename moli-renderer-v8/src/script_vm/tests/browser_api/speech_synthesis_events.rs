use super::*;

#[test]
fn speech_synthesis_events_preserve_payloads_and_webidl_conversion_order() {
    let mut vm = new_storage_page_task_executor_test_vm("https://speech-synthesis-events.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("speech_synthesis_events.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "666");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn speech_synthesis_event_getters_use_internal_payloads_and_reject_proxies() {
    let mut vm = new_storage_page_task_executor_test_vm("https://speech-synthesis-proxies.test/");
    assert_eq!(
        vm.eval(
            r#"(() => {
            document.body.innerHTML = '<iframe></iframe>';
            const childWindow = document.querySelector('iframe').contentWindow;
            const utterance = new childWindow.SpeechSynthesisUtterance('native');
            Object.setPrototypeOf(utterance, null);
            const speechEvent = new childWindow.SpeechSynthesisEvent('speech', {
                utterance, charIndex: -1, charLength: 4294967297,
                elapsedTime: 1 / 3, name: '\ud800'
            });
            const speechError = new childWindow.SpeechSynthesisErrorEvent('speech', {
                utterance, charIndex: -1, charLength: 4294967297,
                elapsedTime: 1 / 3, name: '\ud800', error: 'not-allowed'
            });
            Object.setPrototypeOf(speechEvent, null);
            Object.setPrototypeOf(speechError, null);
            for (const realm of [window, childWindow]) {
                for (const [name, nativeEvent] of [
                    ['SpeechSynthesisEvent', speechEvent],
                    ['SpeechSynthesisErrorEvent', speechError],
                ]) {
                    const expected = {
                        utterance, charIndex: 4294967295, charLength: 1,
                        elapsedTime: Math.fround(1 / 3), name: '\ud800', error: 'not-allowed'
                    };
                    let traps = 0;
                    const author = new Proxy(nativeEvent, {
                        get() {traps++; throw 42;}, getPrototypeOf() {traps++; throw 42;}
                    });
                    const revoked = Proxy.revocable(nativeEvent, {}); revoked.revoke();
                    for (const member of ['utterance', 'charIndex', 'charLength', 'elapsedTime', 'name', ...(name === 'SpeechSynthesisErrorEvent' ? ['error'] : [])]) {
                        const owner = member === 'error' ? realm.SpeechSynthesisErrorEvent : realm.SpeechSynthesisEvent;
                        const getter = Object.getOwnPropertyDescriptor(owner.prototype, member).get;
                        if (!Object.is(getter.call(nativeEvent), expected[member])) throw Error('native event payload: ' + member);
                        for (const receiver of [author, revoked.proxy, Object.create(nativeEvent)]) {
                            let error;
                            try {getter.call(receiver);} catch (caught) {error = caught;}
                            if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype || traps !== 0) throw Error('invalid receiver: ' + member);
                        }
                    }
                    const event = new realm[name]('speech', {utterance, error: 'network'});
                    if (event.utterance !== utterance || event.utterance !== event.utterance) throw Error('native utterance identity');
                    const authorUtterance = new Proxy(utterance, {
                        get() {traps++; throw 43;}, getPrototypeOf() {traps++; throw 43;}
                    });
                    const revokedUtterance = Proxy.revocable(utterance, {}); revokedUtterance.revoke();
                    for (const value of [authorUtterance, revokedUtterance.proxy, Object.create(utterance)]) {
                        let error, errorReads = 0;
                        try {new realm[name]('speech', {utterance: value, get error() {errorReads++; return 'network';}});} catch (caught) {error = caught;}
                        if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype || traps !== 0 || errorReads !== 0) throw Error('invalid utterance');
                    }
                }
            }
            return true;
            })()"#,
        )
        .unwrap(),
        "true"
    );
}
