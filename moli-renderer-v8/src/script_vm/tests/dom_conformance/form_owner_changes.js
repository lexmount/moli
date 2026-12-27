(() => {
  if (!document.documentElement) document.append(document.createElement('html'));
  if (!document.body) document.documentElement.append(document.createElement('body'));
  const iframe = document.createElement('iframe');
  document.body.append(iframe);
  const failures = [];
  let count = 0;
  const check = (actual, expected, label) => {
    count++;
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
    // An implicit owner traveling in the same subtree stays associated.
    {
      const root = doc.createElement('div'), owner = form('carried');
      const face = doc.createElement('form-removal-face');
      owner.append(face); root.append(owner); doc.body.append(root); face.events.length = 0;
      root.append(owner);
      check(face.events, ['disconnected', 'connected'], 'move owner with descendant');
      face.events.length = 0;
      owner.remove();
      check(face.events, ['disconnected'], 'remove owner with descendant');
      check(face.internals.form === owner, true, 'detached subtree keeps implicit owner');
      root.remove();
    }
    // Explicit owners outside the moved subtree must see both ID lookup states.
    for (const duplicate of [false, true]) {
      const root = doc.createElement('div'), a = form('target'), b = form('other');
      if (duplicate) b.id = 'target';
      const face = doc.createElement('form-removal-face'); face.setAttribute('form', 'target');
      root.append(a, b, face); doc.body.append(root); face.events.length = 0;
      root.append(a);
      check(face.events, duplicate ? ['form:other'] : ['form:null', 'form:target'], 'move external owner');
      check(face.internals.form === (duplicate ? b : a), true, 'external owner after move');
      root.remove();
    }
    // Pre-insertion validation must finish before any removal or reactions.
    {
      const owner = form('invalid'), face = doc.createElement('form-removal-face');
      owner.append(face); doc.body.append(owner); face.events.length = 0;
      let error = null;
      try { face.append(owner); } catch (e) { error = e.name; }
      check(error, 'HierarchyRequestError', 'cyclic insertion');
      check(face.events, [], 'invalid insertion has no reactions');
      check(face.internals.form === owner, true, 'invalid insertion retains owner');
      owner.remove();
    }
  }
  iframe.remove();
  if (failures.length) throw new Error(failures.join('\n'));
  return count;
})()
