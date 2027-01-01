#!/usr/bin/env node
/**
 * Clean consumer smoke verification for packed npm tarballs (`rxls` + platform
 * `@rxls/node-<triple>`).
 *
 * Strips cargo/rustc from PATH so every check proves zero runtime Rust
 * dependency, installs the packed tarballs into an isolated project directory,
 * checks tarball hygiene, and runs CJS, ESM, strict TypeScript (`tsc --strict
 * --noEmit`), and the full binding + native parity test suite.
 */

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const BINDING_ROOT = path.resolve(__dirname, "..");

function parseArgs(argv) {
  const args = {
    mainTarball: null,
    platformTarball: null,
    oracleBin: null,
    tscBin: null,
    keepDir: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (token === "--main-tarball") args.mainTarball = path.resolve(argv[++i]);
    else if (token === "--platform-tarball")
      args.platformTarball = path.resolve(argv[++i]);
    else if (token === "--oracle-bin") args.oracleBin = path.resolve(argv[++i]);
    else if (token === "--tsc-bin") args.tscBin = path.resolve(argv[++i]);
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

function assertTarballHygiene(tarballPath, label) {
  const listOut = execFileSync("tar", ["-tzf", tarballPath], {
    encoding: "utf-8",
  });
  const entries = listOut
    .split(/\r?\n/)
    .map((s) => s.trim())
    .filter(Boolean);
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

function runTsc(tscBin, args, options) {
  if (
    tscBin.endsWith(".js") ||
    tscBin.endsWith(".cjs") ||
    tscBin.endsWith(".mjs") ||
    path.basename(tscBin) === "tsc"
  ) {
    run(process.execPath, [tscBin, ...args], options);
    return;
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
      run(process.execPath, [siblingJs, ...args], options);
      return;
    }
    run("cmd.exe", ["/d", "/s", "/c", tscBin, ...args], options);
    return;
  }
  run(tscBin, args, options);
}

function main() {
  const args = parseArgs(process.argv.slice(2));
  assertTarballHygiene(args.mainTarball, "main rxls");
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
const rxls = require("rxls");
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
import rxls, { open, createWorkbook, RxlsError, Format } from "rxls";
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

    // 3. Strict TypeScript check (`tsc --strict --noEmit`) when tsc is provided
    if (args.tscBin) {
      fs.copyFileSync(
        path.join(BINDING_ROOT, "tests", "typecheck-consumer.ts"),
        path.join(consumerDir, "typecheck-consumer.ts")
      );
      fs.writeFileSync(
        path.join(consumerDir, "tsconfig.json"),
        JSON.stringify(
          {
            compilerOptions: {
              target: "ES2022",
              module: "NodeNext",
              moduleResolution: "NodeNext",
              strict: true,
              noEmit: true,
              skipLibCheck: true,
            },
            include: ["typecheck-consumer.ts"],
          },
          null,
          2
        ) + "\n",
        "utf-8"
      );
      runTsc(args.tscBin, ["-p", "tsconfig.json", "--strict", "--noEmit"], {
        cwd: consumerDir,
        env: cleanEnv,
      });
      console.log("clean-consumer strict TypeScript check passed");
    }

    // 4. Full test suite (reading, authoring, editing, security, event-loop, native parity, ESM)
    const installedPkgDir = path.join(consumerDir, "node_modules", "rxls");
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
