# Solar Relay on Android and iOS

The phone app connects to Solar Relay, pairs with your Solar devices, and opens remote Orbit conversations. Orbits and their tools run on their host computer or server. The phone app does not include the local engine, shell, desktop widgets, or model credentials.

## Find a chat

Open **Chats** to see **Direct messages** for individual Orbits and **Teams** for group conversations. Each section combines chats from all paired Relays, with online chats first. Check the Relay and computer listed under a name to tell similar chats apart. Search both sections by name, role, Relay or computer.

**Needs attention** shows one update per Orbit. Tap it to open the main chat. Open **Threads** to find unread dots beside other conversations, including routine runs. Each device keeps its own read positions.

## Manage credentials

In a direct chat, tap the Orbit name, then **Secrets**. You can [add, replace or remove a password, text, file or OTP setup key](user-guide.md#manage-orbit-secrets) for an online Orbit. Update both the app and the Orbit’s desktop or container. Every approved user device that can manage that Orbit’s secrets can use the card actions.

- Tap **Show password** or **Show text** to view a saved value. Switching away hides it.
- Tap **Download file** beside the filename. Choose a destination on Android or select a folder in Files on iOS. The saved copy is outside Solar’s vault.
- Tap **Show code** for the one-time code and countdown. The code refreshes while it stays open.

## Browser requests

If an Orbit asks you to complete a step in Chrome, use the Chrome window on that Orbit’s computer. Return to chat and tap **Continue** when you’re finished, or **Cancel** if you’re away. Keep passwords and verification codes out of chat.

A browser VPN uses your phone’s browser and its own signed-in accounts. A sign-in there won’t complete a request in the Orbit’s Chrome window. The [desktop browser tunnel](user-guide.md#browse-through-another-computers-network) also uses a separate local browser.

## Android browser VPN

On Android 10 or later you can use a shared desktop Orbit’s network for **one installed browser**. Every tab in that browser app is affected. Other apps keep their usual network. Android allows one VPN per user or work profile. Turning this on may replace an existing VPN, including a work VPN. Check your workplace rules first.

1. On the Orbit’s computer, open **Orbit settings → Relay sharing**. Enable **Browser tunnel** for this Orbit and Relay. Prefer **Allowed hosts** and include the sign-in and supporting sites you need. This grant applies to the Relay’s approved user devices. Keep the computer awake, connected and running Solar. It can be locked.
2. On your phone, open the Orbit’s direct chat, tap its name, and choose **Browser VPN**. Select a browser such as Chrome. Tap **Turn on VPN and open browser** and approve Android’s VPN request if prompted.
3. Wait for **Your browser is connected** before entering an address. Solar uses a reserved test page to confirm the chosen browser is using its proxy. If the page doesn’t load, return to Solar and check the status. Complete any browser first-run prompts, then retry. Browsers that ignore Android’s proxy setting won’t work.
4. To turn it off, use **Stop** in Solar or **Disconnect** in the Android VPN notification. To change Orbits, disconnect first. The browser stays open and can use the phone’s usual network when the VPN ends. Close sensitive tabs first. Solar does not automatically reconnect.

Only supported HTTP and HTTPS connections, including WebSockets, go through the encrypted Relay tunnel. The desktop host checks each destination and its port. The VPN does not relay general IP traffic. Other traffic from the chosen browser, including direct UDP, is blocked while the VPN is active. Sessions end on lost connectivity, revoked access, 15 minutes of tunnel inactivity or eight hours total. Your phone still needs to meet any device trust and sign-in requirements. Docker Orbits, Teams and iOS do not offer this switch.

## Put Solar on your Android home screen

1. Open Solar once and let your shared Orbits appear in **Chats**.
2. Touch and hold an empty area of your home screen. Open **Widgets** and find **Solar**.
3. Add **Sun** to open your inbox, or add **Orbit** and choose a character. Check the computer and Relay under each name. Repeat for as many separate widgets as you like.
4. Touch and hold a widget to move it or drag its resize handles. Each character stays centered and round, from a single cell to the largest space your launcher allows. To switch Orbits, use **Edit widget** if your launcher offers it, or remove that widget and add another.

Each Orbit blinks at its own pace. A focused face means Solar recently saw it working. Sleepy eyes indicate an offline host. A bouncing speech bubble means a message or approval needs attention. Tap the Orbit to jump to that thread, or to its main chat when there’s nothing pending. The Sun smiles, watches meteors and grins at passing aliens.

Widget status follows the phone’s Relay connection. For updates while the app is in the background, enable background delivery in Android notification settings inside Solar. The launcher controls available sizes and animation playback. Widgets never show message text.

## Download Solar for Android or the iOS Simulator

After the Android bridge release, numbered GitHub releases include the Android ARM64 APK. Download it from the current [numbered GitHub release](https://github.com/rkw6086/solar/releases/latest) and verify it with that release's `SHA256SUMS`. The APK is named `Solar_VERSION_android-arm64.apk`. The bridge release itself keeps the previous desktop assets and links to the signed APK on the separate `android-VERSION` prerelease.

Beta downloads remain on [Solar Beta → Assets](https://github.com/rkw6086/solar/releases/tag/beta). That release's `SHA256SUMS` covers the beta APK and the Simulator archive.

- **Android ARM64 APK**. Open the downloaded APK and tap **Install** or **Update**. Published stable and beta APKs use the same signing key and app ID, so you can move between those channels in place and keep pairings and settings. Android still requires the newer APK to have a higher version code. If you have an older debug build, read the steps below first.
- **iOS Simulator archive** is published only with Solar Beta. It contains an unsigned `.app` for the iOS Simulator on an Apple Silicon Mac. Installing on a physical iPhone or iPad requires a signed device build.

## Switching from an Android debug build

Earlier betas used temporary signing keys. Android requires a one-time reinstall to switch from those builds to the signed beta. Uninstalling removes the phone's pairing keys and preferences. Shared chats and files stay on the computers hosting your Orbits.

1. **Before uninstalling**, check each **Relay connection** in **Settings → Solar Relay**. If any says **Owner connected**, **keep Solar installed**. Re-pairing cannot restore the owner's private key or transfer ownership.
2. For each Relay, open **Solar Relay → Add a device** under **Connections** on a paired desktop or **Settings** on another paired phone. Stop if no other device can approve requests.
3. Once those checks pass, uninstall the old debug build and install the APK from **Solar Beta → Assets**. Open **Settings → Solar Relay → Scan pairing QR**. Scan the other device's QR code, compare the full codes and approve. Repeat with **Add another Relay** as needed.
4. Re-enable notifications and chat preferences. Open **Chats** with the Orbit hosts online to see shared conversations.

For subsequent updates, install the newer signed APK over the existing app. If an update fails, keep the installed app and check that the APK came from the current numbered release or **Solar Beta → Assets**.

## Build locally

Install the repository's pinned frontend dependencies:

```sh
corepack pnpm install --frozen-lockfile
```

### Android development APK

Install Java 17, Android SDK platform/build tools 36, NDK `28.2.13676358`, and Rust's `aarch64-linux-android` target. Set `JAVA_HOME`, `ANDROID_HOME`, and `NDK_HOME` to those installations. The [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/#android) describe the platform setup.

```sh
rustup target add aarch64-linux-android
corepack pnpm mobile:android
```

The command creates the ignored Android project when needed, applies the pinned SDK settings, and writes one ARM64 APK and `SHA256SUMS` under `artifacts/mobile/android/`. Local builds use the development machine's debug key. Use a separate test device or emulator to avoid a signing conflict with the published stable or beta APK.

To install with an already authorized Android device connected, run `adb install -r` with the APK path printed by the build:

```sh
adb install -r /path/printed/by/the/build.apk
```

Open Solar and tap **Scan pairing QR**. Allow camera access when the phone asks, or paste the pairing link. On older Relays, approve the request from the original owner’s device.

#### Android notification delivery

Open Solar’s **Settings → Android notifications** and tap **Allow notifications**. Each Orbit gets one notification in the Android tray. A new alert plays its chime. Further updates replace it quietly until you dismiss it. Tap the notification to open the Orbit’s main chat. Team alerts open the Team.

To keep receiving alerts when you switch apps, turn on **Listen in background**. Android displays an ongoing notification with a **Stop** action while Solar listens to your Relays. If Android puts Solar to sleep, open **Battery settings**, select Solar in the app list, and allow it to run without battery optimization. The name of this option varies by device.

Solar receives notifications directly from your encrypted Relay connection. If you remove Solar from recent apps, stop it from Android’s running apps list, or force-stop it, open Solar again to reconnect. Android can still interrupt delivery when reclaiming resources or applying device-specific power rules.

### iOS Simulator

Use an Apple Silicon Mac with Xcode, the iOS Simulator SDK, and XcodeGen. iOS commands require macOS; they cannot compile on the Linux Android builder. [Tauri's CLI reference](https://v2.tauri.app/reference/cli/#ios-build) lists the supported Simulator targets.

```sh
rustup target add aarch64-apple-ios-sim
corepack pnpm mobile:ios
```

This compiles without an Apple signing identity and creates a Simulator `.app` archive plus checksum under `artifacts/mobile/ios/`. Unzip it and install the `.app` into an iOS Simulator. It is not an iPhone IPA or TestFlight upload. Device distribution requires a separate Apple app identifier, provisioning, signing, and App Store Connect configuration.

### Run on a developer's iPhone

This is a development workflow, not a verified physical-device installation or TestFlight distribution. Connect the iPhone to the Mac, enable Developer Mode when iOS requests it, and sign into the intended Apple account in Xcode's settings.

```sh
rustup target add aarch64-apple-ios
corepack pnpm mobile:ios:device
```

Keep the terminal command running. Select the Mac's local network address when prompted so the phone can reach the development server. In Xcode, select the generated Solar application target, choose the intended team under **Signing & Capabilities**, leave automatic signing enabled, and choose the connected iPhone as the run destination. Use **Product → Run**. If your team cannot provision the existing bundle identifier, set an identifier owned by that team in `src-tauri/tauri.ios.conf.json` before generating the project. Both phone and Mac must be able to reach the selected development-server address.

The wrapper always enables only `relay-mobile` with default Cargo features disabled; running the desktop `tauri dev` command is not a phone build. The iOS configuration merges `Info.ios.plist` with its camera-use explanation, and the Simulator archive check verifies that explanation is present in the built app.

## CI builds

Every validated push to `main` starts the mobile build jobs for Solar Beta, including the iOS Simulator archive. A numbered version tag starts the Android job for that stable release and does not build or publish the Simulator archive. Running **Build Solar Relay mobile** directly produces a debug-signed Android development APK and an unsigned iOS Simulator archive. These Actions artifacts expire after seven days. Use the APK from the current numbered release or **Solar Beta → Assets** to update your phone.

**Build Solar** publishes signed Android APKs for beta builds on `main` and for numbered version tags. Pull requests do not receive the Android signing secrets. The Android job builds a release APK with application ID `net.solar.orbits` and version code `10000000 + GITHUB_RUN_NUMBER`. The stable APK reports the tagged version name. Preserve the workflow's run sequence or raise the offset if the workflow is replaced. A separate signing step uses the repository secrets `SOLAR_ANDROID_BETA_KEYSTORE` (base64 PKCS#12, alias `solar-beta`) and `SOLAR_ANDROID_BETA_PASSWORD` (same password for the store and key). Those existing secrets remain the published signing identity for both channels; rotating them would force every installed phone to uninstall. Back up both securely. The job verifies the certificate fingerprint, application ID, version name, release mode and version code before uploading. A stable release does not publish if that Android job fails. The bridge release publishes the APK on the `android-VERSION` prerelease; later stables attach it to the numbered release.

In GitHub, open **Actions**, select the **Build Solar** run for your commit (or the manually triggered mobile run), and find **Artifacts** on the run summary. Download `solar-relay-android` for a stable APK, `solar-relay-android-beta` for a beta APK, or `solar-relay-ios-simulator` for the Simulator archive, then unzip the download. A newer push supersedes the previous mobile beta build; manually started builds are not cancelled by that policy.

Generated Android/Xcode projects and local artifacts remain ignored. Re-running the wrapper uses the locked Tauri CLI and the same mobile Cargo feature selection.
