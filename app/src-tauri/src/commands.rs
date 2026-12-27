mod app;
mod app_urls;
mod clipboard;
#[cfg(feature = "csp-probe")]
mod csp_probe;
mod hosts;
mod layout;
mod look;
mod open_url;
mod pages;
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
