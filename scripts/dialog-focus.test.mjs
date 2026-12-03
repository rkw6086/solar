import test from "node:test";
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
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

test("dialog focus survives React refreshes, stacked progress, and real open/close transitions", async t => {
  const chrome = await findChrome();
  if (!chrome) return t.skip("Set SOLAR_CHROME to run the browser focus regression.");
  const dir = await mkdtemp(join(tmpdir(), "solar-dialog-test-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  await build({ configFile: false, logLevel: "error", publicDir: false, esbuild: { jsx: "automatic" },
    define: { "process.env.NODE_ENV": '"development"' }, build: { outDir: dir, lib: {
      entry: fileURLToPath(new URL("./fixtures/dialog-focus.tsx", import.meta.url)),
      formats: ["iife"], name: "DialogFocusCheck", fileName: () => "check.js", cssFileName: "check",
    } },
  });
  const html = join(dir, "index.html");
  await writeFile(html, '<meta charset="utf-8"><link rel="stylesheet" href="check.css"><div id="root"></div><script src="check.js"></script>');
  const { stdout } = await promisify(execFile)(chrome, ["--headless", "--disable-gpu",
    "--disable-background-networking", "--no-first-run", "--user-data-dir=" + join(dir, "profile"),
    "--dump-dom", pathToFileURL(html).href], { timeout: 30_000, maxBuffer: 2_000_000 });
  assert.equal(stdout.match(/data-focus-result="([^"]*)"/)?.[1], "passed", stdout.slice(-1800));
});
