// Time only the removal of Field rows. A live view, a static snapshot and
// an observer exercise different ownership and notification requirements.
(() => {
  const count = 4000;
  const source = Array.from({length: count}, (_, i) =>
    '<li><b>SKU-' + i + '</b><i>' + ((i * 31 + 17) % 10007) + '</i></li>').join('');
  function clear({attached = true, held = false, observed = false} = {}) {
    let root, snapshot, live, observer;
    return {
      count, unit: 'rows',
      setup() {
        if (!root) {
          root = document.createElement('div');
          if (attached) document.body.appendChild(root);
          if (observed) observer = new MutationObserver(() => {});
        }
        observer?.disconnect();
        root.innerHTML = source;
        if (held) {
          snapshot = Array.from(root.querySelectorAll('li'));
          live = root.children;
          if (snapshot.length !== count || live.length !== count) throw Error('Missing rows');
        }
        observer?.observe(root, {childList: true});
      },
      run() {
        root.innerHTML = '';
        return count;
      },
      verify() {
        if (root.firstChild !== null || root.lastChild !== null) throw Error('Rows survived');
        let removed;
        if (observed) {
          const records = observer.takeRecords();
          observer.disconnect();
          const record = records[0];
          if (records.length !== 1 || record.target !== root || record.type !== 'childList' ||
              record.addedNodes.length || record.removedNodes.length !== count)
            throw Error('Wrong removal record');
          removed = record.removedNodes;
        }
        if (held) {
          if (live !== root.children || live.length) throw Error('Stale child view');
          for (let i = 0; i < count; ++i) {
            const row = snapshot[i];
            if (row.parentNode !== null || row.firstChild.textContent !== 'SKU-' + i ||
                (removed && removed[i] !== row)) throw Error('Wrong removed row at ' + i);
          }
        }
      },
    };
  }
  return {
    fieldClearDetached: clear({attached: false}),
    fieldClearAttached: clear(),
    fieldClearHeld: clear({held: true}),
    fieldClearObserved: clear({held: true, observed: true}),
  };
})()
