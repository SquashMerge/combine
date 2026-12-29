//! Setting up this Mac from the daemon archive the app carries (#562): unpacking it, asking its
//! `combine setup` for a plan, and running that plan once the user agreed. The helper does the work
//! on this Mac; the app adds the host and removes the helper's marker. Nothing here imports Tauri or
//! the host connections: `commands` joins them through [`service::ThisMac`].

pub mod archive;
pub mod helper;
pub mod model;
pub mod service;
