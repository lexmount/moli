// Each case runs in its own realm. Create receivers before timing.
// The iteration case includes cursor creation. Worker startup stays outside the timer.
(() => {
  const count = 262144;
  const points = () => Array.from({length: 128}, (_, i) => new DOMPoint(i, 1));

  function workload(make, measure, unit) {
    let values;
    return {
      count, unit,
      setup() { values ??= make(); },
      run() { return measure(values); },
    };
  }

  function webglCases(kind) {
    const prototype = () => kind === 'webgl'
      ? WebGLRenderingContext.prototype : WebGL2RenderingContext.prototype;
    const make = () => {
      const gl = new OffscreenCanvas(4, 4).getContext(kind);
      if (!gl) throw Error(kind + ' unavailable');
      return gl;
    };
    const calls = (name, measure, setup = make) => workload(setup, values => {
      const hits = measure(values);
      if (hits !== count) throw Error(kind + '.' + name);
      return hits;
    }, 'calls');
    return {
      [kind + 'Call']: calls('isContextLost', gl => {
        let hits = 0;
        for (let i = 0; i < count; ++i) hits += gl.isContextLost() === false;
        return hits;
      }),
      [kind + 'Bind']: calls('bindBuffer', gl => {
        let hits = 0;
        for (let i = 0; i < count; ++i) hits += gl.bindBuffer(0x8892, null) === undefined;
        return hits;
      }),
      [kind + 'Error']: calls('getError', gl => {
        let hits = 0;
        for (let i = 0; i < count; ++i) hits += gl.getError() === 0;
        return hits;
      }),
      [kind + 'Borrow']: calls('borrowed isContextLost', gl => {
        const get = prototype().isContextLost;
        let hits = 0;
        for (let i = 0; i < count; ++i) hits += get.call(gl) === false;
        return hits;
      }),
      [kind + 'Param']: calls('getParameter', ({gl, expected}) => {
        const get = prototype().getParameter;
        let hits = 0;
        for (let i = 0; i < count; ++i) hits += get.call(gl, 0x0D33) === expected;
        return hits;
      }, () => {
        const gl = make();
        const expected = gl.getParameter(gl.MAX_TEXTURE_SIZE);
        if (!Number.isInteger(expected) || expected <= 0) throw Error(kind + '.MAX_TEXTURE_SIZE');
        return {gl, expected};
      }),
      [kind + 'Blend']: calls('blendColor', gl => {
        let hits = 0;
        for (let i = 0; i < count; ++i) hits += gl.blendColor(0.1, 0.5, 0, 1) === undefined;
        return hits;
      }),
    };
  }

  // WebGL 2 also exposes this attribute on builds predating the WebGL 1 binding.
  function colorContext() {
    const gl = new OffscreenCanvas(4, 4).getContext('webgl2');
    if (gl?.drawingBufferColorSpace !== 'srgb') throw Error('WebGL2 drawing buffer color space');
    return gl;
  }

  // A native sRGB-only buffer can decline Display P3. Probe once outside the timer.
  function requestedColorSpace(requested) {
    const gl = colorContext();
    if (requested !== 'srgb') gl.drawingBufferColorSpace = requested;
    const expected = gl.drawingBufferColorSpace;
    if (expected !== 'srgb' && expected !== requested) throw Error('WebGL2 color space');
    return {gl, expected};
  }

  function colorRead(requested) {
    return workload(() => requestedColorSpace(requested), ({gl, expected}) => {
      let hits = 0;
      for (let i = 0; i < count; ++i) hits += gl.drawingBufferColorSpace === expected;
      if (hits !== count) throw Error('WebGL2 color space read');
      return hits;
    }, 'reads');
  }

  const shared = {
    canvasAlpha: workload(() => new OffscreenCanvas(4, 4).getContext('2d'), context => {
      let sum = 0;
      for (let i = 0; i < count; ++i) sum += context.globalAlpha;
      if (sum !== count) throw Error('OffscreenCanvasRenderingContext2D.globalAlpha');
      return sum;
    }, 'reads'),
    eventType: workload(
      () => Array.from({length: 128}, () => new Event('tick')),
      events => {
        let sum = 0;
        for (let i = 0; i < count; ++i) sum += events[i & 127].type.length;
        if (sum !== count * 4) throw Error('Event.type');
        return sum;
      }, 'reads'),
    eventDispatch: workload(() => [new EventTarget(), new Event('tick')], ([target, event]) => {
      let sent = 0;
      for (let i = 0; i < count; ++i) sent += target.dispatchEvent(event);
      if (sent !== count) throw Error('EventTarget.dispatchEvent');
      return sent;
    }, 'calls'),
    ...webglCases('webgl'),
    ...webglCases('webgl2'),
    webgl2ColorDefault: colorRead('srgb'),
    webgl2ColorRead: colorRead('display-p3'),
    webgl2ColorWrite: workload(() => requestedColorSpace('display-p3'), ({gl, expected}) => {
      for (let i = 0; i < count; ++i) gl.drawingBufferColorSpace = i & 1 ? 'display-p3' : 'srgb';
      if (gl.drawingBufferColorSpace !== expected) throw Error('WebGL2 color space write');
      return count;
    }, 'writes'),
    unitRead: workload(
      () => Array.from({length: 128}, (_, i) => CSS.px(i)),
      values => {
        let sum = 0;
        for (let i = 0; i < count; ++i) sum += values[i & 127].value;
        if (sum !== count * 63.5) throw Error('CSSUnitValue.value');
        return sum;
      }, 'reads'),
    strategyRead: workload(
      () => Array.from({length: 128}, (_, i) => new CountQueuingStrategy({highWaterMark: i})),
      values => {
        let sum = 0;
        for (let i = 0; i < count; ++i) sum += values[i & 127].highWaterMark;
        if (sum !== count * 63.5) throw Error('CountQueuingStrategy.highWaterMark');
        return sum;
      }, 'reads'),
    pointRead: workload(points, values => {
      let sum = 0;
      for (let i = 0; i < count; ++i) sum += values[i & 127].x;
      if (sum !== count * 63.5) throw Error('DOMPoint.x read');
      return sum;
    }, 'reads'),
    pointWrite: workload(points, values => {
      for (let i = 0; i < count; ++i) values[i & 127].x = i;
      if (!values.every((point, i) => point.x === count - 128 + i))
        throw Error('DOMPoint.x write');
      return count;
    }, 'writes'),
    inheritedRead: workload(() => ({
      values: points(),
      get: Object.getOwnPropertyDescriptor(DOMPointReadOnly.prototype, 'x').get,
    }), ({values, get}) => {
      let sum = 0;
      for (let i = 0; i < count; ++i) sum += get.call(values[i & 127]);
      if (sum !== count * 63.5) throw Error('DOMPointReadOnly.x on DOMPoint');
      return sum;
    }, 'reads'),
    paramsIteration: workload(() => new URLSearchParams('a=1&b=2&c=3'), params => {
      let hits = 0;
      for (let i = 0; i < count / 4; ++i) {
        const cursor = params.keys();
        hits += cursor.next().value === 'a';
        hits += cursor.next().value === 'b';
        hits += cursor.next().value === 'c';
        hits += cursor.next().done;
      }
      if (hits !== count) throw Error('URLSearchParams Iterator.next');
      return hits;
    }, 'calls'),
    paramsHas: workload(
      () => Array.from({length: 128}, (_, i) => new URLSearchParams(i & 1 ? 'a=1' : 'b=2')),
      values => {
        let hits = 0;
        for (let i = 0; i < count; ++i) hits += values[i & 127].has('a');
        if (hits !== count / 2) throw Error('URLSearchParams.has');
        return hits;
      }, 'calls'),
  };
  function inlineStyle() {
    const style = document.createElement('div').style;
    style.cssText = 'color: red; float: left';
    return style;
  }

  function ruleStyle() {
    const sheet = new CSSStyleSheet();
    sheet.replaceSync('div { color: red; float: left }');
    return sheet.cssRules[0].style;
  }

  // Window bindings can return different values across engines. Snapshot
  // each receiver outside the timing loop and verify repeat reads.
  function stable(make, read, unit = 'reads') {
    return workload(() => {
      const value = make();
      return {value, expected: read(value)};
    }, ({value, expected}) => {
      let hits = 0;
      for (let i = 0; i < count; ++i) hits += read(value) === expected;
      if (hits !== count) throw Error('Window receiver changed during measurement');
      return hits;
    }, unit);
  }

  function repeatedWrite(make, write, read) {
    return workload(make, value => {
      for (let i = 0; i < count; ++i) write(value, i);
      if (read(value) !== count - 1) throw Error('Incorrect final value');
      return count;
    }, 'writes');
  }

  function classTokens(doc = document) {
    const el = doc.createElement('div');
    el.className = 'a b c';
    return el.classList;
  }

  const svgX = () => document.createElementNS('http://www.w3.org/2000/svg', 'rect').x;
  const cases = {
    offlineSampleRate: stable(() => new OfflineAudioContext(1, 256, 48000), v => v.sampleRate),
    gainValue: stable(() => new OfflineAudioContext(1, 256, 48000).createGain().gain, v => v.value),
    captureTrackKind: stable(() => document.createElement('canvas').captureStream().getVideoTracks()[0], v => v.kind),
    emptyStreamActive: stable(() => new MediaStream(), v => v.active),
    cueTime: stable(() => new VTTCue(0, 1, 'cue'), v => v.startTime),
    iceCandidateMid: stable(() => new RTCIceCandidate({candidate: '', sdpMid: '0'}), v => v.sdpMid),
    readableLocked: stable(() => new ReadableStream(), v => v.locked),
    elementId: stable(() => document.createElement('div'), v => v.id),
    firstElement: stable(() => document.createElement('div'), v => v.firstElementChild),
    fragmentCount: stable(() => document.createDocumentFragment(), v => v.childElementCount),
    nextElement: stable(() => document.createTextNode('x'), v => v.nextElementSibling),
    elementTag: stable(() => document.createElement('div'), v => v.tagName),
    hasId: stable(() => document.createElement('div'), v => v.hasAttribute('id'), 'calls'),
    writableLocked: stable(() => new WritableStream(), v => v.locked),
    touchClientX: stable(() => new Touch({identifier: 1, target: document, clientX: 5}), v => v.clientX),
    touchesLength: stable(() => new TouchEvent('touchstart').touches, v => v.length),
    transformReadable: stable(() => new TransformStream(), v => v.readable),
    queueHighWaterMark: stable(() => new CountQueuingStrategy({highWaterMark: 2}), v => v.highWaterMark),
    ...shared,
    rectX: stable(() => new DOMRect(9, 10, 11, 12), v => v.x),
    documentRoot: stable(() => document, v => v.documentElement),
    documentBody: stable(() => document, v => v.body),
    inertTitle: stable(() => document.implementation.createHTMLDocument('hello'), v => v.title),
    rectRight: stable(() => new DOMRect(9, 10, 11, 12), v => v.right),
    rectSet: repeatedWrite(() => new DOMRect(), (v, i) => { v.x = i; }, v => v.x),
    animationRate: stable(() => new Animation(), v => v.playbackRate),
    xpathResultType: stable(() => document.evaluate('count(//body)', document, null, XPathResult.NUMBER_TYPE, null), v => v.resultType),
    xhrResponseXml: stable(() => new XMLHttpRequest(), v => v.responseXML),
    svgAnchorTarget: stable(() => document.createElementNS('http://www.w3.org/2000/svg', 'a'), v => v.target),
    effectTarget: stable(() => new KeyframeEffect(document.body, [], 100), v => v.target),
    rangeStart: stable(() => document.createRange(), v => v.startOffset),
    rangeCollapsed: stable(() => document.createRange(), v => v.collapsed),
    matrixString: stable(() => new DOMMatrixReadOnly(), v => v.toString(), 'calls'),
    matrixX: stable(() => new DOMMatrix(), v => v.m11),
    matrixSet: repeatedWrite(() => new DOMMatrix(), (v, i) => { v.m11 = i; }, v => v.m11),
    quadP1: stable(() => new DOMQuad(), v => v.p1),
    keywordValue: stable(() => new CSSKeywordValue('auto'), v => v.value),
    unitUnit: stable(() => CSS.px(12), v => v.unit),
    unitSet: repeatedWrite(() => CSS.px(12), (v, i) => { v.value = i; }, v => v.value),
    videoWidth: stable(() => document.createElement('video'), v => v.videoWidth),
    inlineStyleMap: stable(() => document.createElement('div'), v => v.attributeStyleMap),
    linkSheet: stable(() => document.createElement('link'), v => v.sheet),
    canvasWidth: stable(() => document.createElement('canvas'), v => v.width),
    formLength: stable(() => document.createElement('form'), v => v.length),
    selectLength: stable(() => document.createElement('select'), v => v.length),
    buttonType: stable(() => document.createElement('button'), v => v.type),
    htmlTitle: stable(() => document.createElement('div'), v => v.title),
    classListLength: stable(classTokens, v => v.length),
    canvasGlobalAlpha: stable(() => document.createElement('canvas').getContext('2d'), v => v.globalAlpha),
    canvasLineWidth: stable(() => document.createElement('canvas').getContext('2d'), v => v.lineWidth),
    classListValue: stable(classTokens, v => v.value),
    textLength: stable(() => document.createTextNode('hello'), v => v.length),
    attrName: stable(() => document.createAttribute('name'), v => v.name),
    classListContains: stable(classTokens, v => v.contains('b'), 'calls'),
    nodeType: stable(() => document.createElement('div'), v => v.nodeType),
    documentNodeType: stable(() => document, v => v.nodeType),
    formNodeType: stable(() => document.createElement('form'), v => v.nodeType),
    selectNodeType: stable(() => document.createElement('select'), v => v.nodeType),
    classListItem: stable(classTokens, v => v.item(1), 'calls'),
    listenerPosition: stable(() => new OfflineAudioContext(1, 128, 48000).listener, v => v.positionX),
    oscillatorEnded: stable(() => new OfflineAudioContext(1, 128, 48000).createOscillator(), v => v.onended),
    classListIndex: stable(classTokens, v => v[1]),
    transferLength: stable(() => new DataTransfer().items, v => v.length),
    detachedClassListLength: stable(
      () => classTokens(document.implementation.createHTMLDocument('')), v => v.length),
    navigatorLanguage: stable(() => navigator, v => v.language),
    signalAborted: stable(() => new AbortController().signal, v => v.aborted),
    controllerSignal: stable(() => new AbortController(), v => v.signal),
    screenWidth: stable(() => screen, v => v.width),
    screenAngle: stable(() => screen.orientation, v => v.angle),
    taskPriority: stable(() => new TaskController().signal, v => v.priority),
    portOnMessage: stable(() => new MessageChannel().port1, v => v.onmessage),
    messageData: stable(() => new MessageEvent('message', {data: 'x'}), v => v.data),
    timingStart: stable(() => performance.timing, v => v.navigationStart),
    attributeMapLength: stable(() => document.createElement('div').attributes, v => v.length),
    attributeMapLookup: stable(() => document.createElement('div').attributes, v => v.getNamedItem('title')),
    navigationType: stable(() => performance.navigation, v => v.type),
    intersectionRoot: stable(() => new IntersectionObserver(() => {}), v => v.root),
    markDuration: stable(() => performance.mark('moli-signature'), v => v.duration),
    timeOrigin: stable(() => performance, v => v.timeOrigin),
    ruleListSize: stable(() => new CSSStyleSheet().cssRules, v => v.length),
    mediaListSize: stable(() => new CSSStyleSheet().media, v => v.length),
    historyLength: stable(() => history, v => v.length),
    implementationFeature: stable(() => document.implementation, v => v.hasFeature()),
    documentImplementation: stable(() => document, v => v.implementation),
    emptyStreamTracks: stable(() => new MediaStream(), s => s.getTracks().length, 'calls'),
    imageDataWidth: stable(() => new ImageData(4, 4), v => v.width),
    inlineMapSize: stable(() => document.body.attributeStyleMap, v => v.size),
    canvasVideoTracks: stable(
      () => document.createElement('canvas').captureStream(0), s => s.getVideoTracks().length, 'calls'),
    windowCaptureEvents: stable(() => window, v => v.captureEvents(), 'calls'),
    windowFrameElement: stable(() => window, v => v.frameElement),
    visualViewportWidth: stable(() => visualViewport, v => v.width),
    walkerRoot: stable(() => document.createTreeWalker(document.body), v => v.root),
    iteratorMask: stable(() => document.createNodeIterator(document.body), v => v.whatToShow),
    pluginArrayLength: stable(() => navigator.plugins, v => v.length),
    pluginItem: stable(() => navigator.plugins, v => v.item(0), 'calls'),
    customStateCount: stable(() => { const name = 'x-bench-state'; if (!customElements.get(name)) customElements.define(name, class extends HTMLElement {}); return document.createElement(name).attachInternals().states; }, v => v.size),
    transitionTypeCount: stable(() => { const vt = document.startViewTransition(() => {}); vt.ready.catch(() => {}); const types = vt.types; vt.skipTransition(); return types; }, v => v.size),
    fileSize: stable(() => new File(['x'], 'file.txt'), v => v.size),
    readerState: stable(() => new FileReader(), v => v.readyState),
    registryMiss: stable(() => customElements, v => v.get('x-does-not-exist')),
    exceptionName: stable(() => new DOMException('message', 'DataError'), v => v.name),
    requestMethod: stable(() => new Request('https://example.test/'), v => v.method),
    responseStatus: stable(() => new Response(), v => v.status),
    rectListCount: stable(() => document.body.getClientRects(), v => v.length),
    rectListItem: stable(() => document.body.getClientRects(), v => v.item(0)),
    headersGet: stable(() => new Headers({a: 'b'}), v => v.get('a'), 'calls'),
    // Keep the listener list stable. Measure duplicate adds and missing
    // removals on a derived receiver separately from dispatch.
    borrowedDivAdd: stable(
      () => [document.createElement('div'), () => {}, EventTarget.prototype.addEventListener],
      v => v[2].call(v[0], 'tick', v[1]), 'calls'),
    borrowedDivRemove: stable(
      () => [document.createElement('div'), () => {}, EventTarget.prototype.removeEventListener],
      v => v[2].call(v[0], 'tick', v[1]), 'calls'),
    derivedEventType: stable(() => new CustomEvent('tick'), v => v.type),
    pointerDetail: stable(() => new PointerEvent('pointermove', {detail: 7}), v => v.detail),
    pointerId: stable(() => new PointerEvent('pointermove', {pointerId: 1}), v => v.pointerId),
    mouseClientX: stable(() => new MouseEvent('mousemove', {clientX: 8}), v => v.clientX),
    keyboardKey: stable(() => new KeyboardEvent('keydown', {key: 'a'}), v => v.key),
    hashChangeURL: stable(() => new HashChangeEvent('hashchange', {newURL: '#x'}), v => v.newURL),
    transitionProperty: stable(() => new TransitionEvent('transitionend', {propertyName: 'color'}), v => v.propertyName),
    transferEffect: stable(() => new DataTransfer(), v => v.dropEffect),
    urlPort: stable(() => new URL('https://example.test:8080/'), v => v.port),
    xhrState: stable(() => new XMLHttpRequest(), v => v.readyState),
    lengthValue: stable(() => document.createElementNS('http://www.w3.org/2000/svg', 'svg').createSVGLength(), v => v.value),
    polygonPoints: stable(() => document.createElementNS('http://www.w3.org/2000/svg', 'polygon'), v => v.points),
    filterResult: stable(() => document.createElementNS('http://www.w3.org/2000/svg', 'feTile'), v => v.result),
    useWidth: stable(() => document.createElementNS('http://www.w3.org/2000/svg', 'use'), v => v.width),
    svgMatrixA: stable(() => document.createElementNS('http://www.w3.org/2000/svg', 'svg').createSVGTransform().matrix, v => v.a),
    svgViewportWidth: stable(() => document.createElementNS('http://www.w3.org/2000/svg', 'svg'), v => v.width),
    svgBaseVal: stable(svgX, v => v.baseVal),
    selectionRangeCount: stable(() => getSelection(), v => v.rangeCount),
    staticListRead: stable(() => document.querySelectorAll('html'), v => v[0]),
    largeListRead: stable(() => { const div = document.createElement('div'); div.innerHTML = '<i></i>'.repeat(1001); return div.querySelectorAll('i'); }, v => v[0]),
    staticListLength: stable(() => document.querySelectorAll('html'), v => v.length),
    liveListLength: stable(() => document.body.childNodes, v => v.length),
    staticListItem: stable(() => document.querySelectorAll('html'), v => v.item(0)),
    liveListItem: stable(() => document.documentElement.childNodes, v => v.item(0)),
    radioGroupValue: stable(() => { const f = document.createElement('form'); f.innerHTML = '<input name="g" type="radio" checked><input name="g" type="radio">'; return f.elements.namedItem('g'); }, v => v.value),
    liveChildrenLength: stable(() => document.documentElement.children, v => v.length),
    liveChildrenItem: stable(() => document.documentElement.children, v => v.item(0)),
    controlCollectionName: stable(() => document.createElement('form').elements, v => v.namedItem('missing')),
    collectionOptionsLength: stable(() => document.createElement('select').options, v => v.length),
    collectionSelected: stable(() => { const s = document.createElement('select'); s.innerHTML = '<option>A</option>'; return s.options; }, v => v.selectedIndex),
    allLength: stable(() => document.all, v => v.length),
    allItem: stable(() => document.all, v => v.item(0)),
    allCall: stable(() => document.all, v => v(0)),
    svgNumberValue: stable(
      () => document.createElementNS('http://www.w3.org/2000/svg', 'svg').createSVGNumber(),
      v => v.value),
    inlineStyleLength: stable(inlineStyle, v => v.length),
    inlineStyleParent: stable(inlineStyle, v => v.parentRule),
    keyframeAt: stable(() => { const sheet = new CSSStyleSheet(); sheet.replaceSync('@keyframes show {from {opacity:0}}'); return sheet.cssRules[0]; }, v => v[0]),
    mediaRuleKind: stable(() => { const sheet = new CSSStyleSheet(); sheet.replaceSync('@media all {}'); return sheet.cssRules[0]; }, v => v.type),
    styleRuleKind: stable(() => { const sheet = new CSSStyleSheet(); sheet.replaceSync('p{}'); return sheet.cssRules[0]; }, v => v.type),
    mediaRuleRules: stable(() => { const sheet = new CSSStyleSheet(); sheet.replaceSync('@media all {}'); return sheet.cssRules[0]; }, v => v.cssRules),
    mediaRuleText: stable(() => { const sheet = new CSSStyleSheet(); sheet.replaceSync('@media all {}'); return sheet.cssRules[0]; }, v => v.conditionText),
    keyframeCount: stable(() => { const sheet = new CSSStyleSheet(); sheet.replaceSync('@keyframes k {to {opacity:1}}'); return sheet.cssRules[0]; }, v => v.length),
    counterStyleName: stable(() => { const sheet = new CSSStyleSheet(); sheet.replaceSync('@counter-style chips {system: cyclic; symbols: "x";}'); return sheet.cssRules[0]; }, v => v.name),
    mediaRuleMedia: stable(() => { const sheet = new CSSStyleSheet(); sheet.replaceSync('@media screen {}'); return sheet.cssRules[0]; }, v => v.media),
    layerBlockName: stable(() => { const sheet = new CSSStyleSheet(); sheet.replaceSync('@layer outer {}'); return sheet.cssRules[0]; }, v => v.name),
    inlineStyleColor: stable(inlineStyle, v => v.color),
    inlineStyleValue: stable(inlineStyle, v => v.getPropertyValue('color'), 'calls'),
    sheetDisabled: stable(() => new CSSStyleSheet(), v => v.disabled),
    mediaMatches: stable(() => matchMedia('all'), v => v.matches),
    ruleStyleLength: stable(ruleStyle, v => v.length),
    ruleStyleParent: stable(ruleStyle, v => v.parentRule),
    ruleStyleColor: stable(ruleStyle, v => v.color),
    ruleStyleIndex: stable(ruleStyle, v => v[0]),
    mediaMetadataTitle: stable(() => new MediaMetadata({title: 'example'}), v => v.title),
    internalsRoot: stable(() => {
      customElements.define('x-internals', class extends HTMLElement {
        constructor() { super(); this.internals = this.attachInternals(); }
      });
      return document.createElement('x-internals').internals;
    }, v => v.shadowRoot),
  };
  // Drain once to separate next() receiver checks from cursor construction.
  for (const [name, open] of [
    ['eventCountsNext', () => performance.eventCounts.keys()],
    ['headersNext', () => new Headers().keys()],
    ['formDataNext', () => new FormData().entries()],
    ['paramsNext', () => new URLSearchParams().values()],
    ['fontSetNext', () => document.fonts.values()],
    ['styleMapNext', () => document.body.attributeStyleMap.keys()],
  ]) {
    cases[name] = stable(() => {
      const cursor = open();
      while (!cursor.next().done) {}
      return cursor;
    }, cursor => cursor.next().done, 'calls');
  }
  for (const [name, test] of Object.entries(shared)) {
    cases[name + 'Worker'] = {...test, worker: true};
  }
  // Keep Window-only factories out of the Worker workloads.
  for (const [name, tag, read, expected] of [
    ['InputValue', 'input', v => v.value, ''],
    ['InputType', 'input', v => v.type, 'text'],
    ['InputDisabled', 'input', v => v.disabled, false],
    ['TextAreaValue', 'textarea', v => v.value, ''],
    ['AnchorHref', 'a', v => v.href, ''],
  ]) {
    for (const detached of [false, true]) {
      const key = (detached ? 'detached' : 'window') + name;
      cases[key] = workload(() => {
        const doc = detached ? document.implementation.createHTMLDocument('') : document;
        return Array.from({length: 128}, () => doc.createElement(tag));
      }, values => {
        let hits = 0;
        for (let i = 0; i < count; ++i) hits += read(values[i & 127]) === expected;
        if (hits !== count) throw Error(key);
        return hits;
      }, 'reads');
    }
  }
  return cases;
})()
