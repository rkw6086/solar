import { createHash } from "node:crypto";
import { copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const android = join(root, "src-tauri/gen/android");
const apple = join(root, "src-tauri/gen/apple");

// The current CLI template targets an SDK newer than the stable SDK used by
// these published builds. Keep generated projects reproducible rather than editing
// ignored Gradle files by hand after each `tauri android init`.
export function androidSdkConfiguration(source, sdk = 36) {
  if (!Number.isInteger(sdk) || sdk < 24 || sdk > 99) throw new Error("Use a valid Android SDK level.");
  for (const field of ["compileSdk", "targetSdk"]) {
    const pattern = new RegExp(`(^\\s*${field}\\s*=\\s*)\\d+`, "gm");
    if ([...source.matchAll(pattern)].length !== 1) throw new Error(`Cannot locate generated Android ${field}.`);
    source = source.replace(pattern, `$1${sdk}`);
  }
  return source;
}

const deliveryPermissions = [
  "android.permission.POST_NOTIFICATIONS",
  "android.permission.FOREGROUND_SERVICE",
  "android.permission.FOREGROUND_SERVICE_REMOTE_MESSAGING",
  "android.permission.FOREGROUND_SERVICE_SYSTEM_EXEMPTED",
  "android.permission.ACCESS_NETWORK_STATE",
];

const widgets = [
  { provider: "SunWidgetProvider", resource: "solar_widget_sun" },
  { provider: "OrbitWidgetProvider", resource: "solar_widget_orbit" },
];

export function androidDeliveryManifest(source) {
  if (!source.includes("<application") || !source.includes("</application>")) {
    throw new Error("Cannot locate the generated Android application.");
  }
  const permissions = deliveryPermissions.filter(name => !source.includes(`android:name="${name}"`));
  if (permissions.length) {
    const entries = permissions.map(name => `<uses-permission android:name="${name}" />`);
    source = source.replace("<application", `${entries.join("\n    ")}\n\n    <application`);
  }
  if (!source.includes('android:name=".notifications.SolarBrowserVpn"')) {
    // Visibility of browsers only. The plugin also checks the chosen package
    // and refuses aliases that share Solar's own UID.
    source = source.replace("<application", `<queries>
        <intent>
            <action android:name="android.intent.action.VIEW" />
            <category android:name="android.intent.category.BROWSABLE" />
            <data android:scheme="https" />
        </intent>
    </queries>

    <application`);
    source = source.replace("</application>", `    <service
            android:name=".notifications.SolarBrowserVpn"
            android:permission="android.permission.BIND_VPN_SERVICE"
            android:exported="false"
            android:foregroundServiceType="systemExempted"
            android:stopWithTask="true">
            <intent-filter>
                <action android:name="android.net.VpnService" />
            </intent-filter>
            <meta-data android:name="android.net.VpnService.SUPPORTS_ALWAYS_ON" android:value="false" />
        </service>
    </application>`);
  }
  if (!source.includes('android:name=".notifications.SolarRelayService"')) {
    source = source.replace("</application>", `    <service
            android:name=".notifications.SolarRelayService"
            android:exported="false"
            android:foregroundServiceType="remoteMessaging"
            android:stopWithTask="true" />
    </application>`);
  }
  if (!source.includes('android:name=".notifications.SolarChimeProvider"')) {
    source = source.replace("</application>", `    <provider
            android:name=".notifications.SolarChimeProvider"
            android:authorities="\${applicationId}.orbit-sounds"
            android:exported="false"
            android:grantUriPermissions="true">
            <meta-data
                android:name="android.support.FILE_PROVIDER_PATHS"
                android:resource="@xml/orbit_chimes" />
        </provider>
    </application>`);
  }
  for (const { provider, resource } of widgets) {
    if (source.includes(`android:name=".widgets.${provider}"`)) continue;
    source = source.replace("</application>", `    <receiver
            android:name=".widgets.${provider}"
            android:label="@string/${resource}"
            android:enabled="true"
            android:exported="false">
            <intent-filter>
                <action android:name="android.appwidget.action.APPWIDGET_UPDATE" />
            </intent-filter>
            <meta-data android:name="android.appwidget.provider" android:resource="@xml/${resource}" />
        </receiver>
    </application>`);
  }
  if (!source.includes('android:name=".widgets.OrbitWidgetConfiguration"')) {
    source = source.replace("</application>", `    <activity
            android:name=".widgets.OrbitWidgetConfiguration"
            android:label="@string/solar_widget_configure"
            android:theme="@style/SolarWidgetTheme"
            android:exported="true">
            <intent-filter>
                <action android:name="android.appwidget.action.APPWIDGET_CONFIGURE" />
            </intent-filter>
        </activity>
    </application>`);
  }
  return source;
}

function run(program, args, extra = {}) {
  const result = spawnSync(program, args, {
    cwd: root,
    env: { ...process.env, SOLAR_MOBILE_BUILD: "1", VITE_SOLAR_MOBILE: "1", ...extra },
    stdio: "inherit",
  });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(`${program} exited with status ${result.status ?? result.signal}.`);
}

function tauri(args, env) { run("corepack", ["pnpm", "tauri", ...args], env); }

function installMobileIcons(platform) {
  const generated = mkdtempSync(join(tmpdir(), "solar-icons-"));
  try {
    tauri(["icon", join(root, "src-tauri/icons/icon.png"), "--output", generated, "--ios-color", "#14161a"]);
    if (platform === "android") {
      cpSync(join(generated, "android"), join(android, "app/src/main/res"), { recursive: true });
    } else {
      const icons = join(apple, "Assets.xcassets/AppIcon.appiconset");
      const catalog = JSON.parse(readFileSync(join(icons, "Contents.json"), "utf8"));
      for (const { filename } of catalog.images) {
        if (filename) copyFileSync(join(generated, "ios", filename), join(icons, filename));
      }
    }
  } finally {
    rmSync(generated, { recursive: true, force: true });
  }
}

function initialize(platform) {
  if (platform === "ios" && process.platform !== "darwin") throw new Error("iOS builds require a Mac with Xcode.");
  const directory = platform === "android" ? android : apple;
  if (!existsSync(directory)) tauri([platform, "init", "--ci", "--skip-targets-install"]);
  if (platform === "android") {
    const path = join(android, "app/build.gradle.kts");
    const original = readFileSync(path, "utf8");
    const updated = androidSdkConfiguration(original);
    if (updated !== original) writeFileSync(path, updated);
    const main = join(android, "app/src/main");
    const manifest = join(main, "AndroidManifest.xml");
    const initialManifest = readFileSync(manifest, "utf8");
    const delivery = androidDeliveryManifest(initialManifest);
    if (delivery !== initialManifest) writeFileSync(manifest, delivery);
    cpSync(join(root, "src-tauri/mobile/android"), main, { recursive: true });
  }
  installMobileIcons(platform);
}

function products(directory, suffix) {
  if (!existsSync(directory)) return [];
  return readdirSync(directory, { withFileTypes: true }).flatMap(entry => {
    const path = join(directory, entry.name);
    if (entry.isSymbolicLink()) return [];
    if (entry.name.endsWith(suffix)) return [path];
    return entry.isDirectory() ? products(path, suffix) : [];
  });
}

export function publishedMobileChannel(channel) {
  return channel === "beta" || channel === "release";
}

export function mobileArtifact(platform, version, { channel, source, arch }) {
  const isAndroid = platform === "android";
  if (!publishedMobileChannel(channel)) {
    return { name: isAndroid ? `Solar-Relay-beta-${version}-arm64.apk` : `Solar-Relay-simulator-${version}.zip` };
  }
  if (channel === "release" && !isAndroid) {
    throw new Error("Stable publication does not include an iOS Simulator archive.");
  }
  if (!/^[0-9a-f]{40}$/.test(source ?? "") || /^0+$/.test(source) || (!isAndroid && arch !== "arm64")) {
    throw new Error("Mobile publication requires a verified source commit and an ARM64 build.");
  }
  if (channel === "release" && !/^(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)$/.test(version ?? "")) {
    throw new Error("Stable Android publication requires a numbered release version.");
  }
  const identity = channel === "beta" ? `beta_${source}` : version;
  const name = `Solar_${identity}_${isAndroid ? "android-arm64.apk" : "ios-simulator.zip"}`;
  return {
    name,
    info: { version, source, channel, target: isAndroid ? "aarch64-linux-android" : "aarch64-apple-ios-sim",
      signed: isAndroid, packages: [name] },
  };
}

function recordArtifact(path, info) {
  const value = createHash("sha256").update(readFileSync(path)).digest("hex");
  writeFileSync(join(dirname(path), "SHA256SUMS"), `${value}  ${basename(path)}\n`);
  if (info) writeFileSync(join(dirname(path), "BUILD-INFO.json"), `${JSON.stringify(info)}\n`);
}

// The certificate is public. A different signer would force every user to
// uninstall, so never publish a debug build or silently rotate this identity.
const betaSigner = "98a639ba7d89b9dad53ec9cf8d29f9142ca965300214450a1ed6b2d4ee2a5642";

export function androidVersionCode(runNumber) {
  // The caller is always Build Solar. Retries reuse its run number, while
  // each new published APK advances even when the desktop version stays the same.
  // Beta and stable share this workflow sequence so channel switches can update in place.
  const code = 10_000_000 + Number(runNumber);
  if (!/^[1-9]\d*$/.test(runNumber ?? "") || !Number.isSafeInteger(code) || code > 2_100_000_000) {
    throw new Error("Published Android builds require a valid GitHub run number.");
  }
  return code;
}

export function verifyAndroidBeta(certs, badging, versionCode, versionName) {
  const signers = [...certs.matchAll(/^Signer #\d+ certificate SHA-256 digest: (\S+)$/gm)];
  if (signers.length !== 1 || signers[0][1] !== betaSigner) {
    throw new Error("The Android signing certificate changed.");
  }
  if (!badging.startsWith(`package: name='net.solar.orbits' versionCode='${versionCode}' versionName='${versionName}'`) ||
      /^application-debuggable/m.test(badging)) {
    throw new Error("The Android package ID, version name, version code or release mode is incorrect.");
  }
}

function verifyConstructor(analyzer, apk, className, purpose, inspect) {
  const result = inspect(analyzer, [
    "dex", "code", "--class", className, "--method", "<init>()V", apk,
  ], { encoding: "utf8" });
  if (result.status !== 0 || !/^\.method public constructor <init>\(\)V\s*$/m.test(result.stdout)) {
    throw new Error(`Cannot verify the ${purpose} constructor for ${className} in the Android APK.`);
  }
}

// ML Kit instantiates these classes by name. A release APK can have camera
// permission and all three classes while R8 has removed their constructors.
export function verifyAndroidScanner(analyzer, apk, inspect = spawnSync) {
  for (const registrar of [
    "com.google.mlkit.common.internal.CommonComponentRegistrar",
    "com.google.mlkit.vision.common.internal.VisionCommonRegistrar",
    "com.google.mlkit.vision.barcode.internal.BarcodeRegistrar",
  ]) {
    verifyConstructor(analyzer, apk, registrar, "QR scanner", inspect);
  }
}

export function verifyAndroidWidgets(analyzer, apk, manifest, resources, inspect = spawnSync) {
  // Check the merged manifest and actual DEX. A declaration alone doesn't
  // guarantee the launcher can instantiate the widget from a release build.
  for (const { provider, resource } of widgets) {
    const name = `net.solar.orbits.widgets.${provider}`;
    const receiver = manifest.split("</receiver>").find(block => block.includes(`android:name="${name}"`));
    if (!receiver?.includes('android:name="android.appwidget.action.APPWIDGET_UPDATE"') ||
        !receiver.includes('android:name="android.appwidget.provider"') || !resources.includes(`xml/${resource}`)) {
      throw new Error(`The Android APK is missing widget metadata for ${provider}.`);
    }
    verifyConstructor(analyzer, apk, name, "widget", inspect);
  }
  const picker = "net.solar.orbits.widgets.OrbitWidgetConfiguration";
  if (!manifest.includes(`android:name="${picker}"`) || !manifest.includes('android:name="android.appwidget.action.APPWIDGET_CONFIGURE"')) {
    throw new Error("The Android APK is missing the Orbit widget picker.");
  }
  verifyConstructor(analyzer, apk, picker, "widget", inspect);
}

export function verifyAndroidVpn(analyzer, apk, manifest, inspect = spawnSync) {
  const name = "net.solar.orbits.notifications.SolarBrowserVpn";
  const service = manifest.split(/(?=<service\s)/).find(block => block.includes(`android:name="${name}"`))
    ?.split("</service>")[0];
  if (!service || !["android.permission.BIND_VPN_SERVICE", "android.net.VpnService",
    "android.net.VpnService.SUPPORTS_ALWAYS_ON"].every(value => service.includes(`"${value}"`)) ||
    !/android:foregroundServiceType="(?:systemExempted|0x400|1024)"/.test(service) ||
    !/<meta-data\s(?=[^>]*android:name="android.net.VpnService.SUPPORTS_ALWAYS_ON")[^>]*android:value="false"/.test(service) ||
    !service.includes('android:exported="false"') ||
    !service.includes('android:stopWithTask="true"')) {
    throw new Error("The Android APK is missing the protected browser VPN service.");
  }
  verifyConstructor(analyzer, apk, name, "browser VPN service", inspect);
}

function signAndroidBeta(signer, unsigned, apk) {
  const keystore = process.env.SOLAR_ANDROID_BETA_KEYSTORE;
  const password = process.env.SOLAR_ANDROID_BETA_PASSWORD;
  delete process.env.SOLAR_ANDROID_BETA_KEYSTORE;
  delete process.env.SOLAR_ANDROID_BETA_PASSWORD;
  if (!keystore || !password) throw new Error("Missing Android signing credentials.");
  const temporary = mkdtempSync(join(tmpdir(), "solar-sign-"));
  try {
    const path = join(temporary, "release.p12");
    writeFileSync(path, Buffer.from(keystore, "base64"), { mode: 0o600, flag: "wx" });
    const result = spawnSync(signer, [
      "sign", "--ks", path, "--ks-key-alias", "solar-beta", "--ks-pass", "stdin",
      "--v4-signing-enabled", "false", "--out", apk, unsigned,
    ], { input: password + "\n" });
    if (result.status !== 0) throw new Error("Android signing failed.");
  } finally {
    rmSync(temporary, { recursive: true, force: true });
  }
}

export function main(mode = process.argv[2]) {
  if (!["init-android", "android", "sign-android", "init-ios", "ios-simulator", "ios-device"].includes(mode)) {
    throw new Error("Usage: node scripts/mobile-build.mjs <init-android|android|sign-android|init-ios|ios-simulator|ios-device>");
  }
  const platform = mode.includes("android") ? "android" : "ios";
  const signing = mode === "sign-android";
  if (signing && !publishedMobileChannel(process.env.SOLAR_BUILD_CHANNEL)) {
    throw new Error("Only published beta or stable APKs can be signed.");
  }
  if (!signing) initialize(platform);
  if (mode.startsWith("init-")) return;
  if (mode === "ios-device") {
    tauri(["ios", "dev", "--open", "--host", "--features", "relay-mobile", "--", "--no-default-features"]);
    return;
  }
  if (platform !== "android" && process.env.SOLAR_BUILD_CHANNEL === "release") {
    throw new Error("Stable publication does not include an iOS Simulator archive.");
  }
  const version = JSON.parse(readFileSync(join(root, "package.json"), "utf8")).version;
  const artifact = mobileArtifact(platform, version, {
    channel: process.env.SOLAR_BUILD_CHANNEL,
    source: process.env.SOLAR_SOURCE_COMMIT,
    arch: process.arch,
  });
  const output = join(root, "artifacts/mobile", platform);
  mkdirSync(output, { recursive: true });
  if (platform === "android") {
    const published = publishedMobileChannel(process.env.SOLAR_BUILD_CHANNEL);
    const versionCode = published ? androidVersionCode(process.env.GITHUB_RUN_NUMBER) : undefined;
    if (!signing) {
      const variant = published ? ["--config", JSON.stringify({ bundle: { android: { versionCode } } })] : ["--debug"];
      tauri(["android", "build", "--ci", ...variant, "--apk", "--target", "aarch64", "--features", "relay-mobile", "--", "--no-default-features"]);
      // Only the dedicated signing step has access to the keystore.
      if (published) return;
    }
    const candidates = products(join(android, "app/build/outputs/apk"), published ? "-unsigned.apk" : ".apk")
      .filter(path => basename(dirname(path)) === (published ? "release" : "debug") && !path.includes("androidTest"));
    if (candidates.length !== 1) throw new Error(`Expected one Android APK, found ${candidates.length}.`);
    const apk = join(output, artifact.name);
    const sdk = process.env.ANDROID_HOME || process.env.ANDROID_SDK_ROOT;
    if (!sdk) throw new Error("Set ANDROID_HOME before verifying the Android APK.");
    const tools = join(sdk, "build-tools/36.0.0");
    const signer = join(tools, "apksigner");
    const analyzer = join(sdk, "cmdline-tools/latest/bin/apkanalyzer");
    if (published) {
      signAndroidBeta(signer, candidates[0], apk);
      const certs = spawnSync(signer, ["verify", "--print-certs", apk], { encoding: "utf8" });
      const badging = spawnSync(join(tools, "aapt2"), ["dump", "badging", apk], { encoding: "utf8" });
      if (certs.status !== 0 || badging.status !== 0) throw new Error("Cannot verify signed Android APK.");
      verifyAndroidBeta(certs.stdout, badging.stdout, versionCode, version);
      verifyAndroidScanner(analyzer, apk);
    } else {
      copyFileSync(candidates[0], apk);
      run(signer, ["verify", apk]);
    }
    const manifest = spawnSync(analyzer, ["manifest", "print", apk], { encoding: "utf8" });
    if (manifest.status !== 0 || !["android.permission.INTERNET", "android.permission.CAMERA", ...deliveryPermissions].every(permission => manifest.stdout.includes(`android:name="${permission}"`))) {
      throw new Error("The Android APK is missing Internet, camera, or notification permissions.");
    }
    const resources = spawnSync(join(tools, "aapt2"), ["dump", "resources", "--no-values", apk], {
      encoding: "utf8",
      maxBuffer: 8 * 1024 * 1024,
    });
    if (resources.status !== 0 || !["mipmap/ic_launcher_foreground", "drawable/ic_orbit_alert"].every(icon => resources.stdout.includes(icon))) {
      throw new Error("The Android APK is missing the launcher or Orbit alert icon.");
    }
    verifyAndroidWidgets(analyzer, apk, manifest.stdout, resources.stdout);
    verifyAndroidVpn(analyzer, apk, manifest.stdout);
    recordArtifact(apk, artifact.info);
    console.log(`Installable Android APK: ${apk}`);
  } else {
    const target = process.arch === "arm64" ? "aarch64-sim" : "x86_64";
    tauri(["ios", "build", "--ci", "--debug", "--no-sign", "--target", target, "--features", "relay-mobile", "--", "--no-default-features"], {
      CODE_SIGNING_ALLOWED: "NO", CODE_SIGNING_REQUIRED: "NO",
    });
    const apps = products(join(apple, "build"), ".app");
    if (apps.length !== 1) throw new Error(`Expected one iOS Simulator app, found ${apps.length}.`);
    const check = spawnSync("/usr/libexec/PlistBuddy", ["-c", "Print :CFBundleSupportedPlatforms:0", join(apps[0], "Info.plist")], { encoding: "utf8" });
    if (check.status !== 0 || check.stdout.trim() !== "iPhoneSimulator") throw new Error("The archive must contain an iOS Simulator app.");
    const camera = spawnSync("/usr/libexec/PlistBuddy", ["-c", "Print :NSCameraUsageDescription", join(apps[0], "Info.plist")], { encoding: "utf8" });
    if (camera.status !== 0 || !camera.stdout.trim()) throw new Error("The Simulator app is missing its camera permission description.");
    if (!existsSync(join(apps[0], "Assets.car"))) throw new Error("The Simulator app is missing its icon asset catalog.");
    const archive = join(output, artifact.name);
    run("ditto", ["-c", "-k", "--sequesterRsrc", "--keepParent", apps[0], archive]);
    recordArtifact(archive, artifact.info);
    console.log(`iOS Simulator archive (not an iPhone/TestFlight package): ${archive}`);
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try { main(); } catch (error) { console.error(error.message); process.exitCode = 1; }
}
