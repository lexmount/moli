//! SQLite connection policy and a thin Tokio runtime.
//!
//! Storage owners define their schemas, transactions and business rules.
//! Async tasks coordinate work; short blocking tasks own SQLite connections.
//! No JavaScript, profile layout, or quota policy belongs here.

mod connection;
mod database;
mod runtime;

pub use connection::{
    CommitSync, ConnectionError, ConnectionOptions, DatabaseLifetime, ErrorClass, OpenMode,
    classify_error, open_disk, require_schema_version,
};
#[cfg(any(test, feature = "test-support"))]
pub use connection::{journal_settings_for_test, open_private_memory};

pub use database::{CloseReceipt, Database};
pub use runtime::{Runtime, RuntimeError, RuntimeHandle};

pub mod writeback;
