fn main() {
    mistkit::updater::run_if_requested(
        env!("CARGO_PKG_NAME"),
        sifto::core::updater::UPDATE_PUBLIC_KEY_HEX,
    );
    sifto::ui::run();
}
