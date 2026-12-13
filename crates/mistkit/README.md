# MistKit

Shared native infrastructure, statically linked from `apps/*`. No product IDs, private keys, publication targets or runtime service are stored here.

| Module | Responsibility |
| --- | --- |
| `app` | Worker tasks and main-thread continuations |
| `filesystem` | Same-volume staging, identity checks, atomic publication, exchange and rollback |
| `bundle` | Bundle inspection, install location, Mach-O platform validation and install origin |
| `signing` | Signed record verification and the offline signer enabled only by xtask |
| `preferences` | Per-bundle opt-in, timestamps and daily scheduling |
| `updater` | Manifest policy, streaming transfer, cancellation, verified install and helper handoff |
| `ui` | AppKit widgets, layer-backed controls and standalone update presentation |

Select only the features needed in each member's Cargo manifest. `widgets` provides native primitives. `controls` adds layer-backed cards, hero views and inline feedback. `transfer` provides bounded HTTPS requests and the standalone update transaction. `update-ui` adds the reusable native update prompts. `offline-signing` is reserved for the workspace tool. Standalone apps bind their public channel at compile time with `mistkit::product_channel!`. MistHub separately validates third-party catalog sources.

Run `cargo test --locked -p mistkit --all-features` and `cargo xtask transactions` from the [workspace root](../../README.md). Distribution commands and output locations are in the [release guide](../../docs/distribution.md).
