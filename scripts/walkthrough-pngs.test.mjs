import assert from "node:assert/strict";
import { deflateSync } from "node:zlib";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { assertWalkthroughPngs, pngStats } from "./walkthrough-pngs.mjs";

function crc32(buffer) {
  let crc = ~0;
  for (const byte of buffer) {
    crc ^= byte;
    for (let i = 0; i < 8; i++) crc = (crc >>> 1) ^ (0xedb88320 & -(crc & 1));
  }
  return ~crc >>> 0;
}

function chunk(type, data) {
  const body = Buffer.concat([Buffer.from(type), data]);
  const out = Buffer.alloc(12 + data.length);
  out.writeUInt32BE(data.length, 0);
  body.copy(out, 4);
  out.writeUInt32BE(crc32(body), 8 + data.length);
  return out;
}

function solidPng(width, height, rgb) {
  const raw = Buffer.alloc((width * 3 + 1) * height);
  for (let y = 0; y < height; y++) {
    const row = y * (width * 3 + 1);
    raw[row] = 0;
    for (let x = 0; x < width; x++) {
      raw[row + 1 + x * 3] = rgb[0];
      raw[row + 2 + x * 3] = rgb[1];
      raw[row + 3 + x * 3] = rgb[2];
    }
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = 2;
  return Buffer.concat([
    Buffer.from("\x89PNG\r\n\x1a\n", "binary"),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

test("near-uniform screenshots are detected as blank", () => {
  const stats = pngStats(solidPng(32, 24, [17, 18, 23]));
  assert.equal(stats.unique, 1);
  assert.equal(stats.range, 0);
  assert.ok(stats.unique < 8);
});

test("committed walkthrough screenshots are not blank", () => {
  const files = assertWalkthroughPngs(fileURLToPath(new URL("../docs/redesign/walkthrough/", import.meta.url)));
  assert.ok(files.includes("02-onboarding-welcome.png"));
  assert.ok(files.includes("10-sidebar-orbits-dark.png"));
});
