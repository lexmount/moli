use std::{sync::atomic::Ordering, time::Duration};

use super::*;

impl ServiceWorkerRuntimeService {
    fn idle_delay(&self) -> Duration {
        Duration::from_millis(self.inner.idle_delay_ms.load(Ordering::Relaxed))
    }

    #[cfg(test)]
    pub(super) fn set_idle_delay_for_test(&self, delay: Duration) {
        let delay_ms = delay.as_millis().min(u128::from(u64::MAX)) as u64;
        self.inner.idle_delay_ms.store(delay_ms, Ordering::Relaxed);
    }

    pub(super) fn schedule_idle_timeout(&self, timeout: ServiceWorkerIdleTimeout) {
        self.schedule_on_service_lane(self.idle_delay(), move |service| {
            service.enqueue_worker_idle_timeout(timeout);
        });
    }

    pub(super) fn schedule_activation_commit_retry(&self, commit: LifecycleCommit) {
        self.schedule_on_service_lane(Duration::from_secs(1), move |service| {
            service.enqueue_service_lane_completion(
                ServiceWorkerRuntimeCompletion::retry_activation_commit(
                    service.downgrade(),
                    commit,
                ),
            );
            service.signal_service_lane_wake();
        });
    }

    fn schedule_on_service_lane(
        &self,
        delay: Duration,
        enqueue: impl FnOnce(ServiceWorkerRuntimeService) + Send + 'static,
    ) {
        let service = self.downgrade();
        let enqueue = move || {
            if let Some(service) = service.upgrade() {
                enqueue(service);
            }
        };
        if delay.is_zero() {
            enqueue();
        } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                tokio::time::sleep(delay).await;
                enqueue();
            });
        } else {
            let _ = std::thread::Builder::new()
                .name("service-worker-delay".to_owned())
                .spawn(move || {
                    std::thread::sleep(delay);
                    enqueue();
                });
        }
    }
}
