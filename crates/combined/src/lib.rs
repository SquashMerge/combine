//! The Combine daemon's library: ports, model, core and, with `test-support`, the in-memory fake backend.
#![forbid(unsafe_code)]
pub mod adapters {
    pub mod fs;
    pub mod git;
    pub mod herdr_core;
    pub mod inbox;
    pub mod loader;
    pub mod loopback;
    pub mod phone_helper;
    pub mod plugin_host;
    pub mod sources;
}
pub mod core;
pub mod mcp_server;
pub mod model;
pub mod ports;
pub mod rpc;
#[cfg(feature = "test-support")]
pub mod testing;
pub mod wiring;
