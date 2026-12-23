# Sweeper

**English** · [简体中文](README.zh-CN.md)

Sweeper is a Rust desktop app for finding disk space used by build artifacts, shared development caches, and AI coding tools. Pick a project folder or scan the caches on your machine, inspect usage down to individual files, and send selected items to the system Trash.

![Sweeper showing cache sizes and file counts by language, with separate totals for selectable and inspect-only items](docs/images/dev-caches-en.png)

## Install on macOS

Download the DMG for your Mac from [GitHub Releases](https://github.com/mrljdx/sweeper/releases/latest). Choose `arm64` for Apple silicon or `x86_64` for Intel. Open the disk image and drag **Sweeper** into **Applications**. Both builds target macOS 13 or later.

Each release includes `SHA256SUMS`. Run `shasum -a 256` on your downloaded DMG and compare the result with the matching entry. The app has an ad hoc signature and has not been notarized by Apple, so Gatekeeper may ask you to approve the first launch. [Apple’s guide to opening downloaded apps](https://support.apple.com/en-us/102445)

## What gets scanned

| Source | Scope and examples |
| --- | --- |
| Projects | A project folder you choose, or a parent folder containing several projects. Sweeper uses project manifests to identify outputs such as Cargo and Maven `target/`, Node `node_modules/`, and Swift `.build/`. In Node projects, `build/` and `dist/` also need a matching ignore rule. |
| Dev Caches | Known toolchain caches on the machine, grouped by language and sorted by measured disk usage. Drill into Java/JVM for Gradle and Maven, Python for pip and uv, or Rust for Cargo. Shared stores such as the Maven local repository and uv cache are available for inspection only. |
| AI Caches | Local caches and temporary task outputs associated with Codex, Claude, Gemini, Cursor, Windsurf, and Antigravity. Sweeper checks tool-specific locations and system temporary directories. Candidates must match a tool rule and have been unchanged for at least 24 hours. |

## Build and run locally

Clone or download this repository and open a terminal in its root directory. Use a current stable Rust toolchain with Cargo. The locked CPUI dependency requires Rust 1.89 or newer. On macOS, install the Xcode Command Line Tools with `xcode-select --install` if you do not have them. [Install Rust](https://rustup.rs/)

```sh
# Launch the desktop app in development mode
cargo run --locked

# Build an optimized executable and run it (macOS or Linux)
cargo build --release --locked
./target/release/sweeper
```

### Package for macOS (`.app` and `.dmg`)

`scripts/package-macos.sh` builds a `.app` bundle by default and **only creates a `.dmg` disk image when `--dmg` is passed** (note that `.app` and `.dmg` are written to different directories):

| Command | Output path | Notes |
| --- | --- | --- |
| `bash scripts/package-macos.sh` | `target/release/Sweeper.app` | Default mode. Builds the release binary, embeds the icon, and applies a local ad hoc signature. |
| `bash scripts/package-macos.sh --dmg` | `target/dist/Sweeper-<version>-macos-<arch>.dmg` | Builds a compressed ULMO DMG with drag-to-Applications layout for the current Mac architecture. |
| `bash scripts/package-macos.sh --dmg --target <triple>` | `target/dist/Sweeper-<version>-macos-<arch>.dmg` | Cross-builds a DMG for `aarch64-apple-darwin` (`arm64`) or `x86_64-apple-darwin` (`x86_64`). `--target` requires `--dmg`. |

```sh
# 1. Build a local .app bundle only (outputs to target/release/Sweeper.app)
bash scripts/package-macos.sh
open target/release/Sweeper.app

# 2. Build a shareable .dmg disk image for the current Mac (outputs to target/dist/)
bash scripts/package-macos.sh --dmg

# 3. Cross-build .dmg images for both Apple silicon and Intel Macs
rustup target add aarch64-apple-darwin x86_64-apple-darwin
bash scripts/package-macos.sh --dmg --target aarch64-apple-darwin
bash scripts/package-macos.sh --dmg --target x86_64-apple-darwin
```

If `MACOS_SIGNING_IDENTITY` is set, the script signs with Developer ID (`--options runtime --timestamp`) instead of ad hoc signing; when `APPLE_API_KEY_PATH`, `APPLE_API_KEY_ID`, and `APPLE_API_ISSUER_ID` are also provided in `--dmg` mode, it automatically submits the DMG for Apple notarization and staples the ticket.

The [release workflow](.github/workflows/release-macos.yml) builds both architectures on `macos-26`. Pushing a version tag that matches the Cargo package version (for example, `v0.2.9`) publishes both disk images and their checksums to GitHub Releases. Running the workflow manually produces downloadable build artifacts.

The macOS bundle targets macOS 13 or newer. On Linux, the GUI needs a graphical session and moving items to Trash requires `gio trash`. The project supplies a packaging script for macOS. Windows has no cleanup backend.

## Review and recover files

1. In **Scan Center**, choose or drop a project folder and select **Start Scan**. To inspect machine-wide caches, open **Dev Caches** or **AI Caches** directly. Each starts its own scan.
2. Open a language or AI tool to see matching entries. Inspect a directory to browse its children, check file counts and sizes, or copy a full path. Check the entries you want to clean up.
3. Open **Review Queue** and confirm the selection. Sweeper rechecks each file or directory tree and skips entries that have changed. Restore items from the system Trash if needed. After cleanup, your next build may recompile outputs or download dependencies again.

If a move to Trash fails on a supported backend, permanent deletion requires a separate confirmation. Sweeper verifies the entry and retries Trash first. **Activity** records measured bytes moved to Trash separately from changes in free disk space. Files in Trash still occupy space. On macOS, batch summaries are stored in `~/Library/Application Support/Sweeper/history/`. Individual file paths are visible in the current session.

## Read-only command line

```sh
# Report project artifacts in the current directory
cargo run --release --locked -- --scan

# Include AI and development caches when scanning a project directory
cargo run --release --locked -- --scan --workspace "/path/to/projects" --include-ai --include-global
```

Replace `/path/to/projects` with an existing directory. The CLI prints its report in Chinese and performs no cleanup. The desktop interface supports English and Simplified Chinese under **Preferences**.

## Built with

Sweeper uses Rust 2024. CPUI 0.1.4 renders the desktop interface on the CPU, Rayon parallelizes filesystem measurement, and `dirs` locates per-user directories. On macOS, the `objc2` bindings provide access to system APIs, including Finder’s Trash. Cargo resolves these dependencies using the committed lockfile. [CPUI](https://cpui.io/) · [Rayon](https://github.com/rayon-rs/rayon) · [Cargo.toml](Cargo.toml)

## Contributing

For a new cache rule, include the tool and platform, an example directory layout, and which files can be regenerated. Add a test using a temporary directory so the rule can be checked without touching a developer’s real cache. Use Conventional Commits for commit messages. [Scan rules and tests](src/scanner/) · [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/)

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

## License

Sweeper is licensed under the [Apache License 2.0](LICENSE).
