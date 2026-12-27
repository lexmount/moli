(() => {
  const checks = [];
  const other = document.querySelector('iframe').contentWindow;
  const realms = [
    ['main', globalThis],
    ['iframe', other],
  ];
  const same = (actual, expected) => JSON.stringify(actual) === JSON.stringify(expected);
  const assert = (condition, message) => {
    if (!condition) throw Error(message);
  };
  const run = (name, body) => {
    try {
      body();
      checks.push({ name, passed: true });
    } catch (error) {
      checks.push({ name, passed: false, detail: String(error) });
    }
  };
  const errorFrom = body => {
    try {
      body();
    } catch (error) {
      return error;
    }
  };
  function destination(owner, offscreen) {
    const canvas = offscreen
      ? new owner.OffscreenCanvas(4, 4)
      : owner.document.createElement('canvas');
    canvas.width = canvas.height = 4;
    const context = canvas.getContext('2d');
    context.imageSmoothingEnabled = false;
    return context;
  }
  const pixel = (context, x = 0, y = 0) => Array.from(context.getImageData(x, y, 1, 1).data);
  for (let ownerIndex = 0; ownerIndex < realms.length; ownerIndex++) {
    const [ownerName, owner] = realms[ownerIndex],
      image = new owner.Image();
    for (const [calleeName, callee] of realms)
      for (const offscreen of [false, true]) {
        const label =
          ownerName + ' image / ' + calleeName + ' ' + (offscreen ? 'offscreen' : 'html');
        const context = destination(callee, offscreen);
        const draw = context.drawImage;
        const clear = () => context.clearRect(0, 0, 4, 4);
        for (const count of [3, 5, 9])
          run(label + ' ' + count + ' argument conversion order', () => {
            const values =
              count === 9 ? [0, 0, 2, 2, 0, 0, 2, 2] : count === 5 ? [0, 0, 2, 2] : [0, 0];
            const calls = [];
            draw.call(
              context,
              image,
              ...values.map((value, index) => ({
                valueOf() {
                  calls.push(index);
                  return value;
                },
              })),
            );
            assert(
              same(
                calls,
                values.map((_, index) => index),
              ),
              'conversion order',
            );
          });
      }
  }
  const failure = checks.find(c => !c.passed);
  if (failure) throw new Error(JSON.stringify(failure));
  return checks.length;
})();
