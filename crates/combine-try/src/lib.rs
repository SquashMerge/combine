//! `combine-try`: one simulated iPhone for one test of an app, from making it to deleting it
//! (SPEC.md, "The helper for test apps"). The daemon starts it; nothing else does.
//!
//! It uses Apple's public programs only. It loads no library and has no private interface.
#![forbid(unsafe_code)]

mod folder;
mod run;
mod serve;
mod xcode;

pub use serve::main;
