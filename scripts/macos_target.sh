# Shared architecture settings for bundle_app.sh and package_release.sh.
MACOS_ARCH="${MACOS_ARCH-$(uname -m)}"
case "$MACOS_ARCH" in
    arm64)
        RUST_TARGET="aarch64-apple-darwin"
        DIST_DIR="$ROOT_DIR/dist"
        ;;
    x86_64)
        RUST_TARGET="x86_64-apple-darwin"
        DIST_DIR="$ROOT_DIR/dist/x86_64"
        ;;
    *)
        printf 'Unsupported MACOS_ARCH %q (expected arm64 or x86_64)\n' "$MACOS_ARCH" >&2
        exit 1
        ;;
esac

export MACOS_ARCH
export MACOSX_DEPLOYMENT_TARGET=13.0
