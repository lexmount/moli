use super::rooted_callback::RootedCallback;

/// A rooted Web IDL callback function and the Realm anchors captured during
/// conversion.
///
/// The callback is stored as an object because ECMAScript callable proxies are
/// valid callback functions even though they are not ordinary V8 `Function`
/// objects. Construction validates `IsCallable` once and makes a non-callable
/// state unrepresentable.
pub struct WebIdlCallbackFunction {
    rooted: RootedCallback,
}

impl WebIdlCallbackFunction {
    pub fn try_new<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        callback: v8::Local<'s, v8::Object>,
        relevant_context: v8::Local<'s, v8::Context>,
        incumbent_context: v8::Local<'s, v8::Context>,
    ) -> Option<Self> {
        callback.is_callable().then(|| Self {
            rooted: RootedCallback::new(scope, callback, relevant_context, incumbent_context),
        })
    }

    /// Creates an invocation snapshot that no longer borrows the API owner.
    ///
    /// The owner can release its registry borrow before user code runs and
    /// synchronously reenters registration, retirement, or the owning API.
    pub fn prepare(&self, scope: &mut v8::PinScope<'_, '_>) -> PreparedWebIdlCallbackFunction {
        let callback = self.rooted.callback(scope);
        let relevant_context = self.rooted.relevant_context(scope);
        let incumbent_context = self.rooted.incumbent_context(scope);
        PreparedWebIdlCallbackFunction::try_new(
            scope,
            callback,
            relevant_context,
            incumbent_context,
        )
        .expect("an owned callback function must remain callable when prepared")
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
}

/// An independently rooted callback-function snapshot ready for synchronous
/// invocation.
///
/// This value owns only the Web IDL callback facts. Page, Document, worker-run,
/// task, exception, and return-value policy remain with its API owner.
pub struct PreparedWebIdlCallbackFunction {
    rooted: RootedCallback,
}

impl PreparedWebIdlCallbackFunction {
    /// Roots one synchronous invocation snapshot from V8-traced owner state.
    ///
    /// Some DOM owners keep the callback and its context anchors in private
    /// V8 slots so JavaScript garbage collection can trace callback↔owner
    /// cycles. The snapshot roots those values only while one delivery is
    /// being prepared and invoked.
    pub fn try_new<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        callback: v8::Local<'s, v8::Object>,
        relevant_context: v8::Local<'s, v8::Context>,
        incumbent_context: v8::Local<'s, v8::Context>,
    ) -> Option<Self> {
        callback.is_callable().then(|| Self {
            rooted: RootedCallback::new(scope, callback, relevant_context, incumbent_context),
        })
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
}
