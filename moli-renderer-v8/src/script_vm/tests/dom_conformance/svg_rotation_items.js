(() => {
  const ns = 'http://www.w3.org/2000/svg';
  const other = document.querySelector('iframe').contentWindow;
  let count = 0;
  for (const w of [window, other]) {
    const realm = w === window ? 'main' : 'child';
    const docs = [
      w.document, w.document.implementation.createHTMLDocument(''),
      new w.DOMParser().parseFromString('<svg xmlns="' + ns + '"/>', 'image/svg+xml')
    ];
    for (const [index, doc] of docs.entries()) {
      const label = realm + '/' + index + '/text';
      const create = () => {
        const text = doc.createElementNS(ns, 'text');
        text.setAttribute('rotate', '1 2');
        return text;
      };
      {
        const text = create(), list = text.rotate.baseVal, first = list.getItem(0);
        first.value = { valueOf() {
          text.removeAttribute('rotate');
          text.setAttribute('rotate', '1 2');
          return 7;
        }};
        if (first.value !== 7 || list.length !== 2 || list.getItem(0).value !== 1 ||
            list.getItem(1).value !== 2 || list.getItem(0) === first) {
          throw Error(label + '/setter-conversion-detaches-item');
        }
        count++;
      }
      {
        const text = create(), values = text.rotate;
        const first = values.baseVal.getItem(0), animated = values.animVal.getItem(0);
        text.setAttributeNS('urn:unrelated', 'p:rotate', '');
        text.removeAttributeNS('urn:unrelated', 'rotate');
        text.setAttribute('ROTATE', '');
        text.removeAttribute('ROTATE');
        if (values.baseVal.getItem(0) !== first || values.animVal.getItem(0) !== animated ||
            first.value !== 1 || animated.value !== 1) {
          throw Error(label + '/unrelated-namespace-and-case');
        }
        count++;
      }
    }
  }
  return count;
})()
