# 05: Homebrew Distribution Strategy (`jj-harness`)

**Date:** December 2026  
**Target Repository:** `DrCesar/jj-harness`  
**Scope:** Evaluate Homebrew (`brew.sh`) distribution paths for the `jj-harness` Rust workspace binary, comparing custom taps against `homebrew-core`, prebuilt release binaries against source builds, release automation tools (`cargo-dist`, `release-plz`, and custom GitHub Actions), and macOS code signing and notarization requirements.

---

## 1. Workspace Packaging Profile

Understanding the current `jj-harness` Cargo workspace clarifies which distribution options fit best and which metadata gaps need to be closed before cutting a release:

- **Workspace layout:** Four member crates (`harness-protocol`, `harness-core`, `harness-tui`, `harness-cli`) under a shared root `Cargo.toml` (Rust 2021 edition, MSRV 1.75, MIT license).
- **Package name vs. binary name:** The binary crate lives at `crates/harness-cli` with `package.name = "harness-cli"`, while its compiled executable is `[[bin]] name = "jj-harness"`. Both Homebrew source builds (`std_cargo_args(path: "crates/harness-cli")`) and `cargo-dist` (`formula = "jj-harness"`) need explicit configuration to account for this split.
- **Native dependency footprint:** `reqwest` is configured with `default-features = false, features = ["json", "stream", "rustls-tls"]`, and session persistence uses JSONL files rather than SQLite. Because `jj-harness` has no OpenSSL or C FFI runtime dependencies today, cross-compiling for macOS Intel and building static Linux binaries is substantially simpler than for typical C-linked Rust tools.
- **Reproducible lockfile:** `Cargo.lock` is checked into git, which satisfies `--locked` builds in CI and in `homebrew-core`.
- **Offline smoke-test surface:** `jj-harness --version` and `jj-harness --list-sessions` (with `JJ_HARNESS_SESSIONS_DIR` and `JJ_HARNESS_LOG_FILE` pointed at a temp directory) run cleanly without a TTY, network access, or LLM API keys. This makes writing a reliable Homebrew `test do` block straightforward.
- **Current pre-release gaps:**
  - No `LICENSE` file exists in the repository root yet (only `license = "MIT"` in `Cargo.toml`).
  - `[workspace.package]` and `crates/harness-cli/Cargo.toml` do not yet declare `description`, `repository`, `homepage`, or `readme`.
  - No `[profile.release]` tuning (`lto`, `codegen-units`, `strip`) is configured yet.
  - No shell completion generator flag (`clap_complete`) exists yet for Bash, Zsh, and Fish.

---

## 2. Custom Tap (`homebrew-tap`) vs. `homebrew-core`

Homebrew distributes CLI tools as Ruby **Formulae** (as opposed to **Casks**, which target macOS GUI apps and `.pkg` installers). A formula can live either in a project-owned third-party tap or in the central `Homebrew/homebrew-core` repository.

### Side-by-Side Comparison

| Dimension | Custom Tap (`josuejacobs/homebrew-tap`) | `Homebrew/homebrew-core` |
| :--- | :--- | :--- |
| **Install UX** | `brew install josuejacobs/tap/jj-harness` (or `brew tap josuejacobs/tap` then `brew install jj-harness`) | `brew install jj-harness` |
| **Notability Gate** | None. Ready on day one for `v0.1.0`. | Enforced automatically in CI. Community PRs need 75+ stars, 30+ forks, or 30+ watchers. Self-submitted PRs (owner/maintainer) need 225+ stars, 90+ forks, or 90+ watchers. |
| **Binary vs. Source** | Accepts prebuilt release tarballs (`on_macos` / `on_linux` / `on_arm` / `on_intel`) or source builds. | **Source builds only.** Precompiled binary downloads are rejected. Homebrew's own CI compiles bottles from your tagged source tarball. |
| **Release Latency** | Instant. Your CI pushes the updated formula directly to your tap on every tag. | Dependent on `homebrew-core` PR review, bottle build queue, and maintainer merge. |
| **Formula Ownership** | Full control over release cadence, pre-releases, custom flags, and tap layout. | Governed by Homebrew maintainers, strict RuboCop (`brew style`), and `brew audit --strict --new --online`. |
| **Build Infrastructure** | You build binaries on GitHub Actions (free for public repos) and host assets on GitHub Releases. | Homebrew's bottle bots compile and host bottles for supported macOS and Linux runners on GHCR. |
| **Self-Updater Policy** | Allowed, though discouraged for brew-managed binaries. | Strictly prohibited. Built-in self-updaters must be omitted or disabled at build time. |

### Custom Tap Mechanics

Homebrew recognizes any GitHub repository named `<owner>/homebrew-<name>` as a tap. Naming the repository `josuejacobs/homebrew-tap` lets users omit the `homebrew-` prefix:

```bash
brew install josuejacobs/tap/jj-harness
```

Inside `josuejacobs/homebrew-tap`, formulae live under `Formula/`:

```text
homebrew-tap/
├── Formula/
│   └── jj-harness.rb
└── README.md
```

Homebrew resolves `josuejacobs/tap/jj-harness` by tapping `josuejacobs/homebrew-tap` automatically if it is not already tapped, installing the formula, and tracking future `brew upgrade jj-harness` calls against the tap.

### `homebrew-core` Requirements for Rust Workspaces

When `jj-harness` crosses the notability threshold (225+ GitHub stars for a self-submission, or 75+ stars for a third-party contributor PR), submitting to `homebrew-core` requires meeting these rules:

1. **Immutable tagged source archives:** Point `url` at an immutable GitHub source tag tarball (`https://github.com/DrCesar/jj-harness/archive/refs/tags/v0.1.0.tar.gz`) with a verified `sha256`. Moving branches and unversioned checkouts are rejected.
2. **OSI-approved license:** Declare `license "MIT"` in the formula and ship a matching `LICENSE` file in the repository root.
3. **Explicit Rust build dependency:** Declare `depends_on "rust" => :build`.
4. **Standard Cargo helper for workspaces:** `brew audit --strict` rejects hardcoded `--root` or `--prefix` arguments. For a workspace where the binary crate lives in a subdirectory, `homebrew-core` requires `std_cargo_args(path: ...)`:
   ```ruby
   def install
     system "cargo", "install", *std_cargo_args(path: "crates/harness-cli")
   end
   ```
   `std_cargo_args` automatically passes `--locked`, `--root`, and `--path`, and handles Homebrew's sandboxed build environment.
5. **No runtime network downloads or self-updating:** Installation and `test do` execute in a sandboxed environment. The binary must not download toolchains or update itself in place.
6. **Passing strict audit and style checks:** Both `brew style Formula/jj-harness.rb` and `brew audit --strict --new --online Formula/jj-harness.rb` must pass with zero offenses.

**Verdict:** Launch with `josuejacobs/homebrew-tap` immediately. Keep the `jj-harness` repository compliant with `homebrew-core` invariants (`LICENSE`, committed `Cargo.lock`, clean `--locked` build, no self-updater) so graduating to `homebrew-core` later is a single PR with no codebase rework.

---

## 3. Prebuilt Release Binaries vs. Building from Source

In a custom tap, you can distribute either prebuilt release tarballs or a source-build formula. The choice directly affects install speed, user friction, and CI complexity.

### Trade-Off Comparison

| Criterion | Prebuilt Release Binaries (Custom Tap) | Source Build Formula (`depends_on "rust" => :build`) |
| :--- | :--- | :--- |
| **User Install Time** | 2 to 5 seconds (download + extract). | 1 to 4 minutes (downloads `rust` toolchain if missing, then compiles `tokio`, `reqwest`, `iocraft`, `clap`, `regex`). |
| **User Disk Overhead** | ~8 to 15 MB binary. | ~1 GB for Homebrew's `rust` build dependency plus temporary Cargo build artifacts. |
| **CI Build Effort** | Medium. GitHub Actions compiles and uploads per-platform `.tar.gz` archives + SHA-256 sums. | Low. Formula points straight at GitHub's tag source tarball. |
| **Supply-Chain Auditability** | Users trust your GitHub Actions build (mitigated by GitHub Build Provenance Attestations and published `SHA256SUMS.txt`). | Users compile directly from inspected source. |
| **Portability Hazards** | Must manage macOS Intel cross-compilation and Linux glibc compatibility carefully. | Compiled natively on the user's host, avoiding libc mismatches. |

For a CLI tool like `jj-harness` whose dependency tree includes `tokio`, `reqwest`, `rustls`, and `iocraft`, compiling from source on every `brew install` or `brew upgrade` is a poor default user experience in a custom tap. **Prebuilt binaries are the right choice for `josuejacobs/homebrew-tap`**, while keeping a source-build formula path tested in CI for `homebrew-core` readiness.

### Target Matrix & Build Engineering Details

#### 1. macOS Apple Silicon (`aarch64-apple-darwin`) and Intel (`x86_64-apple-darwin`)

GitHub Actions retired the `macos-13` Intel runner in late 2025. Rather than depending on scarce or slower Intel runners, the modern Rust pattern is to build **both** macOS targets on an Apple Silicon runner (`macos-14` or `macos-15`):

- **Apple Silicon:** Native build on `macos-14` / `macos-15` (`--target aarch64-apple-darwin`).
- **Intel macOS:** Cross-compile on the same Apple Silicon runner by adding the Rust target (`rustup target add x86_64-apple-darwin`) and running `cargo build --release --locked -p harness-cli --target x86_64-apple-darwin`. Because `jj-harness` uses pure-Rust TLS (`rustls-tls`) and has no Autotools/OpenSSL C dependencies, Apple's Clang/Xcode SDK cross-compiles cleanly out of the box.
- **Separate arch tarballs vs. Universal (`lipo`) binary:** Merging both architectures with `lipo` creates a single fat binary roughly 2x the size. Because Homebrew formulae natively branch on `on_arm` and `on_intel`, shipping separate `aarch64-apple-darwin` and `x86_64-apple-darwin` tarballs keeps downloads half the size and matches standard Homebrew tap conventions.

#### 2. Linux (`x86_64` and `aarch64`): The `glibc` vs. `musl` Trap

GitHub Actions' `ubuntu-latest` (Ubuntu 24.04) ships with glibc 2.39. A binary compiled natively for `x86_64-unknown-linux-gnu` on Ubuntu 24.04 will bind to newer glibc symbol versions and fail at runtime on older Linux machines (such as Ubuntu 22.04, Debian 12, or RHEL 8/9) with `GLIBC_2.39 not found`.

Two clean solutions exist for `jj-harness`:

1. **Static `musl` builds (`x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`)** *(Recommended for `jj-harness`)*:
   - Produces completely static, self-contained ELF binaries with zero runtime libc dependencies across Ubuntu, Debian, Fedora, Arch, Alpine, and Linuxbrew environments.
   - Works smoothly for `jj-harness` because `reqwest` uses `rustls-tls` instead of dynamically linked OpenSSL.
   - Note: Verify `musl` DNS resolution and terminal I/O (`iocraft` / `crossterm`) in CI tests, and consider `mimalloc` only if profiling later shows `musl`'s default allocator bottlenecking heavy workloads.
2. **Pinned older `glibc` via `cargo-zigbuild` (`x86_64-unknown-linux-gnu.2.17`, `aarch64-unknown-linux-gnu.2.17`)**:
   - Uses `zig cc` as a cross-linker on `ubuntu-24.04` to target glibc 2.17 (compatible with virtually all active Linux distributions) while keeping standard glibc DNS resolution and allocator behavior.
   - Easy fallback if a future M7 extension (for example, an FFI crate or Linux sandbox library) introduces a C dependency that resists static `musl` linking.

#### 3. Release Profile Optimizations

Adding a tuned release profile in the workspace root `Cargo.toml` reduces archive size and improves startup performance without sacrificing backtrace clarity too severely:

```toml
[profile.release]
opt-level = 3
lto = "thin"
codegen-units = 1
strip = "symbols"
panic = "abort"
```

Note: If `cargo-dist` is adopted, it inherits from `[profile.release]` into `[profile.dist]` with `lto = "thin"`.

### Formula Patterns

#### Pattern A: Prebuilt Multi-Platform Formula (Custom Tap)

```ruby
class JjHarness < Formula
  desc "Minimal, modular Rust AI agent harness"
  homepage "https://github.com/DrCesar/jj-harness"
  version "0.1.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/DrCesar/jj-harness/releases/download/v0.1.0/jj-harness-v0.1.0-aarch64-apple-darwin.tar.gz"
      sha256 "REPLACE_WITH_DARWIN_ARM64_SHA256"
    end

    on_intel do
      url "https://github.com/DrCesar/jj-harness/releases/download/v0.1.0/jj-harness-v0.1.0-x86_64-apple-darwin.tar.gz"
      sha256 "REPLACE_WITH_DARWIN_X86_64_SHA256"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/DrCesar/jj-harness/releases/download/v0.1.0/jj-harness-v0.1.0-aarch64-unknown-linux-musl.tar.gz"
      sha256 "REPLACE_WITH_LINUX_ARM64_SHA256"
    end

    on_intel do
      url "https://github.com/DrCesar/jj-harness/releases/download/v0.1.0/jj-harness-v0.1.0-x86_64-unknown-linux-musl.tar.gz"
      sha256 "REPLACE_WITH_LINUX_X86_64_SHA256"
    end
  end

  def install
    bin.install "jj-harness"
    # Optional once clap_complete is wired into harness-cli:
    # generate_completions_from_executable(bin/"jj-harness", "completions", shells: [:bash, :zsh, :fish])
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/jj-harness --version")
    output = shell_output(
      "JJ_HARNESS_SESSIONS_DIR=#{testpath}/sessions " \
      "JJ_HARNESS_LOG_FILE=#{testpath}/test.log " \
      "#{bin}/jj-harness --list-sessions",
    )
    assert_match "No saved sessions.", output
  end
end
```

#### Pattern B: Source-Build Formula (Future `homebrew-core` Submission)

```ruby
class JjHarness < Formula
  desc "Minimal, modular Rust AI agent harness"
  homepage "https://github.com/DrCesar/jj-harness"
  url "https://github.com/DrCesar/jj-harness/archive/refs/tags/v0.1.0.tar.gz"
  sha256 "REPLACE_WITH_SOURCE_TARBALL_SHA256"
  license "MIT"

  depends_on "rust" => :build

  def install
    system "cargo", "install", *std_cargo_args(path: "crates/harness-cli")
    # generate_completions_from_executable(bin/"jj-harness", "completions", shells: [:bash, :zsh, :fish])
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/jj-harness --version")
    output = shell_output(
      "JJ_HARNESS_SESSIONS_DIR=#{testpath}/sessions " \
      "JJ_HARNESS_LOG_FILE=#{testpath}/test.log " \
      "#{bin}/jj-harness --list-sessions",
    )
    assert_match "No saved sessions.", output
  end
end
```

---

## 4. Release Automation Tooling Comparison

Release automation for a Rust CLI breaks into two distinct responsibilities: **versioning and tagging** (bumping `Cargo.toml`, updating `CHANGELOG.md`, pushing a tag) and **binary packaging and tap publishing** (compiling platform archives, hashing them, creating the GitHub Release, and updating `Formula/jj-harness.rb`).

### Overview Matrix

| Tool / Pattern | Primary Responsibility | Homebrew Formula Handling | Strengths | Trade-Offs / Watch-Outs |
| :--- | :--- | :--- | :--- | :--- |
| **`cargo-dist` (`dist`)** | Binary builds, archives, checksums, GitHub Releases, installers, and tap publishing | Generates and commits `Formula/jj-harness.rb` to `josuejacobs/homebrew-tap` via `HOMEBREW_TAP_TOKEN` | Batteries-included (`dist init`), active ecosystem adoption (`uv`, etc., v0.31 to v0.34 releases), free shell/PowerShell installers and GitHub Attestations alongside Homebrew | Large generated YAML, requires `formula = "jj-harness"` override since crate is `harness-cli`, less direct control over `test do` or `generate_completions_from_executable`, macOS notarization still needs custom workflow hooks |
| **`release-plz`** | Automated Release PRs, `Cargo.toml` / `Cargo.lock` version bumps, `CHANGELOG.md` (via `git-cliff`), optional `crates.io` publish, and git tagging | None directly (triggers downstream release workflow by pushing `vX.Y.Z` tag) | Eliminates manual version bumping and changelog drafting, handles Cargo workspaces cleanly, pairs cleanly with either `cargo-dist` or custom Actions | Requires `RELEASE_PLZ_TOKEN` PAT (or GitHub App) because tags pushed by default `GITHUB_TOKEN` do not trigger downstream workflows. Must set `git_release_enable = false` when pairing with a binary release workflow |
| **Custom GitHub Actions + Formula Template** | Full ownership of build matrix, tarballs, `SHA256SUMS.txt`, GitHub Release, and tap PR/commit | Renders `Formula/jj-harness.rb` from a template with all 4 platform URLs and SHA-256 hashes, then pushes or opens a PR in `josuejacobs/homebrew-tap` | Transparent ~100-line workflow, guaranteed `brew style` and `brew audit --strict` compliance, easy to wire `generate_completions_from_executable`, `cargo-zigbuild`, and macOS `codesign`/`notarytool` | You maintain the workflow YAML and archive naming convention yourself, no automatic shell/PowerShell/MSI installers unless added later |
| **Community Bump Actions (`dawidd6/action-homebrew-bump-formula`, etc.)** | Single-URL formula version and SHA-256 bumping | Runs `brew bump-formula-pr` or edits `url`/`sha256` in a tap repo | Minimal setup for single-tarball **source-build** formulae (or bumping `homebrew-core` PRs) | Poor fit for multi-platform prebuilt formulae containing 4 distinct `url`/`sha256` blocks inside `on_macos`/`on_linux`/`on_arm`/`on_intel` |

### Deep Dive: `cargo-dist` Configuration for `jj-harness`

If `cargo-dist` is chosen, configuration lives in `dist-workspace.toml` at the workspace root. Key settings required for `jj-harness`:

```toml
[workspace]
members = ["cargo:."]

[dist]
cargo-dist-version = "0.34.0"
ci = "github"
installers = ["homebrew", "shell"]
tap = "josuejacobs/homebrew-tap"
formula = "jj-harness"
publish-jobs = ["homebrew"]
targets = [
  "aarch64-apple-darwin",
  "x86_64-apple-darwin",
  "aarch64-unknown-linux-musl",
  "x86_64-unknown-linux-musl",
]
unix-archive = ".tar.gz"
github-attestations = true
```

Operational notes for `cargo-dist`:
- Because `crates/harness-cli/Cargo.toml` sets `name = "harness-cli"` while the binary is `jj-harness`, setting `formula = "jj-harness"` prevents `cargo-dist` from publishing `Formula/harness-cli.rb`.
- Library workspace crates (`harness-protocol`, `harness-core`, `harness-tui`) have no `[[bin]]` targets, so `cargo-dist` only builds `harness-cli`, though setting `publish = false` on internal crates (unless publishing to `crates.io`) avoids confusion.
- Cross-repository publishing requires creating a fine-grained Personal Access Token (or GitHub App token) scoped **only** to `josuejacobs/homebrew-tap` with `Contents: Read and write` (plus `Pull requests: Read and write` if using PR mode), stored as `HOMEBREW_TAP_TOKEN` in `DrCesar/jj-harness` Actions secrets.
- Always inspect `.github/workflows/release.yml` after `dist generate` and test the generated formula locally with `brew style` and `brew audit --strict`.

### Deep Dive: Custom GitHub Actions + Template-Rendered Formula

For a single-binary workspace focused primarily on Homebrew, a dedicated `.github/workflows/release.yml` triggered on `v*.*.*` tags is compact and fully transparent:

1. **Build matrix job (`build`):**
   - `aarch64-apple-darwin` on `macos-15` (native)
   - `x86_64-apple-darwin` on `macos-15` (cross-compiled via `rustup target add x86_64-apple-darwin`)
   - `x86_64-unknown-linux-musl` on `ubuntu-24.04` (via `musl-tools` or `cargo-zigbuild`)
   - `aarch64-unknown-linux-musl` on `ubuntu-24.04-arm` (or cross-compiled on `ubuntu-24.04` via `cargo-zigbuild`)
   - Each job builds with `cargo build --release --locked -p harness-cli --target <target>`, verifies macOS signatures with `codesign --verify --verbose` on Darwin targets, packages `jj-harness`, `README.md`, and `LICENSE` into `jj-harness-<tag>-<target>.tar.gz`, computes its SHA-256 digest, and uploads the artifact.
2. **Release job (`release`):**
   - Downloads all target tarballs, generates a combined `SHA256SUMS.txt`, creates the GitHub Release via `gh release create` (or `softprops/action-gh-release`), and optionally attaches build provenance via `actions/attest-build-provenance`.
3. **Homebrew tap update job (`update-homebrew`):**
   - Checks out `josuejacobs/homebrew-tap` using `HOMEBREW_TAP_TOKEN`.
   - Renders `Formula/jj-harness.rb` from a versioned template using the release tag and the four verified SHA-256 digests.
   - Runs `brew style` / `brew audit` (or pushes to a release branch and opens a PR in `josuejacobs/homebrew-tap` where tap CI runs `brew test` and `brew audit` before merge).

### Pairing `release-plz` with Either Pipeline

`release-plz` is completely complementary to both `cargo-dist` and custom GitHub Actions:

```toml
# release-plz.toml
[workspace]
changelog_update = true
git_tag_enable = true
git_release_enable = false
publish = false # flip to true later if publishing crates to crates.io
```

Flow when enabled:
1. Merging commits into `main` causes `release-plz` to open or update a Release PR with bumped workspace versions and changelog entries.
2. Merging the Release PR causes `release-plz` to push the `vX.Y.Z` tag using `RELEASE_PLZ_TOKEN` (critical because GitHub Actions suppresses downstream tag triggers created by the default `GITHUB_TOKEN`).
3. The pushed tag triggers `.github/workflows/release.yml` (custom or `cargo-dist`), which compiles binaries, publishes the GitHub Release, and updates `josuejacobs/homebrew-tap`.

---

## 5. macOS Code Signing, Gatekeeper & Notarization

macOS enforces two distinct security layers that affect CLI binaries differently depending on CPU architecture and installation channel.

### Layer 1: Apple Silicon Mandatory Code Signing

On Apple Silicon (`arm64`), the macOS kernel refuses to execute any native ARM64 Mach-O binary that lacks a code signature, immediately terminating the process with `Killed: 9` (exit code 137).

- **Ad-hoc signing (`codesign -s -`):** Embeds a local cryptographic CDHash without a paid Apple certificate. Apple's linker (`ld64`) automatically applies an ad-hoc signature whenever a binary is compiled natively on a macOS runner (`macos-14` / `macos-15`).
- **Cross-compilation gotcha:** Compiling macOS binaries on Linux via `osxcross` can omit or break the Apple Silicon signature unless explicitly signed afterward (for example with `apple-codesign` / `rcodesign`). Building macOS targets on GitHub's native Apple Silicon runners avoids this class of failures entirely, and running `codesign --verify --verbose target/<triple>/release/jj-harness` in CI confirms validity before packaging.

### Layer 2: Gatekeeper, `com.apple.quarantine`, and Apple Notarization

Gatekeeper checks whether an executable carries a valid **Developer ID Application** signature and an **Apple Notarization** approval when the file has the `com.apple.quarantine` extended attribute.

| Distribution Channel | Quarantine Attached? | Ad-Hoc Signature Behavior | Developer ID + Notarization Required? |
| :--- | :--- | :--- | :--- |
| **Homebrew Formula (`brew install josuejacobs/tap/jj-harness`)** | No (Homebrew fetches via `curl` and extracts into `/opt/homebrew/Cellar`) | Runs cleanly on both Apple Silicon and Intel Macs | Not strictly required for standard Homebrew Formula users. Recommended for enterprise/MDM environments. |
| **Homebrew Cask (`brew install --cask ...`)** | Yes (Homebrew Casks explicitly attach `com.apple.quarantine`) | Blocked by Gatekeeper and deprecated/rejected by Homebrew policy | Yes (mandatory). Not applicable here since `jj-harness` is a Formula, not a Cask. |
| **Direct Browser Download of `.tar.gz`** | Yes (browsers stamp `com.apple.quarantine` on downloaded archives) | Triggers macOS Gatekeeper warning / block until user overrides or strips xattr | Yes, for a frictionless browser-download UX. |
| **Enterprise / MDM Macs (Jamf, Santa, strict policies)** | Policy-dependent | Often blocked by corporate allowlisting policies | Yes. |

### CI Signing & Notarization Mechanics (When Needed)

Adding full Developer ID signing and notarization requires an active **Apple Developer Program** account ($99/year) and adds three steps on the macOS CI runner before creating the final `.tar.gz`:

1. **Import certificate into an ephemeral CI keychain:** Decode a base64-encoded Developer ID Application `.p12` certificate from GitHub Actions secrets into a temporary keychain.
2. **Sign with Hardened Runtime and secure timestamp:**
   ```bash
   codesign --force --options runtime --timestamp \
     --sign "$APPLE_SIGNING_IDENTITY" \
     target/aarch64-apple-darwin/release/jj-harness
   ```
3. **Notarize via `xcrun notarytool`:**
   - Apple's notarization service accepts `.zip`, `.dmg`, or `.pkg` containers (not raw `.tar.gz` archives). Zip the signed binary temporarily, submit it with an App Store Connect API key (`APPLE_API_KEY`, `APPLE_API_ISSUER`, `APPLE_API_KEY_ID`), and wait for approval:
     ```bash
     ditto -c -k --keepParent target/aarch64-apple-darwin/release/jj-harness jj-harness-notarize.zip
     xcrun notarytool submit jj-harness-notarize.zip \
       --key "$APPLE_API_KEY_PATH" \
       --key-id "$APPLE_API_KEY_ID" \
       --issuer "$APPLE_API_ISSUER" \
       --wait
     ```
   - **Stapling limitation:** `xcrun stapler staple` only works on bundles (`.app`), disk images (`.dmg`), and installer packages (`.pkg`), not standalone Mach-O CLI binaries. Once `notarytool` returns `Accepted`, Apple records the binary's CDHash online so Gatekeeper approves the signed binary even when redistributed inside a `.tar.gz`.

**Pragmatic strategy for `jj-harness`:** Ship `v0.1.0` through `josuejacobs/homebrew-tap` using native Apple Silicon GitHub Actions builds (valid ad-hoc signatures checked via `codesign --verify` in CI). Keep signing and notarization as an optional secret-gated step in `.github/workflows/release.yml` so Developer ID credentials can be dropped in later without redesigning the pipeline.

---

## 6. Recommended Distribution Strategy for `jj-harness`

### Release Channels (Prod & Beta Dual Formulae)

`jj-harness` uses SemVer git tags (`v*.*.*`) on `main` to route releases cleanly across GitHub Releases and two separate Homebrew formulae in `josuejacobs/homebrew-tap`:

| Channel | Tag Pattern | GitHub Release | Homebrew Formula Updated | User Install Command |
| :--- | :--- | :--- | :--- | :--- |
| **Prod** | `vX.Y.Z` (e.g. `v0.1.0`) | Latest stable release | `Formula/jj-harness.rb` | `brew install josuejacobs/tap/jj-harness` |
| **Beta** | `vX.Y.Z-beta.N` (e.g. `v0.1.0-beta.1`) | Pre-release (`--prerelease`) | `Formula/jj-harness-beta.rb` | `brew install josuejacobs/tap/jj-harness-beta` |
| **Alpha (optional)** | `vX.Y.Z-alpha.N` | Pre-release (`--prerelease`) | None (GitHub Release assets only) | Direct tarball download from GitHub Releases |

Key design details for the dual-formula layout:
- **Side-by-side binary installation:** `Formula/jj-harness.rb` installs `bin.install "jj-harness"`, while `Formula/jj-harness-beta.rb` installs `bin.install "jj-harness" => "jj-harness-beta"`. Users and maintainers can run prod (`jj-harness`) and beta (`jj-harness-beta`) side by side without conflicts or uninstalling prod.
- **Channel isolation on upgrades:** `brew upgrade jj-harness` tracks stable releases only, while `brew upgrade jj-harness-beta` tracks beta releases only.
- **Safe validation flow:** Cutting `v0.1.0-beta.1` exercises the entire CI build, checksum, GitHub Release, and tap-update pipeline before cutting the stable `v0.1.0` tag.

### Phased Rollout

1. **Phase 1 (M5 MVP, `v0.1.0-beta.1` then `v0.1.0`): Custom Tap + Prebuilt Binaries**
   - Create `josuejacobs/homebrew-tap` with `Formula/jj-harness.rb` (prod) and `Formula/jj-harness-beta.rb` (beta) targeting macOS (`aarch64-apple-darwin`, `x86_64-apple-darwin`) and Linux (`x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`).
   - **Automation choice:**
     - **Recommended default: Lightweight custom GitHub Actions release workflow + template-rendered Homebrew formulae.** For a single-binary Homebrew-first project with prod and beta channels, this keeps the CI pipeline small, routes `vX.Y.Z` vs. `vX.Y.Z-beta.N` tags explicitly, guarantees `brew style` and `brew audit --strict` compliance, supports custom `test do` assertions and `generate_completions_from_executable`, and lets macOS `codesign`/`notarytool` or `cargo-zigbuild` drop in cleanly later.
     - **Alternative if multi-installer reach is wanted immediately: `cargo-dist` (`dist-workspace.toml`).** Choose this if you also want curl/shell and PowerShell installers on day one and accept its opinionated Ruby formula template (with `formula = "jj-harness"`).
   - Attach `SHA256SUMS.txt` and GitHub Build Provenance Attestations (`actions/attest-build-provenance`) to every GitHub Release.
2. **Phase 2 (Steady Cadence): Release PR Automation + Optional macOS Notarization**
   - Add `release-plz` (`git_release_enable = false`, `git_tag_enable = true`, `RELEASE_PLZ_TOKEN`) once releases happen frequently enough to benefit from automated changelog and version bump PRs.
   - Add secret-gated Apple Developer ID `codesign` + `xcrun notarytool` steps when direct tarball downloads or enterprise Mac users become a priority.
3. **Phase 3 (Community Adoption): `homebrew-core` Graduation**
   - Once `DrCesar/jj-harness` reaches Homebrew's notability bar (75+ stars for a community PR, 225+ stars for a maintainer PR), submit a source-build formula using `depends_on "rust" => :build` and `system "cargo", "install", *std_cargo_args(path: "crates/harness-cli")`.

### Local & CI Verification Checklist

Before declaring any Homebrew release done, verify every check on macOS:

1. **Formula syntax & lint:** `brew style Formula/jj-harness.rb Formula/jj-harness-beta.rb`
2. **Strict formula audit:** `brew audit --strict --online Formula/jj-harness.rb` (and `Formula/jj-harness-beta.rb`)
3. **Clean install from tap:** `brew install josuejacobs/tap/jj-harness-beta` (on beta) and `brew install josuejacobs/tap/jj-harness` (on prod)
4. **Formula smoke tests:** `brew test jj-harness-beta` and `brew test jj-harness`
5. **Interactive & headless runtime checks:** Run `--version`, `--help`, and `--list-sessions` from both Homebrew-linked binaries, plus verify `codesign --verify --verbose $(which jj-harness)` on Apple Silicon.
6. **Upgrade path:** Cut a follow-up beta or patch tag and verify `brew upgrade` replaces the binary cleanly without breaking the other channel.
