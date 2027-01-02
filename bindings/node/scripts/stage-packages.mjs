#!/usr/bin/env node
/**
 * Stage clean npm package directories (main `@rxls/node` and/or a platform binary
 * package `@rxls/node-<triple>`) into an isolated output directory and pack
 * them with `npm pack` without polluting the source tree or tarballs.
 */

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const BINDING_ROOT = path.resolve(__dirname, "..");

const PLATFORM_BINARY_MAP = {
  "linux-x64-gnu": {
    rustTarget: "x86_64-unknown-linux-gnu",
    cdylibName: "librxls_node.so",
    nodeName: "rxls.linux-x64-gnu.node",
    pkgDir: "npm/linux-x64-gnu",
    pkgName: "@rxls/node-linux-x64-gnu",
  },
  "linux-arm64-gnu": {
    rustTarget: "aarch64-unknown-linux-gnu",
    cdylibName: "librxls_node.so",
    nodeName: "rxls.linux-arm64-gnu.node",
    pkgDir: "npm/linux-arm64-gnu",
    pkgName: "@rxls/node-linux-arm64-gnu",
  },
  "darwin-x64": {
    rustTarget: "x86_64-apple-darwin",
    cdylibName: "librxls_node.dylib",
    nodeName: "rxls.darwin-x64.node",
    pkgDir: "npm/darwin-x64",
    pkgName: "@rxls/node-darwin-x64",
  },
  "darwin-arm64": {
    rustTarget: "aarch64-apple-darwin",
    cdylibName: "librxls_node.dylib",
    nodeName: "rxls.darwin-arm64.node",
    pkgDir: "npm/darwin-arm64",
    pkgName: "@rxls/node-darwin-arm64",
  },
  "win32-x64-msvc": {
    rustTarget: "x86_64-pc-windows-msvc",
    cdylibName: "rxls_node.dll",
    nodeName: "rxls.win32-x64-msvc.node",
    pkgDir: "npm/win32-x64-msvc",
    pkgName: "@rxls/node-win32-x64-msvc",
  },
};

function parseArgs(argv) {
  const args = {
    mode: "all",
    triple: null,
    binary: null,
    outDir: null,
    packDest: null,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (token === "--mode") args.mode = argv[++i];
    else if (token === "--triple") args.triple = argv[++i];
    else if (token === "--binary") args.binary = argv[++i];
    else if (token === "--out-dir") args.outDir = argv[++i];
    else if (token === "--pack-dest") args.packDest = argv[++i];
    else throw new Error(`unknown argument: ${token}`);
  }
  if (!args.outDir) {
    throw new Error("--out-dir is required");
  }
  return args;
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
      return execFileSync(process.execPath, [npmCli, ...args], options);
    }
    return execFileSync("cmd.exe", ["/d", "/s", "/c", "npm", ...args], options);
  }
  return execFileSync("npm", args, options);
}

function npmPack(pkgDir, packDest) {
  fs.mkdirSync(packDest, { recursive: true });
  const stdout = runNpm(
    ["pack", "--json", "--pack-destination", packDest],
    {
      cwd: pkgDir,
      encoding: "utf-8",
    }
  );
  const parsed = JSON.parse(stdout);
  if (!Array.isArray(parsed) || parsed.length !== 1 || !parsed[0].filename) {
    throw new Error(`unexpected npm pack --json output: ${stdout}`);
  }
  return {
    filename: parsed[0].filename,
    tarballPath: path.join(packDest, parsed[0].filename),
    files: parsed[0].files.map((f) => f.path),
  };
}

function stageMainPackage(outDir, packDest) {
  const stageDir = path.join(outDir, "main");
  fs.rmSync(stageDir, { recursive: true, force: true });
  fs.mkdirSync(path.join(stageDir, "lib"), { recursive: true });

  for (const rel of [
    "package.json",
    "index.cjs",
    "index.mjs",
    "index.d.cts",
    "index.d.mts",
    "README.md",
    "LICENSE",
    "THIRD_PARTY_NOTICES.txt",
  ]) {
    const src = path.join(BINDING_ROOT, rel);
    if (!fs.existsSync(src)) {
      throw new Error(`missing required main package file: ${src}`);
    }
    fs.copyFileSync(src, path.join(stageDir, rel));
  }

  for (const name of fs.readdirSync(path.join(BINDING_ROOT, "lib"))) {
    if (!name.endsWith(".cjs")) continue;
    fs.copyFileSync(
      path.join(BINDING_ROOT, "lib", name),
      path.join(stageDir, "lib", name)
    );
  }

  const packed = packDest ? npmPack(stageDir, packDest) : null;
  return { stageDir, packed };
}

function stagePlatformPackage(triple, binaryPath, outDir, packDest) {
  const info = PLATFORM_BINARY_MAP[triple];
  if (!info) {
    throw new Error(`unsupported triple: ${triple}`);
  }
  if (!binaryPath || !fs.existsSync(binaryPath)) {
    throw new Error(`compiled native binary not found: ${binaryPath}`);
  }
  const stageDir = path.join(outDir, triple);
  fs.rmSync(stageDir, { recursive: true, force: true });
  fs.mkdirSync(stageDir, { recursive: true });

  const pkgJsonPath = path.join(BINDING_ROOT, info.pkgDir, "package.json");
  fs.copyFileSync(pkgJsonPath, path.join(stageDir, "package.json"));
  fs.copyFileSync(binaryPath, path.join(stageDir, info.nodeName));
  fs.copyFileSync(
    path.join(BINDING_ROOT, "LICENSE"),
    path.join(stageDir, "LICENSE")
  );
  fs.copyFileSync(
    path.join(BINDING_ROOT, "THIRD_PARTY_NOTICES.txt"),
    path.join(stageDir, "THIRD_PARTY_NOTICES.txt")
  );
  fs.writeFileSync(
    path.join(stageDir, "README.md"),
    `# ${info.pkgName}\n\nPrebuilt native addon (\`${info.nodeName}\`) for [\`@rxls/node\`](https://www.npmjs.com/package/@rxls/node).\n`,
    "utf-8"
  );

  const packed = packDest ? npmPack(stageDir, packDest) : null;
  return { stageDir, packed, info };
}

function main() {
  const args = parseArgs(process.argv.slice(2));
  const outDir = path.resolve(args.outDir);
  const packDest = args.packDest ? path.resolve(args.packDest) : null;
  fs.mkdirSync(outDir, { recursive: true });

  const results = {};
  if (args.mode === "main" || args.mode === "all") {
    results.main = stageMainPackage(outDir, packDest);
  }
  if (args.mode === "platform" || args.mode === "all") {
    if (!args.triple) {
      throw new Error("--triple is required when staging a platform package");
    }
    results.platform = stagePlatformPackage(
      args.triple,
      args.binary ? path.resolve(args.binary) : null,
      outDir,
      packDest
    );
  }
  process.stdout.write(JSON.stringify(results, null, 2) + "\n");
}

main();
