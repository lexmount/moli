// Extend the hosted frontend before MainImpl starts. CDP, menus, panel layout
// and preferences remain owned by the upstream DevTools application.
import {InspectorFrontendHost} from './core/host/host.js';

const host = InspectorFrontendHost.InspectorFrontendHostInstance;
const params = new URLSearchParams(location.search);
const socket = new WebSocket(`ws://${location.host}/devtools/frontend/host/${location.hash.slice(1)}`);
const pending = [];
function send(message) {
    const data = JSON.stringify(message);
    if (socket.readyState === WebSocket.CONNECTING) pending.push(data);
    else if (socket.readyState === WebSocket.OPEN) socket.send(data);
}
socket.onopen = () => {
    for (const data of pending.splice(0)) socket.send(data);
};

const preferences = host.getPreferences.bind(host);
host.getPreferences = callback => preferences(values => {
    values.currentDockState = JSON.stringify(params.get('side'));
    callback(values);
});
host.platform = () => params.get('platform');
// This embedder handles frontend zoom. In plain hosted mode DevTools
// delegates these accelerators to the browser around the hosted page.
host.isHostedMode = () => false;
host.setInspectedPageBounds = bounds => send({bounds});
host.setIsDocked = (docked, done) => {
    const side = ['left', 'bottom', 'right'].find(s => document.body.classList.contains(s));
    send({dock: docked ? (side || 'right') : 'undocked'});
    // DockController dispatches DockSideChanged after this call returns.
    if (done) queueMicrotask(done);
};
host.closeWindow = () => send('close');
host.copyText = copy => send({copy});
host.openInNewTab = open => send({open});

// The advanced frontend asks window.open for a second device-mode
// placeholder on undock. The inspected tab already owns that surface.
// Forward external links to the tab strip and keep inspector pages private.
window.open = url => {
    if (url) {
        const link = new URL(url, location.href);
        if (link.origin !== location.origin) host.openInNewTab(link.href);
    }
    return null;
};

const zoomLevels = [.5, .67, .75, .8, .9, 1, 1.1, 1.25, 1.5, 1.75, 2, 2.5, 3];
let level = zoomLevels.indexOf(1);
function zoom(index) {
    level = Math.max(0, Math.min(zoomLevels.length - 1, index));
    send({zoom: zoomLevels[level]});
}
host.zoomFactor = () => zoomLevels[level];
host.zoomIn = () => zoom(level + 1);
host.zoomOut = () => zoom(level - 1);
host.resetZoom = () => zoom(zoomLevels.indexOf(1));

// A picker request can precede both frontend startup and target attachment.
const loaded = new Promise(resolve => {
    host.loadCompleted = () => {
        InspectorFrontendAPI.setUseSoftMenu(true);
        resolve();
    };
});
socket.onmessage = async ({data}) => {
    await loaded;
    const UI = await import('./ui/legacy/legacy.js');
    const action = UI.ActionRegistry.ActionRegistry.instance().getAction(data);
    await action.execute();
};
