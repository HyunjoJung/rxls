"use strict";

const fs = require("node:fs");
const path = require("node:path");
const { RxlsError } = require("./errors.cjs");

let cachedBinding = null;

function isLinuxGlibc() {
  if (typeof process.report?.getReport === "function") {
    try {
      const report = process.report.getReport();
      if (report && report.header) {
        return Boolean(report.header.glibcVersionRuntime);
      }
    } catch {
      // Fall through to ELF interpreter fallback check.
    }
  }
  // Fallback when process.report is unavailable: check standard glibc loader paths.
  return (
    fs.existsSync("/lib/x86_64-linux-gnu/libc.so.6") ||
    fs.existsSync("/lib/aarch64-linux-gnu/libc.so.6") ||
    fs.existsSync("/lib64/ld-linux-x86-64.so.2") ||
    fs.existsSync("/lib/ld-linux-aarch64.so.1")
  );
}

/**
 * Resolve the target triple and optional package name for the current host.
 * @returns {{ triple: string; pkgName: string }}
 */
function resolvePlatformTarget() {
  const { platform, arch } = process;
  if (platform === "linux") {
    if (!isLinuxGlibc()) {
      throw new RxlsError(
        `Unsupported Linux libc on ${platform}-${arch}; prebuilt @rxls/node binaries require glibc >= 2.28 (musl is not supported)`,
        { kind: "unsupported_platform", location: "binding" }
      );
    }
    if (arch === "x64") {
      return {
        triple: "linux-x64-gnu",
        pkgName: "@rxls/node-linux-x64-gnu",
      };
    }
    if (arch === "arm64") {
      return {
        triple: "linux-arm64-gnu",
        pkgName: "@rxls/node-linux-arm64-gnu",
      };
    }
  } else if (platform === "darwin") {
    if (arch === "x64") {
      return { triple: "darwin-x64", pkgName: "@rxls/node-darwin-x64" };
    }
    if (arch === "arm64") {
      return { triple: "darwin-arm64", pkgName: "@rxls/node-darwin-arm64" };
    }
  } else if (platform === "win32") {
    if (arch === "x64") {
      return {
        triple: "win32-x64-msvc",
        pkgName: "@rxls/node-win32-x64-msvc",
      };
    }
  }
  throw new RxlsError(
    `Unsupported platform ${platform}-${arch}; supported targets are linux-x64-gnu, linux-arm64-gnu, darwin-x64, darwin-arm64, and win32-x64-msvc`,
    { kind: "unsupported_platform", location: "binding" }
  );
}

/**
 * Load and cache the native N-API binding for the current platform.
 */
function loadNative() {
  if (cachedBinding !== null) {
    return cachedBinding;
  }
  const { triple, pkgName } = resolvePlatformTarget();
  const loadErrors = [];

  // 1. Prefer the installed platform optionalDependency package.
  try {
    cachedBinding = require(pkgName);
    return cachedBinding;
  } catch (err) {
    loadErrors.push(`${pkgName}: ${err && err.message ? err.message : String(err)}`);
  }

  // 2. Fallback to an in-tree development build (`bindings/node/rxls.<triple>.node`).
  const localFile = path.join(__dirname, "..", `rxls.${triple}.node`);
  if (fs.existsSync(localFile)) {
    try {
      cachedBinding = require(localFile);
      return cachedBinding;
    } catch (err) {
      loadErrors.push(`${localFile}: ${err && err.message ? err.message : String(err)}`);
    }
  }

  throw new RxlsError(
    `Failed to load native addon for ${triple}. Ensure ${pkgName} is installed (details: ${loadErrors.join("; ")})`,
    { kind: "binding_load_failed", location: "binding" }
  );
}

module.exports = {
  loadNative,
  resolvePlatformTarget,
};
