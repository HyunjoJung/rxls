"use strict";

const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const zlib = require("node:zlib");

const REPO_ROOT = path.resolve(__dirname, "..", "..", "..");
const FIXTURES_DIR = path.join(REPO_ROOT, "tests", "fixtures");
const XLSM_B64_PATH = path.join(
  REPO_ROOT,
  "bindings",
  "wasm",
  "tests",
  "fixtures",
  "macro-enabled.xlsm.b64"
);

function loadRxls() {
  if (process.env.RXLS_PACKAGE_SPEC) {
    return require(process.env.RXLS_PACKAGE_SPEC);
  }
  return require(path.resolve(__dirname, ".."));
}

function getNativeParityBin() {
  if (process.env.RXLS_NATIVE_PARITY_BIN) {
    return process.env.RXLS_NATIVE_PARITY_BIN;
  }
  const exe = process.platform === "win32" ? "native_parity.exe" : "native_parity";
  return path.join(
    REPO_ROOT,
    "bindings",
    "node",
    "target",
    "debug",
    "examples",
    exe
  );
}

function materializeXlsmFixture(tmpDir) {
  const b64 = fs.readFileSync(XLSM_B64_PATH, "utf-8").replace(/\s+/g, "");
  const outPath = path.join(tmpDir, "macro-enabled.xlsm");
  fs.writeFileSync(outPath, Buffer.from(b64, "base64"));
  return outPath;
}

function makeTempDir(prefix = "rxls-node-test-") {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

/**
 * Parse a standard ZIP archive buffer into a `Map<string, Buffer>` of part names
 * to uncompressed payloads (supporting Stored=0 and Deflate=8 entries) using
 * only Node's built-in `zlib` module.
 * @param {Buffer | Uint8Array} input
 * @returns {Map<string, Buffer>}
 */
function readZipParts(input) {
  const buf = Buffer.isBuffer(input) ? input : Buffer.from(input);
  // Locate EOCD signature 0x06054b50 from end
  const minStart = Math.max(0, buf.length - (22 + 65535));
  let eocd = -1;
  for (let pos = buf.length - 22; pos >= minStart; pos -= 1) {
    if (buf.readUInt32LE(pos) === 0x06054b50) {
      const commentLen = buf.readUInt16LE(pos + 20);
      if (pos + 22 + commentLen === buf.length) {
        eocd = pos;
        break;
      }
    }
  }
  if (eocd < 0) {
    throw new Error("ZIP EOCD not found");
  }
  const entryCount = buf.readUInt16LE(eocd + 10);
  let cursor = buf.readUInt32LE(eocd + 16);
  const parts = new Map();

  for (let i = 0; i < entryCount; i += 1) {
    if (buf.readUInt32LE(cursor) !== 0x02014b50) {
      throw new Error(`invalid central directory header at ${cursor}`);
    }
    const method = buf.readUInt16LE(cursor + 10);
    const compressedSize = buf.readUInt32LE(cursor + 20);
    const nameLen = buf.readUInt16LE(cursor + 28);
    const extraLen = buf.readUInt16LE(cursor + 30);
    const commentLen = buf.readUInt16LE(cursor + 32);
    const localHeaderOffset = buf.readUInt32LE(cursor + 42);
    const name = buf.toString("utf-8", cursor + 46, cursor + 46 + nameLen);
    cursor += 46 + nameLen + extraLen + commentLen;

    if (buf.readUInt32LE(localHeaderOffset) !== 0x04034b50) {
      throw new Error(`invalid local file header for ${name}`);
    }
    const lNameLen = buf.readUInt16LE(localHeaderOffset + 26);
    const lExtraLen = buf.readUInt16LE(localHeaderOffset + 28);
    const dataStart = localHeaderOffset + 30 + lNameLen + lExtraLen;
    const rawSlice = buf.subarray(dataStart, dataStart + compressedSize);
    if (method === 0) {
      parts.set(name, Buffer.from(rawSlice));
    } else if (method === 8) {
      parts.set(name, zlib.inflateRawSync(rawSlice));
    } else {
      throw new Error(`unsupported ZIP compression method ${method} for ${name}`);
    }
  }
  return parts;
}

module.exports = {
  REPO_ROOT,
  FIXTURES_DIR,
  loadRxls,
  getNativeParityBin,
  materializeXlsmFixture,
  makeTempDir,
  readZipParts,
};
