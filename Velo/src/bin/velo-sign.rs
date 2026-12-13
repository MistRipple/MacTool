fn main() -> Result<(), String> {
    mistkit::signer::run(
        env!("CARGO_PKG_NAME"),
        "dev.velo.viewer",
        include_str!("../../assets/update-public-key.hex"),
    )
}
