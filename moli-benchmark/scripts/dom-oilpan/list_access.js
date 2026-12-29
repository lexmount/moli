// Compare a stable set of identities using direct array loads, indexed DOM
// interceptors and generic array algorithms. The timer includes the search,
// while list construction and warming the wrappers are outside the sample.
(() => {
  const rows = 400;
  const root = document.createElement('section');
  root.innerHTML = '<i></i>'.repeat(rows);
  const snapshot = root.querySelectorAll('i');
  const children = root.children;
  const array = Array.from(snapshot);
  const absent = document.createElement('i');
  const cases = {};
  const indexOf = Array.prototype.indexOf;

  // Count the actual number of positions in each search interval, including
  // misses. A user-defined length can hide real members or expose prototype
  // properties. Do not use the snapshot's unmodified size as the denominator.
  function search(receiver, needle, from, expected, stop) {
    const start = from < 0 ? stop + from : from;
    const examined = (expected < 0 ? stop : expected + 1) - start;
    const iterations = Math.ceil(65536 / examined);
    return {
      count: examined * iterations, unit: 'positions',
      run() {
        let sum = 0;
        for (let i = 0; i < iterations; ++i)
          sum += 1 + indexOf.call(receiver, needle, from);
        if (sum !== (expected + 1) * iterations) throw Error('Wrong indexOf result');
        return sum + iterations;
      },
    };
  }

  function read(receiver, mode) {
    const passes = 128;
    return {
      count: rows * passes, unit: 'members',
      run() {
        let sum = 0;
        for (let i = 0; i < passes; ++i) {
          if (mode === 'has') {
            for (let j = 0; j < rows; ++j) sum += j in receiver;
          } else if (mode === 'item') {
            for (let j = 0; j < rows; ++j) sum += receiver.item(j) === array[j];
          } else if (mode === 'from') {
            const values = Array.from(receiver);
            for (let j = 0; j < rows; ++j) sum += values[j] === array[j];
          } else {
            for (let j = 0; j < rows; ++j) sum += receiver[j] === array[j];
          }
        }
        if (sum !== rows * passes) throw Error('Wrong member identity or presence');
        return sum;
      },
    };
  }

  for (const [kind, receiver] of [['Array', array], ['Static', snapshot], ['Live', children]]) {
    cases['indexOf' + kind + 'Middle'] = search(receiver, array[199], 0, 199, rows);
    cases['indexOf' + kind + 'Missing'] = search(receiver, absent, 0, -1, rows);
    cases['indexOf' + kind + 'Negative'] = search(receiver, array[399], -128, 399, rows);
    for (const mode of ['has', 'read', 'from', 'item']) {
      if (mode === 'item' && kind === 'Array') continue;
      cases[mode + kind + 'Members'] = read(receiver, mode);
    }
  }

  const shortened = root.querySelectorAll('i');
  Object.defineProperty(shortened, 'length', { get: () => 100 });
  cases.indexOfShortened = search(shortened, array[199], 0, -1, 100);

  const extended = root.querySelectorAll('i');
  Object.setPrototypeOf(extended, {length: rows + 2, [rows + 1]: absent});
  cases.indexOfInherited = search(extended, absent, 0, rows + 1, rows + 2);

  // A static list must keep its identity and order after its source changes.
  const another = document.createElement('div');
  another.innerHTML = '<i></i>'.repeat(rows);
  const removed = another.querySelectorAll('i');
  const held = removed[249];
  another.replaceChildren();
  cases.indexOfRemoved = search(removed, held, 0, 249, rows);
  return cases;
})()
