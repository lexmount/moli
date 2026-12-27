(() => {
  if (!document.documentElement) document.append(document.createElement('html'));
  if (!document.body) document.documentElement.append(document.createElement('body'));
  const iframe = document.createElement('iframe');
  document.body.append(iframe);
  const failures = [];
  const check = (actual, expected, label) => {
    if (JSON.stringify(actual) !== JSON.stringify(expected)) {
      failures.push(`${label}: ${JSON.stringify(actual)} != ${JSON.stringify(expected)}`);
    }
  };
  for (const doc of [document, iframe.contentDocument]) {
    const win = doc.defaultView;
    class MovingFace extends win.HTMLElement {
      static formAssociated = true;
      constructor() { super(); this.internals = this.attachInternals(); this.events = []; }
      connectedCallback() { this.events.push('connected'); }
      disconnectedCallback() { this.events.push('disconnected'); }
      connectedMoveCallback() { this.events.push('moved'); }
      formAssociatedCallback(form) { this.events.push(`form:${form ? form.dataset.label : 'null'}`); }
      formDisabledCallback(value) { this.events.push(`disabled:${value}`); }
    }
    win.customElements.define('form-removal-face', MovingFace);
    const form = (id) => {
      const node = doc.createElement('form');
      node.id = id;
      node.dataset.label = id;
      return node;
    };
    // Each atomic move reports only the final owner, after the move reaction.
    {
      const root = doc.createElement('div'), a = form('a'), b = form('b');
      const face = doc.createElement('form-removal-face');
      root.append(a, b, face); doc.body.append(root);
      for (const [parent, owner] of [[a, a], [b, b], [root, null]]) {
        face.events.length = 0;
        parent.moveBefore(face, null);
        const label = owner ? owner.id : 'null';
        check(face.events, ['moved', 'form:' + label], 'atomic move to ' + label);
        check(face.internals.form === owner, true, 'owner after atomic move to ' + label);
      }
      root.remove();
    }
  }
  iframe.remove();
  if (failures.length) throw new Error(failures.join('\n'));
  return true;
})()
