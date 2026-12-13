// Installed only in Chromium's bundled frontend, before the DevTools modules
// initialize. DockController owns panel placement, splitter and shortcuts.
(() => {
    if (window !== top || location.href.split('?')[0] !== 'devtools://devtools/bundled/devtools_app.html') return;
    const send = value => molioDevTools(JSON.stringify(value));
    document.addEventListener('readystatechange', () => {
        if (document.readyState !== 'interactive') return;
        const host = globalThis.InspectorFrontendHost;
        // Native Chromium menus live outside the streamed WebContents.
        // Wait for DevTools to install its ContextMenu listener.
        const loadCompleted = host.loadCompleted.bind(host);
        host.loadCompleted = () => {
            loadCompleted();
            InspectorFrontendAPI.setUseSoftMenu(true);
        };
        let zoom;
        function updateZoom() {
            const factor = host.zoomFactor();
            if (zoom === factor) return;
            zoom = factor;
            send({zoom});
        }
        updateZoom();
        window.addEventListener('resize', updateZoom, true);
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

        // Read the payload in the bubble phase, after editors such as
        // CodeMirror have supplied their own text (including whole-line cuts).
        function copyText(event) {
            if (!event.isTrusted) return;
            const target = event.composedPath()[0];
            if (target.type === 'password') return;
            let text = event.clipboardData?.getData('text/plain');
            if (!text && !event.defaultPrevented) {
                text = target.selectionStart != null
                    ? target.value.slice(target.selectionStart, target.selectionEnd)
                    : window.getSelection()?.toString();
            }
            if (text) host.copyText(text);
        }
        window.addEventListener('copy', copyText);
        window.addEventListener('cut', copyText);

        // GPUI needs a synchronous UTF-16 selection and a candidate-window
        // anchor. Only sample the focused editor, once per changed frame.
        let editor, measure;
        let pending = false;
        function updateEditor() {
            if (!editor || pending) return;
            pending = true;
            requestAnimationFrame(() => {
                pending = false;
                if (!editor) return;
                let text, start, end, reversed, caret;
                if (editor.isContentEditable) {
                    // DevTools editors commonly live inside a shadow root.
                    const selection = editor.getRootNode().getSelection();
                    if (!selection.rangeCount || !editor.contains(selection.focusNode) ||
                        !editor.contains(selection.anchorNode)) return;
                    const range = selection.getRangeAt(0).cloneRange();
                    range.collapse(selection.direction === 'backward');
                    caret = range.getBoundingClientRect();
                    range.selectNodeContents(editor);
                    range.setEnd(selection.focusNode, selection.focusOffset);
                    const focus = range.toString().length;
                    range.setEnd(selection.anchorNode, selection.anchorOffset);
                    const anchor = selection.isCollapsed ? focus : range.toString().length;
                    start = Math.min(focus, anchor);
                    end = Math.max(focus, anchor);
                    reversed = focus < anchor;
                    text = editor.textContent;
                } else {
                    text = editor.value;
                    start = editor.selectionStart;
                    end = editor.selectionEnd;
                    reversed = editor.selectionDirection === 'backward';
                    // A native input's caret is outside the document Range API.
                    if (editor instanceof HTMLInputElement) {
                        const box = editor.getBoundingClientRect();
                        const style = getComputedStyle(editor);
                        measure ??= document.createElement('canvas').getContext('2d');
                        measure.font = style.font;
                        const advance = measure.measureText(text.slice(0, reversed ? start : end)).width;
                        const x = box.x + editor.clientLeft + parseFloat(style.paddingLeft) + advance - editor.scrollLeft;
                        caret = new DOMRect(Math.max(box.x, Math.min(box.right, x)), box.y, 1, box.height);
                    }
                }
                if (!caret?.height) {
                    const box = editor.getBoundingClientRect();
                    caret = new DOMRect(box.x, box.y, 1, box.height);
                }
                const offset = Math.max(0, start - 1024);
                send({editor: {
                    text: text.slice(offset, offset + 2048).toWellFormed(), offset,
                    selection: {start, end}, reversed,
                    caret: [caret.x, caret.y, caret.width, caret.height],
                }});
            });
        }
        window.addEventListener('focusin', event => {
            const target = event.composedPath()[0];
            if (!target.isContentEditable && (
                !(target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement) ||
                target.selectionStart == null || target.readOnly || target.type === 'password')) return;
            editor = target;
            updateEditor();
        }, true);
        window.addEventListener('focusout', () => {
            if (editor) send({editor: null});
            editor = null;
        }, true);
        for (const type of ['selectionchange', 'input', 'scroll', 'resize']) {
            window.addEventListener(type, updateEditor, true);
        }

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
