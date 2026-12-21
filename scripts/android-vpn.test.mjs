import test from "node:test";
import { runBrowserFixture } from "./ci/browser-fixture.mjs";

test("Android browser VPN follows the chosen Sprite and browser, supports cancellation and offline Stop, and stays off iOS", t =>
  runBrowserFixture(t, new URL("./fixtures/android-vpn.tsx", import.meta.url), "frames"));
