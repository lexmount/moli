//! Renderer-process defaults, not a second implementation of Date or Intl.
//!
//! Like Blink's TimeZoneController/LocaleController, one owner may override
//! each ICU default at a time. All Pages and Workers in this process observe
//! that default; independent environments require separate processes. Native
//! V8 retains responsibility for parsing, coercion, locale matching and DST.

use std::sync::{
    OnceLock,
    atomic::{AtomicU64, Ordering},
};

use parking_lot::Mutex;

use super::publish_environment_invalidation;

mod notifications;
pub use notifications::{ProcessEnvironmentNotifications, ProcessEnvironmentNotifier};

static ENVIRONMENT: OnceLock<Mutex<Environment>> = OnceLock::new();

/// Which native V8 caches must be refreshed against the current ICU defaults.
/// This carries no configuration value or chronological change record: pending
/// invalidations can be merged because ICU already holds the latest defaults.
/// Only the isolate's owner may apply it, including in a nested Inspector pause
/// loop. It carries no isolate pointer or configuration lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessEnvironmentInvalidation {
    /// Refresh locale-dependent caches as well as Date/Intl date-time caches.
    LocaleAndDateTime,
    /// Refresh Date/Intl date-time caches without resetting the default locale.
    DateTime,
}

impl ProcessEnvironmentInvalidation {
    /// Notify native V8 caches on the entered isolate's owner thread. Locale
    /// changes also invalidate cached Date locale formatters, as in Blink.
    pub fn notify_isolate(self, isolate: &mut v8::Isolate) {
        if self == Self::LocaleAndDateTime {
            isolate.locale_configuration_change_notification();
        }
        // Redetect would overwrite the emulated ICU timezone with the host zone.
        isolate.date_time_configuration_change_notification(v8::TimeZoneDetection::Skip);
    }
}

fn environment() -> &'static Mutex<Environment> {
    ENVIRONMENT.get_or_init(|| {
        let locale = v8::icu::get_default_locale_name();
        let timezone = v8::icu::get_default_time_zone();
        Mutex::new(Environment {
            host_locale: locale.clone(),
            host_timezone: timezone.clone(),
            original_locale: locale,
            original_timezone: timezone,
            locale: None,
            timezone: None,
        })
    })
}

struct Claim {
    owner: EnvironmentOwnerId,
    value: String,
}

struct Environment {
    /// Captured once, before any default or claim, so clearing a launch
    /// default can return to the host values.
    host_locale: String,
    host_timezone: String,
    /// What a released claim restores: the launch default, else the host.
    original_locale: String,
    original_timezone: String,
    locale: Option<Claim>,
    timezone: Option<Claim>,
}

/// Unique authority for one configuration owner. Moving it transfers ownership;
/// dropping it restores the defaults it still owns. It deliberately cannot be
/// cloned into policy snapshots or deferred work that outlives a session.
#[derive(Debug, PartialEq, Eq)]
pub struct ProcessEnvironmentOwner {
    id: EnvironmentOwnerId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EnvironmentOwnerId(u64);

impl Default for ProcessEnvironmentOwner {
    fn default() -> Self {
        static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_OWNER
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                current.checked_add(1)
            })
            .expect("process environment owner ID exhausted");
        Self {
            id: EnvironmentOwnerId(id),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProcessEnvironmentError {
    #[error("Another locale override is already in effect")]
    LocaleOverrideInUse,
    #[error("Invalid locale name")]
    InvalidLocale,
    #[error("Timezone override is already in effect")]
    TimezoneOverrideInUse,
    #[error("Invalid timezone id")]
    InvalidTimezone,
    #[error("Process environment defaults cannot change while an override is in effect")]
    DefaultsChangedWhileOverridden,
}

/// Installs launch-time process defaults: the values every Page and Worker
/// observes when no owner claims an override, and the values a released claim
/// restores. `None` selects the host value. Both inputs are validated before
/// either is kept, so a rejected call leaves the previous defaults in place.
pub fn set_process_environment_defaults(
    locale: Option<&str>,
    timezone: Option<&str>,
) -> Result<(), ProcessEnvironmentError> {
    // Every launch calls this; without --locale/--timezone there is nothing to
    // install. While the state is uninitialized nothing has changed ICU, so the
    // host values are already in effect and the first real use captures them
    // lazily. Initializing here would make every plain launch detect the host
    // zone (ICU reads /etc/localtime and zone data) before any page needs it.
    if locale.is_none() && timezone.is_none() && ENVIRONMENT.get().is_none() {
        return Ok(());
    }
    let mut state = environment().lock();
    if state.locale.is_some() || state.timezone.is_some() {
        return Err(ProcessEnvironmentError::DefaultsChangedWhileOverridden);
    }
    let previous_locale = v8::icu::get_default_locale_name();
    match locale {
        Some(locale) => {
            if !v8::icu::try_set_default_locale(locale) {
                return Err(ProcessEnvironmentError::InvalidLocale);
            }
        }
        None => v8::icu::set_default_locale(&state.host_locale),
    }
    let timezone_applied = match timezone {
        Some(timezone) => v8::icu::set_default_time_zone(timezone),
        None => v8::icu::restore_default_time_zone(&state.host_timezone),
    };
    if !timezone_applied {
        v8::icu::set_default_locale(&previous_locale);
        return Err(ProcessEnvironmentError::InvalidTimezone);
    }
    // Store ICU's own IDs: restoration must reproduce exactly what was installed.
    state.original_locale = v8::icu::get_default_locale_name();
    state.original_timezone = v8::icu::get_default_time_zone();
    publish_invalidation(state, ProcessEnvironmentInvalidation::LocaleAndDateTime);
    Ok(())
}

impl ProcessEnvironmentOwner {
    pub fn set_locale(&self, locale: Option<&str>) -> Result<(), ProcessEnvironmentError> {
        let locale = locale.filter(|value| !value.is_empty());
        let mut state = environment().lock();
        if state
            .locale
            .as_ref()
            .is_some_and(|claim| claim.owner != self.id)
        {
            return Err(ProcessEnvironmentError::LocaleOverrideInUse);
        }
        if state.locale.as_ref().map(|claim| claim.value.as_str()) == locale {
            return Ok(());
        }
        if let Some(locale) = locale {
            if !v8::icu::try_set_default_locale(locale) {
                return Err(ProcessEnvironmentError::InvalidLocale);
            }
        } else {
            v8::icu::set_default_locale(&state.original_locale);
        }
        state.locale = locale.map(|value| Claim {
            owner: self.id,
            value: value.to_owned(),
        });
        publish_invalidation(state, ProcessEnvironmentInvalidation::LocaleAndDateTime);
        Ok(())
    }

    /// As in Chromium, requesting an already-installed timezone succeeds but
    /// does not acquire another lease. Clearing a non-owner is a no-op.
    pub fn set_timezone(&self, timezone: Option<&str>) -> Result<(), ProcessEnvironmentError> {
        let timezone = timezone.filter(|value| !value.is_empty());
        let mut state = environment().lock();
        if state.timezone.as_ref().map(|claim| claim.value.as_str()) == timezone {
            return Ok(());
        }
        let owns = state
            .timezone
            .as_ref()
            .is_some_and(|claim| claim.owner == self.id);
        if timezone.is_none() && !owns {
            return Ok(());
        }
        if state.timezone.is_some() && !owns {
            return Err(ProcessEnvironmentError::TimezoneOverrideInUse);
        }
        let applied = match timezone {
            Some(timezone) => v8::icu::set_default_time_zone(timezone),
            None => v8::icu::restore_default_time_zone(&state.original_timezone),
        };
        if !applied {
            return Err(ProcessEnvironmentError::InvalidTimezone);
        }
        state.timezone = timezone.map(|value| Claim {
            owner: self.id,
            value: value.to_owned(),
        });
        publish_invalidation(state, ProcessEnvironmentInvalidation::DateTime);
        Ok(())
    }

    /// Only claims belonging to this identity, not another owner's inherited
    /// process defaults. This is also the sole source of retained policy state.
    pub fn locale(&self) -> Option<String> {
        let state = ENVIRONMENT.get()?.lock();
        state
            .locale
            .as_ref()
            .filter(|claim| claim.owner == self.id)
            .map(|claim| claim.value.clone())
    }

    pub fn timezone(&self) -> Option<String> {
        let state = ENVIRONMENT.get()?.lock();
        state
            .timezone
            .as_ref()
            .filter(|claim| claim.owner == self.id)
            .map(|claim| claim.value.clone())
    }

    pub fn has_override(&self) -> bool {
        let Some(environment) = ENVIRONMENT.get() else {
            return false;
        };
        let state = environment.lock();
        [&state.locale, &state.timezone]
            .iter()
            .any(|claim| claim.as_ref().is_some_and(|claim| claim.owner == self.id))
    }

    /// Releases both claims without retiring this owner. Repeated release (or
    /// a later drop) cannot clear defaults subsequently claimed by another owner.
    pub fn release(&self) {
        release(self.id);
    }
}

impl Drop for ProcessEnvironmentOwner {
    fn drop(&mut self) {
        self.release();
    }
}

fn release(owner: EnvironmentOwnerId) {
    // Unused identities must not initialize ICU or capture host defaults.
    let Some(environment) = ENVIRONMENT.get() else {
        return;
    };
    let mut state = environment.lock();
    let locale = state
        .locale
        .as_ref()
        .is_some_and(|claim| claim.owner == owner);
    let timezone = state
        .timezone
        .as_ref()
        .is_some_and(|claim| claim.owner == owner);
    if !locale && !timezone {
        return;
    }
    if locale {
        v8::icu::set_default_locale(&state.original_locale);
        state.locale = None;
    }
    if timezone {
        let restored = v8::icu::restore_default_time_zone(&state.original_timezone);
        debug_assert!(restored, "the original ICU timezone must be restorable");
        state.timezone = None;
    }
    publish_invalidation(
        state,
        if locale {
            ProcessEnvironmentInvalidation::LocaleAndDateTime
        } else {
            ProcessEnvironmentInvalidation::DateTime
        },
    );
}

/// Serialize ICU updates and typed mailbox publication, not arbitrary owner
/// callbacks. All mailboxes are marked before unlocking; only then may wakes
/// acquire ingress locks or request V8 interrupts. Wake order need not match
/// setter order: each mailbox accumulates invalidations of the latest ICU state.
///
/// Publication completes before a setter returns; a coalesced batch shares the
/// first publisher's wake. There is no process-wide isolate ACK barrier.
/// Owner observation boundaries consume pending work first; already-running JS
/// may use old caches until the next notification/interrupt opportunity, as with
/// Blink's asynchronous Worker notifications.
fn publish_invalidation(
    state: parking_lot::MutexGuard<'_, Environment>,
    invalidation: ProcessEnvironmentInvalidation,
) {
    let wakes = publish_environment_invalidation(invalidation);
    // Also drop retained callback captures only after releasing this mutex.
    drop(state);
    for notifier in wakes {
        notifier.wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unused_owner_queries_and_drop_do_not_initialize_process_defaults() {
        // Nextest runs each process-global environment test in its own process.
        assert!(ENVIRONMENT.get().is_none());
        let owner = ProcessEnvironmentOwner::default();
        assert_eq!(owner.locale(), None);
        assert_eq!(owner.timezone(), None);
        assert!(!owner.has_override());
        owner.release();
        drop(owner);
        assert!(ENVIRONMENT.get().is_none());
    }

    #[test]
    fn launch_without_defaults_leaves_process_state_and_icu_untouched() {
        // Nextest runs each process-global environment test in its own process.
        assert!(ENVIRONMENT.get().is_none());
        set_process_environment_defaults(None, None).unwrap();
        assert!(ENVIRONMENT.get().is_none());
        // The lazily captured host values are what an eager call would have kept.
        let host_locale = v8::icu::get_default_locale_name();
        let host_timezone = v8::icu::get_default_time_zone();
        let owner = ProcessEnvironmentOwner::default();
        owner.set_timezone(Some("Europe/Paris")).unwrap();
        owner.set_locale(Some("fr_FR")).unwrap();
        drop(owner);
        assert_eq!(v8::icu::get_default_time_zone(), host_timezone);
        assert_eq!(v8::icu::get_default_locale_name(), host_locale);
    }

    #[test]
    fn independent_claims_and_released_owners_do_not_clear_replacements() {
        let locale = v8::icu::get_default_locale_name();
        let timezone = v8::icu::get_default_time_zone();
        let locale_owner = ProcessEnvironmentOwner::default();
        let timezone_owner = ProcessEnvironmentOwner::default();
        locale_owner.set_locale(Some("fr_FR")).unwrap();
        timezone_owner.set_timezone(Some("Europe/Paris")).unwrap();
        let moved_owner = locale_owner;
        assert_eq!(moved_owner.locale().as_deref(), Some("fr_FR"));
        moved_owner.release();
        assert_eq!(v8::icu::get_default_locale_name(), locale);
        assert_eq!(v8::icu::get_default_time_zone(), "Europe/Paris");

        let replacement = ProcessEnvironmentOwner::default();
        replacement.set_locale(Some("de_DE")).unwrap();
        moved_owner.release();
        drop(moved_owner);
        assert_eq!(replacement.locale().as_deref(), Some("de_DE"));
        drop(timezone_owner);
        assert_eq!(v8::icu::get_default_time_zone(), timezone);
        assert_eq!(v8::icu::get_default_locale_name(), "de_DE");
        drop(replacement);
        assert_eq!(v8::icu::get_default_locale_name(), locale);
    }

    #[test]
    fn launch_defaults_are_validated_and_are_what_released_claims_restore() {
        let host_locale = v8::icu::get_default_locale_name();
        let host_timezone = v8::icu::get_default_time_zone();
        set_process_environment_defaults(Some("sw-KE"), Some("Pacific/Auckland")).unwrap();
        let launch_locale = v8::icu::get_default_locale_name();
        assert_eq!(v8::icu::get_default_time_zone(), "Pacific/Auckland");

        // A rejected zone must not keep the (valid) locale half of the call.
        assert_eq!(
            set_process_environment_defaults(Some("fr_FR"), Some("Mars/Olympus")),
            Err(ProcessEnvironmentError::InvalidTimezone)
        );
        assert_eq!(v8::icu::get_default_locale_name(), launch_locale);
        assert_eq!(v8::icu::get_default_time_zone(), "Pacific/Auckland");

        let owner = ProcessEnvironmentOwner::default();
        owner.set_locale(Some("fr_FR")).unwrap();
        owner.set_timezone(Some("Europe/Paris")).unwrap();
        assert_eq!(
            set_process_environment_defaults(None, None),
            Err(ProcessEnvironmentError::DefaultsChangedWhileOverridden)
        );
        owner.set_timezone(None).unwrap();
        assert_eq!(v8::icu::get_default_time_zone(), "Pacific/Auckland");
        drop(owner);
        assert_eq!(v8::icu::get_default_locale_name(), launch_locale);

        set_process_environment_defaults(None, None).unwrap();
        assert_eq!(v8::icu::get_default_locale_name(), host_locale);
        assert_eq!(v8::icu::get_default_time_zone(), host_timezone);
    }

    #[test]
    fn environment_publication_precedes_return_and_wakes_run_outside_the_controller_lock() {
        moli_v8_init::ensure_v8_initialized(crate::create_platform);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (tx, rx) = std::sync::mpsc::channel();
            let notifications = ProcessEnvironmentNotifications::default();
            let wake_notifications = notifications.clone();
            let mut isolate = v8::Isolate::new(Default::default());
            let registration = crate::V8PlatformIsolateRegistration::register(
                &mut isolate,
                crate::V8ForegroundTaskWake::queued(|_| {}),
                notifications.notifier(move || {
                    assert!(
                        environment().try_lock().is_some(),
                        "owner wake must not hold ICU lock"
                    );
                    assert!(
                        crate::ISOLATE_RUNTIME_REGISTRY.try_lock().is_some(),
                        "owner wake must not hold registry lock"
                    );
                    assert!(
                        wake_notifications.has_pending(),
                        "publication must precede wake"
                    );
                    tx.send(()).unwrap();
                }),
            );
            let owner = ProcessEnvironmentOwner::default();
            owner.set_locale(Some("fr_FR")).unwrap();
            owner.set_timezone(Some("Europe/Paris")).unwrap();
            // No runtime yield or isolate entry. Both changes publish before
            // returning, but require only one owner wake and one cache reset.
            rx.try_recv().unwrap();
            assert!(rx.try_recv().is_err());
            assert_eq!(
                notifications.take(),
                Some(ProcessEnvironmentInvalidation::LocaleAndDateTime)
            );
            owner.set_locale(Some("fr_FR")).unwrap();
            owner.set_timezone(Some("Europe/Paris")).unwrap();
            assert!(owner.set_timezone(Some("Invalid/Zone")).is_err());
            let peer = ProcessEnvironmentOwner::default();
            assert!(peer.set_locale(Some("de_DE")).is_err());
            peer.set_timezone(Some("Europe/Paris")).unwrap();
            peer.set_timezone(None).unwrap();
            assert!(rx.try_recv().is_err());
            assert!(!notifications.has_pending());
            owner.release();
            rx.try_recv().unwrap();
            assert_eq!(
                notifications.take(),
                Some(ProcessEnvironmentInvalidation::LocaleAndDateTime)
            );
            owner.release();
            assert!(rx.try_recv().is_err());
            registration.unregister();
            drop(registration);
            drop(isolate);
            owner.set_locale(Some("de_DE")).unwrap();
            assert_eq!(notifications.take(), None);
            assert!(
                rx.try_recv().is_err(),
                "retired owners receive no notification"
            );
        });
    }

    #[test]
    fn native_default_zone_offset_includes_dst_and_rejects_invalid_input() {
        let owner = ProcessEnvironmentOwner::default();
        owner.set_timezone(Some("Europe/Paris")).unwrap();
        assert_eq!(
            v8::icu::default_time_zone_offset_seconds(1_704_067_200_000.0),
            Some(3600)
        );
        assert_eq!(
            v8::icu::default_time_zone_offset_seconds(1_719_792_000_000.0),
            Some(7200)
        );
        assert_eq!(v8::icu::default_time_zone_offset_seconds(f64::NAN), None);
        owner.set_timezone(Some("GMT+05:30")).unwrap();
        assert_eq!(
            v8::icu::default_time_zone_offset_seconds(1_704_067_200_000.0),
            Some(19_800)
        );
        let locale = v8::icu::get_default_locale_name();
        owner.set_locale(Some("en_US_POSIX")).unwrap();
        assert_eq!(v8::icu::get_default_locale_name(), "en_US_POSIX");
        owner.set_locale(None).unwrap();
        assert_eq!(v8::icu::get_default_locale_name(), locale);
    }
}
