import assert from "node:assert/strict";
import test from "node:test";
import { androidDeliveryManifest, androidSdkConfiguration, mobileArtifact } from "./mobile-build.mjs";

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
  assert.match(configured, /android:authorities="\$\{applicationId\}\.sprite-sounds"/);
  assert.match(configured, /<activity \/>/);
  assert.throws(() => androidDeliveryManifest("<manifest/>"), /generated Android application/);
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
});
