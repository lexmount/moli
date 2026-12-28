async function runPaymentHandlerEventChecks() {
    const check = (value, message) => { if (!value) throw Error(message); };
    const throws = (name, callback) => {
        try { callback(); } catch (error) {
            check(error.name === name, 'expected ' + name + ', got ' + error);
            return;
        }
        throw Error('expected ' + name);
    };
    const rejects = async (name, promise) => {
        check(promise instanceof Promise, 'expected a promise');
        await promise.then(() => { throw Error('expected rejection'); },
                           error => check(error.name === name, 'unexpected rejection ' + error));
    };
    const manager = self.registration.paymentManager;
    check(manager === self.registration.paymentManager &&
          Object.prototype.toString.call(manager) === '[object PaymentManager]', 'worker manager');
    check(Object.getPrototypeOf(manager)[Symbol.toStringTag] === 'PaymentManager' &&
          !Object.hasOwn(manager, Symbol.toStringTag), 'worker manager prototype');
    check(!('PaymentManager' in self) && !('userHint' in manager) &&
          !('enableDelegations' in manager), 'Window-only payment management');
    for (const [C, type] of [[CanMakePaymentEvent, 'canmakepayment'], [PaymentRequestEvent, 'paymentrequest']]) {
        check(C.length === 1 && Object.getPrototypeOf(C) === ExtendableEvent, 'constructor');
        check(Object.getPrototypeOf(C.prototype) === ExtendableEvent.prototype, 'prototype');
        throws('TypeError', () => C(type));
        throws('TypeError', () => new C());
        throws('TypeError', () => new C(Symbol()));
        check(new C('\ud800', null).type === '\ud800', 'DOMString type');
        class Sub extends C {}
        const event = new Sub(type, {bubbles: true, cancelable: true, composed: true});
        check(event instanceof Sub && event instanceof Event && event instanceof ExtendableEvent, 'subclass');
        check(!event.isTrusted && event.bubbles && event.cancelable && event.composed, 'flags');
        check(Object.prototype.toString.call(event) === '[object ' + C.name + ']', 'toStringTag');
        throws('TypeError', () => event.respondWith());
        throws('TypeError', () => event.respondWith.call(new ExtendableEvent(type), {}));
        throws('InvalidStateError', () => event.waitUntil(Promise.resolve()));
        const key = 'on' + type;
        check(self[key] === null, 'initial handler');
        let seen = null, failure;
        self[key] = e => {
            seen = e;
            e.preventDefault();
            try { e.respondWith({}); } catch (error) { failure = error; }
        };
        check(!self.dispatchEvent(event) && seen === event && !event.isTrusted, 'dispatch ' + type);
        check(failure instanceof DOMException && failure.name === 'InvalidStateError', 'respondWith');
        self[key] = null;
        seen = null;
        self.dispatchEvent(new C(type));
        check(seen === null, 'handler removal');
    }

    const query = new CanMakePaymentEvent('test', {get methodData() { throw Error('unexpected read'); }});
    check(!('methodData' in query) && !('topOrigin' in query), 'only EventInit applies to queries');
    const C = PaymentRequestEvent;
    const empty = new C('test');
    check(empty.topOrigin === '' && empty.paymentRequestOrigin === '' && empty.paymentRequestId === '', 'default strings');
    check(empty.methodData.length === 0 && Object.isFrozen(empty.methodData) &&
          empty.modifiers.length === 0 && Object.isFrozen(empty.modifiers), 'default sequences');
    check(empty.shippingOptions === null && empty.paymentOptions === null, 'optional details');
    const total = {currency: 'USD', value: 12};
    const data = {};
    const method = {supportedMethods: 'test', data};
    const reads = [];
    const event = new C('pay', new Proxy({
        methodData: new Set([method]), modifiers: [method], total,
        paymentOptions: {requestShipping: true},
        paymentRequestOrigin: 'shop\ud800', paymentRequestId: '\ud800', topOrigin: 'test',
        shippingOptions: [{id: 'one', label: 'option', amount: total}]
    }, {get(target, key) { reads.push(key); return target[key]; }}));
    check(reads.join() === 'bubbles,cancelable,composed,methodData,modifiers,paymentOptions,paymentRequestId,paymentRequestOrigin,shippingOptions,topOrigin,total', 'dictionary order ' + reads);
    total.value = 99;
    method.supportedMethods = 'changed';
    check(event.total.value === '12' && event.shippingOptions[0].amount.value === '12', 'snapshot amounts');
    check(event.methodData[0].supportedMethods === 'test' && event.modifiers[0].data === data, 'snapshot dictionaries');
    check(event.paymentOptions.requestShipping && event.paymentOptions.shippingType === 'shipping', 'payment options');
    check(event.paymentRequestId === '\ud800' && event.paymentRequestOrigin === 'shop\ufffd', 'string conversion');
    for (const key of ['methodData', 'modifiers', 'shippingOptions']) {
        check(Object.isFrozen(event[key]), 'frozen ' + key);
        const desc = Object.getOwnPropertyDescriptor(C.prototype, key);
        check(desc.enumerable && desc.configurable && desc.set === undefined, 'readonly ' + key);
        throws('TypeError', () => desc.get.call(query));
    }
    for (const init of [{total: {}}, {methodData: [{}]}, {modifiers: [null]}, {shippingOptions: [{}]}]) {
        throws('TypeError', () => new C('pay', init));
    }
    await rejects('TypeError', event.openWindow());
    await rejects('TypeError', event.openWindow.call(query, '/'));
    await rejects('TypeError', event.changePaymentMethod('x', 1));
    await rejects('TypeError', event.changeShippingAddress({addressLine: 1}));
    await rejects('InvalidStateError', event.openWindow('/'));
    await rejects('InvalidStateError', event.changePaymentMethod('x'));
    await rejects('InvalidStateError', event.changeShippingAddress());
    await rejects('InvalidStateError', event.changeShippingOption('one'));
}
