// Transfer the same number of rows per sample, varying only the number
// of siblings per splice and the live ranges. Each li has one text child.
// All targets are empty, detached elements in the same document.
(() => {
  const count = 3200;

  function transfer(rows, mode) {
    const batches = count / rows;
    const tail = String(rows);
    let seed, inputs, ranges;
    return {
      count, unit: 'rows',
      setup() {
        // Build the seed once, before registering any ranges. Even discovery
        // of all cases together must leave the no-range page free of ranges.
        if (!seed) {
          seed = document.createDocumentFragment();
          for (let i = 1; i <= rows; ++i) {
            const item = document.createElement('li');
            item.textContent = String(i);
            seed.appendChild(item);
          }
          const size = mode === 'first' ? batches : mode === 'unrelated' ? 1 : 0;
          ranges = Array.from({length: size}, () => document.createRange());
          if (mode === 'unrelated')
            ranges[0].selectNodeContents(document.createTextNode('other'));
        }

        // Reuse the exact same ranges across samples. Each first-row range
        // watches one source, so every splice has a boundary to relocate.
        inputs = Array.from({length: batches}, (_, i) => {
          const fragment = seed.cloneNode(true);
          if (fragment.childElementCount !== rows) throw Error('Incorrect fragment size');
          if (mode === 'first') ranges[i].selectNodeContents(fragment.firstChild.firstChild);
          return {fragment, target: document.createElement('ul')};
        });
      },
      run() {
        let total = 0;
        for (let i = 0; i < batches; ++i) {
          const {fragment, target} = inputs[i];
          target.appendChild(fragment);
          // Check both ends without counting all the siblings a second time.
          const last = target.lastChild.textContent;
          if (fragment.firstChild || target.firstChild.textContent !== '1' || last !== tail)
            throw Error('Incorrect fragment transfer');
          total += Number(last);
          if (mode === 'first') {
            const range = ranges[i];
            if (range.startContainer !== fragment || range.endContainer !== fragment ||
                range.startOffset !== 0 || range.endOffset !== 0)
              throw Error('First-row range did not collapse at the fragment start');
          }
        }
        if (mode === 'unrelated') {
          const range = ranges[0];
          if (range.startContainer !== range.endContainer || range.startContainer.data !== 'other' ||
              range.startOffset !== 0 || range.endOffset !== 5)
            throw Error('Unrelated range changed');
        }
        inputs = null;
        return total;
      },
    };
  }

  const cases = {};
  for (const rows of [50, 400, 1600, 3200]) {
    cases['transferNoRange' + rows] = transfer(rows, 'none');
    cases['transferUnrelated' + rows] = transfer(rows, 'unrelated');
    cases['transferFirst' + rows] = transfer(rows, 'first');
  }
  return cases;
})()
