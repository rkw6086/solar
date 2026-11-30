import assert from "node:assert/strict";
import test from "node:test";
import { ChatAttachmentPreviewStore } from "./chatAttachmentPreview.ts";

const textFile = (name = "notes.txt") => ({ name, dataBase64: btoa("Private notes") });

test("attachments are scoped to their conversation and sent files cannot be discarded", () => {
  const store = new ChatAttachmentPreviewStore();
  const [file] = store.stage("a", [textFile()]);
  assert.throws(() => store.commit("b", [file.id]), /Choose these files again/);
  assert.deepEqual(store.commit("a", [file.id]), [file]);
  store.discard("a", file.id);
  assert.throws(() => store.commit("a", [file.id]), /Choose these files again/);
  assert.equal(JSON.stringify(file).includes("Private notes"), false);
});

test("images use typed previews without storing their bytes in message metadata", () => {
  const store = new ChatAttachmentPreviewStore();
  const [file] = store.stage("a", [{ name: "image.png", dataBase64: btoa("\x89PNG\r\n\x1a\nfixture") }]);
  assert.equal(file.kind, "image");
  assert.equal(file.mimeType, "image/png");
  assert.match(store.preview("a", file.id), /^data:image\/png;base64,/);
  assert.equal(store.preview("b", file.id), null);
  assert.equal("dataBase64" in file, false);
  store.discard("a", file.id);
  assert.equal(store.preview("a", file.id), null);
});

test("failed batches and send attempts do not consume staged attachments", () => {
  const store = new ChatAttachmentPreviewStore();
  const [file] = store.stage("a", [textFile()]);
  assert.throws(() => store.stage("a", [textFile(), { name: "data.bin", dataBase64: btoa("\x00\x01\x02") }]), /Use PNG/);
  assert.throws(() => store.commit("a", [file.id, "missing"]), /Choose these files again/);
  assert.throws(() => store.commit("a", [file.id, file.id]), /different files/);
  assert.equal(store.commit("a", [file.id]).length, 1);
  store.clear();
  assert.equal(store.preview("a", file.id), null);
});
