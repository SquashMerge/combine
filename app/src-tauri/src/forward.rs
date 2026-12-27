//! The app's way to the programs a remote host's app URLs name (#520): while a tab of one is open,
//! this Mac listens on the same ports, on its two loopback addresses, and each connection goes on
//! over the host's own connection. The daemon decides what may be reached, and says so before
//! anything listens here (SPEC.md, Security model).

pub mod listen;
pub mod service;
mod streams;
