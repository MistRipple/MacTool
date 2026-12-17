mod app;
mod inspector;
mod results;
mod settings;
mod sidebar;
mod widgets;

pub use widgets::{SiftoNavRow, SiftoResultList, SiftoResultRow};

pub fn run() {
    app::run();
}
