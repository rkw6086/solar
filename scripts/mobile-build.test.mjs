import assert from "node:assert/strict";
import test from "node:test";
import { androidSdkConfiguration } from "./mobile-build.mjs";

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
