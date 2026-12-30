//! An agent's hidden page of a running app (#520), in real WebKit views.

use std::path::Path;

use super::app::{draws, App};
use super::apps::Rig;
use super::pages::through;

pub fn a_hidden_page_of_an_app(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    through::a_hidden_page_of_an_app(&rig, &draws(app), dir, || app.stores());
    assert!(!app.is_in_front());
}

pub fn a_hidden_page_through_the_forward(app: &App, dir: &Path) {
    through::a_hidden_page_through_the_forward(app, &draws(app), dir);
}

pub fn an_idle_hidden_page_frees_its_ports(app: &App, dir: &Path) {
    through::an_idle_hidden_page_frees_its_ports(app, &draws(app), dir);
}
