use super::*;

#[test]
fn dom_token_list_utf16_tokens_preserve_units_and_validate_receivers() {
    let mut vm = new_storage_page_task_executor_test_vm("https://token-units.test/");
    vm.eval("document.body.innerHTML='<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("dom_token_list_utf16.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "8892");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row=>!row.passed).slice(0,30))")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__uiEventResults.passed").unwrap(), "8892");
    assert_eq!(
        vm.eval("DOMTokenList.prototype.add.length+':'+DOMTokenList.prototype.remove.length")
            .unwrap(),
        "0:0"
    );
}

#[test]
fn dom_token_list_utf16_borrowed_members_share_tokens_without_author_traps() {
    let mut vm = new_storage_page_task_executor_test_vm("https://token-proxies.test/");
    vm.eval(
        r#"
        document.body.innerHTML='<iframe></iframe>';
        const child=document.querySelector('iframe').contentWindow;
        const detached=child.document.implementation.createHTMLDocument('');
        globalThis.__tokenReceivers={};globalThis.__tokenTraps=0;
        globalThis.__tokenTrap=function(){__tokenTraps++;throw Error('proxy trap');};
        for(const [name,ns,tag,key,attr] of [
          ['class',null,'div','classList','class'],['part',null,'div','part','part'],
          ['rel',null,'a','relList','rel'],['sandbox',null,'iframe','sandbox','sandbox'],
          ['for',null,'output','htmlFor','for'],['sizes',null,'link','sizes','sizes'],
          ['svg','http://www.w3.org/2000/svg','a','relList','rel']]){
          const element=ns?detached.createElementNS(ns,tag):detached.createElement(tag);
          __tokenReceivers[name]={element,target:element[key],attr};
        }
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
            for(const {element,target,attr} of Object.values(__tokenReceivers)){
              for(const realm of [globalThis,child]){
                const p=realm.DOMTokenList.prototype;
                const value=Object.getOwnPropertyDescriptor(p,'value');
                const length=Object.getOwnPropertyDescriptor(p,'length');
                value.set.call(target,'\ud800 \udfff');
                if(value.get.call(target)!=='\ud800 \udfff'||p.toString.call(target)!=='\ud800 \udfff'||length.get.call(target)!==2)return 'properties';
                if(p.item.call(target,0)!=='\ud800'||!p.contains.call(target,'\udfff'))return 'lookup';
                p.add.call(target,'\ufffd');p.remove.call(target,'\udfff');
                if(element.getAttribute(attr)!=='\ud800 \ufffd')return 'mutations';
                if(!p.replace.call(target,'\ufffd','last')||!p.toggle.call(target,'\udfff'))return 'replace/toggle';
                if(target.value!=='\ud800 last \udfff')return 'shared producer';
                const wrapped=new Proxy(target,{get:__tokenTrap}), revoked=Proxy.revocable(target,{});
                revoked.revoke();
                for(const receiver of [wrapped,revoked.proxy,Object.create(target)]){
                  let conversions=0,error;
                  try{p.add.call(receiver,{toString(){conversions++;return 'bad';}});}catch(e){error=e;}
                  if(!(error instanceof realm.TypeError)||conversions!==0)return 'author receiver';
                }
              }
            }
            return __tokenTraps===0?'ok':'trap';
            })()"#,
        )
        .unwrap(),
        "ok"
    );
}
