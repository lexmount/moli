// Each Field root starts with one output and 400 rows. Keep protocol
// objects and image load promises only until the current batch completes.
const refs = [], batch = [], loads = [];
function capture(root) {
  if (kept) kept.push(root);
  refs.push(new WeakRef(root));
  switch (kind) {
    case 'img':
      root.appendChild(document.createElement('img'));
      break;
    case 'mixed':
    case 'loaded': {
      if (kind === 'mixed') {
        root.appendChild(document.createElementNS('http://www.w3.org/2000/svg', 'svg'));
      }
      const image = root.appendChild(document.createElement('img'));
      document.body.appendChild(root);
      batch.push(root);
      loads.push(new Promise((resolve, reject) => {
        image.onload = () => {
          image.onload = image.onerror = null;
          if (image.complete && image.naturalWidth === 1) resolve();
          else reject(Error('Missing image data'));
        };
        image.onerror = () => reject(Error('Image load failed'));
        image.src = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=';
      }));
      break;
    }
    case 'svg':
      root.appendChild(document.createElementNS('http://www.w3.org/2000/svg', 'svg'));
      break;
    case 'custom':
      root.appendChild(document.createElement('field-row'));
      break;
    case 'shadow':
      root.attachShadow({mode: 'open'}).appendChild(document.createElement('slot'));
      break;
    case 'template':
      root.appendChild(document.createElement('template')).innerHTML = '<span>content</span>';
      break;
    case 'describe':
    case 'snapshot':
      document.body.appendChild(root);
      batch.push(root);
      break;
  }
}

function intact(root) {
  const extra = kind === 'mixed' ? 2 : Number(['img', 'loaded', 'svg', 'custom', 'template'].includes(kind));
  if (root.childElementCount !== 401 + extra) return false;
  if (kind === 'shadow') return root.shadowRoot.firstChild.localName === 'slot';
  if (kind === 'template') return root.lastChild.content.textContent === 'content';
  if (kind === 'mixed' && root.lastChild.previousSibling.localName !== 'svg') return false;
  if (kind === 'loaded' || kind === 'mixed') return root.lastChild.naturalWidth === 1;
  return true;
}
