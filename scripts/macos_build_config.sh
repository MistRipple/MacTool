# Shared settings for bundle_app.sh and package_release.sh. ROOT_DIR is the worktree root.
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
        printf 'Unsupported MACOS_ARCH %s (expected arm64 or x86_64)\n' "$MACOS_ARCH" >&2
        exit 1
        ;;
esac
export MACOS_ARCH
export MACOSX_DEPLOYMENT_TARGET=13.0

# Keep Cargo and bundle assembly pointed at the same location, including relative overrides.
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT_DIR/target}"
if [[ "$CARGO_TARGET_DIR" != /* ]]; then
    CARGO_TARGET_DIR="$ROOT_DIR/$CARGO_TARGET_DIR"
fi
export CARGO_TARGET_DIR
