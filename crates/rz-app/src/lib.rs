//! Application services shared by every front end (GUI and CLI): the task
//! queue, settings, smart extraction, update verification, install stats and
//! the password book.

// Tests may unwrap; library code may not (see docs/tech-spec.md).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod browse;
pub mod cli;
pub mod compare;
pub mod duplicates;
pub mod hash;
pub mod history;
pub mod locations;
pub mod modify;
pub mod passwords;
pub mod preview;
pub mod settings;
pub mod smart;
pub mod stats;
pub mod tasks;
pub mod update;
pub mod update_install;
pub mod update_package;
pub mod update_runtime;
pub mod vault_crypto;
pub mod vault_sync;

pub use rz_engine::{TransformOptions, TransformReport};
pub use rz_formats::OutputFormat;
pub use rz_platform::single_instance;
pub use settings::{OnConflict, PasswordSyncSettings, Settings, Theme};
pub use tasks::{Event, JobSpec, TaskId, TaskInfo, TaskManager, TaskState};
