# Solar

Your personal team of Orbits, at home on your desktop.

[Download Solar](https://github.com/rkw6086/solar/releases) · [User guide and wiki](https://github.com/rkw6086/solar/wiki) · [Public source](https://github.com/rkw6086/solar)

Solar is a local Rust and Tauri application with a React/TypeScript interface. Each Orbit has a role, personality, model connection, private memory, workspace, and approval preferences. A pixel-art sun gathers your Orbits and brings them onto the desktop.

Windows x64 and Linux x64 packages are built by GitHub Actions alongside the signed Apple Silicon Mac release. See [Windows and Linux builds](docs/desktop-builds.md) for downloads, local builds, and current platform limitations. Windows installers are currently unsigned; native screen/computer controls and notification audio remain macOS-only.

## Develop

The primary target is Apple Silicon running macOS 14.2 or later. Install Rust through rustup, Node.js 22.22.2+ or 24.15+ (LTS), and Xcode command-line tools. `rust-toolchain.toml` selects Rust 1.99.1 and rustfmt, matching CI.

Use [Corepack](https://github.com/nodejs/corepack) to download and cache the exact pnpm version declared in `package.json`. If Corepack is missing or outdated, install it once with `npm install -g corepack@0.36.0` (Node.js 25+ no longer bundles Corepack).

```sh
corepack pnpm install --frozen-lockfile
corepack pnpm tauri dev
```

`packageManager` pins pnpm with an integrity hash; `pnpm-lock.yaml` pins dependencies. Corepack selects the same pnpm release on every machine. The `corepack pnpm` commands work without installing pnpm globally or enabling command shims. If you prefer plain `pnpm` commands, run `corepack enable` once.

Linux development requires Tauri’s native system dependencies. Desktop Orbit tools use the normal account environment and file permissions; Chromium still applies its own browser sandbox.

The native preparation hook builds the Swift screen/accessibility helper and stages it as a Tauri sidecar. The helper is bundled with the application for distribution.

## First launch

Solar opens a borderless, screen-sized window on black as white ripples gather into a new star. The welcome tour then introduces your Orbits and walks through model connections, the first Orbit, a project folder, and desktop preferences. The whole tour uses that window without entering macOS fullscreen or creating a fullscreen Space, then restores the launcher's previous size, position, and window controls. Each setup step saves real settings and can be skipped or resumed; existing profiles and files are preserved when replaying the tour.

The welcome uses a restrained retro-console style: white vector geometry, amber/cyan accents, small monospaced labels, and faint stationary screen texture. Design references include the [Tektronix 4010 terminal](https://www.computerhistory.org/brochures/doc-4372956d27050/) and [vintage Roland synthesizers](https://www.roland.com/us/products/ju-06/); the artwork and synthesized sound effects are original.

There is no background music. Each ripple reaching the center makes a quiet glass-like drop, followed by a brief airy major chord as the sun forms. The sun then winks and plays a randomly varied Orbit-style chime. Controls have a short, dry click. These effects are synthesized locally and timed from the animation's own timeline; they stop when you hide, skip, or leave the introduction. The design follows Apple's guidance for [subtle, varied interaction sounds that match visual transitions](https://developer.apple.com/videos/play/wwdc2023/10271/). Reduced motion shows a still sun with one short formation cue and skips the animated wink and ripple sounds.

The welcome's **Sound Effects On / Off** button controls effects throughout Solar, including Orbit chimes. Find **Replay welcome tour**, **Sound effects**, and its volume in **Settings → Welcome experience**. Orbit chimes also retain their own category switch and volume. Replay keeps your existing setup. **Settings → Start over → Reset Solar** instead shows one confirmation modal, then stops active work, clears Solar’s saved credentials and all app-managed data, and restarts from the opening animation. Files in external project folders and the account’s normal CLI configuration are preserved.

For the browser-only UI preview, run the following and open the URL Vite prints.

```sh
corepack pnpm run dev
```

The browser preview uses isolated local data and starts with no Orbits, just like the desktop app. Model calls and operating-system tools execute in the desktop application.

## First session

1. Open **Connections** and configure LiteLLM, an OpenAI-compatible endpoint, or subscription sign-in.
2. Create your first Orbit with a name, personality, and tasks (type your own, or shuffle name/personality suggestions). Every Orbit uses the shared model ladder in Settings → Models. Solar does not create Orbits automatically.
3. Choose when it should ask for approval. Every Orbit can request all available tools. Choose a project folder in **Projects**; Solar uses the Git repository root when the folder is inside a repository, and names the project after its root folder. Assign access in the Orbit's settings. Assigned projects are available even in individual chats with no selected project.
4. Open an individual conversation or create a named team with an objective and a lead Orbit. The lead can delegate to the team’s members.
5. Use **Bring Orbits to desktop**, or click the sun. Planets expand onto resonant paths around it; drag the sun to move the whole group, and click a planet to open its mini-chat. Each Orbit has stable facial features.

Press **Create Orbit** and the selected model automatically builds its role and private system instructions from your details. Changing its name, role, personality, or tasks regenerates those instructions; changing only the model, permissions, or project access keeps them intact and does not call a model. The generated prompt stays hidden; there is no prompt review or approval step. While instructions are being prepared, a progress overlay keeps the form open until the save succeeds or an error lets you retry. A model connection is required only when generating instructions. Your original tasks are kept separately from the generated instructions. Model search matches both IDs and provider names, supports multiple search terms, and accepts `*` and `?` wildcards.

Direct chats have an Orbit settings button, including desktop popup chats. You can also right-click a desktop planet to open its settings. Edit its name, role, personality, tasks, project access, and approval preferences. Model priority lives in Settings → Models. **Reset Orbit** clears its private conversations, memories, and activity while keeping its profile, workspace files, and team conversations. **Delete Orbit** removes it from its teams. Both actions ask once for confirmation. Earlier saved profiles remain until you remove them; startup and the welcome tour never add default Orbits.

The left sidebar keeps **Direct messages** above **Teams**. Select an Orbit to open its direct chat or choose a team below the divider. Use **New team** to bring Orbits together. Team settings let you edit the name, objective, and members. The sidebar scrolls while Connections and Settings remain available at the bottom.

Use **Attach files**, drop files into a chat, or paste an image to share it with an Orbit. Review the thumbnails or file cards before sending, and remove anything you do not want to include. This works in the main app and desktop popup chats. Solar accepts PNG, JPEG, GIF, WebP, PDFs, and UTF-8 text/code files, up to eight attachments per message, 10 MB per file, and 20 MB combined. Image understanding requires a vision-capable model. PDFs need a readable text layer; scanned documents can be attached as images instead. Unsupported files produce an error rather than being silently skipped. Attachments are private to the conversation and are sent to its configured model provider when used in a model request.

Tool cards show what an Orbit is doing without raw protocol data. Shell cards show the command, working folder, live output, and exit status; output follows the latest line until you scroll up. Web cards summarize the search or source, and MCP cards identify the service and command. Cards can be collapsed while work continues. File changes observed during shell commands, file writes, and MCP calls appear as readable diffs for accessible Git projects. These previews compare against the files immediately before the call, preserve existing edits, and do not change Git's index. Ignored files, symlinks, large/binary files, and very large changes may be omitted or shortened; simultaneous edits by another program may also appear.

The launcher closes into the menu bar. Sun and planet widgets appear while the launcher is hidden; opening the launcher hides them and closes popup chats. **Bring Orbits to desktop** hides the launcher and expands the planets. Each expansion starts from the same positions for the same Orbit roster, then slowly orbits using the same resonance as the launcher. Multiple rings accommodate larger teams such as 18 Orbits; the group stays together at display edges. Hovering over an Orbit pauses the formation; hovering over the sun keeps it moving. Desktop companions have no text labels or extra launcher button; right-click the sun to open Solar. Clicking away from a chat closes it back into its Orbit and leaves the planets visible. Expanded Orbits stay visible through idle time and clicks elsewhere; click the sun to gather them. Drag the sun to choose the nearest display corner. Its collapsed window sits flush against that corner of the usable screen; expansion moves it inward to fit the orbital paths, and gathering brings it back to the saved corner. Open chats pause motion. The collapsed sun occasionally rolls, yawns, smiles, or welcomes a larger pixel rocket, a comet, or a friendly flying saucer. These silent visits stay out of the way and respect reduced motion. Quit from the menu-bar menu to stop Solar and its owned tool processes.

The launcher's **Solar system** home shows your star and the Orbits you create moving on paths with resonant periods. Select a planet to open its chat. With no Orbits, the star invites you to create your first teammate. Returning from a conversation also shows the system above your conversation history. Motion pauses when you interact with the planets or hide the page, and respects reduced-motion preferences. Existing Orbit profiles are preserved.

When an Orbit needs permission, encounters a problem, or finishes a request, an alert peeks down from the top edge of the display. On a Mac, the panel covers the menu bar and keeps the controls below the camera housing. Each Orbit has one alert, with permission requests taking priority. Open it to go to the Orbit’s main chat, then check **Threads** for unread dots. Opening or dismissing an alert never approves a tool.

When that conversation is already visible in the launcher or a popup chat, Solar skips its alert and chime. Approval controls remain in the chat, and unrelated conversations can still notify you.

While the Orbits are collapsed, each Orbit plays its own stable, synthesized five-note signature. Every chime lasts **800 milliseconds**, including its release tail. **Settings → Attention sound** controls sound and volume, and the Orbit picker previews each character's alert. Reduced motion also applies to the peek animation. Sound playback uses macOS; browser/Linux previews show the animation without native audio playback.

This build presents a Solar-owned overlay, including on Golden Gate. Apple's native [ActivityKit](https://developer.apple.com/documentation/activitykit) integration on macOS 27.3+ requires a separate WidgetKit extension; Solar does not currently ship that extension or control the system Dynamic Island.

## Software updates

Open **Settings → Software updates** or **About Solar** to check manually. Installed builds also check after setup and every six hours. A new update opens a popup when the launcher is visible; choose **Install & restart** or **Later**. Solar keeps your Orbits, conversations, and settings, and asks you to finish active tasks before installing.

The update panel shows the installed channel, version, and build commit. Checking for updates validates the signed release information; native installer setup is deferred until you choose to install. Solar pauses background work and holds ordinary Quit requests while replacing the app, then relaunches the updated copy.

Updates stay on the installed channel. Tagged releases offer only a higher version; beta builds offer an update only when the published beta commit changes. Solar verifies signed release information and the download before installation. Source builds use Git instead. Existing installations without these controls need one manual installation of an updater-enabled build.

## Connections

- **OpenAI-compatible and LiteLLM** connections accept a base URL, optional API key, and discovered or manually entered model IDs. Existing local model servers can use the same interface.
- **ChatGPT subscription** uses native Rust/Rig streaming with Solar-owned OAuth and credential refresh, adapted from Galaxy.
- **xAI SuperGrok subscription** (experimental) uses [device sign-in](docs/user-guide.md#connect-supergrok) and Rig’s xAI Responses client for streaming and tools. Solar identifies itself to xAI and manages its own session. Model access depends on your account.
- **Claude subscription** uses Galaxy's native Rig Messages compatibility path. It is experimental and unsupported by Anthropic for third-party subscription use. The application requires explicit enablement and displays the possible account/access restriction warning.

Provider API keys, OAuth tokens, and MCP secrets stay in private files under `~/.solar/credentials` on every platform. Unix folders are owner-only (0700) and files are owner-read/write (0600), with atomic replacement and symlink checks. These files are not encrypted by an operating-system vault. They are excluded from TOML configuration, profile exports, SQLite records, and diagnostic error text. Solar does not read or migrate earlier Keychain entries; reconnect existing providers and re-enter MCP secrets once after updating. No model connection is automatically replaced with a paid alternative. macOS's Security framework remains a transitive TLS dependency for server-certificate validation, not credential lookup. Release signing still uses its temporary build-runner keychain; the installed app does not use it.

OpenAI-compatible requests serialize text-only system instructions as plain strings. This preserves their system role while allowing [LiteLLM's ChatGPT bridge](https://github.com/BerriAI/litellm/blob/v1.94.0/litellm/completion_extras/litellm_responses_transformation/transformation.py) to extract them as instructions; tools, images, and conversation roles are unchanged.

## Remote diagnostics

When configured, the desktop app sends operational diagnostics to `https://logging.ryserve.net/api/logs`, using Galaxy's `x-api-key` protocol and the `solar` service name. This includes startup/shutdown, frontend errors, task/model/tool outcomes, approval decisions, durations, usage counts, and correlation IDs. Each event identifies the build and process session. Chat messages, prompts, tool arguments/results, and provider credentials are excluded; errors are bounded and credential-like values are redacted.

Remote logging is off by default. To enable it for launches from Finder, the Dock, or a terminal, quit Solar, open `~/.solar/config.toml`, and add the following top-level section. If the section already exists, edit its `key` entry. Replace the placeholder with your RyServe logging key, then relaunch Solar.

```toml
[logging]
key = "your-logging-key"
```

This stores the key in plaintext in the master configuration. Keep the file and its backups private. No key is bundled with Solar. To disable this setting, remove the `key` entry and restart.

You can also set `RYSERVE_LOGGING_KEY` in Solar’s process environment. When present, it overrides the file. A blank or invalid environment value disables logging for that launch. An export in a terminal applies to Solar when you start it from that terminal.

```sh
export RYSERVE_LOGGING_KEY='your-logging-key'
corepack pnpm tauri dev
# Or disable remote logging for this launch:
RYSERVE_LOGGING_KEY='' corepack pnpm tauri dev
```

Delivery runs on a separate worker with a bounded in-memory queue, short timeouts, and limited retries. An unavailable logging service does not block the UI or tasks, and undelivered events are not written to disk. Transport tests use a local mock server, without sending development test data to RyServe.

Rust panics use a separate priority delivery attempt capped at 700 milliseconds. The panic hook waits at most 900 milliseconds before continuing normal panic reporting, without depending on the crashing thread having a Tokio runtime. Delivery remains best effort if the service is unreachable or the logging worker itself fails.

## Tools and permissions

Solar advertises its built-in tools alongside those discovered from connected MCP servers. Built-in tools cover file listing, reading, writing and search, HTTP retrieval, a dedicated Chromium browser, shell commands, screen capture, macOS application inspection/control, projects, Orbit collaboration, conversation history, memory, and routines. For interactive pages, desktop Orbits open a [visible Chrome or Chromium window](docs/user-guide.md#orbit-browsing) on the Orbit’s computer. Each Orbit has its own profile. The window closes after five idle minutes. Install Chrome or Chromium on the host. Solar can fetch static pages without opening Chrome.

Solar's dedicated automation browser also avoids macOS Safe Storage prompts using Chromium's documented automation switch. Its profile remains private to the Orbit, and password/passkey saving is disabled. On macOS, cookie storage uses Chromium’s mock keychain and has no vault protection. On Linux the tab runs in a private context with in-memory cookies to avoid hidden keyring prompts. You may need to sign in again after closing a session. Your normal browser profile is not changed. HTTPS still validates certificates against the platform's trusted roots.

Every Orbit receives the built-in and connected MCP tool definitions. **Ask** prompts for every tool. **Balanced** allows routine file tools and asks before shell, browser, and connected tools. **Trusted** allows tools automatically. Browser handoffs and persistent workspace shortcuts still need explicit approval. Project assignments select task and memory context; screen capture still requires explicit sharing.

An Orbit’s assigned projects are included in its task context and listed by `project_list`. Their workspace links are conveniences for project work; they do not restrict account access. File tools and shell commands can use explicit paths available to your account. Relative paths and newly generated files default to the Orbit’s working folder.

Shell commands and local MCP services use your real account home, normal shell startup files, installed tools, and existing CLI sign-ins. Each Orbit still has a separate working folder under `~/.solar`; new files and scratch output belong there by default. An explicitly selected project is used for project work. Local tools have your account’s ordinary filesystem permissions, and Solar still applies your tool-approval and screen-sharing preferences. No separate Orbit CLI login or copy of your shell configuration is required. Open **Terminal** in a direct chat to start in the Orbit’s working folder or your home folder. On macOS and Linux, [Orbit settings → Shell access](docs/user-guide.md#choose-shell-access) controls sandboxing independently for interactive terminals and Orbit commands. Both default to **Auto**.

**Shared folders** in Projects add optional workspace shortcuts for selected Orbits or all current/future Orbits. Originals remain in place and are never overwritten when a shortcut is created. A reference-only preference asks the Orbit to request permission before changing those originals; it is not an operating-system sandbox. Your normal tools and logins already work without creating shortcuts. The welcome tour can suggest familiar folders, and you can manage links later in Projects.

`search_user_home` finds names and relative paths without reading file contents or traversing symlink directories. `pull_from_user_home` requests selected results as live workspace links. Every request waits for an explicit link-list approval, even in Trusted mode. Profiles can include bounded, literal `source` dependencies; no profile code is executed and contents are not exposed by discovery. Links default to a reference-only preference, preserve the originals, and are revalidated before approval is applied. Existing private files cause a safe alternate workspace location instead of replacement. Dynamic includes require a separate explicit request.

Each Orbit’s main chat carries its name and stays first in **Threads**. Orbits can look up earlier conversations using `thread_list` and `thread_read` and rename secondary threads using `thread_rename`.

Each goal has its own task list. The banner under the chat header shows the current goal and progress. Select the banner or **Tasks** to [review goals, see today’s work, or revisit completed goals](docs/user-guide.md#track-work-by-goal). Direct chats for the same Orbit and project share goals. Teams and routine runs keep separate lists.

Orbits use `task_checklist` to track a goal and `task_delegate` to work on a step in a linked thread. Choosing **Make current** changes the thread’s focus. To authorize work on a saved plan, tell the Orbit to carry it out. Tasks keep their priorities and completion history across days.

Orbits manage their own routines through `routine_list`, `routine_create`, `routine_update`, `routine_delete`, and `routine_run`. Each run opens a separate thread. Open **Run history** on the routine to revisit a run, or use **Threads** in an Orbit chat to find its direct, group, and routine conversations. Only Orbits create routines. Ask an Orbit to schedule a task, react to project folder changes, or follow up after a successful user task. The Routines screen shows a short title, expandable Markdown instructions, and controls to pause, run, remove, or adjust the schedule. A visual cron editor translates choices into a five-field schedule in the computer's local time. Updates can pause or resume a routine; “run now” queues one run even while paused. Routines run while Solar is open and the computer is awake, using the Orbit's current project context and approval preference. Routine runs do not trigger completion routines again. Delegated tasks can inspect their own accessible routines but cannot change or launch them, because a future routine would otherwise escape the delegation's access limits.

Local file operations use the account’s normal file access. Relative paths resolve from each Orbit’s working folder, and new files should be created there by default. Explicit project paths are supported. CLI and local MCP processes use the account’s normal home, startup environment, and tool credentials; tool-approval preferences still apply.

Local tools can follow normal account-accessible paths and symlinks. Screen and computer control still require explicit screen sharing, and remote HTTP MCP services enforce their own server-side access rules.

Screen sharing begins only through a user action and macOS's content picker. Application/window sharing supports observation. Computer control requires whole-display sharing and Accessibility authorization, and is bounded to that display. Sharing stops at task completion or through Solar or the system stop control.

MCP supports local stdio and remote Streamable HTTP. Add the server in Connections, enable it, and connect it; its tools become available to every Orbit. Local processes load the normal account environment and then apply the server’s configured environment overrides. Use `"args": ["{workspace}"]` (or `${SOLAR_WORKSPACE}`) when a server should use the requesting Orbit’s working folder. The placeholder is literal and does not evaluate shell expressions. Global discovery uses a Solar-owned working directory to keep generated files out of the user’s home. HTTP services retain their own remote access rules. Server-initiated sampling and elicitation return explicit unsupported-capability errors.

**Connections → Add MCP server** offers popular setup cards for [GitHub](https://github.com/github/github-mcp-server), [Playwright browser automation](https://github.com/microsoft/playwright-mcp), and [Context7 documentation](https://github.com/upstash/context7). The **Form** tab keeps the individual settings fields, while **JSON** accepts a single server definition or the familiar `mcpServers` wrapper, with syntax highlighting, validation, and formatting. Saving a configuration never starts a server; choose **Connect** when ready.

The **Import** tab detects supported global configuration files from Claude Desktop, Claude Code, Codex, Cursor, and VS Code, or lets you select a JSON/TOML file. Review and select servers before copying them into Solar. Original files and existing Solar servers stay unchanged. Literal credentials go to Solar’s private credential storage; when a configuration references an environment variable, Solar asks you to enter its value without reading your shell’s secrets. Other apps’ OAuth sessions and custom working directories are not imported. Local servers use your account environment and the requesting Orbit’s working folder.

## Local data and task recovery

Solar stores its managed files in `~/.solar`:

```text
~/.solar/
  config.toml                 # Master settings, connections, MCP, projects, routines
  solar.sqlite                # Shared conversations, project memory, task indexes
  credentials/                # Private provider, subscription, and MCP secrets
  attachments/<conversation>/ # Uploaded files and extracted document text
  skills/                     # Shared skill files
  mcp/<server-id>/             # Each local MCP server's home, cache, data and temp files
  projects/                   # Managed shared-project data
  cache/                      # Application cache
  logs/                       # Application logs
  orbits/<orbit-name>/
    config.toml               # Role, personality, model, permissions, project grants
    orbit.sqlite              # Private chat, memory, model history and run journals
    workspace/                # Agent-created working files
    skills/                   # Orbit-specific skill files
    memory/                   # Additional local memory files
    browser/                  # Dedicated Chrome profile for this Orbit
    cache/                    # Tool caches (config/data/state/tmp are created as needed)
```

Orbits were previously called Orbits. Existing storage paths, TOML keys, exported profile fields, and internal tool names retain `orbit` for compatibility; no files need to move.

The master TOML contains `[settings]`, optional `[logging]`, and `[[providers]]`, `[[projects]]`, `[[mcp]]`, `[[routines]]`, and `[[orbits]]` entries. Each master Orbit entry maps its stable `id` to a directory; the corresponding `config.toml` contains `version = 1` and an `[orbit]` table. Configuration files are authoritative on startup, and settings changes made in Solar update them atomically. Close Solar before editing them directly, then restart to load changes. Invalid configuration is reported rather than overwritten.

Solar upgrades the master configuration to version 2 on first launch. A routine identifies its owner with `orbitId`, and a shared folder lists its recipients in `orbitIds`. Existing workspaces, memories, and threads keep their IDs.

Orbit folder names come from their names, normalized to safe lowercase names; collisions receive a suffix. Changing an Orbit's display name keeps its directory stable so files, database handles, and browser sessions stay together. Shared conversations and shared memories remain in the master database; private conversations, memories, and provider transcripts live in each Orbit's database. Memories can be Solar System-wide (every Orbit can read and update them), shared with several selected Orbits, or attached to several selected projects. Project memories require project access; delegated work retains the parent's access limits. Changing a memory's sharing moves its stored copy without duplication. Directories use owner-only permissions on Unix. Connection secrets remain in the private credentials folder described above.

Tauri cache/log paths also point beneath `~/.solar`. Launcher and widget webviews use nonpersistent browser storage; their actual state is saved by Rust. Local shells and MCP services use the host account’s home. External project and shared-folder files remain in place and are reached by live links. Skill folders provide file storage; this change does not add automatic skill loading.

Solar deletes inactive routine-run threads after 72 hours by default. Change **Settings → Routine thread history** to a custom number of hours or **Never delete**. Cleanup runs on startup and periodically while Solar is open. An active run, pending approval or unfinished checklist item keeps its thread.

Scheduled, folder-change, and task-completion routines run while Solar is running and the computer is awake. Missed scheduled occurrences coalesce into one due run. Folder polling checks nested paths, skips symlinks, and supports up to 50,000 entries per watched project.

Solar defaults to 32 model turns per main run and 16 per delegated run. For longer jobs, choose **Settings → Work and connections → Model turns per run → Unlimited**. This workspace setting applies when a run starts, including routine runs and delegated work. If a run already stopped at its limit, send a follow-up in the same thread. Long runs can accrue provider usage and consume more local memory and disk space.

Under **Messages sent while working**, choose **Queue** to start follow-up jobs in order or **Steer** to interrupt the current tool and redirect the Orbit in the same thread. Changes already made remain in place. Queue is the default. The corresponding key in the master configuration is `busyMessageMode = "queue"` or `"steer"` under `[settings]`.

Each shell command gets up to one hour of execution time. An Orbit can request a shorter deadline with `timeoutSeconds`. Approval waits and earlier commands leave the next command its full budget. **Stop**, tool approvals, per-request deadlines, retry limits, and provider quotas still apply when turns are unlimited. A computer-sharing session has one owner. Cancelled or interrupted tools receive explicit transcript results. Application restart marks interrupted tasks for review and preserves their history without replaying external actions.

Orbit exports use versioned JSON. Imports receive a fresh identity, require new provider/project assignments, and start in Ask mode.

## Validate

```sh
corepack pnpm run build
corepack pnpm run test:intro
cargo fmt --all -- --check
cargo test --workspace --no-default-features
cargo check -p solar
```

On Linux with Homebrew first in PATH, system GTK/WebKit discovery may need `PKG_CONFIG=/usr/bin/pkg-config`. The Rust application tests use loopback fixtures and dummy credentials.

For a clean Apple Silicon compile, run **Clean macOS build** from GitHub Actions. It uses a fresh target directory, fails on compiler or bundler diagnostics, and does not sign, upload, or publish a release. Native helper warnings are included in ordinary build output.

Native acceptance needs an actual Mac. Verify screen-picker cancellation/revocation, Accessibility controls, keyboard focus, transparent hit regions, expand/collapse animation, attention chimes and camera-housing placement, Spaces/fullscreen behavior, and mixed-scale displays before distributing a build. The Swift helper cannot be exercised on Linux.

The main window uses the normal system title bar and keeps its close-to-menu-bar behavior. Widget popup chats are borderless, open near their planet with a planet-to-window transition, and can be moved by dragging the header. Clicking elsewhere folds the window back to its planet; conversations and ongoing work remain saved. Chat follows new text, live tool output, and layout changes until you deliberately scroll up, and reopening a chat starts at the latest message. Native screen selection and profile saving keep their popup open until they finish. The opening animation and setup screens retain their borderless presentation.

## Package for macOS

Official releases use stable Semantic Versioning tags such as **`0.1.0`**, without a `v` prefix. The tag is the app version shown in **About Solar**. All Rust crates and app manifests stay in sync through the release helper:

```sh
corepack pnpm run release:prepare patch
corepack pnpm run version:check
```

Add matching notes to `CHANGELOG.md`, commit and push `main`, then run `corepack pnpm run release:tag VERSION --push` with the prepared version. Use `minor`, `major`, or an exact version in place of `patch` when appropriate. The initial release is `0.1.0`; prerelease tags are not currently supported.

All builds and checks run on GitHub Actions. Pushing a numbered tag builds a stable release, including the signed Android ARM64 APK. Pushing to `main` builds **Solar Beta** and cancels superseded beta builds. The release notes list changes since the latest numbered tag. Run **Build Solar** manually on `main` to rebuild the desktop and mobile beta. Pull requests build without Apple credentials or Android signing secrets.

[GitHub Releases](https://github.com/rkw6086/solar/releases) retains **one current stable release and one rolling `beta` release**. Each contains a signed, notarized, stapled DMG and its checksum. After the Android bridge release, the stable release also includes the Android ARM64 APK. The bridge publishes that APK on a separate `android-VERSION` prerelease so installed 2.0.0 builds can still update. The beta includes the APK and the iOS Simulator ZIP. New downloads are verified before old release records and assets are deleted. Numbered Git tags remain permanent source references; only the `beta` channel moves.

Beta DMGs include the source commit in their filename, and About Solar shows the beta channel and commit. Stable and beta share the same app identifier and `~/.solar` data; install the stable DMG again to return to the stable build.

Source and downloads are available on [GitHub](https://github.com/rkw6086/solar). See [macOS release setup](docs/macos-release.md) for GitHub Actions builds, Developer ID signing, notarization, caches, and repository secrets.

## Architecture and license

The [desktop browser tunnel](docs/user-guide.md#browse-through-another-computers-network) opens your local browser using a shared Orbit’s network. On Android 10 or later, use [Browser VPN](docs/mobile.md#android-browser-vpn) in the Orbit’s details to route one browser app. Your sign-ins stay in that local profile. The host can stay locked while Solar runs and the network remains available.

Mac and Linux desktop Orbits offer an [interactive terminal](docs/user-guide.md#open-a-terminal) in direct chats. You can also enable it for paired phones and desktops separately for each Orbit and Relay.

Remote Orbits run in Docker or on a paired desktop and connect to Solar Relay for encrypted messaging. See the [Solar Relay and Orbit guide](docs/relay.md) for Docker Compose, Helm, pairing, and provider setup. The [mobile guide](docs/mobile.md) covers Android and iOS companion builds.

- `crates/solar-agent-core` contains Galaxy-derived, UI-independent runtime contracts. Its old provider-run format remains readable for interrupted-task recovery; new Orbit tasks use Rig’s agent state machine.
- `crates/solar-providers` contains selected Rig adapters, request/stream translation, credential services, and provider regression fixtures. `RigOrbitRun` uses Rig’s serializable `AgentRun` for the model/tool loop and canonical conversation history, with a small receipt journal for host actions.
- `crates/solar-tools` contains local tool implementations, MCP transports, browser sessions, and the native macOS bridge.
- `src-tauri` owns authorization, persistence, scheduling, Orbit collaboration, desktop windows, and the frontend command boundary.
- `src` contains the React interface and code-drawn pixel-art characters.

Solar drives Rig’s documented step interface so each tool call still passes through current project access, approval preferences, and cancellation. The host supplies the Orbit preamble and tools, and explicitly executes approved work; `AgentRunner` hooks are not implicitly invoked by this step interface. On restart, unfinished work is closed with correlated tool results and is never automatically replayed.

Solar is licensed under AGPL-3.0-only. Galaxy-derived crates retain their provenance and license files. Rig is pinned to the Galaxy-compatible revision recorded in their manifests. Original Solar UI code and assets are distributed under the same project license.
