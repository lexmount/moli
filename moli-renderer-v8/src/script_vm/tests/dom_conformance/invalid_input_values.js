(() => {
  const globals=[window,document.getElementById('child').contentWindow];
  const rows=[],errors=[];
  const add=(label,checks)=>rows.push({label,checks});
  for(let realm=0;realm<globals.length;realm++) {
    const g=globals[realm],other=globals[1-realm];
    for(const documentKind of ['live','windowless','parsed']) {
      const d=documentKind==='live'?g.document:documentKind==='windowless'?
        g.document.implementation.createHTMLDocument(''):
        new g.DOMParser().parseFromString('<!doctype html><body>','text/html');
      for(const type of ['number','date','month','time','week','datetime-local']) {
        const node=d.createElement('input');node.type=type;node.value='\uD800';
        add([realm,documentKind,type,'invalid'].join('/'),{value:node.value===''});
      }
    }
  }
  globalThis.__uiEventResults = {rows, errors,
    passed: errors.length === 0 && rows.every(row => Object.values(row.checks).every(value => value === true))};
  if (!__uiEventResults.passed) {
    throw new Error(JSON.stringify(errors[0] || rows.find(row => Object.values(row.checks).includes(false))));
  }
  return rows.length;
})()
