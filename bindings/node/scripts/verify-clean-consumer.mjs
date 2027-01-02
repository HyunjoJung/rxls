#!/usr/bin/env node
/**
 * Clean consumer smoke verification for packed npm tarballs (`@rxls/node` + platform
 * `@rxls/node-<triple>`).
 *
 * Strips cargo/rustc from PATH so every check proves zero runtime Rust
 * dependency, validates tarball hygiene via Node's built-in `zlib` (no external
 * `tar` dependency), installs the packed tarballs into an isolated project
 * directory, and runs CJS, ESM, strict TypeScript (`tsc --strict
 * --skipLibCheck false` for both ESM NodeNext and CJS NodeNext with
 * `esModuleInterop: false` + compiled CJS execution), and the full binding +
 * native parity test suite.
 */

import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import zlib from "node:zlib";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const BINDING_ROOT = path.resolve(__dirname, "..");

function parseArgs(argv) {
  const args = {
    mainTarball: null,
    platformTarball: null,
    oracleBin: null,
    tscBin: null,
    typesDir: null,
    keepDir: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (token === "--main-tarball") args.mainTarball = path.resolve(argv[++i]);
    else if (token === "--platform-tarball")
      args.platformTarball = path.resolve(argv[++i]);
    else if (token === "--oracle-bin") args.oracleBin = path.resolve(argv[++i]);
    else if (token === "--tsc-bin") args.tscBin = path.resolve(argv[++i]);
    else if (token === "--types-dir") args.typesDir = path.resolve(argv[++i]);
    else if (token === "--keep-dir") args.keepDir = true;
    else throw new Error(`unknown argument: ${token}`);
  }
  if (!args.mainTarball || !args.platformTarball) {
    throw new Error("--main-tarball and --platform-tarball are required");
  }
  return args;
}

function stripRustFromPath(rawPath) {
  const sep = path.delimiter;
  const parts = (rawPath || "").split(sep).filter(Boolean);
  const kept = [];
  for (const dir of parts) {
    const lower = dir.toLowerCase();
    if (lower.includes(".cargo") || lower.includes(".rustup")) {
      continue;
    }
    const hasCargo =
      fs.existsSync(path.join(dir, "cargo")) ||
      fs.existsSync(path.join(dir, "cargo.exe")) ||
      fs.existsSync(path.join(dir, "rustc")) ||
      fs.existsSync(path.join(dir, "rustc.exe"));
    if (hasCargo) {
      continue;
    }
    kept.push(dir);
  }
  return kept.join(sep);
}

function assertNoCargoOnPath(env) {
  const sep = path.delimiter;
  for (const dir of (env.PATH || "").split(sep).filter(Boolean)) {
    for (const bin of ["cargo", "cargo.exe", "rustc", "rustc.exe"]) {
      if (fs.existsSync(path.join(dir, bin))) {
        throw new Error(
          `Rust toolchain binary ${bin} still found in clean PATH directory ${dir}`
        );
      }
    }
  }
}

function readTarString(buf, start, length) {
  let end = start;
  const max = Math.min(buf.length, start + length);
  while (end < max && buf[end] !== 0) {
    end += 1;
  }
  return buf.toString("utf-8", start, end);
}

function readTarSize(buf, start) {
  // Support GNU base-256 (high bit set) and standard ASCII octal sizes.
  if ((buf[start] & 0x80) !== 0) {
    let size = 0;
    for (let i = start + 1; i < start + 12; i += 1) {
      size = size * 256 + buf[i];
    }
    return size;
  }
  const raw = readTarString(buf, start, 12).trim();
  return raw.length === 0 ? 0 : parseInt(raw, 8);
}

function parsePaxPath(payload) {
  const text = payload.toString("utf-8");
  let offset = 0;
  while (offset < text.length) {
    const space = text.indexOf(" ", offset);
    if (space < 0) break;
    const len = parseInt(text.slice(offset, space), 10);
    if (!Number.isFinite(len) || len <= 0) break;
    const record = text.slice(space + 1, offset + len);
    if (record.startsWith("path=")) {
      return record.slice("path=".length).replace(/\n$/, "");
    }
    offset += len;
  }
  return null;
}

/**
 * List member paths in a `.tgz` archive using Node's built-in `zlib` without
 * invoking any external `tar` binary (avoids GNU tar `C:` drive-letter errors
 * on Windows Git Bash).
 * @param {string} tarballPath
 * @returns {string[]}
 */
function listTgzEntries(tarballPath) {
  const tarBuf = zlib.gunzipSync(fs.readFileSync(tarballPath));
  const entries = [];
  let offset = 0;
  let nextLongName = null;
  let nextPaxPath = null;

  while (offset + 512 <= tarBuf.length) {
    // End of archive is marked by zeroed 512-byte blocks.
    let allZero = true;
    for (let i = 0; i < 512; i += 1) {
      if (tarBuf[offset + i] !== 0) {
        allZero = false;
        break;
      }
    }
    if (allZero) break;

    const rawName = readTarString(tarBuf, offset, 100);
    const size = readTarSize(tarBuf, offset + 124);
    const typeFlag = String.fromCharCode(tarBuf[offset + 156]);
    const prefix = readTarString(tarBuf, offset + 345, 155);
    const dataStart = offset + 512;
    const dataEnd = dataStart + size;
    const nextOffset = dataStart + Math.ceil(size / 512) * 512;

    if (typeFlag === "L") {
      nextLongName = tarBuf
        .toString("utf-8", dataStart, dataEnd)
        .replace(/\0+$/, "");
    } else if (typeFlag === "x") {
      nextPaxPath = parsePaxPath(tarBuf.subarray(dataStart, dataEnd));
    } else if (typeFlag !== "g") {
      const fullName =
        nextPaxPath ||
        nextLongName ||
        (prefix ? `${prefix}/${rawName}` : rawName);
      entries.push(fullName);
      nextLongName = null;
      nextPaxPath = null;
    }

    offset = nextOffset;
  }
  return entries;
}

function assertTarballHygiene(tarballPath, label) {
  const entries = listTgzEntries(tarballPath);
  if (entries.length === 0) {
    throw new Error(`${label} tarball appears empty: ${tarballPath}`);
  }
  const forbidden = entries.filter(
    (entry) =>
      entry.endsWith(".rs") ||
      entry.endsWith("Cargo.toml") ||
      entry.endsWith("Cargo.lock") ||
      entry.includes("SHA256SUMS") ||
      entry.includes("/tests/") ||
      entry.includes("/target/") ||
      entry.includes("/scripts/")
  );
  if (forbidden.length > 0) {
    throw new Error(
      `${label} tarball contains forbidden files: ${forbidden.join(", ")}`
    );
  }
  return entries;
}

function run(cmd, args, options) {
  execFileSync(cmd, args, {
    stdio: "inherit",
    ...options,
  });
}

function runNpm(args, options) {
  if (process.platform === "win32") {
    const npmCli = path.join(
      path.dirname(process.execPath),
      "node_modules",
      "npm",
      "bin",
      "npm-cli.js"
    );
    if (fs.existsSync(npmCli)) {
      execFileSync(process.execPath, [npmCli, ...args], {
        stdio: "inherit",
        ...options,
      });
      return;
    }
    execFileSync("cmd.exe", ["/d", "/s", "/c", "npm", ...args], {
      stdio: "inherit",
      ...options,
    });
    return;
  }
  execFileSync("npm", args, { stdio: "inherit", ...options });
}

function resolveTscCommand(tscBin) {
  if (
    tscBin.endsWith(".js") ||
    tscBin.endsWith(".cjs") ||
    tscBin.endsWith(".mjs") ||
    path.basename(tscBin) === "tsc"
  ) {
    return { cmd: process.execPath, prefixArgs: [tscBin] };
  }
  if (process.platform === "win32" && tscBin.toLowerCase().endsWith(".cmd")) {
    const siblingJs = path.resolve(
      path.dirname(tscBin),
      "..",
      "typescript",
      "bin",
      "tsc"
    );
    if (fs.existsSync(siblingJs)) {
      return { cmd: process.execPath, prefixArgs: [siblingJs] };
    }
    return { cmd: "cmd.exe", prefixArgs: ["/d", "/s", "/c", tscBin] };
  }
  return { cmd: tscBin, prefixArgs: [] };
}

function runTsc(tscBin, args, options) {
  const { cmd, prefixArgs } = resolveTscCommand(tscBin);
  run(cmd, [...prefixArgs, ...args], options);
}

function resolveTypesDir(tscBin, explicitTypesDir) {
  if (explicitTypesDir) {
    if (!fs.existsSync(path.join(explicitTypesDir, "node"))) {
      throw new Error(
        `--types-dir does not contain @types/node: ${explicitTypesDir}`
      );
    }
    return explicitTypesDir;
  }
  // Auto-detect sibling `node_modules/@types` relative to `.../typescript/bin/tsc` or `.../.bin/tsc`
  const candidates = [
    path.resolve(path.dirname(tscBin), "..", "..", "@types"),
    path.resolve(path.dirname(tscBin), "..", "@types"),
  ];
  for (const candidate of candidates) {
    if (fs.existsSync(path.join(candidate, "node"))) {
      return candidate;
    }
  }
  throw new Error(
    `could not locate @types/node near ${tscBin}; pass --types-dir <path-to-node_modules/@types>`
  );
}

function main() {
  const args = parseArgs(process.argv.slice(2));
  assertTarballHygiene(args.mainTarball, "main @rxls/node");
  assertTarballHygiene(args.platformTarball, "platform @rxls/node-*");

  const cleanEnv = { ...process.env };
  const pathKey =
    Object.keys(cleanEnv).find((k) => k.toLowerCase() === "path") || "PATH";
  const cleanedPath = stripRustFromPath(cleanEnv[pathKey]);
  cleanEnv[pathKey] = cleanedPath;
  cleanEnv.PATH = cleanedPath;
  assertNoCargoOnPath(cleanEnv);

  const consumerDir = fs.mkdtempSync(
    path.join(os.tmpdir(), "rxls-node-clean-consumer-")
  );
  try {
    fs.writeFileSync(
      path.join(consumerDir, "package.json"),
      JSON.stringify(
        {
          name: "rxls-clean-consumer-smoke",
          version: "0.0.0",
          private: true,
        },
        null,
        2
      ) + "\n",
      "utf-8"
    );

    runNpm(
      [
        "install",
        "--no-audit",
        "--no-fund",
        "--ignore-scripts",
        args.platformTarball,
        args.mainTarball,
      ],
      {
        cwd: consumerDir,
        env: cleanEnv,
      }
    );

    // 1. CJS smoke inside the isolated consumer project
    fs.writeFileSync(
      path.join(consumerDir, "smoke.cjs"),
      `"use strict";
const assert = require("node:assert/strict");
const rxls = require("@rxls/node");
(async () => {
  const wb = rxls.createWorkbook();
  wb.addSheet("Smoke").write(0, 0, "CJS-OK");
  const buf = await wb.toXlsxChecked();
  const opened = await rxls.open(buf);
  assert.equal(opened.sheet("Smoke").cell(0, 0).value, "CJS-OK");
  await assert.rejects(
    () => rxls.open(Buffer.from("bad")),
    (err) => err instanceof Error && err instanceof rxls.RxlsError && err.kind === "not_ole2"
  );
  console.log("clean-consumer CJS smoke passed");
})().catch((err) => { console.error(err); process.exit(1); });
`,
      "utf-8"
    );
    run(process.execPath, ["smoke.cjs"], { cwd: consumerDir, env: cleanEnv });

    // 2. ESM smoke inside the isolated consumer project
    fs.writeFileSync(
      path.join(consumerDir, "smoke.mjs"),
      `import assert from "node:assert/strict";
import rxls, { open, createWorkbook, RxlsError, Format } from "@rxls/node";
const wb = createWorkbook();
wb.addSheet("Smoke").write(0, 0, "ESM-OK", new Format({ bold: true }));
const buf = await wb.toXlsxChecked();
const opened = await open(buf);
assert.equal(opened.sheet("Smoke").cell(0, 0).value, "ESM-OK");
assert.equal(rxls.RxlsError, RxlsError);
await assert.rejects(
  () => open(Buffer.from("bad")),
  (err) => err instanceof Error && err instanceof RxlsError && err.kind === "not_ole2"
);
console.log("clean-consumer ESM smoke passed");
`,
      "utf-8"
    );
    run(process.execPath, ["smoke.mjs"], { cwd: consumerDir, env: cleanEnv });

    // 3. Strict TypeScript checks (`skipLibCheck: false`, explicit `typeRoots`)
    if (args.tscBin) {
      const typesDir = resolveTypesDir(args.tscBin, args.typesDir);

      // 3a. ESM NodeNext strict typecheck (resolves index.d.mts with default export)
      fs.copyFileSync(
        path.join(BINDING_ROOT, "tests", "typecheck-consumer.ts"),
        path.join(consumerDir, "typecheck-consumer.mts")
      );
      fs.writeFileSync(
        path.join(consumerDir, "tsconfig.esm.json"),
        JSON.stringify(
          {
            compilerOptions: {
              target: "ES2022",
              module: "NodeNext",
              moduleResolution: "NodeNext",
              strict: true,
              noEmit: true,
              skipLibCheck: false,
              typeRoots: [typesDir],
            },
            include: ["typecheck-consumer.mts"],
          },
          null,
          2
        ) + "\n",
        "utf-8"
      );
      runTsc(args.tscBin, ["-p", "tsconfig.esm.json"], {
        cwd: consumerDir,
        env: cleanEnv,
      });
      console.log("clean-consumer strict ESM TypeScript check passed");

      // 3b. CJS NodeNext + esModuleInterop: false strict compile AND runtime execution
      fs.copyFileSync(
        path.join(BINDING_ROOT, "tests", "typecheck-cjs-consumer.cts"),
        path.join(consumerDir, "typecheck-cjs-consumer.cts")
      );
      fs.writeFileSync(
        path.join(consumerDir, "tsconfig.cjs.json"),
        JSON.stringify(
          {
            compilerOptions: {
              target: "ES2022",
              module: "NodeNext",
              moduleResolution: "NodeNext",
              esModuleInterop: false,
              strict: true,
              skipLibCheck: false,
              outDir: "dist-cjs",
              typeRoots: [typesDir],
            },
            include: ["typecheck-cjs-consumer.cts"],
          },
          null,
          2
        ) + "\n",
        "utf-8"
      );
      runTsc(args.tscBin, ["-p", "tsconfig.cjs.json"], {
        cwd: consumerDir,
        env: cleanEnv,
      });
      run(
        process.execPath,
        [path.join("dist-cjs", "typecheck-cjs-consumer.cjs")],
        { cwd: consumerDir, env: cleanEnv }
      );
      console.log(
        "clean-consumer strict CJS (esModuleInterop: false) TypeScript + runtime smoke passed"
      );

      // 3c. Negative check: default import in CJS with esModuleInterop: false must fail typecheck
      fs.writeFileSync(
        path.join(consumerDir, "bad-cjs-default.cts"),
        'import rxls from "@rxls/node";\nvoid rxls;\n',
        "utf-8"
      );
      fs.writeFileSync(
        path.join(consumerDir, "tsconfig.cjs-neg.json"),
        JSON.stringify(
          {
            compilerOptions: {
              target: "ES2022",
              module: "NodeNext",
              moduleResolution: "NodeNext",
              esModuleInterop: false,
              strict: true,
              noEmit: true,
              skipLibCheck: false,
              typeRoots: [typesDir],
            },
            include: ["bad-cjs-default.cts"],
          },
          null,
          2
        ) + "\n",
        "utf-8"
      );
      const { cmd, prefixArgs } = resolveTscCommand(args.tscBin);
      const negResult = spawnSync(
        cmd,
        [...prefixArgs, "-p", "tsconfig.cjs-neg.json"],
        { cwd: consumerDir, env: cleanEnv, encoding: "utf-8" }
      );
      if (negResult.status === 0) {
        throw new Error(
          "expected CJS default import under esModuleInterop: false to fail typechecking against index.d.cts"
        );
      }
      console.log(
        "clean-consumer CJS esModuleInterop:false negative default-import guard passed"
      );
    }

    // 4. Full test suite (reading, authoring, editing, security, event-loop, native parity, ESM)
    const installedPkgDir = path.join(consumerDir, "node_modules", "@rxls", "node");
    const testEnv = {
      ...cleanEnv,
      RXLS_PACKAGE_SPEC: installedPkgDir,
    };
    if (args.oracleBin) {
      testEnv.RXLS_NATIVE_PARITY_BIN = args.oracleBin;
    }
    const testFiles = [
      path.join(BINDING_ROOT, "tests", "reading.test.cjs"),
      path.join(BINDING_ROOT, "tests", "export-and-authoring.test.cjs"),
      path.join(BINDING_ROOT, "tests", "editing-and-security.test.cjs"),
      path.join(BINDING_ROOT, "tests", "native-parity.test.cjs"),
    ];
    run(process.execPath, ["--test", ...testFiles], {
      cwd: consumerDir,
      env: testEnv,
    });
    run(
      process.execPath,
      ["--test", path.join(BINDING_ROOT, "tests", "esm-import.test.mjs")],
      {
        cwd: consumerDir,
        env: {
          ...testEnv,
          RXLS_PACKAGE_SPEC: path.join(installedPkgDir, "index.mjs"),
        },
      }
    );
    console.log("clean-consumer full test suite passed (Rust-free PATH)");
  } finally {
    if (!args.keepDir) {
      fs.rmSync(consumerDir, { recursive: true, force: true });
    }
  }
}

main();
