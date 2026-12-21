# Solar user guide

Solar is a desktop home for AI companions called **Sprites**. Give each Sprite a purpose, personality, and model connection, then work with it in a direct message or bring several Sprites into a team.

Solar runs on your computer and stores its data in `~/.solar`. The model you choose may run locally or on a provider's servers. Messages and tool context needed for a task are sent to that model connection.

- [Install or update Solar](#install-or-update-solar)
- [Set up your first Sprite](#set-up-your-first-sprite)
- [Connect a remote Sprite](#connect-a-remote-sprite)
- [Manage Sprite secrets](#manage-sprite-secrets)
- [Direct messages and teams](#direct-messages-and-teams)
- [Use the desktop companions](#use-the-desktop-companions)
- [Projects and shared folders](#projects-and-shared-folders)
- [Tools, approvals, and screen sharing](#tools-approvals-and-screen-sharing)
- [Memories and routines](#memories-and-routines)
- [Ideas for your team](#ideas-for-your-team)
- [Settings, backups, and reset](#settings-backups-and-reset)
- [Troubleshooting](#troubleshooting)
- [Get help](#get-help)

## Install or update Solar

### Requirements

The main desktop target is an **Apple Silicon Mac** running **macOS 14.2 or later**. You can check both in Apple menu → **About This Mac**. A chip named Apple M1, M2, M3, or another Apple M-series chip is Apple Silicon.

You do not need Rust, Node.js, or Xcode to use the downloaded app. Those tools are only needed to build Solar from source. Intel Mac installers are not currently provided.

Windows x64 and Linux x64 packages are also available as previews in new multi-platform builds. Older releases may contain only the Mac download. Windows installers are unsigned; file tools use your account access, while Windows CLI integration remains incomplete. Desktop process tools on macOS and Linux use your normal user environment. Native screen/computer tools and notification audio currently require macOS. See [Windows and Linux builds](https://github.com/rkw6086/solar/blob/main/docs/desktop-builds.md) for the current limitations.

### Install on a Mac

1. Open [Solar Releases](https://github.com/rkw6086/solar/releases).
2. Choose the latest numbered release for the stable version. **Solar Beta** tracks changes on the main branch as they are pushed and may be less predictable.
3. Download the `.dmg` file for Apple Silicon (`aarch64`).
4. Open the downloaded disk image and copy **Solar** into **Applications**.
5. Open Solar from Applications and follow the welcome tour.

The official release process signs, notarizes, and staples the Mac installer. If macOS unexpectedly says a download is damaged or cannot be verified, see [App will not open](#app-will-not-open) before changing security settings.

### Windows and Linux previews

On Windows 10 or 11 x64, download the `x64-setup.exe` file and run the installer. It installs for the current user and can install the WebView2 runtime if needed. Windows may warn because this installer is unsigned.

On compatible Debian/Ubuntu x64 systems, download the `amd64.deb` file and install it using `sudo apt install ./Solar_VERSION_amd64.deb`. For the AppImage, install your distribution's `bubblewrap` package, mark the downloaded AppImage executable, and run it. Linux builds use Ubuntu 22.04 as their library baseline; their behavior also depends on the desktop environment and its sandbox policies.

### Optional: verify the download

Download `SHA256SUMS` from the same release and place it beside the DMG. In Terminal, change to that folder and run:

```sh
cd ~/Downloads
grep 'aarch64.dmg$' SHA256SUMS | shasum -a 256 -c
```

The DMG should report **OK**. If it does not, download both files again from the same release.

### Update an existing installation

1. Quit Solar using its menu-bar menu. Closing the main window alone leaves Solar running.
2. Download and open the new DMG.
3. Replace the Solar app in Applications and reopen it.

Replacing the application does not itself reset your `~/.solar` data. Stable and beta versions use the same data folder, so back up that folder before experimenting with a beta. Check the release notes for any version-specific update instructions.

## Set up your first Sprite

The welcome tour introduces Solar and guides you through connections, your first Sprite, an optional project, and desktop preferences. You can return to configuration from the main application later. Solar does **not** create a default team for you.

### 1. Add a model connection

Open **Connections** and choose the kind of connection you use:

| Connection | What to have ready |
| --- | --- |
| OpenAI-compatible or LiteLLM | Your service's API base URL, an API key if required, and a model ID. A compatible local model server can also use this connection type. |
| ChatGPT subscription | Complete the sign-in flow shown by Solar. |
| Claude subscription | Enable the experimental option in Settings and complete its sign-in flow. Read the access and account notices shown by Solar before enabling it. |

Use the URL and model information supplied by your provider or local server. A provider's API access and its chat website subscription can be different products; select the connection type that matches what you actually have.

### 2. Create a Sprite

Open **Your Sprites** and choose **Create Sprite**. Give it:

- **Name:** type one or generate a suggestion.
- **Personality:** describe the tone and working style you want, or generate a suggestion.
- **Tasks:** explain what it should help with, including useful boundaries and the kind of result you expect.
- **Model:** search the model field and select a model from your configured connections. Results show the model ID and provider name. Search supports multiple terms, `*`, and `?`.

For example:

> Help me research technical topics. Prefer original sources, keep notes concise, distinguish facts from assumptions, and ask when the scope is unclear. Be patient and direct.

When you save, the selected model turns those details into the Sprite's working instructions. Wait for the progress overlay to finish. A working model connection is required for that generation step.

You can edit a Sprite from its chat settings or by right-clicking its desktop planet. Changes to its name, role, personality, or tasks regenerate its instructions. Changing only its model, permissions, or project access does not. **Regenerate avatar** gives it a different face and planet appearance without changing its work or instructions.

### 3. Choose its context and approvals

Choose projects to include in the Sprite’s context and decide when tools should ask for approval. Local tools use your normal account permissions. Each Sprite keeps a separate working folder for new files and scratch work.

If setup discovers familiar configuration folders such as `.config` or `.kube`, nothing is selected automatically. Choose only the items you want linked into all current and future Sprite workspaces. You can manage those choices later in **Projects → Shared folders**.

## Connect a remote Sprite

Open **Connections → Solar Relay** to pair this device. Once connected, shared Sprites appear alongside local Sprites in **Solar system**. Hover over a planet or focus it with the keyboard to see its Relay. Choose the planet to open the chat on its host. Teams have their own section in the sidebar.

For a **Docker** Sprite, use the settings icon in its chat on any paired phone or desktop. **Profile** controls its identity, instructions, tool approvals, and how it handles messages while busy. **AI connection** holds its own provider URL, model ID, and API key. Use a URL the container can reach. A Sprite shared from another desktop still uses that computer’s settings.

### Open a terminal

In the main window on macOS or Linux, open a Sprite’s direct chat and select the **Terminal** icon. Pick **Sprite workspace** (the default) to keep new files with the Sprite, or **My home** to start in the host user’s home directory. Select **Open terminal**. Both choices use the same host login shell, home folder, and CLI settings. The choice affects the starting directory only. Team chats and Docker Sprites do not host terminals.

On desktop the terminal opens in its own window. Move it alongside chat or onto another display. Resizing the window updates the shell’s rows and columns. Opening Terminal again for the same Sprite brings the existing session forward. Close the window to end that shell before choosing another starting folder.

To connect from another desktop or phone, update both devices, pair them to the same Relay, and follow these steps.

1. On the host computer, open the Sprite’s settings and find **Relay sharing**. Share the Sprite with the intended Relay.
2. Select **Enable terminal…** beside that Relay. Confirm **Allow terminal access** only if you trust everyone with a paired user device on that Relay. This lets them type real commands as the host user, including commands that edit files and use signed-in tools. Sprite tool approval prompts do not apply to commands you type yourself. Auto and Sandbox keep project blocks and vault file protections in place. Check [Shell access](#choose-shell-access) before enabling this.
3. On the paired device, open the shared Sprite’s direct chat and select **Terminal**. **My home** always means the account on the host computer. A phone includes extra keys for Ctrl+C, Esc, Tab, and arrows.
4. To revoke access, use **Disable terminal** on the host. Stopping Sprite sharing also closes its remote terminals on that Relay and clears consent. Sharing it again requires another opt-in.

The host needs to stay awake, online, and running Solar. Before relying on a remote connection, try opening the terminal over mobile data and run `pwd` in each starting folder. Linux hosts need Bubblewrap and `/usr/bin/setsid` for protected sessions. An unavailable sandbox prevents a protected session from opening.

Solar encrypts terminal traffic between paired devices and keeps it separate from chat, model requests, and diagnostics. The shell or programs you run can still keep their own history. Closing the panel ends the shell. The host also ends sessions after ten minutes without input or about 90 seconds without contact. If the connection drops, check what ran before repeating a command. Solar will not resend it automatically.

### Choose shell access

On the Mac or Linux desktop that hosts the Sprite, open **Sprite settings → Shell access**. Choose a mode separately for **Interactive terminals** (your local and paired sessions) and **Sprite commands** (commands the Sprite runs itself). These choices stay on the host. They cover Solar’s built-in terminals. **System terminal** launches your regular external terminal with its usual permissions. They save immediately and leave the Sprite’s working folder in place.

- **Auto (default)** keeps paired terminals sandboxed. Local terminals and Sprite commands use the sandbox when the Sprite has blocked projects or the vault holds secrets.
- **Sandbox** always protects blocked projects, the vault, the Relay pairing folder and Solar’s main database. The shell can still work outside the Sprite’s folder. Solar declines a protected command if the sandbox is unavailable.
- **Account access** runs that shell with your regular account permissions. It can read credentials and modify files in blocked projects. You must confirm on the host. For terminals this affects everyone with terminal access to that Sprite, including future devices on an authorized Relay.

For example, if Homebrew reports a sandbox error in your terminal, save any work there, change **Interactive terminals** to **Account access**, confirm and reopen the terminal. You can leave **Sprite commands** on **Auto**. Changing the terminal mode closes that Sprite’s open terminals. Changing the command mode affects future commands. Delegated commands respect the restrictions of every Sprite involved. Commands using vault references always require protection. Tool approvals, file tools, browser protections and Relay permissions stay separate.

### Deploy or upgrade with kubectl

1. On the Relay owner’s desktop, open **Connections → Kubernetes Sprites**. This section appears when Solar finds kubectl and a configured context. Install a release or beta build for deployment controls.
2. Choose a context, select **New Sprite**, enter a deployment name and an existing namespace, and choose your Relay. Check the target and select **Deploy Sprite**. Solar creates one worker with a 10 GiB persistent volume claim and pairs it with your Relay.
3. Once the Sprite appears, open its settings and choose **AI connection**. Send a test message to check the model.
4. To inspect existing workers, select **Find Sprites**. A blank namespace searches all namespaces in that context. Select **Upgrade** to review a known older build. **Review image** means Solar could not establish which image is newer.

Select **Check … for upgrades at startup** to receive offers when you install a newer Solar build. New deployments offer this choice during setup. Remove a saved scope with its × button. Solar asks before changing an image. Upgrading restarts that worker, so let active work finish first.

See [Kubernetes setup and troubleshooting](relay.md#deploy-from-the-desktop) for cluster permissions, storage, and Helm details.

## Manage Sprite secrets

On desktop, open **Secrets** in the sidebar. For a remote Sprite, use the lock in its direct chat or choose **Add remote secret** and check the host and Sprite. On a phone, tap the Sprite name in the chat header and open **Secrets**.

1. Select **Add secret**, give it a reference name like `DEPLOY_KEY`, and choose a type. Leave sensitive details out of the name.
2. Choose **Password** for a masked entry, **Text** for a key or multiline value, **File** for a file up to 2 MiB, or **OTP** for an authenticator setup key. Use the eye to check a password as you type. Text and OTP setup fields are visible while you enter them. A remote entry goes to the selected Sprite’s host and is granted only to that Sprite.
3. Save. Changing a credential can stop affected tools. Adding the first vault entry can stop active tasks on the host.
4. Use the pencil to rename or replace a secret. Leave the replacement empty to retain the existing value. The trash button asks for confirmation before deleting it. Removing an entry from Solar does not revoke it at the service that issued it.

**View a saved secret** directly on its card. Choose **Show password** or **Show text** to fetch one value, then **Hide** when finished. File cards show the filename. Choose **Download file** to save a copy outside the vault. The copy remains in the location you choose after you remove or replace the secret.

**One-time codes** accept a Base32 setup key or an `otpauth://totp/` setup link. Plain keys use SHA-1 and six digits. Links can also specify SHA-256, SHA-512 or eight digits. The period must be 30 seconds. Choose **Show code** to see the active code and a countdown. Solar requests the next code at rollover while the preview is open. The saved setup key stays hidden. Switching away hides revealed values and stops the countdown. Keep another recovery method before deleting the key.

**Who can use it?** All approved user devices that can manage a Sprite’s secrets can also reveal passwords and text, download files and request codes for its exclusive entries. This includes entries saved before the update. Manage secrets granted to several Sprites on their host. Update both the client and the host desktop or container to use the new card actions. If someone else changes a secret, refresh the list before trying again.

**Using a reference** means giving the Sprite the name, for example `DEPLOY_KEY`, in chat. The Sprite can use `vault_list` and request the name through `shell_run.secrets`. Approved commands receive `SOLAR_SECRET_DEPLOY_KEY` as a value, a temporary path for files or the current code for an authenticator. Solar withholds command output for these requests. Only grant access to trusted Sprites and review commands carefully, since the running process can use the credential.

Passkeys stay with your device or password manager. For a site that requires one, open **Browser** on a paired desktop and approve the prompt in the local browser. Solar cannot export a device-bound passkey or transfer the signed-in session to the Sprite.

## Direct messages and teams

The left sidebar has **Direct messages** above **Teams**. Its main list scrolls while **Connections** and **Settings** stay available at the bottom.

- Select a Sprite under Direct messages to open its main chat. It carries the Sprite’s name and stays pinned among idle threads. Working threads appear first in **Threads** with a spinner. Select the Sprite again to return to its main chat.
- Select a team to reopen its conversation.
- Choose **New team** below the team list. Name it, describe the objective, and select at least two enabled Sprites, including a lead. You can also choose a shared project.
- Open **Team settings** in the chat header to edit the name, objective, and members. The team’s Sprites can update its objective as work progresses, and new members see it when they start work.
- Use **Team Relay sharing** in the chat header to share the team with a paired Relay. Solar asks before sharing any private Sprites the team needs on that Relay.

Solar gives the lead the first chance to reply, then checks the other Team Sprites in order. A Team handles one turn at a time so each reply can use the preceding work. Separate chats can run on different available Sprites in parallel.

Type `@` in a Team message and keep typing to filter its Sprites. Choose a name to direct the message to that Sprite. Directed messages wait for that Sprite when a separate reply is needed. Sprites keep their tool-approval settings, and project memories follow the conversation’s project.

Give requests enough context to be useful: the goal, relevant project or files, expected output, and any actions you want it to ask about first. You can watch its tool cards as it works and answer approval requests in the conversation.

Chat follows new messages and tool output automatically. Scroll up to read earlier work; scroll back to the bottom when you want to follow live output again.

Sprites are instructed to identify assumptions, say what they could verify, and correct unsupported claims when they discover them.

Open **Threads** to revisit a conversation. Use the pencil beside a secondary thread to rename it, or ask your Sprite from a chat with the same participants. Renaming a Sprite also renames its main chat.

### Track work by goal

Try “Compare the totals in these three reports and list the differences. Track this as a goal called Report review and work through the steps.” A separate request, such as preparing a presentation, can have its own goal and task list.

The banner under the chat header shows the thread’s current goal and how many tasks are complete. Select the banner or **Tasks** to open **Goals & tasks**. Expand a goal to see its objective, success criteria, summary, and steps. Expand a step to review instructions, prerequisites, progress, and verification.

- **All goals** opens by default. It shows the current goal first, followed by unfinished goals and completed work. Expand a goal to revisit steps and completion dates.
- **Today** shows unfinished steps and steps completed today. The goal’s progress count covers its entire list.
- **Archive** filters the list to goals where every step is complete. Selecting a **Completed goal** banner opens its archive entry.

Yesterday’s completed steps leave **Today** but stay in their goal. Unfinished steps keep their priority. Tasks saved before goals were introduced remain under **Earlier tasks**. Routine threads still follow your [routine history settings](#routines).

#### Where goals appear

Direct chats with the same Sprite in the same project can see the same goals. Chats with that Sprite outside a project share a separate list. Each thread can focus on a different goal. Use **Open original thread** to revisit the conversation where a goal started. On the host desktop, choose **Open in new thread** to give an unfinished goal its own chat. The new thread shares the goal’s tasks and progress. It starts with an empty chat history and waits for your instructions, so you can pursue two different goals at once.

Each Team and each routine run keeps its own goals. In a Team, check the Sprite name beside each step to see who owns it. A delegated thread has its own task list and can show the **Parent goal** for reference. Select a linked task name to open its work thread. Use the back control to return to the parent chat.

#### Choosing and running a goal

On the host desktop, expand an unfinished goal and choose **Make current** to focus the thread on it. Selecting a goal, opening a plan, or asking for a status update leaves execution permissions unchanged. To start a saved plan, say “Go ahead and carry out Report review.” Your tool approvals still apply.

Ask for multiple outcomes together, such as “Check the receipts, then draft the report.” With **Continue through tasks** on, Solar keeps the goals in that request together. When a Sprite finishes a reply, Solar checks for ready steps across those goals and continues in the same run. The banner follows the goal being worked on. You can ask for a whole saved goal or just specific steps.

Solar leaves other saved plans alone. Paused or blocked goals can wait while independent work proceeds. Solar waits for delegated results and asks the parent Sprite to verify them before starting dependent steps. If you ask for a plan or a status update, the Sprite should leave execution for later.

With task autonomy enabled, use **Pause goal** and **Resume goal** on the host desktop to control follow-through for that goal. Work already running in a linked thread can still finish. **Stop** cancels the run and its active sub-agents. Parent goals in delegated threads and goals viewed [over a Relay](relay.md#use-sprites-from-another-computer) are read-only.

Under **Settings → Task autonomy**, follow-through, automatic delegation, startup recovery, and completion notifications are on by default. Each job can run up to three sub-agents at once. After three follow-ups without recorded progress, Solar marks the step blocked and looks for other work. Both limits can be set from 1 to 8. Your model turn limits, concurrency limits, and tool approvals still apply. Eligible jobs can resume when Solar restarts. Paused or deliberately stopped jobs wait for you.

### Chat history

You can reopen the full transcript of any retained thread, including routine runs. Each thread keeps a separate working context for the Sprite. When a request nears the selected model's input limit, Rig uses that model to summarize older exchanges and keep recent messages and tool calls with their results. If the input limit is unknown, Solar tries compaction when the provider rejects a request for being too large. The transcript still has the exact wording of older exchanges.

### Send a message while a Sprite is working

Choose **Settings → Work and connections → Messages sent while working**. The setting applies to messages you send from the main window and the desktop chat widget.

- **Queue** (default) starts a separate run after the current work in the same thread. Queued messages run in the order you send them. Messages in other threads can start independently, subject to Solar’s model concurrency limit.
- **Steer** interrupts the current tool call and skips any remaining calls in that batch. Send “Focus on the Windows tests first” in the same thread and the Sprite will receive your correction on its next turn. Files already written and requests sent to other services can still take effect. The Sprite can check what happened and resume the work if needed. The same approvals and remaining turns apply.

You can include attachments in either mode. Messages already queued keep their place if you switch modes. The chat confirms how Solar handled your message. **Stop** remains available separately.

Select **Resume** on the latest cancelled or interrupted run to continue its request in the same chat. Once Solar accepts a continuation or a new message, it removes the older Resume actions in that thread. Solar feeds the Sprite the saved instructions and tool results and asks it to check the outcome of interrupted actions before repeating them.

Under **Settings → Work and connections**, enable **Automatically resume interrupted Sprite runs** to try once after an unexpected interruption or a restart that left work running, including when you quit and reopen Solar. A run you resumed manually can also recover once. The setting starts off. Pressing **Stop** keeps the run stopped until you select **Resume**.

## Use the desktop companions

The desktop sun and Sprite planets appear while the main Solar window is hidden. Opening the main window hides the companions and closes their popup chats.

| Action | Result |
| --- | --- |
| Click the sun | Expand your Sprites, or gather them again. |
| Drag the sun | Choose the nearest of four display corners. The collapsed sun snaps flush to the usable screen edge. |
| Expand from a corner | The sun moves inward so the Sprite orbits have room. Gathering returns it to the saved corner. |
| Hover over a Sprite | Pause orbital movement so it is easier to select. |
| Click a Sprite | Open its popup chat near the planet. |
| Drag the popup chat header | Move that chat window. |
| Click away from a popup | Close the popup back into its Sprite; the Sprite stays expanded. |
| Right-click the sun | Open the main Solar window. |
| Right-click a Sprite | Open that Sprite's settings. |

Expanded Sprites stay out until you gather them; idle time and background clicks do not retract them. They orbit while expanded, with movement paused during Sprite selection and open popup chats. Hovering over the sun itself does not stop the orbits. Reduced motion can also keep the scene still.

The sun and each Sprite blink at their own pace. The sun smiles as it rolls or stretches, goes starry-eyed for a passing comet, and flashes a toothy grin at the flying saucer. These decorations are silent.

### Notifications and sound

When a local or remote Sprite needs you, it gives a little hop and shows a speech bubble with an exclamation mark. If the Sprites are gathered, the sun carries the alert until you expand them. Click the Sprite to open its main chat. Local Sprites open in the usual popup and remote Sprites open in the main window. Reduced motion keeps the bubble visible without the hop or blinking.

Alerts appear at the top edge of the display, above the Mac menu bar and clear of the camera housing. Solar shows one alert per Sprite. New updates replace the previous text, with permission requests taking priority. Solar skips alerts for a conversation already on screen.

An alert can show the first sentence of a Sprite’s reply. Solar asks for a short summary suitable for notifications and uses generic text when the sentence is missing, too long or appears sensitive.

Open an alert to go to the Sprite’s main chat. Select **Threads** to look for dots beside unread conversations and pending permissions. Read the latest reply in that thread to clear its unread dot on this device. Opening or dismissing an alert never approves a tool.

Each Sprite has a short synthesized notification sound. Use **Settings → Attention sound** for alert sound and volume, and **Settings → Welcome experience** for general sound effects and their volume. Reduced motion applies to desktop and welcome animations too.

## Projects and shared folders

Projects and shared folders add context and convenient shortcuts inside Sprite working folders. They do not limit the normal account access used by local tools.

### Projects

1. Open **Projects** and add a project using the folder picker.
2. Choose the folder containing your work. If it is inside a Git repository, Solar uses the repository root.
3. Add helpful project context if you want.
4. Add the project to relevant Sprites’ settings to include it in their task context.

The project's name comes from its root folder. Assignments control project context and workspace shortcuts. Local tools can also use an explicit path available to your account.

Projects are linked into the Sprite workspace rather than copied. Git changes made through an authorized task affect the real project. Tool cards can show file diffs so you can review what changed.

### Shared folders

Use **Projects → Shared folders → Share a folder** for reference material, configuration, or other files that are not best represented as a project.

- Share with selected Sprites or all current and future Sprites.
- Choose the location of the link inside their workspaces.
- The default reference-only preference asks the Sprite to request permission before changing originals.
- Local tools still use your normal account permissions; a shortcut is not a filesystem sandbox.

The links are live: they do not create independent backup copies. Existing private workspace files are not overwritten. If a location is already occupied, use another path, such as a folder under `shared/`.

CLI tools already use your normal home, profiles, settings, and sign-ins. Configuration shortcuts are optional and do not create a separate CLI identity.

### Let a Sprite request a file

You can ask a Sprite to find a file or configuration item in your home folder and add a workspace shortcut to it. Home discovery searches names and relative paths without opening file contents. Adding the selected items as workspace links always requires your explicit approval, including in Trusted mode.

Review the source paths, workspace destinations, and read/write access before approving. Shell profiles may reference other files; Solar can include supported literal dependencies in the request. Dynamic includes may need a separate request.

## Tools, approvals, and screen sharing

Sprites can use tools for files, shell commands, web research, a dedicated browser, memory, routines, projects, collaboration, and connected MCP services. Computer interaction also depends on the operating-system permissions you grant.

| Approval setting | Behavior |
| --- | --- |
| **Ask** | Ask before each tool action. |
| **Balanced** | Allow routine file tools and ask before shell, browser, and connected tools. |
| **Trusted** | Allow tools automatically. Browser handoffs, mixed-content decisions and persistent home-folder shortcuts still require approval. |

These settings choose when actions need approval; local file access uses your account permissions. Project assignments select context and memories, and screen sharing still needs separate permission.

Tool cards explain what is happening. Shell cards show the command, working folder, live output, and exit status. Web cards summarize searches and sources. MCP cards identify the service and command. File diffs are available for supported changes in accessible Git projects.

### Background browsing

Open the **globe** in a Sprite’s direct chat. You can start with a blank tab or take over the page the Sprite was using. Solar uses a dedicated browser for each desktop Sprite. Your personal Chrome windows, profile picker and extensions stay separate.

The desktop viewer opens in its own resizable window. You can keep chat and a terminal open beside it. On phones use **Expand page** to hide the controls and **Show browser controls** to restore them. The page adapts to the viewer when you resize the window or rotate the phone. Use **Zoom in** to examine a fixed layout and **Fit page** to resume automatic sizing.

1. Enter a site in the address bar and press Enter. Solar assumes HTTPS unless you specify HTTP. Use **Back**, **Forward**, **Reload** and **+** to navigate. The address bar omits query strings and fragments after loading. Use Reload to refresh the exact page.
2. Open the profile menu to switch accounts. Each Sprite has a **Default** profile. Add up to three temporary profiles with separate cookies and up to twelve tabs each. Switching back restores that profile’s tabs. Removing a profile closes its tabs and discards its sign-ins. All temporary profiles disappear when the Sprite’s browser stops.
3. To sign in, use the page directly. If the Sprite asks for help, select **Take over**. Stop screen sharing first. During manual control, Solar pauses the Sprite’s browser tools and blocks built-in screen capture and desktop control. Keep passwords and verification codes out of chat.
4. Choose **Done and resume** for a requested handoff, or **Hand back** if you opened the browser yourself. The Sprite can read and interact with the selected tab and signed-in account afterward. Return to the intended profile and page before handing back. Closing a requested handoff without confirming leaves the request pending. Select **Decline** to refuse it.

On the host, open **Sprite settings → Relay sharing**, share the Sprite with a trusted Relay, then choose **Enable browser… → Allow browser access**. This gives every paired user device on that Relay access to the Sprite’s browser, including signed-in pages in all profiles. Use the globe in the remote direct chat on a phone or desktop. Both apps need browser sharing support and the host must stay awake and online. Only one person can control a host browser at a time. Choose **Disable browser** on the host to revoke access. Browser and terminal permissions are independent. Docker workers and widgets have no interactive browser control.

#### Browse through another computer’s network

Use **Browser** in a remote Sprite’s direct chat on desktop to open a browser on the computer in front of you. The Sprite’s host resolves website addresses and opens connections. The browser, tabs, downloads, keyboard shortcuts and sign-ins stay on your computer. The host screen can be locked. Keep Solar running and the host awake, online and connected to any required VPN. Some employers disconnect VPNs on lock or require a managed device to sign in. Use this only on networks you’re authorized to use.

1. Update both desktop apps and [Solar Relay](relay.md#browser-tunnel). On the host, open the Sprite’s settings and find **Relay sharing**. Share the Sprite on the intended Relay.
2. Under **Browser tunnel** choose **Enable tunnel…**. This permission starts off and applies to all current and future paired user devices on that Relay. The regular browser viewer and terminal have independent permissions.
3. Choose **Allowed hosts** for up to 128 hostnames or addresses. For example, use separate entries for `example.com` and `*.example.com`. The wildcard covers subdomains only. Include the hosts used for sign-in, redirects, APIs, images and other resources. Leave out schemes, ports and paths. **All hosts** also permits connections to reachable intranet sites. Choose **Allow browser tunnel** to confirm.
4. On the other desktop, open the Sprite’s direct chat. **Browser** launches your supported default browser with its last successful profile for this Sprite and host. The arrow beside **Browser** opens **Browser and profile**. If the default is Safari or another unsupported browser, Solar opens the picker automatically. The globe still opens the Sprite’s own browser viewer.
5. For a separate sign-in, pick **+ New Solar profile…** and enter a name like Work. Finish any first-run prompts in the browser. Wait for the Solar connection page before entering a site in the address bar. If setup stalls, check for a first-run dialog or a locked system keyring, then use **Cancel** in Solar to retry.
6. Save unfinished work and select **Stop** at the top of Solar. Changing the grant, unsharing the Sprite, losing the connection or revoking the device also ends the tunnel. Sessions expire after 15 minutes of inactivity or eight hours total.

**Solar profiles** keep their own sign-ins and history under `~/.solar/tunnel-browsers`, separately for each browser, host and Sprite. Your usual windows stay separate. Stop closes the dedicated browser. Zen, Firefox and LibreWolf use these profiles because their proxy preferences persist in the profile.

**Existing profiles** are also available for supported Chromium-based browsers. Quit the browser completely first, including background windows. Confirm the profile on every launch. Saved sign-ins and extensions can be active, and other windows opened in that browser can use the tunnel too. Stop leaves the browser open. Quit and reopen it to browse normally.

Use trusted desktops. Solar leaves system network settings unchanged. Other software on the local computer could use the temporary loopback proxy while connected. Browser policies or extensions may override proxy settings. The work computer’s cookies, client certificates and device trust do not come with its network access.

The tunnel supports HTTP on ports 80 and 8080 and HTTPS on 443 and 8443, including WebSockets. Host rules apply to connection destinations. Solar does not decrypt HTTPS or filter individual pages within a site. Loopback, link-local and known cloud metadata addresses are excluded. Browser features that need direct UDP, such as some video calls, may be unavailable. If a site loads only partly, check its required domains and ports. If the tunnel cannot start, check the Relay version and WebSocket forwarding, then close any old work profile before retrying.

**Troubleshooting sign-in**

- If Solar reports a missing browser connection endpoint (404), check that the [Relay supports the browser tunnel](relay.md#browser-tunnel) and forwards WebSocket connections to `/v1/browser-stream`. Chat can keep working on an older Relay.
- If sign-in works while the host is unlocked, try **Browser** with the host awake and locked. Complete verification in the local browser and check that it returns to your app. The session stays in that browser profile. A Sprite using the globe viewer won’t inherit the login.
- To diagnose the globe viewer, try a harmless page with a popup or redirect while the host is unlocked, first in the viewer and then with **Show on host**. Repeat in the viewer after locking the host. A popup or redirect timeout means the new page didn’t arrive. A preview timeout means Solar couldn’t get an image. Check the current tab before submitting anything again. Waiting for you on an already loaded verification page won’t trigger a navigation timeout.
- If your organization requires a managed device, client certificate or local verification app, use its approved sign-in method. The tunnel supplies network access only.

#### Show a window on the host

If a sign-in page asks you to refresh or requires an active tab, select **Show on host** (**Show window** for a local Sprite), then confirm **Show browser**. Anyone at the host computer can see and interact with the window. Use it only when the host desktop is private. The site still uses the host’s network, DNS and VPN. The viewer shows the selected page. System dialogs and other desktop windows stay on the host.

- **Chrome or Chromium** opens a separate foreground profile for that Sprite. It starts blank the first time. Enter the site address there. **Hide on host** returns to the original background tabs. Solar keeps sign-ins in their respective profiles.
- **Protected WebKit on Mac** brings the current page forward. Reload if necessary. **Hide on host** hides the window while preserving the page. Closing the shared WebKit window on the Mac ends its private session.

To let the Sprite continue on the visible page, choose **Hand back** or **Done and resume** while that page is selected. Solar hides or minimizes the host window. On reconnect, choose **Show on host** to resume a minimized Chrome session, or **Use background tabs** to return to the other profile. A foreground window requires a graphical desktop on the host. Work policies, hardware keys and native sign-in prompts may still require someone there.

#### Popup tabs and redirects

When a page opens a web popup, Solar shows it as a tab. Finish the step in that tab. When it closes, Solar returns to the tab that opened it. Redirects refresh the address and preview automatically. Solar discards input meant for an older page. If a redirect interrupts typing or pasting, check the destination before trying again.

#### Clipboard and pointer

Right-click on desktop or press and hold on a touchscreen. If the site handles the event, you’ll see its menu. Otherwise, Solar offers actions for what you clicked, such as **Open link in new tab**, **Copy link address**, **Copy media**, **Copy selection**, **Paste** and **Reload**. Menus that require a native window or a hardware mouse event may only work on the host.

While you control the page, the pointer follows common page cursors. Drag across text and choose **Copy**. Click the destination field and choose **Paste**. With the preview focused, you can also use ⌘C and ⌘V on a Mac or Ctrl+C and Ctrl+V elsewhere. **Files** lets you choose attachments for a site that accepts them.

Solar only transfers what you explicitly copy or paste. On Mac, pasting Finder files requires confirmation. Copied text and images go to your clipboard. For a video or other file, choose a new filename when prompted. Solar copies the saved file to your clipboard so you can paste it in Finder. The limit is 1 MiB of plain text or up to eight files totaling 10 MiB. Some sites reject pasted files or restrict media access. Streams, protected media, password-field copying and app-specific clipboard formats are unsupported. Check the page before pasting sensitive data. The site receives what you paste, and the Sprite may see it when you hand back control.

Manual inputs and preview frames stay out of chat and model requests. A remote session sends them through the encrypted Relay. The browser still connects to sites from the host. Prefer HTTPS. When Solar detects an HTTPS page referencing insecure resources during a Sprite inspection, **Continue** lets the Sprite work with the loaded page. **Decline** stops it from using that document. Continuing leaves browser protections in place. Missing scripts, embedded frames or other HTTP resources may still require the site owner to fix the page.

Solar normally uses an installed Chrome or Chromium with a separate data folder per Sprite. Linux uses a private session that forgets cookies on exit. On macOS the Chrome automation profile avoids Keychain prompts. Avoid saving passwords in this profile. When a Mac has secrets in its vault or a Sprite has a blocked project, Solar uses private WebKit instead. Even the default WebKit profile forgets sign-ins when the helper exits. WebKit allows HTTP and HTTPS pages and blocks local files, file pickers, downloads and links that launch other apps. Some sign-ins that require native dialogs or hardware security keys may still need a regular browser.

If startup fails, check that Chrome is installed, up to date and allowed to use local debugging. For a nonstandard installation set `SOLAR_BROWSER_EXECUTABLE` to the absolute path to the executable in Solar's launch environment. If an operating-system policy blocks Chrome from running inside an additional workspace sandbox, ask the Sprite to read public pages with `web_fetch`. Keep Chrome’s sandbox enabled.

### Screen sharing and computer control

Start sharing explicitly and use macOS's content picker to choose what Solar can see. Sharing an application or window supports observation. Computer control requires sharing a complete display and granting Accessibility access in macOS System Settings.

Control is limited to the shared display. You can stop sharing through Solar or the system sharing control; sharing also stops when the task finishes.

### MCP services

MCP connects Solar to additional tool services. Add a server in **Connections**, enable it, and connect it. Solar supports local stdio servers and remote Streamable HTTP services.

For a remote HTTPS server that uses OAuth, save its URL and choose **Sign in with browser** on the server’s card. Approve access in your browser and return to Solar. The card shows whether sign-in is saved, and **Sign in again** lets you renew or change that authorization.

Figma limits access to its hosted MCP server to clients in its catalog. If the hosted connection is unavailable, eligible Figma plans can use the Desktop MCP server instead. Enable it in Figma desktop’s Dev Mode and connect Solar to `http://127.0.0.1:3845/mcp` as a Streamable HTTP server. [Figma hosted server setup](https://developers.figma.com/docs/figma-mcp-server/remote-server-installation/) · [Figma desktop server setup](https://developers.figma.com/docs/figma-mcp-server/local-server-installation/)

Use the literal `{workspace}` placeholder when a local MCP server should start in the requesting Sprite’s working folder. Local servers use your account environment and permissions; their explicit environment settings can override inherited values. Remote services use their own authentication and access rules.

Connection and tool-discovery requests have a one-minute limit. An individual MCP tool call can run for up to ten minutes, and the chat’s stop control can cancel the wait. If a remote action times out, check the service before repeating it: the action may have completed even though Solar did not receive its result.

## Memories and routines

### Memories

Use **Memory** for useful preferences, decisions, and project context that should survive a single conversation. Memories can be:

- **Solar System-wide:** available to every Sprite.
- **Shared with selected Sprites:** available to one or more chosen companions.
- **Project-specific:** associated with one or more projects and available subject to project access.

You can create or edit memories in the Memory screen, or ask a Sprite to update them. Be clear about who should be able to read a memory. A useful example is: “Remember for this project that exported reports must include a date and use plain language.”

Sprites can find memories by exact terms and related meaning. The first time Solar indexes memories, it downloads an English-focused embedding model of about 91 MB to `~/.solar/models/memory`. Solar indexes existing memories in the background when you open the app and indexes new or edited memories as you save them. The original memories keep their sharing settings, and memory text stays on your computer during indexing. Keyword search works while the model downloads and whenever it is unavailable. Semantic search works offline once the model and index are ready. [Model details](https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/tree/1110a243fdf4706b3f48f1d95db1a4f5529b4d41)

### Routines

Ask a Sprite to create a routine; the app does not provide a separate manual routine-creation form. For example:

> Every weekday at 9 a.m., check the assigned project for new Markdown notes and summarize what changed. Do not edit the files.

The **Routines** screen shows the title and expandable Markdown details. You can pause, run, remove, or adjust an existing routine's schedule with the visual schedule editor. Ask the Sprite to change what the routine does.

Each run has its own thread in **Run history**. Solar deletes inactive run threads after 72 hours by default. Change **Settings → Routine thread history** to choose the number of hours or **Never delete**. A run stays available while it has an active job, a pending approval, or unfinished checklist items. Cleanup also applies to existing routine history when you open Solar. To keep all existing runs before the first launch of this version, set `routineThreadRetentionHours = 0` under `[settings]` in `~/.solar/config.toml` while Solar is closed.

Routines can run on a schedule, after project files change, or after a task completes. They run only while Solar is running and the computer is awake. Schedules use the computer's local time; missed scheduled occurrences coalesce into one due run. Routines use the Sprite's current access and approval setting, so a required approval can still pause the work.

## Ideas for your team

| Sprite | Example request |
| --- | --- |
| Personal assistant | “Turn these notes into a short plan for tomorrow. Ask about missing deadlines and draft any messages for me to review.” |
| Researcher | “Compare these approaches. Prefer original sources, link your references, and separate findings from assumptions.” |
| Writing partner | “Review this shared draft for clarity and consistency. Suggest changes first; preserve my tone.” |
| Project guide | “Read the assigned project's README and explain how its pieces fit together. Make a setup checklist without changing files.” |
| QA companion | “Review this change against the acceptance criteria. Run relevant checks if permitted, then report reproducible issues and any remaining test gaps.” |
| Team review | “Researcher: investigate the options. QA: challenge the assumptions. Lead: give me a concise recommendation and the unresolved questions.” |

For a first task, ask for a review or a plan before authorizing edits. This helps you see whether the Sprite understands the goal and has the right context.

## Settings, backups, and reset

### Where data lives

Solar stores its managed data in `~/.solar`, including master settings, conversations, memories, credentials, and Sprite workspaces. In Finder, choose **Go → Go to Folder…** and enter `~/.solar` to find it.

The master configuration is `~/.solar/config.toml`. Sprite configuration and private data live under `~/.solar/orbits/<sprite-folder>/`. The folder name `orbits` is retained for compatibility with earlier versions; it does not mean your Sprites share a workspace.

Provider and MCP credentials are stored in unencrypted, owner-only files under `~/.solar/credentials`. Keep backups private. A local model can process requests on your machine. A remote provider receives the requests you send to it.

### Enable remote diagnostics

To send Solar’s operational logs to RyServe, quit Solar completely. Open `~/.solar/config.toml` and add this section at the end of the file (or edit the existing `[logging]` section).

```toml
[logging]
key = "your-logging-key"
```

Replace the placeholder with your key and reopen Solar. This works when launching from Finder or the Dock. The key is stored in plaintext, so keep this file out of bug reports and shared backups. Solar keeps chat text and tool arguments out of these logs.

If `RYSERVE_LOGGING_KEY` is set in the app’s environment, that value takes precedence. A blank value turns off remote logging for that launch. To turn it off permanently, remove both the config entry and any environment override, then restart.

### Back up Solar

Quit Solar fully, then copy `~/.solar` to a private backup location. Back up external projects and shared folders separately: workspace links are not copies of those files. Sprite profile exports are useful for sharing configuration, but exclude saved connection secrets and are not a complete backup.

Prefer Settings for everyday changes. If you edit TOML files directly, quit Solar first and restart it afterward. Keep a backup before changing configuration by hand.

### Reset one Sprite or all of Solar

- **Reset Sprite**, in that Sprite's settings, clears its private conversations, memories, and activity while keeping its profile, workspace files, and team conversations.
- **Delete Sprite** removes that companion from the team.
- **Settings → Welcome experience → Replay welcome tour** shows setup again without wiping your data.
- **Settings → Start over → Reset Solar** asks for confirmation, then clears Solar-managed data and credentials and restarts setup.

Resetting Solar preserves original files in external projects and shared folders, along with your normal account’s CLI configuration and sign-ins. It does not undo edits already made to those originals.

## Troubleshooting

### App will not open

Check that the Mac is Apple Silicon and runs macOS 14.2 or later. Download the DMG again from [Solar Releases](https://github.com/rkw6086/solar/releases) and, if needed, verify its checksum. A browser-only source preview is not the installed desktop app. If an official download still cannot be verified, report the exact macOS message rather than disabling system security protections.

### I do not see any Sprites

Solar starts with no default Sprites. Finish creating one in setup or **Your Sprites**. If you already created a team, check that desktop companions are enabled and hide the main Solar window; companions are hidden while it is open. Click the sun to expand them.

### My Sprite will not finish saving

Creating or changing its working instructions calls the selected model. Check the model connection, sign-in, and model availability in **Connections**. Wait for an error or completion before retrying. Changing only its model or access does not need instruction regeneration.

### Planets are not moving

Move the pointer away from a Sprite, close any open popup chats, and check the reduced-motion setting. Those states pause movement intentionally. Hovering over the sun should not pause the orbits. Expanded Sprites do not collapse merely because you are inactive.

### The widget is not where I dragged it

The sun snaps to the nearest display corner when you finish dragging. While expanded, it moves inward to keep the orbits visible. Gathering the Sprites returns it to the saved corner. This is intentional; free-form resting positions are not used.

### A Sprite cannot see my project or file

Local file tools use your account permissions. Check that the file exists and your account can read it. Relative paths start in the Sprite’s working folder; provide an absolute path when referring to another location. Project assignments and shared-folder links add convenient context and shortcuts.

If a shared folder moved, was deleted, or now points somewhere else, fix its entry in **Projects → Shared folders**. A stale shortcut may need to be recreated, but explicit account-accessible paths remain usable.

### A command works in my Terminal but fails for a Sprite

Solar gives each shell command up to one hour from launch, even if it prints nothing for a while. A Sprite can request a shorter timeout for a quick check. Use the chat’s stop control to cancel a running task.

Commands use your normal home directory, login shell, startup files, and existing CLI credentials. Open **Sprite settings → Open terminal** to check the command from the Sprite’s working folder. If a command needs a particular project, give its path explicitly. No separate Sprite login is required; enter credentials in a terminal rather than chat if your normal account needs to sign in again.

### A Sprite stopped at the 32- or 16-turn limit

If Solar says the Sprite reached its turn limit, open **Settings → Work and connections → Model turns per run** and choose **Unlimited**. Then send “Continue from where you stopped” in the same thread. The setting applies to new runs. **Default limits** restores 32 turns for main runs and 16 for delegated runs.

A turn is one model response. A long job can require many responses as the Sprite uses tools and checks their results. Unlimited runs still respect approvals, timeouts, provider quotas, and the **Stop** button. They may use more tokens, memory, and disk. If you edit `~/.solar/config.toml` directly, quit Solar first and set `unlimitedModelTurns = true` in the existing `[settings]` section.

### A model or connection returns an error

Confirm the connection type, base URL, model ID, and saved credentials. Retry the provider's sign-in flow if the session expired. Check that your chosen service/model supports the task, including tool use when required. Experimental subscription access may change or stop working independently of Solar.

### Screen sharing or computer control does not work

Start a fresh sharing session through the macOS picker. For control, share a complete display rather than only a window, and check Solar's Accessibility permission in System Settings. A stopped or revoked session needs to be shared again. Keep the target window completely on the shared display when using keyboard control.

### A routine did not run

Check that the routine and its Sprite are enabled, Solar is still running, and the computer is awake. Review its schedule and local time zone, project access, and any pending approval. Closing the main window is fine; quitting Solar stops local routines.

### I pulled source changes but still see old behavior

Stop the development command and quit every running Solar instance, including the menu-bar app, then restart the source build. Frontend hot reload alone does not replace an already running Rust process. The downloaded app in Applications is also separate from a development build.

For source-build prerequisites and commands, see the [repository README](https://github.com/rkw6086/solar#develop). The repository pins Rust and pnpm versions for consistent builds.

## Use Solar on a phone

Pair the phone app with the Relay used by your Sprites. Open a Sprite to chat, attach files, browse its threads, or review tool approvals. Chat preferences and pairing live in Settings. See the [mobile guide](mobile.md) for builds and installation.

## Edit skills with AI

Open a skill in Connections, then click **Edit with AI** beside Instructions. The chosen model reads your draft and suggests a Markdown revision. Choose **Use revised instructions** to apply the suggestion to the draft, then **Save skill** to share it with the selected scope.

## Get help

Check [release notes](https://github.com/rkw6086/solar/releases) first, then open an issue at [Solar Issues](https://github.com/rkw6086/solar/issues) if the problem persists.

Include the Solar version from **About Solar**, your macOS version and chip, whether you use an installed app or a source build, steps to reproduce, and the exact error text. For a model problem, include the connection type and model ID. Remove passwords, API keys, tokens, private file contents, and personal paths from anything you share.

Sprites run on your desktop or a Docker host. Paired devices can chat with them through [Solar Relay](relay.md). Model calls and operating-system tools run on the Sprite’s host.
