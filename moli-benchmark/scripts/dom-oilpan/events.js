(() => {
  const type = 'bench-event';

  // Use the same EventInit dictionary as the fresh dispatch cases. Check
  // identity during allocation and inspect only the last event's properties.
  function createEvents(count) {
    const init = {bubbles: true};
    return {
      count, unit: 'events',
      run() {
        let previous = null;
        let fresh = 0;
        for (let i = 0; i < count; ++i) {
          const event = new Event(type, init);
          fresh += event !== previous;
          previous = event;
        }
        if (fresh !== count || previous.type !== type || !previous.bubbles ||
            previous.target !== null) throw Error('Invalid event construction');
        return fresh;
      },
    };
  }

  // Depth is the number of ancestors above the target. Keep the whole path
  // detached so neither Document nor Window adds an extra invocation target.
  function dispatch(count, {standalone = false, depth = 0, listeners = 'none',
                             bubbles = true, fresh = false} = {}) {
    const root = standalone ? new EventTarget() : document.createElement('div');
    let target = root;
    for (let i = 0; i < depth; ++i) {
      target = target.appendChild(document.createElement('div'));
    }
    const init = {bubbles};
    const reused = new Event(type, init);
    let checking = true;
    let phases = '';
    let calls = 0;
    function listen(owner, capture, name = type) {
      owner.addEventListener(name, event => {
        ++calls;
        if (checking) {
          phases += event.target === target && event.currentTarget === owner
            ? event.eventPhase : '!';
        }
      }, capture);
    }
    if (listeners === 'capture' || listeners === 'all') listen(root, true);
    if (listeners === 'target' || listeners === 'all') listen(target, false);
    if (listeners === 'bubble' || listeners === 'all') listen(root, false);
    if (listeners === 'other') {
      // Prove a real listener is registered before dispatching the unmatched type.
      listen(root, false, 'other');
      target.dispatchEvent(new Event('other', init));
      if (phases !== '3') throw Error('Missing other-type listener');
      phases = '';
    }

    // Check phase order and target identity once, outside the timed loop.
    // Even a non-bubbling event must reach the root's capture listener.
    const expected = {
      none: '', other: '', capture: '1', target: '2', bubble: '3',
      all: bubbles ? '123' : '12',
    }[listeners];
    if (!target.dispatchEvent(reused) || phases !== expected) {
      throw Error('Unexpected event phases ' + phases + ' for ' + listeners);
    }
    checking = false;

    return {
      count, unit: 'dispatches',
      run() {
        calls = 0;
        let allowed = 0;
        let event;
        for (let i = 0; i < count; ++i) {
          event = fresh ? new Event(type, init) : reused;
          allowed += target.dispatchEvent(event);
        }
        if (allowed !== count || calls !== count * expected.length ||
            event.target !== target || event.currentTarget !== null || event.eventPhase !== 0) {
          throw Error('Incorrect event delivery or dispatch cleanup');
        }
        return allowed + calls;
      },
    };
  }

  // Discovery uses Object.keys. Only the selected getter runs and installs
  // listeners, once, before the runner starts warmup and adaptive batching.
  return {
    get eventCreate() { return createEvents(1024); },
    get eventTargetEmpty() { return dispatch(2048, {standalone: true}); },
    get eventTargetListener() { return dispatch(1024, {standalone: true, listeners: 'target'}); },
    get eventTargetFresh() { return dispatch(1024, {standalone: true, fresh: true}); },
    get eventNodeEmpty() { return dispatch(2048); },
    get eventNodeListener() { return dispatch(1024, {listeners: 'target'}); },
    get eventNodeFresh() { return dispatch(1024, {fresh: true}); },

    get eventPath4Empty() { return dispatch(1024, {depth: 4}); },
    get eventPath32Empty() { return dispatch(512, {depth: 32}); },
    get eventPath32OtherType() { return dispatch(512, {depth: 32, listeners: 'other'}); },
    get eventPath32Capture() { return dispatch(512, {depth: 32, listeners: 'capture'}); },
    get eventPath32Bubble() { return dispatch(512, {depth: 32, listeners: 'bubble'}); },
    get eventPath32All() { return dispatch(384, {depth: 32, listeners: 'all'}); },
    get eventPath32NoBubble() {
      return dispatch(384, {depth: 32, listeners: 'all', bubbles: false});
    },
  };
})()
