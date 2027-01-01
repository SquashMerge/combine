//! The filesystem adapter: the daemon's data directory, its identity and ID files, the start-up
//! config, the note for outside clients, the git probe, project folder checks, the project files that panels follow, the on-disk file store and its watcher, the
//! local git exclude line for `.workspace/`, the scratch panel store, the panel thread store, the tracker store, the host settings, and host trust (trust.json watch and plugin store),
//! whose two watches share one file watch loop.

pub mod client_note;
pub mod config;
pub mod data_dir;
pub mod file_store;
mod file_watch;
pub mod git_exclude;
pub mod git_probe;
pub mod host_id;
pub mod host_trust;
pub mod ids_file;
pub mod page_data;
pub mod page_files;
pub mod project_dirs;
pub mod project_files;
pub mod safe_write;
pub mod scratch_store;
pub mod settings;
pub mod thread_store;
pub mod tracker_store;
pub mod watcher;
