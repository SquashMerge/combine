mod app;
mod clipboard;
#[cfg(feature = "csp-probe")]
mod csp_probe;
mod hosts;
mod layout;
mod look;
mod open_url;
mod panels;
mod plugin_management;
mod quit;
mod space_management;
mod spawn;
mod state;
mod terminal_actions;
mod terminals;
mod threads;

pub use app::run;
