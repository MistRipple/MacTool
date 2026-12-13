# MistRipple MacTool Monorepo

- This repository is a single Cargo Workspace (`resolver = "3"`) containing the shared `MistKit` crate and all MistRipple native macOS applications (`Capo`, `Meno`, `MistHub`, `Pano`, `Reko`, `Tido`, `Velo`, `Zipo`).
- Workspace-level `Cargo.toml`, `Cargo.lock`, `.cargo/config.toml`, `.gitignore`, and `.github/workflows/verify.yml` live at the repository root. Do not add duplicate `[profile.*]` blocks or separate `Cargo.lock` files inside member directories.
- Each app keeps its own `AGENTS.md`, `assets/`, `scripts/`, `src/`, and optional `tests/` and `extension/`. Follow the product-specific rules in `<App>/AGENTS.md` when editing that app.
- Shared build and distribution entrypoint: `MistKit/scripts/distribute.py` (invoked either via `./<App>/scripts/*.sh` or directly from the root as `python3 MistKit/scripts/distribute.py <action> <App> [version]`).
- Git tag boundary:
  - Source monorepo tags are namespaced per product (`<product>-v<version>`, e.g. `tido-v1.0.1`). Imported pre-monorepo tags are preserved under `archive/<product>/<tag>`.
  - Public distribution repositories (`MistRipple/<app>-releases`), `MistRipple/homebrew-tap`, and `MistRipple/misthub-registry` remain separate and keep unprefixed `v<version>` release tags so existing update URLs stay compatible.

## Verification and publishing

- Use `python3 MistKit/scripts/verify_workspace.py all` or pass the exact product directory name. It reads Cargo metadata, tests each product separately, and uses temporary ad hoc bundles. Only the workspace root owns CI.
- Release packages use macOS 13.0, native arm64 and x86_64 slices, and each product's existing update key. MistHub requires Developer ID, with notarization and stapling for publication. All other first-party products use the stable `MistRipple Code Signing` identity without a notary profile. Never commit secrets.
- Run `./<App>/scripts/package_release.sh <version>` and verify the immutable version directory with `./<App>/scripts/verify_local.sh`. Publish verified artifacts only on explicit request after source is pushed to the private `MistRipple/MacTool` main branch.
- Leave historical `archive/<product>/...` branches and tags intact. The [history inventory](docs/history.md) documents how they map back to their original repositories.
