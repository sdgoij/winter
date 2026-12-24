# Winter developer tasks.
#
# One place for the commands in CONTRIBUTING.md. `.github/workflows/ci.yml` runs the
# same recipes on every platform it supports; if the two disagree, CI is the
# truth.
#
#   just            list what is here
#   just gate       everything CI runs, before committing
#   just fast       the inner loop while a change is still in progress

# The recipes are POSIX and every platform runs `sh`, which Git for Windows
# provides. The minimum version makes an older just say so rather than
# mis-parse the file.
set minimum-version := "1.56.0"
set shell := ["sh", "-cu"]

# List the recipes.
default:
    @just --list

# Check formatting and whitespace. This is the whole gate for docs-only changes.
fmt:
    cargo fmt --all --check
    git --no-pager diff --check

# Rewrite formatting in place.
fmt-fix:
    cargo fmt --all

# Lints, with warnings treated as errors.
clippy:
    cargo clippy --workspace --all-targets --features share -- -D warnings
    cargo clippy -p term --all-targets --features rehydrate -- -D warnings
    cargo clippy -p winter --all-targets --features rehydrate -- -D warnings
    cargo clippy -p winter-share --all-targets --features transport -- -D warnings
    cargo clippy -p winter-winui --all-targets --features share -- -D warnings
    cargo clippy -p winter-gtk4 --all-targets --features share -- -D warnings
    cargo clippy -p winter-cocoa --all-targets --features share -- -D warnings
    cargo clippy -p server --all-targets --features conhost -- -D warnings

# Licences, advisories, yanked crates and sources (needs `cargo-deny`).
deny:
    cargo deny check

# The remoting keyframe's round-trip corpus, which is behind a feature so the
# default build does not carry it (ADR 094).
test-rehydrate:
    cargo test -p term --features rehydrate
    cargo test -p winter --features rehydrate

# The sharing transport: iroh and the loopback attach tests, behind a feature so
# the default workspace build is empty (ADR 094). The WinUI, GTK and macOS
# shells' integrations join it now that M4 has landed; each shell crate is empty
# on the platforms it does not serve.
test-share:
    cargo test -p winter-share --features transport
    cargo test -p winter-winui --features share
    cargo test -p winter-gtk4 --features share
    cargo test -p winter-cocoa --features share

# The workspace suite.
test:
    cargo test --workspace --features share
    cargo test -p server --features conhost

# Release-mode suite with the ignored cases, which read the host's fonts. Not
# part of `gate`; CI runs it as its own `Full tests` job.
test-long:
    cargo test --workspace --release --features share -- --include-ignored

# One crate: `just test-crate vt`.
test-crate crate:
    cargo test -p {{crate}}

# Doc tests. There are none yet; the recipe exists so a broken example fails.
# The addon is a cdylib, which cargo cannot run doc tests from, and says so on
# every run; it is excluded rather than warned about.
doc:
    cargo test --workspace --doc --exclude winter-node --features share

# Every gate, in the order CI runs them.
gate: fmt clippy deny test test-rehydrate test-share check-share notices-check doc

# The inner loop. Not the gate.
fast: fmt clippy test test-rehydrate test-share

# Run the Linux shell (ADR 075); on Windows name the WSL distro: `just linux <distro>`.
linux *args:
    sh scripts/linux.sh {{args}}

# Build the workspace without optimisation.
build:
    cargo build --workspace --features share

# Build the release binary's feature set without optimisation, so a tag cannot
# be the first build of `app --features share` (ADR 094).
check-share:
    cargo check -p app --features share

# Regenerate the third-party notice file from the release dependency graph.
notices:
    cargo run -q -p xtask -- notices

# Fail when the committed notice file does not match the lockfile.
notices-check:
    cargo run -q -p xtask -- notices --check

# Assemble a runnable Windows release folder: binary, licence, notices, readme.
dist:
    cargo build --release -p app --features share
    rm -rf dist
    mkdir -p dist
    cp target/release/winter.exe dist/winter.exe
    cp LICENSE.md dist/LICENSE.md
    cp THIRD_PARTY_NOTICES.md dist/THIRD_PARTY_NOTICES.md
    cp README.md dist/README.md

# Build and package this platform's release archive into `dist/`. On Linux the
# archive is an app tree with a desktop entry and an installer (ADR 077).
package:
    sh scripts/package.sh

# Build the macOS app bundle into `dist/Winter.app`, for a Finder or Dock launch.
app:
    sh scripts/package.sh --app

# Enable the pre-commit hook for this clone and silence the Windows CRLF warning.
hooks:
    git config core.hooksPath .githooks
    git config core.safecrlf false

# Rewrite tracked files as LF after an editor saved them as CRLF (needs a clean tree).
lf:
    git diff --quiet
    git ls-files -z | xargs -0 touch
    git checkout -- .

# Remove build artefacts.
clean:
    cargo clean
