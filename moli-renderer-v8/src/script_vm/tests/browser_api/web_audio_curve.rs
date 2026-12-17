use super::*;

#[test]
fn value_curve_validates_samples_and_rejects_event_overlap() {
    let mut vm = new_storage_html_test_vm("https://webaudio-value-curves.test/");
    let result = vm.eval(r##"
        (() => {
            const p = new OfflineAudioContext(1,128,48000).createGain().gain;
            const curve = AudioParam.prototype.setValueCurveAtTime;
            if (!curve || curve.length !== 3) return 'signature';
            const error = f => {try { f(); return 'accepted'; } catch (e) {return e.name;}};
            for(const [values,start,duration,expected] of [
                [[1],0,1,'InvalidStateError'], [[0,Infinity],0,1,'TypeError'],
                [[1,2],-1,1,'RangeError'], [[0,1],1,0,'RangeError'],
            ]) {
                const actual = error(() => curve.call(p,values,start,duration));
                if (actual !== expected) return actual + ' for ' + expected;
            }
            if (curve.call(p,[0,1],1,2) !== p) return 'chaining';
            if (error(() => p.setValueAtTime(2,2)) !== 'NotSupportedError') return 'step overlap';
            if (error(() => curve.call(p,[0,1],0,2)) !== 'NotSupportedError') return 'curve overlap';
            p.setValueAtTime(2,3);
            p.cancelScheduledValues(2);
            p.setValueAtTime(2,2);
            if (error(() => curve.call(p,[0,1],1,2)) !== 'NotSupportedError') return 'existing step';
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn value_curve_snapshots_interpolates_and_holds_the_timeline() {
    let mut vm = new_storage_test_vm("https://offline-curve.test/");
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
    const curve = new Float32Array([0, 1, 0]);
    gain.gain.setValueCurveAtTime(curve, 0, 256 / rate);
    curve.fill(9);
    gain.gain.cancelAndHoldAtTime(192 / rate);
    source.start();
    const samples = (await context.startRendering()).getChannelData(0);
    return samples.every((sample, frame) => {
        const elapsed = Math.min(192, frame);
        return Math.abs(sample - (1 - Math.abs(128 - elapsed) / 128)) < 1e-6;
    });
})().then(value => globalThis.curveResult = value,
           error => globalThis.curveResult = String(error));
"#,
        None,
    )
    .unwrap();
    assert_eq!(vm.eval("curveResult").unwrap(), "true");
}
