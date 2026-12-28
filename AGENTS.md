# MacTool engineering guide

Follow the product-specific guide in `apps/<Name>/AGENTS.md` as well as this file. Preserve each app's Bundle ID, signing key, public release URL, installation paths, language and stored preferences. Keep product behavior in the app. Shared macOS infrastructure lives in [MistKit](crates/mistkit/README.md).

- Use Rust 2024, objc2 and native AppKit. Scope frameworks to the features that use them. Preserve the two Finder bridges and Zipo's UnRAR dependency. Keep file and network work off AppKit's main thread. Cancellation, rollback and application termination must remain safe.
- Product icons (`assets/AppIcon.png`) are exclusively for desktop `.app` bundles (Dock, Finder, Spotlight). Never render an app's own product icon inside any window, sidebar, welcome/empty state, settings/about card, updater window, or modal dialog.
- One root manifest, lockfile, Cargo configuration and manual CI workflow. Use `cargo xtask` from the root for every build and release operation. Resolve products via Cargo metadata. Avoid per-product scripts, duplicate CLI targets and local paths in source.
- `cargo xtask verify <slug>` checks the selected package in isolation with strict Clippy, tests and Universal 2 bundling. For shared changes run `cargo xtask verify all` and `cargo xtask transactions`. The manual CI matrix runs native tests on Apple Silicon and Intel. Distinguish hosted runners, physical Macs and cross-builds in reports.
- Use `cargo xtask audit all` to inspect existing local packages. Never modify or republish a historical package to make it pass a current source check. Treat `dist/releases` and `dist/archive` as retained data.
- Keep credentials and binaries out of Git. Only perform signing submissions, publishing, installations, trust changes and file association changes within the user's authorization. See [distribution](docs/distribution.md) for the certificate and release policy.
- The primary source repository is `MistRipple/MacTool`. Preserve `archive/<slug>/...` refs and use `<slug>-v<version>` for new source release tags. Per-app public release repositories retain `v<version>`. See [history](docs/history/history.md).
