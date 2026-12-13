fn main() -> Result<(), String> {
    mistkit::signer::run(
        env!("CARGO_PKG_NAME"),
        "dev.reko.app",
        include_str!("../../assets/update-public-key.hex"),
    )
}
