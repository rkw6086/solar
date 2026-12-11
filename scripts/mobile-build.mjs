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
// these beta builds. Keep generated projects reproducible rather than editing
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
            android:authorities="\${applicationId}.sprite-sounds"
            android:exported="false"
            android:grantUriPermissions="true">
            <meta-data
                android:name="android.support.FILE_PROVIDER_PATHS"
                android:resource="@xml/sprite_chimes" />
        </provider>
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

export function mobileArtifact(platform, version, { channel, source, arch }) {
  const isAndroid = platform === "android";
  if (channel !== "beta") {
    return { name: isAndroid ? `Solar-Relay-beta-${version}-arm64.apk` : `Solar-Relay-simulator-${version}.zip` };
  }
  if (!/^[0-9a-f]{40}$/.test(source ?? "") || /^0+$/.test(source) || (!isAndroid && arch !== "arm64")) {
    throw new Error("Mobile beta publication requires a verified source commit and an ARM64 build.");
  }
  const name = `Solar_beta_${source}_${isAndroid ? "android-arm64.apk" : "ios-simulator.zip"}`;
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

export function main(mode = process.argv[2]) {
  if (!["init-android", "android", "init-ios", "ios-simulator", "ios-device"].includes(mode)) {
    throw new Error("Usage: node scripts/mobile-build.mjs <init-android|android|init-ios|ios-simulator|ios-device>");
  }
  const platform = mode.includes("android") ? "android" : "ios";
  initialize(platform);
  if (mode.startsWith("init-")) return;
  if (mode === "ios-device") {
    tauri(["ios", "dev", "--open", "--host", "--features", "relay-mobile", "--", "--no-default-features"]);
    return;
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
    // Debug APKs carry a local testing signature and are directly installable.
    // Release/store signing is a separate, explicit publishing step.
    tauri(["android", "build", "--ci", "--debug", "--apk", "--target", "aarch64", "--features", "relay-mobile", "--", "--no-default-features"]);
    const candidates = products(join(android, "app/build/outputs/apk"), ".apk").filter(path => path.includes("debug") && !path.includes("androidTest"));
    if (candidates.length !== 1) throw new Error(`Expected one Android beta APK, found ${candidates.length}.`);
    const apk = join(output, artifact.name);
    copyFileSync(candidates[0], apk);
    const sdk = process.env.ANDROID_HOME || process.env.ANDROID_SDK_ROOT;
    if (!sdk) throw new Error("Set ANDROID_HOME before verifying the beta APK.");
    run(join(sdk, "build-tools/36.0.0/apksigner"), ["verify", apk]);
    const manifest = spawnSync(join(sdk, "cmdline-tools/latest/bin/apkanalyzer"), ["manifest", "permissions", apk], { encoding: "utf8" });
    if (manifest.status !== 0 || !["android.permission.INTERNET", "android.permission.CAMERA", ...deliveryPermissions].every(permission => manifest.stdout.includes(permission))) {
      throw new Error("The beta APK is missing Internet, camera, or notification permissions.");
    }
    const resources = spawnSync(join(sdk, "build-tools/36.0.0/aapt2"), ["dump", "resources", "--no-values", apk], {
      encoding: "utf8",
      maxBuffer: 8 * 1024 * 1024,
    });
    if (resources.status !== 0 || !["mipmap/ic_launcher_foreground", "drawable/ic_sprite_alert"].every(icon => resources.stdout.includes(icon))) {
      throw new Error("The beta APK is missing the launcher or Sprite alert icon.");
    }
    recordArtifact(apk, artifact.info);
    console.log(`Installable Android beta: ${apk}`);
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
