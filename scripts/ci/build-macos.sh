#!/bin/bash
set -euo pipefail

fail() { echo "Solar macOS build: $*" >&2; exit 1; }
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || fail 'Use a native Apple Silicon macOS runner.'
[[ -n ${CARGO_TARGET_DIR:-} && -n ${SOLAR_RELEASE_DIR:-} ]] || fail 'Set job-specific CARGO_TARGET_DIR and SOLAR_RELEASE_DIR.'
[[ $(rustc --version) == 'rustc 1.99.1 '* ]] || fail 'Rust 1.99.1 is required.'
[[ $(node --version) == v24.17.0 ]] || fail 'Node 24.17.0 is required.'
xcode-select -p >/dev/null
xcrun --find swiftc >/dev/null
xcrun --find clang >/dev/null
xcrun --find notarytool >/dev/null
xcrun --find stapler >/dev/null

# Preflight pins the checkout and channel before any build runs.
version=$(node -p 'JSON.parse(require("fs").readFileSync("src-tauri/tauri.conf.json", "utf8")).version')
export SOLAR_BUILD_CHANNEL=${SOLAR_BUILD_CHANNEL:-release}
[[ ${SOLAR_RELEASE_VERSION:-} == "$version" ]] || fail 'Validated package version is missing or mismatched.'
[[ ${SOLAR_RELEASE_SHA:-} =~ ^([0-9a-f]{40}|[0-9a-f]{64})$ ]] || fail 'Validated source commit is missing.'
[[ $(git rev-parse HEAD) == "$SOLAR_RELEASE_SHA" ]] || fail 'Checkout does not match the validated source commit.'
if [[ $SOLAR_BUILD_CHANNEL == ci ]]; then
  [[ ${SOLAR_GITHUB_CI:-} == 1 && ${GITHUB_SERVER_URL:-} == https://github.com && ${GITHUB_REPOSITORY:-} == rkw6086/solar && ${GITHUB_EVENT_NAME:-} == pull_request ]] || fail 'Unsigned validation requires a GitHub pull request.'
elif [[ $SOLAR_BUILD_CHANNEL == beta ]]; then
  [[ ${GITHUB_ACTIONS:-} == true && ${GITHUB_SERVER_URL:-} == https://github.com && ${GITHUB_REPOSITORY:-} == rkw6086/solar ]] || fail 'Beta builds require the Solar GitHub workflow.'
  [[ ( ${GITHUB_EVENT_NAME:-} == push || ${GITHUB_EVENT_NAME:-} == workflow_dispatch ) && ${GITHUB_REF:-} == refs/heads/main ]] || fail 'Beta builds require a main push or a manual run on main.'
  [[ ${GITHUB_SHA:-} == "$SOLAR_RELEASE_SHA" && ${SOLAR_BETA_ID:-} == "$SOLAR_RELEASE_SHA" ]] || fail 'Beta identity and triggering commit must match the validated main commit.'
elif [[ $SOLAR_BUILD_CHANNEL == release ]]; then
  [[ ${GITHUB_EVENT_NAME:-} == push && ${GITHUB_REF:-} == "refs/tags/$version" ]] || fail "Release builds require a pushed $version tag."
else
  fail 'Build channel must be release or beta.'
fi
node scripts/release.mjs check "$version"
[[ -z $(git status --porcelain) ]] || fail 'Build requires a clean checkout.'
export SOLAR_SOURCE_COMMIT="$SOLAR_RELEASE_SHA"
export SOLAR_SOURCE_MODIFIED=false
export VITE_SOLAR_BUILD_CHANNEL="$SOLAR_BUILD_CHANNEL"
export VITE_SOLAR_SOURCE_COMMIT="$SOLAR_RELEASE_SHA"

install_args=(install --frozen-lockfile)
if [[ -n ${SOLAR_PNPM_STORE_DIR:-} ]]; then
  [[ $SOLAR_PNPM_STORE_DIR == "$RUNNER_TEMP/solar-ci-cache-v1/tools/pnpm-store" ]] || fail 'Unexpected package cache directory.'
  install_args+=(--store-dir "$SOLAR_PNPM_STORE_DIR")
fi
corepack pnpm "${install_args[@]}"
corepack pnpm run check
corepack pnpm run test:intro
corepack pnpm run test:system
corepack pnpm run test:models
corepack pnpm run test:profiles
corepack pnpm run test:tools
corepack pnpm run test:projects
corepack pnpm run test:release
corepack pnpm run test:beta
corepack pnpm run test:github
corepack pnpm run test:chat
cargo fmt --all -- --check
# Exercise real scoped shells on macOS, including startup files that redirect
# output, before building or signing the application.
cargo test -p solar-tools --locked shell::tests -- --test-threads=1
# Verify real account HOME/profile/tool access while generated files retain
# their per-Sprite workspace defaults.
cargo test -p solar-tools --lib --locked account_ -- --test-threads=1

# Do not put any signing/notarization secrets in this step's environment.
# The macOS-specific Tauri config bundles the Swift native helper automatically.
corepack pnpm tauri build --ci --target aarch64-apple-darwin --bundles app --no-sign -- --locked
app="$CARGO_TARGET_DIR/aarch64-apple-darwin/release/bundle/macos/Solar.app"
[[ -x "$app/Contents/MacOS/solar" ]] || fail 'Solar executable missing from app bundle.'
[[ -x "$app/Contents/MacOS/solar-native-helper" ]] || fail 'Native helper missing from app bundle.'
lipo "$app/Contents/MacOS/solar" -verify_arch arm64
lipo "$app/Contents/MacOS/solar-native-helper" -verify_arch arm64
# Build the real updater with a headless Tauri runtime and restore signed
# package metadata before signing. This catches runtime configuration failures
# which merely deserializing the plugin settings cannot detect.
cargo test -p solar --lib updates::tests --locked -- --test-threads=1
# Replace and relaunch a disposable signed fixture bundle through Tauri's real
# macOS updater. The fixture never opens the installed Solar app or user data.
cargo test -p solar --lib updater_install_tests --locked -- --test-threads=1
# Exercise the desktop browser picker, policy and proxy against a clean Mac.
cargo test -p solar --lib tunnel --locked -- --test-threads=1
cargo test -p solar --lib chrome_connects_to_the_proxy_with_a_disposable_work_profile --locked -- --ignored --test-threads=1
# Record identity in the unsigned bundle; packaging verifies it before signing.
python3 - "$app/Contents/Info.plist" "$SOLAR_BUILD_CHANNEL" "$SOLAR_RELEASE_SHA" <<'IDENTITY'
import pathlib, plistlib, sys
path = pathlib.Path(sys.argv[1])
with path.open('rb') as source:
    data = plistlib.load(source)
data.update(SolarBuildChannel=sys.argv[2], SolarSourceCommit=sys.argv[3])
with path.open('wb') as destination:
    plistlib.dump(data, destination)
IDENTITY
echo 'Unsigned app built and native helper verified; ready for signing.'
