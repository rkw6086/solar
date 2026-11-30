import assert from "node:assert/strict";
import test from "node:test";
import { attachmentSize, MAX_CHAT_ATTACHMENT_BYTES, MAX_CHAT_ATTACHMENT_TOTAL_BYTES, validateAttachmentSelection } from "./chatAttachmentFiles.ts";

test("attachment selection counts existing drafts and rejects empty or oversized files", () => {
  validateAttachmentSelection([{ name: "notes.txt", size: 20 }], [{ size: 30 }]);
  assert.throws(() => validateAttachmentSelection(Array.from({ length: 8 }, () => ({ name: "notes", size: 1 })), [{ size: 1 }]), /up to 8/);
  assert.throws(() => validateAttachmentSelection([{ name: "empty.txt", size: 0 }], []), /empty/);
  assert.throws(() => validateAttachmentSelection([{ name: "large", size: MAX_CHAT_ATTACHMENT_BYTES + 1 }], []), /too large/);
  assert.throws(() => validateAttachmentSelection([{ name: "third", size: 1 }], [{ size: MAX_CHAT_ATTACHMENT_TOTAL_BYTES }]), /in total/);
});

test("attachment sizes use readable file units", () => {
  assert.equal(attachmentSize(17), "17 B");
  assert.equal(attachmentSize(2048), "2 KB");
  assert.equal(attachmentSize(2 * 1024 * 1024), "2.0 MB");
  assert.equal(attachmentSize(20 * 1024 * 1024), "20 MB");
});
