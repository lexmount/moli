(() => {
  const ns = 'http://www.w3.org/2000/svg', checks = [];
  const check = (name, fn) => { try { const passed = fn() === true; checks.push({name,passed}); }
    catch (e) { checks.push({name,passed:false,error:String(e)}); } };
  const throws = (fn, Type, name) => { try { fn(); } catch(e) { return (!Type || e instanceof Type) && (!name || e.name === name); } return false; };
  const child = document.querySelector('iframe').contentWindow;
  const definitions = [['g','SVGGraphicsElement','transform'],['text','SVGGraphicsElement','transform'],
    ['rect','SVGGraphicsElement','transform'],['pattern','SVGPatternElement','patternTransform'],
    ['linearGradient','SVGGradientElement','gradientTransform'],['radialGradient','SVGGradientElement','gradientTransform'],
    ['clipPath','SVGClipPathElement','transform']];
  for (const [realmName, realm] of [['main',window],['child',child]]) {
    for (const [docName,doc] of [['live',realm.document],['html',realm.document.implementation.createHTMLDocument('')],
      ['xml',new realm.DOMParser().parseFromString('<root/>','application/xml')]]) {
      for (const [tag,interfaceName,attribute] of definitions) {
        const label=realmName+'/'+docName+'/'+tag;
        function owner() { const e=doc.createElementNS(ns,tag);e.setAttribute(attribute,'translate(2 3) scale(4 5)');return e; }
        function setup() {const e=owner(), animated=e[attribute];return {e,animated,base:animated.baseVal,anim:animated.animVal,root:doc.createElementNS(ns,'svg')};}
        for (const callee of [window,child]) {
          const which=callee===window?'main':'child';
          for (const member of ['length','numberOfItems']) check(label+'/receiver/'+which+'/'+member,()=>{
            const {base}=setup(),get=Object.getOwnPropertyDescriptor(callee.SVGTransformList.prototype,member).get;
            return get.call(base)===2 && throws(()=>get.call(new Proxy(base,{})),callee.TypeError) && throws(()=>get.call(Object.create(base)),callee.TypeError);
          });
          for (const method of ['clear','initialize','getItem','insertItemBefore','replaceItem','removeItem','appendItem','createSVGTransformFromMatrix','consolidate']) {
            for (const invalid of ['plain','prototype','inherits-real','proxy','revoked','wrong-brand']) check(label+'/receiver/'+which+'/'+method+'/'+invalid,()=>{
              const {base,root}=setup();let conversions=0,traps=0,receiver;
              const poisoned={valueOf(){conversions++;return 0},get a(){conversions++;return 1}};
              if(invalid==='plain')receiver={};
              else if(invalid==='prototype')receiver=Object.create(callee.SVGTransformList.prototype);
              else if(invalid==='inherits-real')receiver=Object.create(base);
              else if(invalid==='proxy')receiver=new Proxy(base,{get(){traps++;throw Error('trap')}});
              else if(invalid==='revoked'){const p=Proxy.revocable(base,{});p.revoke();receiver=p.proxy;}
              else receiver=root.createSVGTransform();
              const args=method==='getItem'||method==='removeItem'?[poisoned]:method==='createSVGTransformFromMatrix'?[poisoned]:[root.createSVGTransform(),poisoned];
              return throws(()=>callee.SVGTransformList.prototype[method].apply(receiver,args),callee.TypeError) && conversions===0 && traps===0;
            });
          }
          for (const method of ['setTranslate','setScale','setRotate','setSkewX','setSkewY','setMatrix']) check(label+'/transform-receiver/'+which+'/'+method,()=>{
            const {base}=setup(),t=base.getItem(0);let conversions=0,traps=0;const v={valueOf(){conversions++;return 0},get a(){conversions++;return 1}},p=new Proxy(t,{get(){traps++;throw Error('trap')}});
            return throws(()=>callee.SVGTransform.prototype[method].call(p,v,v,v),callee.TypeError) && conversions===0 && traps===0;
          });
        }
      }
    }
  }
  globalThis.__uiEventResults={complete:true,checks,total:checks.length,passed:checks.filter(r=>r.passed).length};
  return checks.every(r=>r.passed);
})();
