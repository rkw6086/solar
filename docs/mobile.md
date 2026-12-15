# Solar Relay on Android and iOS

The phone app connects to Solar Relay, pairs with your Solar devices, and opens remote Sprite conversations. Sprites and their tools run on their host computer or server. The phone app does not include the local engine, shell, desktop widgets, or model credentials.

## Find a chat

Open **Chats** to see **Direct messages** for individual Sprites and **Teams** for group conversations. Each section combines chats from all paired Relays, with online chats first. Check the Relay and computer listed under a name to tell similar chats apart. Search both sections by name, role, Relay or computer.

## Download a beta

Download the APK or Simulator archive directly from **Assets**. The release's `SHA256SUMS` covers both files. [Solar Beta release](https://github.com/rkw6086/solar/releases/tag/beta)

- **Android ARM64 beta APK** installs on compatible Android devices and uses an Android debug signature.
- **iOS Simulator archive** contains an unsigned `.app` for the iOS Simulator on an Apple Silicon Mac. Installing on a physical iPhone or iPad requires a signed device build.

The rolling beta keeps the mobile downloads available until a verified replacement is published. For a local build or a manual CI build, use the instructions below.

## Build locally

Install the repository's pinned frontend dependencies:

```sh
corepack pnpm install --frozen-lockfile
```

### Android beta APK

Install Java 17, Android SDK platform/build tools 36, NDK `28.2.13676358`, and Rust's `aarch64-linux-android` target. Set `JAVA_HOME`, `ANDROID_HOME`, and `NDK_HOME` to those installations. The [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/#android) describe the platform setup.

```sh
rustup target add aarch64-linux-android
corepack pnpm mobile:android
```

The command creates the ignored Android project when needed, applies the pinned SDK settings, and builds one ARM64 APK. The APK and `SHA256SUMS` are placed under `artifacts/mobile/android/`. This is an installable beta signed with the development machine's Android debug key, not a Google Play release. Builds from a different machine use a different debug key; uninstall an earlier beta before switching signing keys.

To install with an already authorized Android device connected, run `adb install -r` with the APK path printed by the build:

```sh
adb install -r /path/printed/by/the/build.apk
```

Open Solar and tap **Scan pairing QR**. Allow camera access when the phone asks, or paste the pairing link. On older Relays, approve the request from the original owner’s device.

#### Android notification delivery

Open Solar’s **Settings → Android notifications** and tap **Allow notifications**. Every Sprite’s alerts use its Solar chime and appear in the Android notification tray.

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

Every validated push to `main` starts the mobile build jobs for Solar Beta. The **Build Solar Relay mobile** GitHub workflow can also be run manually. It builds the Android beta APK and archives the unsigned iOS Simulator app as Actions artifacts with seven-day retention.

In GitHub, open **Actions**, select the **Build Solar** run for your commit (or the manually triggered mobile run), and find **Artifacts** on the run summary. Download `solar-relay-android-beta` for the APK or `solar-relay-ios-simulator` for the Simulator archive, then unzip the download. A newer push supersedes the previous mobile beta build; manually started builds are not cancelled by that policy.

Generated Android/Xcode projects and local artifacts remain ignored. Re-running the wrapper uses the locked Tauri CLI and the same mobile Cargo feature selection.
