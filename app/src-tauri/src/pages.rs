//! Web pages: what a web panel's page is made of, what it may reach, and the native view it is
//! drawn in. A page is code from a project, so nothing here gives it a way into Combine: its view
//! has no Tauri object, no handler and no scheme of the app. Nothing here imports Tauri or the
//! host connections; `commands/` hands it what the daemon said and the place in the window.
//!
//! Only `mac/` knows the web engine. The rest speaks through [`engine::Engine`], so another engine
//! or platform needs only its own implementation of that.

pub mod address;
pub mod apps;
pub mod cache;
pub mod console;
pub mod engine;
pub mod fetch;
#[cfg(target_os = "macos")]
pub mod mac;
mod queue;
pub mod rules;
pub mod serve;
pub mod service;
pub mod stores;

#[cfg(test)]
mod testing;
