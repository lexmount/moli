//! Shared spawn_blocking helper.
//!
//! Each `tokio::task::spawn_blocking` call site monomorphizes its own
//! `BlockingTask` poll future; with dozens of distinct closures across the
//! workspace that duplicated code dominated the tokio text footprint. Boxing
//! the closure at the call site collapses the poll future to one instance
//! per return type.
use tokio::task::JoinHandle;

fn run_boxed<T>(b: Box<dyn FnOnce() -> T + Send>) -> T {
    b()
}

pub fn spawn_blocking_boxed<T>(b: Box<dyn FnOnce() -> T + Send>) -> JoinHandle<T>
where
    T: Send + 'static,
{
    tokio::task::spawn_blocking(move || run_boxed(b))
}

pub fn spawn_blocking_handle<T>(
    h: &tokio::runtime::Handle,
    b: Box<dyn FnOnce() -> T + Send>,
) -> JoinHandle<T>
where
    T: Send + 'static,
{
    h.spawn_blocking(move || run_boxed(b))
}
