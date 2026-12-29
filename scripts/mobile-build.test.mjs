import assert from "node:assert/strict";
import test from "node:test";
import { androidDeliveryManifest, androidSdkConfiguration, androidVersionCode, mobileArtifact, publishedMobileChannel, verifyAndroidBeta, verifyAndroidScanner, verifyAndroidVpn, verifyAndroidWidgets } from "./mobile-build.mjs";

test("the signed APK must retain each QR scanner registrar's public no-argument constructor", () => {
  const found = { status: 0, stdout: ".method public constructor <init>()V\n    .registers 1\n.end method\n" };
  const classes = [];
  verifyAndroidScanner("apkanalyzer", "signed.apk", (command, args) => {
    assert.equal(command, "apkanalyzer");
    assert.deepEqual(args, ["dex", "code", "--class", args[3], "--method", "<init>()V", "signed.apk"]);
    classes.push(args[3]);
    return found;
  });
  assert.deepEqual(classes, [
    "com.google.mlkit.common.internal.CommonComponentRegistrar",
    "com.google.mlkit.vision.common.internal.VisionCommonRegistrar",
    "com.google.mlkit.vision.barcode.internal.BarcodeRegistrar",
  ]);
  for (const missing of classes) {
    assert.throws(() => verifyAndroidScanner("apkanalyzer", "signed.apk", (_, args) =>
      args[3] === missing ? { status: 1, stdout: "" } : found), /QR scanner constructor/);
  }
  assert.throws(() => verifyAndroidScanner("apkanalyzer", "signed.apk", () =>
    ({ status: 0, stdout: ".method private constructor <init>()V" })), /QR scanner constructor/);
});

test("Android release codes increase across published runs without changing the desktop version", () => {
  const code = androidVersionCode("71");
  assert.ok(code > 1_000_009);
  assert.equal(androidVersionCode("71"), code);
  assert.equal(androidVersionCode("72"), code + 1);
  for (const invalid of [undefined, "", "0", "-1", "1.1", "2e3", "2100000000"]) {
    assert.throws(() => androidVersionCode(invalid), /run number/);
  }
});

test("published Android APKs require one known signer, the installed app ID, version name and release mode", () => {
  const cert = "Signer #1 certificate SHA-256 digest: 98a639ba7d89b9dad53ec9cf8d29f9142ca965300214450a1ed6b2d4ee2a5642\n";
  const code = androidVersionCode("72");
  const info = `package: name='net.solar.orbits' versionCode='${code}' versionName='1.0.9'\n`;
  verifyAndroidBeta(cert, info, code, "1.0.9");
  for (const wrong of ["", cert.replace("98a6", "1234"), cert + cert.replace("#1", "#2")]) {
    assert.throws(() => verifyAndroidBeta(wrong, info, code, "1.0.9"), /certificate/);
  }
  assert.throws(() => verifyAndroidBeta(cert, info.replace("orbits", "orbits.beta"), code, "1.0.9"), /package ID/);
  assert.throws(() => verifyAndroidBeta(cert, info, code + 1, "1.0.9"), /version code/);
  assert.throws(() => verifyAndroidBeta(cert, info.replace("1.0.9", "1.0.8"), code, "1.0.9"), /version name/);
  assert.throws(() => verifyAndroidBeta(cert, info + "application-debuggable\n", code, "1.0.9"), /release mode/);
});

test("Android initialization pins only SDK fields and preserves generated project settings", () => {
  const source = "android {\n    compileSdk = 37\n    defaultConfig {\n        targetSdk = 37\n        minSdk = 24\n        applicationId = \"net.solar.orbits\"\n    }\n}\n";
  const configured = androidSdkConfiguration(source);
  assert.equal(configured, source.replaceAll("= 37", "= 36"));
  assert.equal(androidSdkConfiguration(configured), configured);
});

test("an unexpected Android project template fails instead of silently building with different SDK settings", () => {
  assert.throws(() => androidSdkConfiguration("compileSdk = 37\n"), /targetSdk/);
  assert.throws(() => androidSdkConfiguration("compileSdk = 37\ncompileSdk = 37\ntargetSdk = 37\n"), /compileSdk/);
  assert.throws(() => androidSdkConfiguration("", 0), /valid Android SDK/);
});

test("Android delivery adds opt-in notification components exactly once", () => {
  const original = '<manifest><application android:icon="@mipmap/ic_launcher"><activity /></application></manifest>';
  const configured = androidDeliveryManifest(original);
  assert.equal(androidDeliveryManifest(configured), configured);
  assert.match(configured, /android\.permission\.POST_NOTIFICATIONS/);
  assert.match(configured, /android\.permission\.FOREGROUND_SERVICE_REMOTE_MESSAGING/);
  assert.match(configured, /android:foregroundServiceType="remoteMessaging"[\s\S]+android:stopWithTask="true"/);
  assert.match(configured, /android:authorities="\$\{applicationId\}\.orbit-sounds"/);
  assert.match(configured, /<activity \/>/);
  assert.throws(() => androidDeliveryManifest("<manifest/>"), /generated Android application/);
});

test("the per-browser VPN is opt-in, bound by Android and available in the signed APK", () => {
  const source = androidDeliveryManifest("<manifest><application></application></manifest>");
  assert.equal(androidDeliveryManifest(source), source);
  assert.match(source, /<queries>[\s\S]*?android.intent.category.BROWSABLE[\s\S]*?android:scheme="https"/);
  assert.doesNotMatch(source, /QUERY_ALL_PACKAGES/);
  assert.match(source, /android.permission.FOREGROUND_SERVICE_SYSTEM_EXEMPTED/);
  assert.match(source, /android.permission.ACCESS_NETWORK_STATE/);
  const merged = source.replaceAll('android:name=".notifications.', 'android:name="net.solar.orbits.notifications.')
    .replace('android:foregroundServiceType="systemExempted"', 'android:foregroundServiceType="0x400"');
  const verify = (manifest, status = 0) => verifyAndroidVpn("apkanalyzer", "solar.apk", manifest, (_, args) => {
    assert.equal(args[3], "net.solar.orbits.notifications.SolarBrowserVpn");
    return { status, stdout: ".method public constructor <init>()V\n" };
  });
  verify(merged);
  for (const missing of ["0x400", "BIND_VPN_SERVICE", 'android:value="false"', 'android:name="android.net.VpnService"']) {
    assert.throws(() => verify(merged.replace(missing, "")), /browser VPN service/);
  }
  assert.throws(() => verify(merged.replaceAll('android:exported="false"', 'android:exported="true"')), /browser VPN service/);
  assert.throws(() => verify(merged, 1), /VPN service constructor/);
});

test("the Sun and Orbit register separately and only the Orbit picker is exported", () => {
  const manifest = androidDeliveryManifest("<manifest><application></application></manifest>");
  const receivers = manifest.match(/<receiver\b[\s\S]*?<\/receiver>/g);
  assert.equal(receivers.length, 2);
  for (const type of ["Sun", "Orbit"]) {
    const receiver = receivers.find(block => block.includes(`android:name=".widgets.${type}WidgetProvider"`));
    const resource = "solar_widget_" + type.toLowerCase();
    assert.ok(receiver.includes(`android:label="@string/${resource}"`));
    assert.ok(receiver.includes('android:enabled="true"'));
    assert.ok(receiver.includes('android:exported="false"'));
    assert.ok(receiver.includes('android:name="android.appwidget.action.APPWIDGET_UPDATE"'));
    assert.ok(receiver.includes(`android:name="android.appwidget.provider" android:resource="@xml/${resource}"`));
    const restored = androidDeliveryManifest(manifest.replace(receiver, ""));
    assert.equal(restored.match(/<receiver\b/g).length, 2);
    assert.ok(restored.includes(receiver));
  }
  const [picker] = manifest.match(/<activity\b[\s\S]*?<\/activity>/g);
  assert.ok(picker.includes('android:name=".widgets.OrbitWidgetConfiguration"'));
  assert.ok(picker.includes('android:label="@string/solar_widget_configure"'));
  assert.ok(picker.includes('android:exported="true"'));
  assert.ok(picker.includes('android:theme="@style/SolarWidgetTheme"'));
  assert.ok(picker.includes('android:name="android.appwidget.action.APPWIDGET_CONFIGURE"'));
});

test("Android packaging requires both providers, their XML resources and the configuration activity", () => {
  const manifest = androidDeliveryManifest("<manifest><application></application></manifest>")
    .replaceAll('android:name=".widgets.', 'android:name="net.solar.orbits.widgets.');
  const resources = "xml/solar_widget_sun\nxml/solar_widget_orbit";
  const classes = ["SunWidgetProvider", "OrbitWidgetProvider", "OrbitWidgetConfiguration"];
  function verify(xml, table, missingClass) {
    verifyAndroidWidgets("apkanalyzer", "signed.apk", xml, table, (_, args) =>
      args[3] === `net.solar.orbits.widgets.${missingClass}` ? { status: 1 } :
        { status: 0, stdout: ".method public constructor <init>()V\n" });
  }
  verify(manifest, resources);
  for (const name of classes) {
    assert.throws(() => verify(manifest.replace(name, ""), resources), /widget/);
    assert.throws(() => verify(manifest, resources, name), /widget constructor/);
  }
  for (const resource of resources.split("\n")) {
    assert.throws(() => verify(manifest, resource), /widget metadata/);
  }
  assert.throws(() => verify(manifest.replace("APPWIDGET_UPDATE", "OTHER"), resources), /widget metadata/);
  assert.throws(() => verify(manifest.replace("APPWIDGET_CONFIGURE", "OTHER"), resources), /widget picker/);
});

test("release mobile archives identify the same source and target as desktop packages", () => {
  const source = "a".repeat(40);
  const beta = { channel: "beta", source, arch: "arm64" };
  const android = mobileArtifact("android", "1.0.9", beta);
  const ios = mobileArtifact("ios", "1.0.9", beta);
  assert.deepEqual(android, {
    name: "Solar_beta_" + source + "_android-arm64.apk",
    info: { version: "1.0.9", source, channel: "beta", target: "aarch64-linux-android", signed: true,
      packages: ["Solar_beta_" + source + "_android-arm64.apk"] },
  });
  assert.deepEqual(ios, {
    name: "Solar_beta_" + source + "_ios-simulator.zip",
    info: { version: "1.0.9", source, channel: "beta", target: "aarch64-apple-ios-sim", signed: false,
      packages: ["Solar_beta_" + source + "_ios-simulator.zip"] },
  });
  assert.throws(() => mobileArtifact("ios", "1.0.9", { ...beta, arch: "x64" }), /ARM64/);
  assert.throws(() => mobileArtifact("android", "1.0.9", { ...beta, source: "" }), /source commit/);
  assert.deepEqual(mobileArtifact("android", "1.0.9", {}), { name: "Solar-Relay-beta-1.0.9-arm64.apk" });
  const stable = mobileArtifact("android", "2.0.0", { channel: "release", source, arch: "x64" });
  assert.deepEqual(stable, {
    name: "Solar_2.0.0_android-arm64.apk",
    info: { version: "2.0.0", source, channel: "release", target: "aarch64-linux-android", signed: true,
      packages: ["Solar_2.0.0_android-arm64.apk"] },
  });
  assert.equal(publishedMobileChannel("release"), true);
  assert.equal(publishedMobileChannel("beta"), true);
  assert.equal(publishedMobileChannel("ci"), false);
  assert.throws(() => mobileArtifact("ios", "2.0.0", { channel: "release", source, arch: "arm64" }), /iOS Simulator/);
  assert.throws(() => mobileArtifact("android", "2.0.0", { channel: "release", source: "", arch: "x64" }), /source commit/);
});
