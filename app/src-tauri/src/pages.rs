//! Web pages: what a web panel's page is made of, what it may reach, and the native view it is
//! drawn in. A page is code from a project, so nothing here gives it a way into Combine: its view
//! has no Tauri object, no handler and no scheme of the app. Nothing here imports Tauri or the
//! host connections; `commands/` hands it what the daemon said and the place in the window.
//!
//! Only `mac/` and `linux/` know their web engine. The rest speaks through [`engine::Engine`], so
//! another engine or platform needs only its own implementation of that.

pub mod address;
pub mod apps;
mod asks;
pub mod cache;
pub mod calls;
pub mod console;
pub mod drive;
pub mod engine;
pub mod fetch;
pub mod gesture;
pub mod hold;
pub mod links;
#[cfg(all(target_os = "linux", feature = "linux-pages"))]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod mac;
pub mod needs;
mod queue;
pub mod results;
pub mod rules;
pub mod scroll;
pub mod sdk;
pub mod selections;
pub mod serve;
pub mod service;
pub mod shield;
pub mod shrink;
pub mod steps;
pub mod stores;
#[cfg(any(
    test,
    target_os = "macos",
    all(target_os = "linux", feature = "linux-pages")
))]
mod switches;

#[cfg(test)]
mod live_tests;
#[cfg(test)]
pub(crate) mod testing;
