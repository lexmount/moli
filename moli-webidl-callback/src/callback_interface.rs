use super::rooted_callback::RootedCallback;

/// A callback interface converted for use within the current handle scope.
/// Keep the original object, both realms and callability across reentrant
/// argument conversion. Only callbacks that outlive this scope need rooting.
#[derive(Clone, Copy)]
pub struct LocalWebIdlCallbackInterface<'s> {
    callback: v8::Local<'s, v8::Object>,
    relevant_context: v8::Local<'s, v8::Context>,
    incumbent_context: v8::Local<'s, v8::Context>,
    callable_at_conversion: bool,
}

impl<'s> LocalWebIdlCallbackInterface<'s> {
    pub fn new(
        callback: v8::Local<'s, v8::Object>,
        relevant_context: v8::Local<'s, v8::Context>,
        incumbent_context: v8::Local<'s, v8::Context>,
    ) -> Self {
        Self {
            callback,
            relevant_context,
            incumbent_context,
            callable_at_conversion: callback.is_callable(),
        }
    }

    pub fn callback(self) -> v8::Local<'s, v8::Object> {
        self.callback
    }

    pub fn relevant_context(self) -> v8::Local<'s, v8::Context> {
        self.relevant_context
    }

    pub fn incumbent_context(self) -> v8::Local<'s, v8::Context> {
        self.incumbent_context
    }

    pub fn callable_at_conversion(self) -> bool {
        self.callable_at_conversion
    }

    pub fn root(self, scope: &mut v8::PinScope<'s, '_>) -> WebIdlCallbackInterface {
        WebIdlCallbackInterface {
            rooted: RootedCallback::new(
                scope,
                self.callback,
                self.relevant_context,
                self.incumbent_context,
            ),
            callable_at_conversion: self.callable_at_conversion,
        }
    }
}

/// A rooted single-operation Web IDL callback interface and the Realm anchors
/// captured at conversion.
///
/// The callback's relevant Realm belongs to the original callback object. It
/// must not be rediscovered later from a callback-interface operation such as
/// `handleEvent`, because that operation may be replaced with a function from a
/// different Realm after registration.
pub struct WebIdlCallbackInterface {
    rooted: RootedCallback,
    callable_at_conversion: bool,
}

impl WebIdlCallbackInterface {
    pub fn new<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        callback: v8::Local<'s, v8::Object>,
        relevant_context: v8::Local<'s, v8::Context>,
        incumbent_context: v8::Local<'s, v8::Context>,
    ) -> Self {
        LocalWebIdlCallbackInterface::new(callback, relevant_context, incumbent_context).root(scope)
    }

    pub fn local<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> LocalWebIdlCallbackInterface<'s> {
        LocalWebIdlCallbackInterface {
            callback: self.rooted.callback(scope),
            relevant_context: self.rooted.relevant_context(scope),
            incumbent_context: self.rooted.incumbent_context(scope),
            callable_at_conversion: self.callable_at_conversion,
        }
    }

    /// Creates an invocation snapshot that no longer borrows the owner registry.
    ///
    /// Event dispatch can therefore release all registration-store borrows
    /// before entering user code and its synchronous reentrancy.
    pub fn prepare(&self, scope: &mut v8::PinScope<'_, '_>) -> PreparedWebIdlCallbackInterface {
        let callback = self.rooted.callback(scope);
        let relevant_context = self.rooted.relevant_context(scope);
        let incumbent_context = self.rooted.incumbent_context(scope);
        PreparedWebIdlCallbackInterface::new(
            scope,
            callback,
            relevant_context,
            incumbent_context,
            self.callable_at_conversion,
        )
    }

    pub fn matches<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        candidate: v8::Local<'s, v8::Object>,
    ) -> bool {
        self.rooted.callback(scope).strict_equals(candidate.into())
    }

    pub fn value<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
        self.rooted.callback(scope).into()
    }

    pub fn relevant_context<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> v8::Local<'s, v8::Context> {
        self.rooted.relevant_context(scope)
    }
    pub fn incumbent_context<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> v8::Local<'s, v8::Context> {
        self.rooted.incumbent_context(scope)
    }

    pub fn callable_at_conversion(&self) -> bool {
        self.callable_at_conversion
    }
}

/// An independently rooted callback-interface snapshot ready for synchronous
/// invocation.
pub struct PreparedWebIdlCallbackInterface {
    rooted: RootedCallback,
    callable_at_conversion: bool,
}

impl PreparedWebIdlCallbackInterface {
    /// Root a snapshot of callback-interface facts held by a traced owner.
    pub fn new(
        scope: &mut v8::PinScope<'_, '_>,
        callback: v8::Local<'_, v8::Object>,
        relevant_context: v8::Local<'_, v8::Context>,
        incumbent_context: v8::Local<'_, v8::Context>,
        callable_at_conversion: bool,
    ) -> Self {
        Self {
            rooted: RootedCallback::new(scope, callback, relevant_context, incumbent_context),
            callable_at_conversion,
        }
    }

    pub fn callback<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
        self.rooted.callback(scope)
    }

    pub fn relevant_context<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> v8::Local<'s, v8::Context> {
        self.rooted.relevant_context(scope)
    }

    pub fn incumbent_context<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> v8::Local<'s, v8::Context> {
        self.rooted.incumbent_context(scope)
    }

    pub fn callable_at_conversion(&self) -> bool {
        self.callable_at_conversion
    }
}
