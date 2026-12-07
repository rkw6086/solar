import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import ts from "typescript";

const source = await readFile(new URL("./projectLocation.ts", import.meta.url), "utf8");
const js = ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext } }).outputText;
const { previewProjectLocation, previewRepository } = await import(`data:text/javascript;base64,${Buffer.from(js).toString("base64")}`);

test("preview names projects after their selected folder without claiming Git detection", () => {
  assert.deepEqual(previewProjectLocation(" /Users/sam/Project Folder/ "), { directory: "/Users/sam/Project Folder", name: "Project Folder", isGitRoot: false });
  assert.equal(previewProjectLocation("C:\\Work\\Solar\\").name, "Solar");
});

test("preview rejects unnamed roots and dot folders", () => {
  for (const directory of ["", " ", "/", ".", "..", "C:\\"]) {
    assert.throws(() => previewProjectLocation(directory));
  }
});


test("preview accepts HTTPS and SSH repo names and excludes credential-bearing URLs", () => {
  for (const url of ["https://git.example/team/solar.git", "ssh://git@git.example:22/team/solar.git", "git@git.example:team/solar.git"])
    assert.deepEqual(previewRepository(url), { name: "solar", gitUrl: url, directory: "" });
  for (const url of ["https://test:fixture@git.example/team/solar.git", "https://fixture@git.example/team/solar.git",
    "https://git.example/team/solar.git?key=fixture", "file:///tmp/solar.git", "", "https://example.test/"])
    assert.throws(() => previewRepository(url));
});
