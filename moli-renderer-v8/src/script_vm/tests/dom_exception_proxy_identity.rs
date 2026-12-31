use super::*;

#[test]
fn dom_exception_getters_keep_derived_identity_after_prototype_removal() {
    let mut vm = new_storage_page_task_executor_test_vm("https://native-error-receiver.test/");
    vm.eval("globalThis.errors = [new DOMException('message','AbortError'),new QuotaExceededError('full',{quota:12})]").unwrap();
    assert_eq!(vm.eval(r#"(() => {
      for(let index=0;index<errors.length;index++) {
        const original = errors[index];
        const expected = {name: original.name, message: original.message, code: original.code};
        Object.setPrototypeOf(original, null);
        for(const name of ['name','message','code']) {
          const getter=Object.getOwnPropertyDescriptor(DOMException.prototype,name).get;
          if(getter.call(original) !== expected[name])throw Error('native target '+name);
          let traps=0,error;
          const author=new Proxy(original,{get(){traps++;throw 42;},getPrototypeOf(){traps++;throw 43;}});
          try{getter.call(author);}catch(caught){error=caught;}
          if(!(error instanceof TypeError)||traps)throw Error('author proxy');
        }
      }
      if(Reflect.get(QuotaExceededError.prototype, 'quota', errors[1]) !== 12)throw Error('derived native target');
      return true;
    })()"#).unwrap(), "true");
}
