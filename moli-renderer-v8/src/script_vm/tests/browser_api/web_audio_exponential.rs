use super::*;

#[test]
fn exponential_ramp_validates_arguments_and_returns_the_parameter() {
    let mut vm = new_storage_html_test_vm("https://exponential-audio-ramp.test/");
    let result = vm.eval(r#"
        (() => {
            const context = new OfflineAudioContext(1, 128, 48000);
            const gain = context.createGain().gain;
            const ramp = AudioParam.prototype.exponentialRampToValueAtTime;
            if (ramp.length !== 2 || ramp.call(gain, -2, 1) !== gain) return 'signature';
            for (const [value, time, error] of [[0, 0, RangeError], [-0, 1, RangeError],
                    [2, -1, RangeError], [2, Infinity, TypeError], [NaN, 1, TypeError]]) {
                try { ramp.call(gain, value, time); return 'accepted ' + value + '/' + time; }
                catch (e) { if (!(e instanceof error)) return e.name; }
            }
            let converted = false;
            try { ramp.call({}, {valueOf() { converted = true; return 2; }}, 1); return 'receiver'; }
            catch (e) { if (!(e instanceof TypeError) || converted) return 'receiver order'; }
            return 'ok';
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn offline_exponential_ramps_survive_schedule_round_trips_and_hold_at_the_midpoint() {
    let mut vm = new_storage_test_vm("https://offline-exponential-ramp.test/");
    vm.exec(
        r#"
(async () => {
    const rate = 8192;
    async function render(hold) {
        const context = new OfflineAudioContext(1, 320, rate);
        const source = context.createBufferSource();
        source.buffer = context.createBuffer(1, 320, rate);
        source.buffer.getChannelData(0).fill(1);
        const gain = context.createGain();
        source.connect(gain).connect(context.destination);
        gain.gain.setValueAtTime(0.25, 0).exponentialRampToValueAtTime(1, 256 / rate);
        if (hold) gain.gain.cancelAndHoldAtTime(128 / rate);
        source.start();
        const samples = (await context.startRendering()).getChannelData(0);
        const end = hold ? 128 : 256;
        return samples.every((sample, frame) =>
            Math.abs(sample - 0.25 * 4 ** (Math.min(frame, end) / 256)) < 1e-6);
    }
    return await render(false) && await render(true);
})().then(value => globalThis.exponentialResult = value,
           error => globalThis.exponentialResult = String(error));
"#,
        None,
    )
    .unwrap();
    assert_eq!(vm.eval("exponentialResult").unwrap(), "true");
}
