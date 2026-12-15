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
host.getPreferences = async callback => {
    // Main has registered its actions, but hasn't constructed the shortcut
    // registry yet. Hosted DevTools leaves zoom to the embedding browser.
    const {ActionRegistration} = await import('./ui/legacy/legacy.js');
    registerZoomActions(ActionRegistration);
    preferences(values => {
        values.currentDockState = JSON.stringify(params.get('side'));
        callback(values);
    });
};
host.platform = () => params.get('platform');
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
function registerZoomActions(registry) {
    const zoomActions = new Map([
        ['main.zoom-in', () => zoom(level + 1)],
        ['main.zoom-out', () => zoom(level - 1)],
        ['main.zoom-reset', () => zoom(zoomLevels.indexOf(1))],
    ]);
    // Keep DevTools' localized commands and configurable platform bindings
    // together. The same delegate handles shortcuts and the Command Menu.
    for (const action of registry.getRegisteredActionExtensions()) {
        const run = zoomActions.get(action.id());
        if (!run) continue;
        registry.maybeRemoveActionExtension(action.id());
        registry.registerActionExtension({
            actionId: action.id(),
            category: action.category(),
            title: () => action.title(),
            bindings: action.bindings(),
            async loadActionDelegate() {
                return {handleAction() { run(); return true; }};
            },
        });
    }
}

// A picker request can precede both frontend startup and target attachment.
const loaded = new Promise(resolve => {
    host.loadCompleted = resolve;
}).then(() => import('./ui/legacy/legacy.js'));
loaded.then(({ShortcutRegistry}) => {
    // The hosted stub stops these two keys at document capture. Forward
    // them to DevTools first so its shortcut registry still owns bindings.
    window.addEventListener('keydown', event => {
        const modifier = host.platform() === 'mac' ? event.metaKey : event.ctrlKey;
        if (modifier && (event.key === '+' || event.key === '-')) {
            ShortcutRegistry.ShortcutRegistry.instance().handleShortcut(event);
        }
    }, true);
});
socket.onmessage = async ({data}) => {
    const UI = await loaded;
    if (data.startsWith('inspect-node:')) {
        const backendNodeId = Number(data.slice('inspect-node:'.length));
        const SDK = await import('./core/sdk/sdk.js');
        const Common = await import('./core/common/common.js');
        const manager = SDK.TargetManager.TargetManager.instance();
        const target = manager.primaryPageTarget() || await new Promise(resolve => {
            const observer = {
                targetAdded(target) {
                    if (target === manager.primaryPageTarget()) {
                        manager.unobserveTargets(observer);
                        resolve(target);
                    }
                },
                targetRemoved() {},
            };
            manager.observeTargets(observer);
        });
        await Common.Revealer.reveal(new SDK.DOMModel.DeferredDOMNode(target, backendNodeId));
        return;
    }
    const action = UI.ActionRegistry.ActionRegistry.instance().getAction(data);
    await action.execute();
};
