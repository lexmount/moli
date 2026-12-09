(async () => {
    function stereoWave() {
        const frames = 32;
        const frameBytes = 4;
        const data = new ArrayBuffer(44 + frames * frameBytes);
        const view = new DataView(data);
        view.setUint32(0, 0x52494646); // RIFF
        view.setUint32(4, data.byteLength - 8, true);
        view.setUint32(8, 0x57415645); // WAVE
        view.setUint32(12, 0x666d7420); // fmt
        view.setUint32(16, 16, true);
        view.setUint16(20, 1, true);
        view.setUint16(22, 2, true);
        view.setUint32(24, 48000, true);
        view.setUint32(28, 48000 * frameBytes, true);
        view.setUint16(32, frameBytes, true);
        view.setUint16(34, 16, true);
        view.setUint32(36, 0x64617461); // data
        view.setUint32(40, frames * frameBytes, true);
        for (let frame = 0; frame < frames; frame++) {
            view.setInt16(44 + frame * frameBytes, 8192, true);
            view.setInt16(46 + frame * frameBytes, -16384, true);
        }
        return data;
    }

    const context = new OfflineAudioContext({sampleRate: 24000});
    const input = stereoWave();
    let callbackBuffer;
    const decoded = context.decodeAudioData(input, buffer => { callbackBuffer = buffer; });
    if (input.byteLength !== 0 || callbackBuffer !== undefined) {
        throw new Error('Decoding must detach the input before invoking the callback');
    }
    const buffer = await decoded;
    if (callbackBuffer !== buffer || buffer.length !== 16 || buffer.sampleRate !== 24000 || buffer.numberOfChannels !== 2) {
        throw new Error('The callback and promise must receive the resampled stereo buffer');
    }
    if (!buffer.getChannelData(0).every(sample => Math.abs(sample - 0.25) < 1e-6) ||
        !buffer.getChannelData(1).every(sample => Math.abs(sample + 0.5) < 1e-6)) {
        throw new Error('Decoding must retain the PCM samples in their original channels');
    }

    const frame = document.createElement('iframe');
    document.body.append(frame);
    const child = frame.contentWindow;
    const ChildDOMException = child.DOMException;
    const audio = new child.OfflineAudioContext({sampleRate: 48000});
    let calledAfterUnload = false;
    const callback = () => { calledAfterUnload = true; };
    const pending = audio.decodeAudioData(stereoWave(), callback, callback).then(() => null, error => error);
    frame.remove();
    const error = await pending;
    if (!(error instanceof ChildDOMException) || error.name !== 'InvalidStateError' || calledAfterUnload) {
        throw new Error('Unloading must reject pending decoding in the child realm');
    }
})()
