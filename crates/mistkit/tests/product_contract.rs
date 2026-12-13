use mistkit::{
    bundle::current_bundle_info,
    signing::Record,
    updater::manifest::{compare_versions, is_newer_version},
};
use std::cmp::Ordering;

#[test]
fn unbundled_binary_uses_the_calling_products_version() {
    let (version, build, _) = current_bundle_info("3.4.5");
    assert_eq!(version, "3.4.5");
    assert_eq!(build, 1);
}

#[test]
fn catalog_and_standalone_updates_agree_on_ordering() {
    for (candidate, build, expected) in [
        ("v1.2", 7, Ordering::Equal),
        ("1.2.0+metadata", 8, Ordering::Greater),
        ("1.2.0-rc.1", 99, Ordering::Less),
        ("1.3.0", 1, Ordering::Greater),
        ("invalid", 99, Ordering::Equal),
    ] {
        assert_eq!(
            compare_versions("1.2.0", 7, candidate, Some(build)),
            expected
        );
        assert_eq!(
            is_newer_version("1.2.0", 7, candidate, build),
            expected.is_gt()
        );
    }
    assert_eq!(compare_versions("1.2", 7, "1.2.0", None), Ordering::Equal);
}

#[test]
fn v1_wire_format_is_independent_of_the_source_repository() {
    let record = Record {
        version: "1.2.3",
        build: 4,
        arch: "universal",
        minimum: "13.0",
        url: "https://example.org/v1.2.3/product.zip",
        sha256: &"AB".repeat(32),
        size: 123,
    };
    assert_eq!(
        record.payload("product-update-v1"),
        concat!(
            "product-update-v1\nversion=1.2.3\nbuild=4\narch=universal\nmin_macos=13.0\n",
            "url=https://example.org/v1.2.3/product.zip\n",
            "sha256=abababababababababababababababababababababababababababababababab\n",
            "size=123\n"
        )
    );
}
