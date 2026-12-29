# Solar releases on GitHub Actions

Source, checks, and builds are available on [GitHub](https://github.com/rkw6086/solar). Current installers are on [GitHub Releases](https://github.com/rkw6086/solar/releases).

The signed Mac release target is Apple Silicon macOS 14.2+. Native builds use GitHub's `macos-15` hosted runner. The same pipeline also builds unsigned Windows x64 installers and Linux x64 packages; see [Windows and Linux builds](desktop-builds.md) for their current limitations. Intel Mac and universal installers are not currently published.

## Stable and beta channels

- A new bare Semantic Version tag, such as `0.1.4`, builds its exact source as a stable release.
- A push to `main` builds the rolling **Solar Beta**. New pushes cancel superseded beta package builds. If the pushed commit already has a complete published beta, Solar skips the rebuild. There is no timed build.
- Manually running **Build Solar** on `main` always rebuilds the beta.
- Pull requests build an unsigned app without signing credentials or publication access.
- **Solar checks** validates frontend builds, tests, and release scripts on branch pushes and pull requests.

Stable and beta publication share one queue. A new push leaves an active publication alone so it can finish replacing the downloads. Each build pins its source commit before signing. A staged replacement is downloaded and verified before the previous release is removed. Exactly one owned stable release and one rolling `beta` release are retained; numbered source tags remain immutable. Missing or unrecognized release data fails closed rather than deleting it.

The signed DMG is `Solar_VERSION_aarch64.dmg` for stable releases and `Solar_beta_FULL_COMMIT_aarch64.dmg` for beta. Windows uses `x64-setup.exe`; Linux uses `amd64.deb` and `x86_64.AppImage`. Releases also include the signed-and-stapled Mac app in `Solar_IDENTITY_aarch64.app.tar.gz` for in-app updates, plus `Solar_Update_IDENTITY.json` and its `.sig` signature. After the Android bridge release, stable releases also include `Solar_VERSION_android-arm64.apk`. A combined `SHA256SUMS` covers the files on that release, including the Android APK when it is attached. The publisher checks platform build metadata, signatures, and every checksum before replacing the prior release. About Solar shows the packaged version; beta also shows its source commit. Both channels use the same app identifier and `~/.solar` data.

The first numbered stable published while the current stable still has the Solar 2.0.0 eight-file desktop layout is the Android bridge. It keeps that eight-file layout and the same release markers so installed 2.0.0 builds can update in place. The bridge still builds and signs `Solar_VERSION_android-arm64.apk`, then publishes it on a separate prerelease tagged `android-VERSION`. That prerelease is not GitHub's latest release, is ignored by the desktop updater and the numbered tagging script, and is left in place by stable retention. The bridge notes link to the APK and its `SHA256SUMS`. Later numbered stables attach the APK to the stable release itself. No version number is hardcoded; the publisher decides from the current stable inventory and the bridge marker.

Solar Beta includes the signed Android ARM64 APK and an Apple Silicon iOS Simulator archive. Published Android APKs use a persistent signing key so updates preserve app data and phones can move between stable and beta. If you have an older debug build, [check Relay access before reinstalling](mobile.md#switching-from-an-android-debug-build). The iOS archive runs in Simulator, stays on the beta channel, and physical devices require a signed build.

## In-app updates

Solar's updater stays on the installed channel: tagged releases notify only for a higher Semantic Version tag, and beta releases notify only when the published beta has a different source commit. A rebuild of the same beta commit does not create another update notification. Development builds do not replace themselves with public releases.

If your installed desktop beta reports an invalid release inventory after mobile assets are added, install the new desktop beta package manually once. Updated desktop betas accept both beta layouts and keep verifying the signed desktop update payloads.

Installed Solar 2.0.0 desktop builds can update to the Android bridge release because that release keeps the eight-file layout and markers 2.0.0 already accepts. The bridge updater accepts both that layout and later stable releases that also include the Android APK. The updater still requires an exact known inventory; unexpected extra files remain rejected.

The release publisher signs every updater payload and the complete update manifest with the dedicated Solar update key. The manifest binds its channel, version, source commit, publication date, exact payload URLs, sizes, and hashes. The app verifies this signature before reading the update information, then verifies the downloaded payload again before installing. Tauri signatures also bind the application version to prevent relabeling an older signed payload as a newer one.

Configure `SOLAR_UPDATE_SIGNING_KEY` and `SOLAR_UPDATE_SIGNING_PASSWORD` as GitHub Actions repository secrets. These are the Tauri updater's encoded private key and its password; the encoded public key is committed at `resources/solar-update.pub`. Keep an encrypted private backup. Do not rotate or discard this key without a migration plan for installed apps. The publisher installs its pinned signer and verifier before receiving the secrets; compile jobs never receive this key.

The four platform entries are `darwin-aarch64` (the signed app archive), `windows-x86_64` (NSIS), `linux-x86_64` (AppImage), and `linux-x86_64-deb` (Debian package). The app chooses the entry matching its installation format. Existing releases without updater metadata remain valid downloads during the transition, but new publication requires the full signed update set. Existing Solar 1.0.0 installations need one manual installation of an updater-enabled build before in-app updates become available.

## Publish a stable version

The beta description lists commits since the latest numbered tag in its source history. Stable release notes include the changelog entry and commits since the preceding numbered tag. Both descriptions link to the full comparison on GitHub.

From a checkout of the GitHub repository:

```sh
corepack pnpm run release:prepare patch
# Add the version's notes to CHANGELOG.md, then commit and push main to origin.
corepack pnpm run version:check
corepack pnpm run release:tag VERSION --push
```

Replace `VERSION` with the prepared version. Use `minor`, `major`, or an exact version instead of `patch` when appropriate. Do not recreate or move an existing numbered tag. Pushing the tag to GitHub triggers the signed build. A failed build can be rerun for the same unchanged tag.

## Signing and notarization

Use an Apple Developer Program **Developer ID Application** certificate with its matching private key. A Developer ID Installer certificate is not required for a DMG. The same team certificate can sign Solar and Galaxy; their bundle identifiers remain distinct.

Create a CSR in Keychain Access, obtain the certificate from Apple's developer portal, and export the certificate together with its private key as an encrypted `.p12`. Keep a private backup. An App Store Connect **team API key** authenticates notarization; an individual key is not suitable for this workflow. Save its Key ID, Issuer ID, and downloaded `.p8` private key.

Configure these as **GitHub Actions repository secrets** on `rkw6086/solar`:

| Secret | Value |
| --- | --- |
| `APPLE_CERTIFICATE` | Base64 of the encrypted `.p12`, including its private key |
| `APPLE_CERTIFICATE_PASSWORD` | The `.p12` export password |
| `APPLE_SIGNING_IDENTITY` | Full `Developer ID Application: … (TEAMID)` identity |
| `APPLE_TEAM_ID` | Apple Developer Team ID |
| `APPLE_API_KEY` | App Store Connect team Key ID |
| `APPLE_API_ISSUER` | App Store Connect Issuer ID |
| `APPLE_API_KEY_P8` | Base64 of the team API key's `.p8` |

No signing key belongs in source, issue text, logs, or build artifacts. Keep credentials in repository secrets and rotate them when necessary.

The unsigned build runs without Apple credentials. Packaging imports the certificate into an ephemeral keychain, signs nested code and the app, notarizes and staples the app, creates and signs the DMG, and notarizes and staples the DMG. It checks hardened runtime, team identity, signatures, notarization, and Gatekeeper before upload. Cleanup restores the keychain search list and removes the temporary keychain and credential files even on failure.

The DMG opens a 700 × 500 Finder window with Retina Solar artwork, the app on the left, and an Applications shortcut on the right. Its arrow and instructions explain how to install. Hash-pinned tools write the Finder layout directly without opening Finder or requiring automation permission. They are installed before signing and run without signing secrets in their environment. Before publication, a read-only mount verifies the copied app, background, icon positions, and window settings. See [installer artwork](../scripts/ci/dmg/README.md) for editable assets.

**Check Mac installer layout** exercises the real macOS image tools with a small unsigned fixture whenever the installer changes. The release workflow runs the same check before compiling Solar, then verifies the actual signed app inside the final image.

Unsigned compiler entries and public dependency downloads are cached separately from artifacts and signing material. Only trusted `main` pushes and manual builds save caches. Each transfer artifact expires after one day and is removed after successful publication. Final apps, signed packages, private configuration, and credentials are never part of the compiler cache.

## Verify a release

Wait for the entire **Build Solar** run to pass. Download the DMG and `SHA256SUMS` from the matching GitHub release and verify:

```sh
grep 'aarch64.dmg$' SHA256SUMS | shasum -a 256 -c
grep 'android-arm64.apk$' SHA256SUMS | shasum -a 256 -c
```

Mount the image on a Mac, install Solar, and check launch, screen sharing, Accessibility permissions, popup chats, and widget motion. Signing and notarization do not replace functional testing. Confirm the beta points to the intended source, the stable release is unchanged during a beta update, superseded downloads are gone, and only the two intended channels remain.
