/// The callback object and context anchors rooted for a Web IDL callback.
pub(super) struct RootedCallback {
    callback: v8::Global<v8::Object>,
    relevant_context: v8::Global<v8::Context>,
    // Compare the two captured contexts, never the current realm at invocation.
    distinct_incumbent: Option<v8::Global<v8::Context>>,
}

impl RootedCallback {
    pub(super) fn new(
        scope: &mut v8::PinScope<'_, '_>,
        callback: v8::Local<'_, v8::Object>,
        relevant_context: v8::Local<'_, v8::Context>,
        incumbent_context: v8::Local<'_, v8::Context>,
    ) -> Self {
        Self {
            callback: v8::Global::new(scope, callback),
            relevant_context: v8::Global::new(scope, relevant_context),
            distinct_incumbent: (incumbent_context != relevant_context)
                .then(|| v8::Global::new(scope, incumbent_context)),
        }
    }

    pub(super) fn callback<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> v8::Local<'s, v8::Object> {
        v8::Local::new(scope, &self.callback)
    }

    pub(super) fn relevant_context<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> v8::Local<'s, v8::Context> {
        v8::Local::new(scope, &self.relevant_context)
    }

    pub(super) fn incumbent_context<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> v8::Local<'s, v8::Context> {
        v8::Local::new(
            scope,
            self.distinct_incumbent
                .as_ref()
                .unwrap_or(&self.relevant_context),
        )
    }
}
