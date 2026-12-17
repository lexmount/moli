use super::PageScriptHost;
use moli_page_types::NavigatorOverrides;

impl PageScriptHost {
    pub(crate) fn navigator_overrides(&self) -> &NavigatorOverrides {
        &self.navigator_overrides
    }

    pub(crate) fn navigator_online(&self) -> bool {
        self.navigator_overrides
            .online
            .unwrap_or(!self.network_offline)
    }

    pub(crate) fn set_navigator_overrides(&mut self, overrides: &NavigatorOverrides) -> bool {
        let geolocation_changed = self.navigator_overrides.geolocation != overrides.geolocation;
        let hardware_concurrency = overrides.queries.hardware_concurrency;
        let hardware_changed =
            self.navigator_overrides.queries.hardware_concurrency != hardware_concurrency;
        self.navigator_overrides = overrides.clone();
        // Zero clears touch emulation. Restore the host capability even when
        // another navigator override (e.g. the user agent) is still active.
        #[cfg(feature = "molio")]
        if overrides.max_touch_points == 0 {
            self.navigator_overrides.max_touch_points =
                self.browser_context_runtime.native_max_touch_points();
        }
        // Running dedicated workers follow the page, as in Chromium; new ones
        // read it at spawn (`WorkerNetworkPolicy::hardware_concurrency_override`).
        if hardware_changed {
            for worker in self.workers.values() {
                if let super::workers::WorkerExecutionState::Running { handle } = &worker.execution
                {
                    handle.set_hardware_concurrency_override(hardware_concurrency);
                }
            }
        }
        geolocation_changed
    }

    pub(crate) fn register_geolocation_object<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        geolocation: v8::Local<'s, v8::Object>,
    ) {
        self.geolocation_objects
            .retain(|object| object.to_local(scope).is_some());
        self.geolocation_objects
            .push(v8::Weak::new(scope, geolocation));
    }

    pub(crate) fn live_geolocation_objects<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Vec<v8::Local<'s, v8::Object>> {
        let mut live = Vec::new();
        self.geolocation_objects.retain(|object| {
            if let Some(object) = object.to_local(scope) {
                live.push(object);
                true
            } else {
                false
            }
        });
        live
    }
}
