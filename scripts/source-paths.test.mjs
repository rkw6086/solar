import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const source = fileURLToPath(new URL("../src/", import.meta.url));

function sourceFiles(directory) {
  return fs.readdirSync(directory, { withFileTypes: true }).flatMap(entry => {
    const filename = path.join(directory, entry.name);
    return entry.isDirectory() ? sourceFiles(filename) : entry.isFile() ? [filename] : [];
  });
}

test("frontend modules resolve unambiguously on case-insensitive filesystems", () => {
  const modules = new Map();
  for (const filename of sourceFiles(source)) {
    if (!/\.(?:[cm]?[jt]s|[jt]sx)$/.test(filename) || filename.endsWith(".d.ts")) continue;
    const relative = path.relative(source, filename);
    // TypeScript tries .ts before .tsx for an extensionless import. Two names
    // with the same folded stem can select different modules on macOS/Windows.
    const key = relative.replace(/\.(?:[cm]?[jt]s|[jt]sx)$/, "").toLowerCase();
    assert.equal(modules.has(key), false,
      `${relative} conflicts with ${modules.get(key)} on macOS and Windows`);
    modules.set(key, relative);
  }
});
