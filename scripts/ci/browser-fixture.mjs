import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { access, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { promisify } from "node:util";
import { build } from "vite";

// No browser download. Set SOLAR_CHROME to a Chromium binary on other platforms.
async function findChrome() {
  if (process.env.SOLAR_CHROME) return process.env.SOLAR_CHROME;
  for (const path of ["/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/chromium-browser",
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"]) {
    try { await access(path); return path; } catch { /* try the next installed browser */ }
  }
}

export async function runBrowserFixture(t, entry, virtualTimeMs = 0) {
  const chrome = await findChrome();
  if (!chrome) return t.skip("Set SOLAR_CHROME to run the browser regression.");
  const dir = await mkdtemp(join(tmpdir(), "solar-browser-test-"));
  // Chromium helpers may finish their final profile writes after the browser exits.
  t.after(() => rm(dir, { recursive: true, force: true, maxRetries: 6, retryDelay: 100 }));
  await build({ configFile: false, logLevel: "error", publicDir: false, esbuild: { jsx: "automatic" },
    define: { "process.env.NODE_ENV": '"development"' }, build: { outDir: dir, lib: {
      entry: fileURLToPath(entry),
      formats: ["iife"], name: "SolarBrowserCheck", fileName: () => "check.js", cssFileName: "check",
    } },
  });
  const html = join(dir, "index.html");
  await writeFile(html, '<meta charset="utf-8"><link rel="stylesheet" href="check.css"><div id="root"></div><script src="check.js"></script>');
  if (["frames", "gestures", "touch"].includes(virtualTimeMs)) return runWithFrames(chrome, dir, html, virtualTimeMs);
  const { stdout } = await promisify(execFile)(chrome, ["--headless", "--disable-gpu",
    ...(virtualTimeMs ? ["--virtual-time-budget=" + virtualTimeMs] : []),
    "--disable-background-networking", "--no-first-run", "--user-data-dir=" + join(dir, "profile"),
    "--dump-dom", pathToFileURL(html).href], { timeout: 30_000, maxBuffer: 2_000_000 });
  assert.equal(stdout.match(/data-test-result="([^"]*)"/)?.[1], "passed", stdout.slice(-1800));
}

// Scroll events, ResizeObserver and animation frames use the compositor's
// clock. --dump-dom can advance JS timers past those frames. Use Chromium's
// private debugging pipe for layout tests; it opens no listening port.
async function runWithFrames(chrome, dir, html, mode) {
  const child = spawn(chrome, ["--headless", "--disable-gpu", "--remote-debugging-pipe",
    "--disable-background-networking", "--no-first-run", "--user-data-dir=" + join(dir, "profile"), "about:blank"],
    { stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"] });
  let id = 0, buffer = "", closed = false;
  const pending = new Map();
  const end = new Promise(resolve => { child.once("exit", resolve); child.once("error", resolve); });
  function stopCalls() {
    closed = true;
    for (const call of pending.values()) call.reject(new Error("Chromium debugging pipe closed"));
    pending.clear();
  }
  void end.then(stopCalls);
  child.stdio[3].on("error", stopCalls);
  child.stdio[4].on("error", stopCalls);
  function send(method, params = {}, sessionId) {
    if (closed) return Promise.reject(new Error("Chromium debugging pipe closed"));
    const key = ++id;
    return new Promise((resolve, reject) => {
      pending.set(key, { resolve, reject });
      child.stdio[3].write(JSON.stringify({ id: key, method, params, sessionId }) + "\0");
    });
  }
  child.stdio[4].setEncoding("utf8").on("data", chunk => {
    buffer += chunk;
    let boundary;
    while ((boundary = buffer.indexOf("\0")) >= 0) {
      const response = JSON.parse(buffer.slice(0, boundary));
      buffer = buffer.slice(boundary + 1);
      const call = pending.get(response.id);
      if (!call) continue;
      pending.delete(response.id);
      if (response.error) call.reject(new Error(response.error.message));
      else call.resolve(response.result);
    }
  });
  let timer;
  try {
    const test = async () => {
      const target = await send("Target.createTarget", { url: pathToFileURL(html).href });
      const { sessionId } = await send("Target.attachToTarget", { targetId: target.targetId, flatten: true });
      if (mode === "touch") await send("Emulation.setTouchEmulationEnabled", { enabled: true }, sessionId);
      while (true) {
        const result = await send("Runtime.evaluate", { expression: "document.body?.dataset.testResult", returnByValue: true }, sessionId);
        if (result.result.value) return result.result.value;
        // A synthetic .click() must never grant a clipboard gesture. Permit
        // only these keys in opt-in fixtures that mock the device clipboard.
        if (mode === "gestures" || mode === "touch") {
          const pending = await send("Runtime.evaluate", { expression: "document.body?.dataset.testKey", returnByValue: true }, sessionId);
          const key = pending.result.value;
          if (key) {
            assert.ok(["Enter", "c", "v"].includes(key));
            const windowsVirtualKeyCode = key === "Enter" ? 13 : key.toUpperCase().charCodeAt(0);
            for (const type of [key === "Enter" ? "keyDown" : "rawKeyDown", "keyUp"]) {
              await send("Input.dispatchKeyEvent", { type, key, windowsVirtualKeyCode, modifiers: key === "Enter" ? 0 : 2,
                ...(type === "keyDown" && { text: "\r" }) }, sessionId);
            }
            await send("Runtime.evaluate", { expression: "delete document.body.dataset.testKey" }, sessionId);
          }
        }
        // Synthetic PointerEvents cannot exercise the compositor's native
        // pan, pointer cancellation, or compatibility click after a tap.
        if (mode === "touch") {
          const pending = await send("Runtime.evaluate", { expression: "document.body?.dataset.testTouch", returnByValue: true }, sessionId);
          if (pending.result.value) {
            const { kind, x, y } = JSON.parse(pending.result.value);
            assert.ok(["tap", "swipe"].includes(kind) && Number.isFinite(x) && Number.isFinite(y));
            const touch = (type, i) => send("Input.dispatchTouchEvent", {
              type, touchPoints: type === "touchEnd" ? [] : [{ x: x - 9 * i, y: y - 10 * i }],
            }, sessionId);
            await touch("touchStart", 0);
            if (kind === "swipe") for (let i = 1; i <= 5; i++) await touch("touchMove", i);
            await touch("touchEnd");
            await send("Runtime.evaluate", { expression: "delete document.body.dataset.testTouch" }, sessionId);
          }
        }
        await new Promise(resolve => setTimeout(resolve, 50));
      }
    };
    const result = await Promise.race([test(), end.then(() => { throw new Error("Chromium exited before the fixture finished"); }),
      new Promise((_, reject) => { timer = setTimeout(() => reject(new Error("Timed out waiting for real browser frames")), 30_000); })]);
    assert.equal(result, "passed");
  } finally {
    clearTimeout(timer);
    stopCalls();
    child.kill();
    await end;
  }
}
