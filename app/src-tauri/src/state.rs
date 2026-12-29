//! Per-client state: the focus, active terminal and tabs of each space, and the last active space. Stored per host in `<client data>/hosts/<host-id>.json`. `popups` keeps where the app's popups were left and `license_notice` which license's notice was closed, for no host. Nothing here imports Tauri or `hosts`.

mod file;
pub mod license_notice;
pub mod model;
pub mod path;
pub mod popups;
pub mod service;
pub mod store;

#[cfg(test)]
mod testing;
