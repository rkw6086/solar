import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

const inspect = new vm.Script(readFileSync(new URL("../crates/solar-tools/src/browser/inspect.js", import.meta.url), "utf8"));

function mixed(src, protocol = "https:", observed = false) {
  const baseURI = protocol + "//example.test/";
  return inspect.runInNewContext({
    URL,
    location: new URL(baseURI),
    solarMixedContentFailure: observed,
    document: {
      baseURI,
      querySelectorAll(selector) {
        if (selector.startsWith("a,")) return [];
        assert.doesNotMatch(selector, /(^|,)a\[/);
        assert.match(selector, /script\[src\]/);
        return [{ getAttribute: key => key === "src" ? src : null }];
      },
    },
  }).mixedContent;
}

test("only report insecure embedded content on a secure page", () => {
  for (const src of ["", "/app.js", "//cdn.test/app.js", "https://cdn.test/app.js",
    "http://localhost:8080/app.js", "http://a.localhost/", "http://127.0.0.1/", "http://[::1]/"]) {
    assert.equal(mixed(src), undefined);
  }
  assert.equal(mixed("http://127.example.test/app.js"), "referenced");
  assert.equal(mixed("http://intranet/app.js"), "referenced");
  assert.equal(mixed("http://intranet/app.js", "http:"), undefined);
  assert.equal(mixed("", "https:", true), "failed");
  assert.equal(mixed("", "http:", true), undefined);
});
