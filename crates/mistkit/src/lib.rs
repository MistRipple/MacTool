//! Native macOS infrastructure shared across independent application bundles.
pub mod app;
pub mod bundle;
pub mod filesystem;
pub mod memory;
pub mod preferences;
pub mod recognition;
pub mod signing;
pub mod updater;

#[cfg(feature = "widgets")]
pub mod ui;
