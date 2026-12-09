(async () => {
    const frame = document.createElement('iframe');
    document.body.append(frame);
    const child = frame.contentWindow;
    const ChildDOMException = child.DOMException;
    const idle = new child.OfflineAudioContext(1, 128, 48000);
    const rendering = new child.OfflineAudioContext({ sampleRate: 48000 });
    const parent = new OfflineAudioContext(1, 128, 48000);

    const paused = rendering.suspend(0);
    const pending = [
        rendering.suspend(1),
        rendering.startRendering(128),
        rendering.startRendering(128),
    ].map(promise => promise.then(() => null, error => error));
    await paused;

    let firedEvent = false;
    rendering.onstatechange = rendering.oncomplete = () => { firedEvent = true; };
    frame.remove();
    if (rendering.state !== 'closed' || idle.state !== 'closed' || parent.state !== 'suspended') {
        throw new Error('Frame removal should close only the retiring document’s contexts');
    }

    const errors = await Promise.all(pending);
    if (errors.some(error => !(error instanceof ChildDOMException) || error.name !== 'InvalidStateError')) {
        throw new Error('Pending work should reject with InvalidStateError from the retiring realm');
    }
    const buffer = await parent.startRendering();
    if (firedEvent || buffer.length !== 128) {
        throw new Error('The removed document should settle quietly and the parent should still render');
    }
})()
