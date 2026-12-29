//! Host connections: hosts.json, the SSH bridge, the local socket, the handshake, the host ID check and reconnecting. Nothing here imports Tauri.

pub mod app_urls;
pub mod attachments;
pub mod backoff;
pub mod config;
pub mod dock;
pub mod failure;
pub mod handshake;
pub mod identity;
pub mod link;
pub mod local;
pub mod model;
pub mod outbound;
pub mod panels;
pub mod record_bytes;
pub mod registry;
pub mod service;
pub mod session;
pub mod spawn;
pub mod ssh;
pub mod supervisor;
pub mod terminal_actions;
pub mod terminals;
pub mod text;
pub mod this_mac;
pub mod threads;
pub mod web_pages;

#[cfg(test)]
mod testing;
