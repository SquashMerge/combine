//! Combine desktop app: the Tauri backend.

pub mod forward;
pub mod hosts;
pub mod look;
pub mod pages;
pub mod setup;
pub mod state;

mod commands;
pub use commands::run;
// For the test that starts the app.
#[doc(hidden)]
pub use commands::{build, on_event};
// For the tests that go from an agent's call to a real view and back.
#[doc(hidden)]
pub use commands::{report_pages, start_drives};
