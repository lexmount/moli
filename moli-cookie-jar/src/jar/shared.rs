//! A shared jar can be attached to pages and network clients before it is used.
//! First access restores it once; failures remain errors, never an empty jar.
use super::BrowserCookieStore;
use parking_lot::{Mutex, MutexGuard};
use std::{
    fmt,
    sync::{Arc, OnceLock},
};

#[derive(Debug, Clone)]
pub struct CookieStoreError(Arc<str>);
impl CookieStoreError {
    pub fn new(error: impl fmt::Display) -> Self {
        Self(error.to_string().into())
    }
}
impl fmt::Display for CookieStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for CookieStoreError {}

type Initializer = Box<dyn FnMut() -> Result<BrowserCookieStore, CookieStoreError> + Send>;
type Attempt = OnceLock<Result<(), CookieStoreError>>;
pub struct BrowserCookieStoreHandle {
    attempt: Mutex<Arc<Attempt>>,
    store: OnceLock<Mutex<BrowserCookieStore>>,
    initialize: Mutex<Option<Initializer>>,
}
pub type SharedBrowserCookieStore = Arc<BrowserCookieStoreHandle>;
impl BrowserCookieStoreHandle {
    pub fn deferred(
        initialize: impl FnMut() -> Result<BrowserCookieStore, CookieStoreError> + Send + 'static,
    ) -> SharedBrowserCookieStore {
        Arc::new(Self {
            store: OnceLock::new(),
            attempt: Default::default(),
            initialize: Mutex::new(Some(Box::new(initialize))),
        })
    }
    pub fn lock(&self) -> Result<MutexGuard<'_, BrowserCookieStore>, CookieStoreError> {
        if let Some(store) = self.store.get() {
            return Ok(store.lock());
        }
        // Join the current attempt, including its error. A caller arriving
        // after failure may start a fresh attempt with the same client.
        let attempt = self.attempt.lock().clone();
        attempt
            .get_or_init(|| {
                let mut initialize = self.initialize.lock();
                let open = initialize.as_mut().expect("unpublished cookie jar");
                let jar = open().inspect_err(|_| {
                    // Only the initializer advances the attempt. Waiters still
                    // observe this error even if the next attempt succeeds.
                    *self.attempt.lock() = Default::default();
                })?;
                self.store
                    .set(Mutex::new(jar))
                    .expect("initializer is serialized");
                *initialize = None;
                Ok(())
            })
            .clone()?;
        Ok(self.store.get().expect("published cookie jar").lock())
    }
    /// Metadata-only inspection must not trigger a database load.
    pub fn lock_if_initialized(
        &self,
    ) -> Option<Result<MutexGuard<'_, BrowserCookieStore>, CookieStoreError>> {
        self.store.get().map(|store| Ok(store.lock()))
    }
}
impl fmt::Debug for BrowserCookieStoreHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserCookieStoreHandle")
            .field("initialized", &self.store.get().is_some())
            .finish()
    }
}
impl BrowserCookieStore {
    pub fn into_shared(self) -> SharedBrowserCookieStore {
        Arc::new(BrowserCookieStoreHandle {
            store: OnceLock::from(Mutex::new(self)),
            attempt: Default::default(),
            initialize: Mutex::new(None),
        })
    }
}
pub fn new_shared_browser_cookie_store() -> SharedBrowserCookieStore {
    BrowserCookieStore::default().into_shared()
}

#[test]
fn concurrent_cookie_restore_shares_one_attempt_then_retries() {
    use std::{
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };
    let (entered, wait) = mpsc::channel();
    let (resume, release) = mpsc::channel();
    let mut calls = 0;
    let jar = BrowserCookieStoreHandle::deferred(move || {
        calls += 1;
        match calls {
            1 => {
                entered.send(()).unwrap();
                release.recv_timeout(Duration::from_secs(10)).unwrap();
                Err(CookieStoreError::new("first attempt"))
            }
            2 => Ok(BrowserCookieStore::default()),
            _ => panic!("duplicate restore"),
        }
    });
    let visit = || {
        let jar = jar.clone();
        thread::spawn(move || jar.lock().err().map(|e| e.to_string()))
    };
    let first = visit();
    wait.recv_timeout(Duration::from_secs(10)).unwrap();
    let second = visit();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Arc::strong_count(&jar.attempt.lock()) < 3 {
        assert!(Instant::now() < deadline);
        thread::yield_now()
    }
    resume.send(()).unwrap();
    for caller in [first, second] {
        assert_eq!(caller.join().unwrap().as_deref(), Some("first attempt"));
    }
    assert!(jar.lock_if_initialized().is_none());
    assert!(jar.lock().is_ok());
    assert!(jar.lock_if_initialized().unwrap().is_ok());
}
