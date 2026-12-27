(() => {
  const checks=[];
  const observe=action=>{try{return action();}catch(error){return {exception:error.name,message:String(error)};}};
  const check=(name,action,expected)=>{const actual=observe(action);checks.push({name,actual,expected,passed:JSON.stringify(actual)===JSON.stringify(expected)});};
  const text=value=>value.replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;');
  const attribute=value=>text(value).replaceAll('"','&quot;').replaceAll('\t','&#9;').replaceAll('\n','&#10;').replaceAll('\r','&#13;');
  const htmlNS='http://www.w3.org/1999/xhtml', xmlnsNS='http://www.w3.org/2000/xmlns/';
  const values=['', 'ascii', '\0', '\uD83D\uDE00', '\uFFFD'];
  const frame=document.createElement('iframe'); document.body.appendChild(frame);
  try {
    const realms=[['main',window],['iframe',frame.contentWindow]];
    for(const [ownerName,owner] of realms) {
      const docs=[['live',owner.document,false],['html',owner.document.implementation.createHTMLDocument(''),false],['xml',owner.document.implementation.createDocument(null,'root'),true],['parsed',new owner.DOMParser().parseFromString('<root/>','application/xml'),true],['xhtml',new owner.DOMParser().parseFromString(`<html xmlns="${htmlNS}"/>`,'application/xhtml+xml'),true]];
      for(const [docName,doc,isXML] of docs) {
        const serializer=new owner.XMLSerializer();
        for(const [index,value] of values.entries()) {
          const prefix=`${ownerName}/${docName}/${index}`;
          // XML markup getters require well-formed XML. XMLSerializer preserves NUL.
          const checkMarkup=(name,action,expected,realm=owner)=>check(name,()=>{
            try { return action(); }
            catch(error) { return [error.name,error.code,error instanceof realm.DOMException]; }
          },value==='\0'?['InvalidStateError',11,true]:expected);
          const element=doc.createElementNS('urn:payload','p:root');
          element.setAttribute('v',value);
          element.setAttributeNS(xmlnsNS,'xmlns:a','urn:attribute');
          element.setAttributeNS('urn:attribute','a:v',value);
          element.appendChild(doc.createTextNode(value));
          element.appendChild(doc.createComment(value));
          const inner=`${text(value)}<!--${value}-->`;
          const outer=`<p:root xmlns:p="urn:payload" v="${attribute(value)}" xmlns:a="urn:attribute" a:v="${attribute(value)}">${inner}</p:root>`;
          check(prefix+'/element',()=>serializer.serializeToString(element),outer);
          check(prefix+'/clone',()=>serializer.serializeToString(element.cloneNode(true)),outer);
          const other=owner.document.implementation.createDocument(null,'other');
          check(prefix+'/import',()=>serializer.serializeToString(other.importNode(element,true)),outer);
          const adopted=element.cloneNode(true); other.adoptNode(adopted);
          check(prefix+'/adopt',()=>serializer.serializeToString(adopted),outer);
          const attr=element.getAttributeNode('v');
          check(prefix+'/attached-attr',()=>serializer.serializeToString(attr),attribute(value));
          const detachedAttr=doc.createAttribute('v'); detachedAttr.value=value;
          check(prefix+'/detached-attr',()=>serializer.serializeToString(detachedAttr),attribute(value));
          check(prefix+'/cloned-attr',()=>serializer.serializeToString(detachedAttr.cloneNode()),attribute(value));
          for(const [calleeName,callee] of realms) {
            const method=callee.XMLSerializer.prototype.serializeToString, receiver=new callee.XMLSerializer();
            check(prefix+`/borrowed-${calleeName}`,()=>method.call(receiver,element),outer);
            check(prefix+`/borrowed-${calleeName}-attr`,()=>method.call(receiver,attr),attribute(value));
            if (isXML && !value.includes("\0")) {
              const innerGetter=Object.getOwnPropertyDescriptor(callee.Element.prototype,'innerHTML').get;
              const outerGetter=Object.getOwnPropertyDescriptor(callee.Element.prototype,'outerHTML').get;
              checkMarkup(prefix+`/borrowed-${calleeName}-inner`,()=>innerGetter.call(element),inner,callee);
              checkMarkup(prefix+`/borrowed-${calleeName}-outer`,()=>outerGetter.call(element),outer,callee);
            }
          }
          if (isXML && !value.includes("\0")) {
            checkMarkup(prefix+'/inner',()=>element.innerHTML,inner);
            checkMarkup(prefix+'/outer',()=>element.outerHTML,outer);
          }
          element.removeAttributeNode(attr);
          check(prefix+'/removed-attr',()=>serializer.serializeToString(attr),attribute(value));
          const nodes=[['text',doc.createTextNode(value),text(value)],['comment',doc.createComment(value),`<!--${value}-->`],['pi',doc.createProcessingInstruction('target',value),`<?target ${value}?>`]];
          if(isXML) nodes.push(['cdata',doc.createCDATASection(value),`<![CDATA[${value}]]>`]);
          for(const [kind,node,expected] of nodes) {
            check(prefix+`/${kind}`,()=>serializer.serializeToString(node),expected);
            const fragment=doc.createDocumentFragment(); fragment.appendChild(node);
            check(prefix+`/${kind}-fragment`,()=>serializer.serializeToString(fragment),expected);
            if (isXML && (kind === 'cdata' || !value.includes('\0'))) {
              const parent=doc.createElementNS(null,'parent'); parent.appendChild(node.cloneNode(true));
              // CDATA serialization copies the data verbatim.
              const checkNodeMarkup=kind==='cdata'?check:checkMarkup;
              checkNodeMarkup(prefix+`/${kind}-inner`,()=>parent.innerHTML,expected);
              checkNodeMarkup(prefix+`/${kind}-outer`,()=>parent.outerHTML,`<parent>${expected}</parent>`);
            }
          }
        }
      }
      const real=owner.document.implementation.createHTMLDocument('').createElement('select');
      for(const [calleeName,callee] of realms) {
        const method=callee.XMLSerializer.prototype.serializeToString, serializer=new callee.XMLSerializer();
        let traps=0;
        const fake={}; for(const name of ['nodeType','childNodes','toString','valueOf']) Object.defineProperty(fake,name,{get(){traps++;throw new Error(name);}});
        const proxy=new Proxy(real,{get(){traps++;throw new Error('get');},getPrototypeOf(){traps++;throw new Error('prototype');}});
        const revoked=Proxy.revocable(real,{}); revoked.revoke();
        const invalid=[undefined,null,{},fake,'root',0,true,Symbol(),Object.create(callee.Node.prototype),Object.create(real),proxy,revoked.proxy];
        const typeError=action=>{try{action();return null;}catch(error){return [error.name,error instanceof callee.TypeError];}};
        for(const [i,value] of invalid.entries()) check(`${ownerName}/${calleeName}/invalid-${i}`,()=>typeError(()=>method.call(serializer,value)),['TypeError',true]);
        check(`${ownerName}/${calleeName}/missing`,()=>typeError(()=>method.call(serializer)),['TypeError',true]);
        for(const [i,receiver] of [{},Object.create(callee.XMLSerializer.prototype),new Proxy(serializer,{})].entries()) check(`${ownerName}/${calleeName}/receiver-${i}`,()=>typeError(()=>method.call(receiver,fake)),['TypeError',true]);
        check(`${ownerName}/${calleeName}/brand-check-no-author-reads`,()=>traps,0);
      }
    }
    const failed = checks.find(row => !row.passed);
    if (failed) throw new Error(JSON.stringify(failed));
    return checks.length;
  } finally {frame.remove();}
})()
