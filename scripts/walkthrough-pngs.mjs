import { readdirSync, readFileSync } from "node:fs";
import { inflateSync } from "node:zlib";
import { join } from "node:path";

function paeth(a, b, c) {
  const p = a + b - c;
  const pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
  return pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
}

export function pngStats(buffer) {
  if (buffer.subarray(0, 8).toString("binary") !== "\x89PNG\r\n\x1a\n") throw new Error("not a PNG");
  let offset = 8, width = 0, height = 0, bit = 0, color = 0;
  const idat = [];
  while (offset < buffer.length) {
    const length = buffer.readUInt32BE(offset);
    const type = buffer.subarray(offset + 4, offset + 8).toString();
    const chunk = buffer.subarray(offset + 8, offset + 8 + length);
    if (type === "IHDR") {
      width = chunk.readUInt32BE(0);
      height = chunk.readUInt32BE(4);
      bit = chunk[8];
      color = chunk[9];
    } else if (type === "IDAT") idat.push(chunk);
    else if (type === "IEND") break;
    offset += 12 + length;
  }
  if (bit !== 8 || (color !== 2 && color !== 6)) throw new Error(`unsupported PNG format ${bit}/${color}`);
  const bpp = color === 6 ? 4 : 3;
  const raw = inflateSync(Buffer.concat(idat));
  const stride = width * bpp;
  let cursor = 0;
  let prev = Buffer.alloc(stride);
  const colors = new Set();
  let first = null, range = 0;
  for (let y = 0; y < height; y++) {
    const filter = raw[cursor++];
    const row = Buffer.from(raw.subarray(cursor, cursor + stride));
    cursor += stride;
    for (let x = 0; x < stride; x++) {
      const left = x >= bpp ? row[x - bpp] : 0;
      const up = prev[x];
      const upLeft = x >= bpp ? prev[x - bpp] : 0;
      if (filter === 1) row[x] = (row[x] + left) & 255;
      else if (filter === 2) row[x] = (row[x] + up) & 255;
      else if (filter === 3) row[x] = (row[x] + Math.floor((left + up) / 2)) & 255;
      else if (filter === 4) row[x] = (row[x] + paeth(left, up, upLeft)) & 255;
      else if (filter !== 0) throw new Error(`unsupported PNG filter ${filter}`);
    }
    prev = row;
    if (y % 8 === 0) {
      for (let x = 0; x < width; x += 8) {
        const i = x * bpp;
        const value = (row[i] << 16) | (row[i + 1] << 8) | row[i + 2];
        colors.add(value);
        if (!first) first = [row[i], row[i + 1], row[i + 2]];
        range = Math.max(range, Math.abs(row[i] - first[0]), Math.abs(row[i + 1] - first[1]), Math.abs(row[i + 2] - first[2]));
      }
    }
  }
  return { width, height, unique: colors.size, range };
}

export function assertWalkthroughPngs(dir) {
  const files = readdirSync(dir).filter(name => name.endsWith(".png")).sort();
  if (!files.length) throw new Error(`no walkthrough PNGs in ${dir}`);
  const blank = [];
  for (const name of files) {
    const stats = pngStats(readFileSync(join(dir, name)));
    if (stats.unique < 8 || stats.range < 12) blank.push(`${name} unique=${stats.unique} range=${stats.range}`);
  }
  if (blank.length) throw new Error(`near-uniform walkthrough images:\n${blank.join("\n")}`);
  return files;
}
