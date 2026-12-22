import assert from "node:assert/strict";
import test from "node:test";
import { isProviderConfigured, isSubscription, providerDescription } from "../types.ts";
import { connectSubscription } from "./subscriptionLogin.ts";

const provider = { kind: "supergrok", id: "grok", models: [] };
const device = { userCode: "EXAMPLE", verificationUrl: "https://auth.x.ai/device", openFailed: true };
const signedIn = { connected: true, pending: false };
const tick = () => new Promise(resolve => setImmediate(resolve));

test("SuperGrok requires sign-in and never advertises a previous custom endpoint", () => {
  const draft = { ...provider, baseUrl: "https://old.example.com" };
  assert.equal(isSubscription(draft.kind), true);
  assert.equal(isProviderConfigured(draft), false);
  assert.equal(isProviderConfigured({ ...draft, connected: true }), true);
  assert.equal(providerDescription(draft), "xAI SuperGrok subscription · experimental");
});

test("device sign-in waits for startup, displays the manual code and discovers models only after approval", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const start = Promise.withResolvers();
  const states = [];
  const calls = [];
  const responses = [start.promise, { pending: true }, signedIn, ["grok-4.6"]];
  const login = connectSubscription(provider, (command, args) => {
    calls.push([command, args]);
    return responses.shift();
  }, new AbortController().signal, state => states.push(state));
  t.mock.timers.tick(10_000);
  await tick();
  assert.deepEqual(calls, [["start_login", { providerId: "grok" }]]);
  start.resolve({ ...device, url: "https://auth.x.ai/device?user_code=EXAMPLE" });
  await tick();
  assert.deepEqual(states, [{ phase: "pending", ...device }]);
  t.mock.timers.tick(1500);
  await tick();
  assert.equal(calls.length, 2);
  t.mock.timers.tick(1500);
  await login;
  assert.deepEqual(calls.slice(1), [
    ["login_status", { providerId: "grok" }],
    ["login_status", { providerId: "grok" }],
    ["discover_models", { id: "grok" }],
  ]);
  assert.equal(states.at(-1).phase, "discovering");
});

test("a late success after cancel cannot trigger discovery", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const status = Promise.withResolvers();
  const stop = new AbortController();
  const calls = [];
  const login = connectSubscription(provider, command => {
    calls.push(command);
    return command === "start_login" ? device : status.promise;
  }, stop.signal, () => {});
  await tick();
  t.mock.timers.tick(1500);
  await tick();
  stop.abort();
  status.resolve(signedIn);
  await login;
  assert.deepEqual(calls, ["start_login", "login_status"]);
});

test("sign-in respects manually selected models and existing browser providers", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  for (const input of [{ ...provider, models: ["my-model"] }, { ...provider, kind: "chatgpt" }, { ...provider, kind: "claude" }]) {
    const calls = [];
    const login = connectSubscription(input, command => {
      calls.push(command);
      return command === "start_login" ? {} : signedIn;
    }, new AbortController().signal, () => {});
    await tick();
    t.mock.timers.tick(1500);
    await login;
    assert.deepEqual(calls, ["start_login", "login_status"]);
  }
});

test("denied sign-in and unavailable model discovery produce distinct messages", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  for (const [status, message] of [[{ pending: false, message: "Access denied" }, /Access denied/], [signedIn, /Signed in to xAI.*enter a model ID/]]) {
    const responses = [device, status, []];
    const login = connectSubscription(provider, () => responses.shift(), new AbortController().signal, () => {});
    await tick();
    t.mock.timers.tick(1500);
    await assert.rejects(login, message);
  }
});
