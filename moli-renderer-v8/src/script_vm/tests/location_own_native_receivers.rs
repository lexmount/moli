use super::*;

#[test]
fn location_own_native_receivers_reject_forgery_before_conversion_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://location-own-native-receivers.test/");
    let result = vm.eval(r#"
        document.body.innerHTML = '<iframe></iframe>';
        const other = document.querySelector('iframe').contentWindow;
        const current = window.location;
        let conversions = 0;
        let traps = 0;
        const poison = {
            [Symbol.toPrimitive]() { conversions++; return '3'; },
            get subtree() { conversions++; throw new Error('unexpected options conversion'); }
        };
        const cases = [
            ["Location", "href", "get", current, [], [poison]],
            ["Location", "origin", "get", current, [], [poison]],
            ["Location", "protocol", "get", current, [], [poison]],
            ["Location", "host", "get", current, [], [poison]],
            ["Location", "hostname", "get", current, [], [poison]],
            ["Location", "port", "get", current, [], [poison]],
            ["Location", "pathname", "get", current, [], [poison]],
            ["Location", "search", "get", current, [], [poison]],
            ["Location", "hash", "get", current, [], [poison]],
            ["Location", "ancestorOrigins", "get", current, [], [poison]],
            ["Location", "toString", "method", current, [], [poison]],
        ];
        for (const realm of [window, other]) {
            for (const [interfaceName, name, kind, value, validArgs, invalidArgs] of cases) {
                const prototype = realm[interfaceName].prototype;
                const descriptor = Object.getOwnPropertyDescriptor(realm.location, name);
                const operation = kind === 'method' ? realm.location[name] : descriptor && descriptor[kind];
                if (typeof operation !== 'function')
                    throw new Error(interfaceName + '.' + name + ': missing prototype member');
                const result = Reflect.apply(operation, value, validArgs);
                if (kind === 'get' && result === undefined)
                    throw new Error(interfaceName + '.' + name + ': genuine receiver lost native state');
                const author = new Proxy(value, {
                    get() { traps++; throw new Error('unexpected receiver get'); },
                    getPrototypeOf() { traps++; throw new Error('unexpected receiver prototype'); }
                });
                const revoked = Proxy.revocable(value, {}); revoked.revoke();
                for (const receiver of [null, undefined, {}, Object.create(value),
                                        Object.create(prototype), author, revoked.proxy]) {
                    let error;
                    try { Reflect.apply(operation, receiver, invalidArgs); }
                    catch (caught) { error = caught; }
                    if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype)
                        throw new Error(interfaceName + '.' + name + ': expected callee TypeError');
                }
            }
        }
        if (conversions !== 0 || traps !== 0)
            throw new Error('receiver validation ran author code before rejection');
        'ok';
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn location_put_forwards_preserves_null_and_undefined_for_href_conversion() {
    for family in ["window", "document", "constructed", "href"] {
        for value in ["null", "undefined"] {
            let mut vm = new_storage_test_vm("https://location-forwarding.test/folder/page.html");
            let result = vm
                .eval(&format!(
                    r#"
(() => {{
  const source = {family:?} === 'window' ? window :
    {family:?} === 'href' ? location :
    {family:?} === 'document' ? document : document.implementation.createHTMLDocument('');
  const receiver = {family:?} === 'window' ? window : {family:?} === 'href' ? location : document;
  const property = {family:?} === 'href' ? 'href' : 'location';
  const setter = Object.getOwnPropertyDescriptor(source, property).set;
  return setter.call(receiver, {value}) === undefined;
}})()
"#,
                ))
                .expect("forwarded Location assignment should evaluate");
            assert_eq!(result, "true", "{family} assignment of {value}");
            assert_eq!(
                vm.take_pending_location_navigation_with_seed()
                    .expect("forwarded Location assignment should queue navigation")
                    .url
                    .as_str(),
                format!("https://location-forwarding.test/folder/{value}"),
                "{family} must pass {value} unchanged to the href setter",
            );
        }
    }
}
