# Changelog

Solar uses stable Semantic Versioning tags without a prefix, such as `0.1.0`.
Numbered Git tags are immutable. Downloads retain one stable release and one rolling beta; verified replacements retire older artifacts.

## [Unreleased]

- Use one ordered model ladder for every Orbit. Settings → Models lists connected models with drag-to-reorder, enable/disable, context windows, and daily health. Unhealthy models fall back automatically, compact when the next window is smaller, and show a chat status row when Solar switches models.
- Restore headless Orbit container builds after the redesign. Native status and navigation bar colors stay on desktop, Android, and iOS.

## [2.1.0]

- Quiet redesign and 16 themes with light, dark, and system modes.
- Group chats removed and converted into private Orbit memories.
- Orbit-to-Orbit status rows.
- Collapsed tool output, with approvals always expanded.
- Orbits in the sidebar.
- Rig 0.48.0 upgrade from PR #15.
- Update the Rig model runtime from 0.47.2 to 0.48.0. Idle Rig 0.47 run checkpoints continue, and an interrupted 0.47 run keeps its history without replaying tool actions.
- Restore secrets vault access after a Sprite-era upgrade. Existing `vault/vault.sqlite` entries sealed with `spriteIds` are re-sealed on startup, leftover Sprite grant names still decrypt, and one unreadable vault row no longer blocks Orbit tools, routines, reviews, or secret management.
- Load remote Orbit history after a desktop host is updated in place from a Sprite-era profile. Goal focus and interrupted jobs keep working, leftover Sprite field names are accepted, and a host that now reports version 2.0 or the Orbit dialect is no longer treated as a pre-rename peer.
- Remove the separate risky-command review. Shell commands now use the Orbit’s normal approval mode, shell-access mode, and sandbox. Trusted mode no longer forces an extra confirmation, and a vault value that happens to match part of a command no longer blocks the request. Older clients and hosts can still exchange leftover `risky_command` approvals and the `reviewedCommand` field.
- Keep renamed Solar phones and desktops able to open Orbits, load history, and send messages on an unmodified pre-rename Sprite host. Relay payloads accept Sprite names, Orbit names, or both. Unstructured history details keep both names. Typed requests to a pre-rename host still use only the old Sprite names, because that host rejects unknown Orbit fields. Pairing and envelope signatures are unchanged.
- Stop remote history loading from retrying forever when a host reply cannot be read. The chat shows the error and a retry control.
- Refuse to approve an MCP agent or enroll a container Orbit only when a device on that Relay has shown Sprite dialect or a version below 2.0. Remember that evidence if the old host later goes offline, and clear it after the host reports an update. If a device version is unknown or the device is unreachable, warn and let the user continue.
- Keep renamed Solar phones and desktops able to list and use Orbits on a pre-rename Sprite host. Orbit names stay canonical; the Sprite wire dialect is transitional compatibility and does not change pairing or envelope signatures.
- Restore Sprite-era Relay sharing grants when opening an upgraded profile so previously shared companions stay on the shared Orbit list.
- Keep the next numbered stable release on the Solar 2.0.0 desktop download layout so installed 2.0.0 builds can update in place. That bridge release still builds and signs the Android ARM64 APK and publishes it on a separate `android-VERSION` prerelease linked from the stable notes. Later stable releases attach the APK directly. The same signing key is used so phones can switch channels in place. Stable publication fails closed if the Android build is missing. The iOS Simulator archive remains a beta download.

## [2.0.0]

- Require Solar Relay MCP to be paired before OAuth sign-in, give every OAuth client its own confirmation-code approval, expire unused dynamic client registrations, prune finished sign-in sessions, acknowledge ignored mailbox messages, and allow native-app redirect URI schemes.
- Add standard MCP OAuth 2.1 to Solar Relay MCP, with PKCE, Dynamic Client Registration, and a Solar confirmation-code approval on desktop and phone before any client receives a token.
- Require a Bearer token on Solar Relay MCP `/mcp` and `/mcp/pairing`, refuse to start without that token except in explicit loopback development, and publish the sidecar image with matching Helm host, pull-secret, and auth settings.
- Keep MCP agent and stand-in commands compiling on Android and iOS by using one command signature on desktop and mobile.
- Pair a Solar Relay MCP sidecar as a limited agent. Choose which Orbits it can use, keep end-to-end encryption on the sidecar, and revoke the agent without disconnecting desktop or phone devices.
- Turn on per-Orbit stand-in approvals with a 15-minute default timeout, an away switch, and a kill switch. Stand-in decisions are logged with the agent name and reason. Secrets, pairing, and permission changes stay blocked.
- **Breaking:** Renamed agent companions from Sprites to Orbits throughout the interface, CLI, Relay protocol, container images, configuration, and storage. Update Relay clients, headless workers, Compose/Helm values, and `SOLAR_SPRITE_*` environment variables to the matching Orbit names. Existing Sprite-era profiles are migrated on startup.
- Connect a SuperGrok subscription in desktop setup or Connections. This experimental option supports browser sign-in, model discovery, streamed replies, and Orbit tools.
- Use Solar on Android and iOS to chat with Relay Orbits, browse threads, and send photos or files.
- Select the magic wand in the Skills editor to have AI rewrite the instructions. Review the revision before applying and saving it.
- Fix vault startup when macOS supplies a storage path through a system directory alias.
- Use the Skills library to share reusable Markdown instructions across the Solar System, selected Orbits, or selected projects.
- Copy a pairing link from an approved Relay device. Updated Relays let approved desktop and mobile devices review and approve new pairings.
- Give the Relay connection more room and separate Relay, model providers, and MCP tools on Connections.
- Open an Orbit’s live Git additions and deletions from its chat header, or browse changes by Orbit and project in the Projects Diffs tab.
- Orbits can register local project folders and check out remote Git repositories in their workspaces. Projects keeps explicit access blocks and shows staged, unstaged, and new file changes for review.
- Workspace → Secrets stores encrypted text and files with per-Orbit access. Shell commands can use named references without exposing their values or command output in chat.
- Recalculate the context budget when switching an existing chat to LiteLLM. Compact long model context in smaller Rig requests while retaining the chat transcript and current message.
- Send size-limited image copies to Claude and LiteLLM, including images already in the conversation. Keep original attachments available in chat.
- Use Sync and Force Resync under Settings → Solar Relay to check progress and send or receive the shared Orbit list.
- Open local and remote conversations at the latest message. Remote chats use the same layout as local chats, with a Remote badge.
- Receive Orbit notifications on paired desktops and open the host’s conversation from the alert.
- Show only the current, recoverable run’s Resume button in remote chats, and refresh open chats when updates arrive during an earlier request.
- Use Orbits from any desktop paired with the same Relay. Remote Orbits appear in Direct messages and Your Orbits, with access to chat, thread history, attachments, run controls, and tool approvals.
- Pair Solar with a Relay from Connections using its URL. The mobile pairing screen can scan an owner-approved QR link.
- Run Solar Relay and headless Orbits in Docker. Pair clients to exchange encrypted chat, thread history, tool approvals, and attachments. Deploy with Compose or Helm.
- Publish **Solar Beta** on pushes to `main` or by manual request. Superseded beta builds are cancelled. Release notes list changes since the previous numbered Solar tag.
- Choose **Queue** or **Steer** for messages sent to a busy Orbit. Queue starts a new run when the Orbit is free. Steer lets you redirect the active run in the same thread, including with attachments. Sending a follow-up and stopping work now have separate controls.
- Choose **Unlimited** in Settings to let Orbit runs continue past the default 32 model turns, or 16 in delegated work. Existing workspaces keep their limits until you opt in.
- Enable RyServe diagnostics for Finder and Dock launches with an optional logging key in `~/.solar/config.toml`.
- Keep keyboard focus in the Create Orbit field during background refreshes so Enter cannot accidentally activate the dialog’s close button.
- Orbits can reuse checklist items returned by Solar when updating tasks. A missing task now shows how to recover its ID in the current thread, and delegated task cards distinguish failed work from completed work.
- Open an Orbit’s threads from its chat, or open a routine’s run history to revisit the conversation for a specific execution. Orbits can look up their own earlier conversations.
- Long chats render the visible messages and a small scroll buffer. Streaming no longer reloads the whole workspace for every message update.

## [1.0.9]

More reliable updates and access to the CLI tools you already use.

### Changed

- Sprites use your normal account home, shell profiles, installed CLI tools, and existing sign-ins. Separate working folders remain the default for generated files, scratch output, and browser downloads.
- Local file and process tools can use paths available to your account. Projects and shared folders provide context and workspace shortcuts, while tool approval and screen-sharing preferences still apply.
- Sprite settings now explain account access and open a terminal in the Sprite’s working folder; separate CLI logins are no longer required.

### Fixed

- Return shell results promptly when a startup helper keeps an output pipe open after the command exits.
- Check for updates without preparing the native installer first. Installer setup now happens when installing, with actionable errors and safe diagnostics.
- Keep ordinary Quit requests and background helper polling from interrupting app replacement; resume normal operation after failures that happen before shutdown.
- Verify signed macOS app replacement and relaunch in a disposable bundle before packaging releases.

### Updating

- If your installed version reports that it cannot prepare its updater, quit Solar and install the DMG manually once. Your Sprites, conversations, settings, and files in `~/.solar` are retained.
- Sprites now use your normal account access. Their separate working folders keep generated files organized; they are not filesystem sandboxes. Tool approvals and screen-sharing preferences still apply.

## [1.0.8]

### Fixed

- Fix "Solar could not prepare its updater" by passing the verified update manifest's endpoint to Tauri before restoring the update. Release and beta version checks, signature verification, and package validation remain enforced.
- Record a safe error category when updater preparation fails, without logging request details or credentials.
- Run a real updater construction, manifest restoration, and signature-verification regression test before signing Mac releases.

### Updating

- If an earlier build shows this updater error, install this release manually once. The affected updater cannot install its own repair. Existing Solar data is retained.

## [1.0.7]

Share images and documents directly in your conversations with Sprites.

### Added

- Attach images, PDFs, and text/code files in main and Sprite popup chats, with drag-and-drop, clipboard images, removable draft attachments, and image previews.
- Pass image content to vision-capable models and extract document text locally. Attachments remain in private Solar storage and are retained with their conversation.

### Fixed

- Identify Solar and its version in remote logging requests, avoiding rejection of unidentified clients by the logging endpoint.
- Allow the macOS runtime's required system reads so isolated shell commands can start instead of aborting with empty output.
- Restore captured stdout and stderr after shell startup, including on macOS, when a startup file redirects output. Keep the account's default shell, the Sprite's startup configuration, and workspace isolation.
- Resolve installed command paths correctly when PATH contains symlinked directories on macOS.
- Stop background shell processes when a run is cancelled or times out.
- Preserve shell command output between terminal title, hyperlink, and shell-integration control sequences instead of showing an empty output pane.
- Report terminated shell processes as failures, with signal and output-size diagnostics that never log the command or its contents.
- Fix Fish command execution and check real scoped shell output on macOS before packaging a release.
- Remove a filename collision that prevented the Mac and Windows attachment builds from compiling.
- Keep Sprite popup chats open while the native file picker is in use, and preserve drafts when an attachment or send fails.

### Compatibility

- Attach up to eight PNG, JPEG, GIF, WebP, PDF, or UTF-8 text/code files per message, up to 10 MiB each and 20 MiB combined. Extracted document text is limited to 256 KiB per message. PDFs need a readable text layer; image analysis needs a vision-capable model.
- macOS requires Apple Silicon and macOS 14.2 or later. Windows and Linux packages remain previews. Windows installers are unsigned; workspace file tools and Sprite shell, browser, and local MCP processes remain unavailable on Windows. Linux requires Bubblewrap. Native screen/computer controls and notification audio remain macOS-only.

## [1.0.6]

- Not published: native macOS shell checks exposed output-capture problems and stopped the build. The fixes and attachment feature are included in 1.0.7; the original tag is retained unchanged.

## [1.0.5]

- Not published: the build was stopped to include the confirmed shell startup output-capture fix in 1.0.7. The original tag is retained unchanged.

## [1.0.4]

- Not published: the build was stopped to include the shell-output fixes in 1.0.7. The original tag is retained unchanged.

## [1.0.3]

- Not published: a case-insensitive filename collision prevented the Mac and Windows builds from compiling. The attachment feature ships in 1.0.7 instead; the original tag is retained unchanged.

## [1.0.2]

MCP setup is now easier for both guided setup and advanced configuration. Existing servers and saved credentials are retained when upgrading.

### Added

- Guided MCP setup with popular service presets, reviewed imports from Claude Desktop, Claude Code, Codex, Cursor, and selected JSON/TOML files, plus a syntax-aware JSON editor alongside the existing settings form.
- Private credential prompts for imported environment-variable references. Imports preserve original files, skip existing server names, and wait for an explicit connection before running a server.

### Fixed

- Preserve arguments, enabled state, and credential settings when switching between the MCP form and JSON editor; reject duplicate JSON fields instead of silently replacing them.
- Support Cursor credential references and retain Solar's workspace placeholders when importing local servers.

### Compatibility

- macOS requires Apple Silicon and macOS 14.2 or later. Windows and Linux packages remain previews; local MCP processes remain unavailable on Windows until process isolation is supported.

## [1.0.1]

**Upgrading from 1.0.0:** Download and install this version once to enable in-app updates. Your Sprites, conversations, and settings are preserved.

### Added

- Check for updates and install-and-restart controls in Settings and About Solar, with a popup when a new update is available. Tagged builds only offer greater versions; beta builds only offer a different source commit.
- Signed updater metadata and packages on GitHub Releases, with download progress, channel checks, and protection against a release changing during download. Installation waits for active Sprite work to finish and preserves local data.

## [1.0.0]

Solar's first major release brings together personalized Sprites, individual and group chats, shared projects, memories, routines, and animated desktop companions. Start with the [user guide](https://github.com/rkw6086/solar/wiki) for installation, setup, and everyday examples.

### Added

- Native Windows x64 and Linux x64 build pipelines, with an unsigned Windows installer, Debian package, and AppImage alongside the signed Mac DMG in stable and beta releases.
- Combined platform checksums and source metadata verification before release publication; each channel retains only its latest complete download set.

### Fixed

- Start desktop Sprite orbits on their first expansion by using native window focus instead of a newly loaded webview's button focus to pause motion.
- Restore a styled Mac installer with Retina artwork, a drag-to-Applications arrow, and fixed icon positions; verify the saved Finder layout before publishing a DMG.

### Compatibility

- The Mac installer supports Apple Silicon on macOS 14.2 or later and is signed, notarized, and stapled. Intel Mac installers are not included.
- Windows and Linux packages remain previews. Windows installers are unsigned; workspace file tools and Sprite shell, browser, and local MCP processes are unavailable on Windows until process isolation is supported. Linux requires Bubblewrap. Native screen/computer controls and notification audio remain macOS-only.
- Existing settings and Sprite data in `~/.solar` are retained when upgrading. About Solar now shows version `1.0.0`.

## [0.1.7]

### Added

- A [Solar user guide](https://github.com/rkw6086/solar/wiki) covering installation, setup, everyday examples, and troubleshooting.
- Scrollable chat sidebar with direct messages, group chats, and a New group action, replacing the Conversations tab.
- Four-corner desktop docking: the collapsed sun sits flush against the usable screen edge, moves inward on expansion, and returns to its saved corner when gathered.
- Manual clean macOS build checks with pinned Rust tooling and visible native compiler diagnostics.
- More Sprite eyes, expressions, planet surfaces, and rings, with distinct regenerated appearances.
- A larger visiting rocket, a passing comet, and a friendly flying saucer around the idle sun, with quiet, occasional animations and reduced-motion support.
- Read-only-by-default shared folder links for selected or all current and future Sprites, plus opt-in setup discovery of home configuration and global agent folders.
- Metadata-only home search, with explicit user approval for every request to add live links to a Sprite workspace.

### Fixed

- Split launcher and widget bundles so production frontend builds stay below the chunk warning limit; replace deprecated CI artifact downloads.
- Show a hand pointer over clickable desktop companions even while Solar is unfocused.
- Workspace-anchored file access and process filesystem allowlists restrict unshared host data; permission changes cancel work and invalidate cached sessions.
- Expanded desktop Sprites remain visible until the sun is clicked; idle time and clicks elsewhere no longer gather them. Clicking away from a chat still returns it to its planet.
- Keep expanded Sprites orbiting while the pointer is over the sun; only Sprite selection and open chats pause their motion.
- Remove text labels beneath desktop companions and the separate arrow launcher button; right-clicking the sun still opens Solar.
- Read widget hover in native window coordinates across mixed-density Mac displays, keep companion windows from taking keyboard focus, and toggle expansion against native state on the first click.

## [0.1.6]

### Fixed

- Recheck GitHub's temporary artifact deletion before declaring cleanup complete, allowing its API to catch up after a successful delete while still failing if artifacts remain.

## [0.1.5]

### Fixed

- Use Apple's supported argument order when verifying the architecture of the app and native helper in GitHub macOS builds.

### Changed

- Move builds, checks, signing, and release publication to GitHub Actions for the public `rkw6086/solar` repository.
- Remote diagnostics require a runtime `RYSERVE_LOGGING_KEY`; distributed source and new binaries contain no embedded logging credential.
- Keep one stable release and one rolling beta with verified replacement and cleanup of superseded downloads. Nightly beta checks run at 3:00 a.m. America/Chicago; About Solar identifies beta builds by source commit.
- Give every Sprite a separate orbital path in the launcher and desktop formation, with synchronized motion that keeps neighbors apart.
- Smooth desktop expansion, contraction, and orbiting; hovering or focusing a Sprite pauses the formation and gently enlarges its avatar. Remove the gold hover decorations.
- Regenerate a Sprite’s avatar from its settings or profile without changing its identity, instructions, model, or saved work.

## [0.1.3]

### Changed

- Renamed agent companions from Orbits to Sprites throughout the interface, onboarding, notifications, and agent instructions. Existing profiles, storage paths, and integrations stay compatible.

## [0.1.2]

**Upgrading:** Reconnect existing providers and re-enter saved MCP secrets once. Credentials now use owner-only, unencrypted files under `~/.solar/credentials`. Existing browser sessions may also need a fresh sign-in.

### Added

- Slowly moving Solar flares, independent of the star and face, with reduced-motion support.
- Editable random Orbit names and personalities, distinctive faces, and a gender-free setup form.
- Solar System, multi-Orbit, and multi-project memories with editable sharing.
- Orbit-created routines with titles, Markdown details, and a visual cron schedule editor.
- Animated resonant desktop orbits, larger teams, idle sun antics, draggable transforming chats, and 30-second idle collapse.
- Explicitly approved home-file imports with private copies and static profile dependency discovery.
- Guided CLI sign-in setup in Orbit settings, with a terminal using that Orbit's private configuration.

### Changed

- Provider, subscription, and MCP credentials use private files under `~/.solar/credentials` instead of macOS Keychain. Existing connections need a fresh sign-in.
- Solar browser and CLI defaults avoid Keychain prompts, with private browser profiles and file-based command-line credentials.
- Removed the standalone Activity screen; tool details and approvals stay in conversations.

### Fixed

- Chat opens at the latest message and follows streamed text and tool output until the user scrolls up.
- Shell commands use the account's default shell and the Orbit's own startup files while preserving separate credentials and project access rules.
- Remote shell diagnostics report command exit codes and failures instead of treating every completed process as successful.

## [0.1.1]

### Added

- Five Orbit tools for listing, creating, updating, deleting, and running routines, with readable activity cards and existing approval controls.

### Fixed

- Revalidate routine project access before scheduling and keep stale routines from blocking other work.
- Preserve scheduling state during edits and prevent deleted routines from being restored by a scheduler update.

## [0.1.0]

### Added

- Initial Solar desktop release for Apple Silicon Macs.
- User-created Orbits with individual and group conversations, configurable personalities, and model selection.
- Local project tools, shell execution, MCP integrations, and live tool activity.
- Desktop companions, attention notifications, and guided setup.
- Signed and notarized DMG distribution.
