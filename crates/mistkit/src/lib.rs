//! Native macOS infrastructure shared across independent application bundles.
pub mod app;
pub mod app_inventory;
pub mod bundle;
pub mod filesystem;
pub mod memory;
pub mod preferences;
pub mod process;
pub mod recognition;
pub mod signing;
#[cfg(feature = "thumbnail")]
pub mod thumbnail;
pub mod updater;

#[cfg(feature = "widgets")]
pub mod ui;
