// Installed only in Chromium's bundled frontend, before the DevTools modules
// initialize. DockController owns panel placement, splitter and shortcuts.
(() => {
    if (window !== top || location.href.split('?')[0] !== 'devtools://devtools/bundled/devtools_app.html') return;
    const send = value => molioDevTools(JSON.stringify(value));
    document.addEventListener('readystatechange', () => {
        if (document.readyState !== 'interactive') return;
        const host = globalThis.InspectorFrontendHost;
        const preferences = host.getPreferences.bind(host);
        host.getPreferences = callback => preferences(values => {
            values.currentDockState = JSON.stringify(INITIAL_SIDE);
            callback(values);
        });
        host.setInspectedPageBounds = bounds => send({bounds});
        host.setIsDocked = (docked, done) => {
            const side = ['left', 'bottom', 'right'].find(s => document.body.classList.contains(s));
            send({dock: docked ? (side || 'right') : 'undocked'});
            // DockController dispatches DockSideChanged after this call returns.
            // Acknowledge it afterwards, as the browser process would.
            if (done) queueMicrotask(done);
        };
        host.closeWindow = () => send('close');
        host.copyText = copy => send({copy});
        let previous;
        document.addEventListener('pointerover', event => {
            const target = event.composedPath()[0];
            if (!(target instanceof Element)) return;
            const cursor = getComputedStyle(target).cursor;
            if (previous !== cursor) {
                previous = cursor;
                send({cursor});
            }
        }, true);
    });
})();
