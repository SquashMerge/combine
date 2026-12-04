//! Combine's own look settings and the read-only herdr look. Nothing here imports Tauri, the host connections, client state or the wire protocol.

pub mod herdr;
pub mod service;
pub mod settings;
pub mod store;
pub mod watch;

#[cfg(test)]
pub mod testing;
