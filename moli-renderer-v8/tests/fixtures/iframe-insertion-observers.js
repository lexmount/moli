(() => {
  const failures = [];
  let cases = 0;
  const observers = [
    ['length', owner => owner.frames.length, 1],
    ['numeric-value', owner => owner[1] === undefined, true],
    ['numeric-query', owner => 1 in owner, false],
    ['numeric-descriptor', owner => Object.getOwnPropertyDescriptor(owner, '1') === undefined, true],
    ['numeric-enumeration', owner => Object.getOwnPropertyNames(owner).includes('1'), false],
    ['content-window', (_owner, second) => second.contentWindow === null, true],
    ['content-document', (_owner, second) => second.contentDocument === null, true],
  ];
  for (const realm of ['main', 'child']) {
    const parent = realm === 'child' ? document.createElement('iframe') : null;
    if (parent) {
      // Blank grandchildren must not repeat their ancestor's URL.
      parent.src = 'about:blank?insertion-owner';
      document.body.append(parent);
    }
    const owner = parent ? parent.contentWindow : window;
    const doc = owner.document;
    for (const [name, observe, expected] of observers) {
      const fragment = doc.createDocumentFragment();
      const first = fragment.appendChild(doc.createElement('iframe'));
      const second = fragment.appendChild(doc.createElement('iframe'));
      const events = [];
      let secondLoaded = false;
      let observation;
      first.onload = () => {
        events.push('first');
        observation = {
          firstConnected: first.isConnected,
          secondConnected: second.isConnected,
          secondLoadedBeforeRead: secondLoaded,
        };
        try {
          observation.value = observe(owner, second);
        } catch (error) {
          observation.error = String(error.stack || error);
        }
        observation.secondLoadedAfterRead = secondLoaded;
      };
      second.onload = () => {
        events.push('second');
        secondLoaded = true;
      };
      try {
        doc.body.append(fragment);
        cases++;
        if (!observation || !observation.firstConnected || !observation.secondConnected ||
            observation.secondLoadedBeforeRead || observation.secondLoadedAfterRead ||
            observation.error || observation.value !== expected || !secondLoaded ||
            events.join(',') !== 'first,second' || owner.frames.length !== 2 ||
            owner[0] !== first.contentWindow || owner[1] !== second.contentWindow) {
          failures.push({realm, name, expected, observation, secondLoaded, events});
        }
      } finally {
        first.remove();
        second.remove();
      }
    }
    if (parent) parent.remove();
  }
  return {cases, failures};
})()
