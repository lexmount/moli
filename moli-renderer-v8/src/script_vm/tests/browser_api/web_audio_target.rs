use super::*;

#[test]
fn target_scheduling_validates_all_three_parameters() {
    let mut vm = new_storage_html_test_vm("https://audio-target-time.test/");
    let result = vm.eval(r##"
        (() => {
            const param = new OfflineAudioContext(1, 128, 48000).createGain().gain;
            const method = AudioParam.prototype.setTargetAtTime;
            if (method.length !== 3 || method.call(param, -1, 0, 0) !== param) return 'signature';
            for (const [value, start, tau, error] of [
                [NaN, 0, 1, TypeError], [1, Infinity, 1, TypeError], [1, 0, NaN, TypeError],
                [1, -1, 1, RangeError], [1, 0, -0.5, RangeError],
            ]) {
                try { method.call(param, value, start, tau); return 'accepted ' + [value, start, tau]; }
                catch (e) { if (!(e instanceof error)) return e.name; }
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn target_scheduling_renders_and_holds_at_the_requested_sample() {
    let mut vm = new_storage_test_vm("https://offline-target.test/");
    vm.exec(
        r#"
(async () => {
    const rate = 8192;
    const context = new OfflineAudioContext(1, 320, rate);
    const source = context.createBufferSource();
    source.buffer = context.createBuffer(1, 320, rate);
    source.buffer.getChannelData(0).fill(1);
    const gain = context.createGain();
    source.connect(gain).connect(context.destination);
    gain.gain.setValueAtTime(0.5, 0).setTargetAtTime(1, 64 / rate, 32 / rate);
    gain.gain.cancelAndHoldAtTime(192 / rate);
    source.start();
    const samples = (await context.startRendering()).getChannelData(0);
    return samples.every((sample, frame) => {
        const elapsed = Math.min(128, Math.max(frame - 64, 0));
        return Math.abs(sample - (1 - 0.5 * Math.exp(-elapsed / 32))) < 1e-6;
    });
})().then(value => globalThis.targetResult = value,
           error => globalThis.targetResult = String(error));
"#,
        None,
    )
    .unwrap();
    assert_eq!(vm.eval("targetResult").unwrap(), "true");
}

#[test]
fn mixed_automation_keeps_event_kinds_through_cancel_and_hold() {
    let mut vm = new_storage_test_vm("https://audio-schedule.test/");
    vm.exec(
        r#"
        (async () => {
            const rate = 8192;
            const context = new OfflineAudioContext(1, 256, rate);
            const source = context.createBufferSource();
            source.buffer = context.createBuffer(1, 256, rate);
            source.buffer.getChannelData(0).fill(1);
            const gain = context.createGain();
            source.connect(gain).connect(context.destination);
            gain.gain.setValueAtTime(1, 0)
                .linearRampToValueAtTime(3, 64 / rate)
                .exponentialRampToValueAtTime(12, 128 / rate)
                .setTargetAtTime(0, 128 / rate, 32 / rate)
                .cancelAndHoldAtTime(192 / rate);
            source.start();
            const data = (await context.startRendering()).getChannelData(0);
            return [[32, 2], [96, 6], [160, 12 * Math.exp(-1)], [224, 12 * Math.exp(-2)]]
                .every(([i, expected]) => Math.abs(data[i] - expected) < 1e-5);
        })().then(value => globalThis.mixedSchedule = value,
                  error => globalThis.mixedSchedule = String(error));
    "#,
        None,
    )
    .unwrap();
    assert_eq!(vm.eval("mixedSchedule").unwrap(), "true");
}
