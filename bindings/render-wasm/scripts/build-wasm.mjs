import { readdirSync } from "node:fs";
import { mkdir, readFile, rename, rm } from "node:fs/promises";
import { spawnSync } from "node:child_process";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const PROBE_TIMEOUT_MS = 5_000;
const MAX_PROBE_OUTPUT_BYTES = 16 * 1024;
const probeOptions = {
  encoding: "utf8",
  timeout: PROBE_TIMEOUT_MS,
  maxBuffer: MAX_PROBE_OUTPUT_BYTES,
  killSignal: "SIGKILL"
};
const root = fileURLToPath(new URL("..", import.meta.url));
const repoRoot = fileURLToPath(new URL("../../..", import.meta.url));
const lock = JSON.parse(await readFile(new URL("../toolchain-lock.json", import.meta.url), "utf8"));
const cargoPath = rustupBinary("cargo", lock.rust);
const rustcPath = rustupBinary("rustc", lock.rust);
const remapRustflags = buildRemapRustflags(rustcPath, repoRoot);
const buildEnvironment = buildCargoEnvironment(
  process.env,
  cargoPath,
  rustcPath,
  lock.rust,
  remapRustflags
);
const probe = spawnSync("wasm-pack", ["--version"], probeOptions);
if (probe.error?.code === "ENOENT") {
  const bindgen = spawnSync("wasm-bindgen", ["--version"], probeOptions);
  if (
    bindgen.status !== 0 ||
    (bindgen.stdout ?? "").trim() !== `wasm-bindgen ${lock.wasmBindgen.version}`
  ) {
    console.error(
      `expected wasm-pack ${lock.wasmPack.version} or wasm-bindgen ${lock.wasmBindgen.version}`
    );
    process.exit(2);
  }
  const cargo = spawnSync(
    cargoPath,
    ["build", "--target", "wasm32-unknown-unknown", "--release", "--locked"],
    { cwd: root, stdio: "inherit", env: buildEnvironment }
  );
  if (cargo.status !== 0) {
    process.exit(cargo.status ?? 1);
  }
  await rm(new URL("../pkg", import.meta.url), { recursive: true, force: true });
  await mkdir(new URL("../pkg", import.meta.url), { recursive: true });
  const generated = spawnSync(
    "wasm-bindgen",
    [
      "--target",
      "web",
      "--out-dir",
      "pkg",
      "--out-name",
      "rxls_render_wasm",
      "target/wasm32-unknown-unknown/release/rxls_render_wasm.wasm"
    ],
    { cwd: root, stdio: "inherit" }
  );
  if (generated.status !== 0) {
    process.exit(generated.status ?? 1);
  }
  await optimizeWasm();
  process.exit(0);
}
if (
  probe.status !== 0 ||
  (probe.stdout ?? "").trim() !== `wasm-pack ${lock.wasmPack.version}`
) {
  console.error(
    `expected wasm-pack ${lock.wasmPack.version}; got ${(probe.stdout ?? "").trim() || "unknown"}`
  );
  process.exit(2);
}
await rm(new URL("../pkg", import.meta.url), { recursive: true, force: true });
const build = spawnSync(
  "wasm-pack",
  ["build", "--target", "web", "--release", "--out-dir", "pkg", "--locked"],
  { cwd: root, stdio: "inherit", env: buildEnvironment }
);
if (build.status !== 0) {
  process.exit(build.status ?? 1);
}
await optimizeWasm();
process.exit(0);

async function optimizeWasm() {
  const wasmOptBin = process.env.RXLS_WASM_OPT || "wasm-opt";
  const expected = `wasm-opt version ${lock.wasmOpt.version} (${lock.wasmOpt.tag})`;
  const optProbe = spawnSync(wasmOptBin, ["--version"], probeOptions);
  const actual = (optProbe.stdout ?? "").trim();
  if (optProbe.status !== 0 || actual !== expected) {
    console.error(`expected ${expected}; got ${actual || "missing wasm-opt"}`);
    process.exit(2);
  }
  const wasmUrl = new URL("../pkg/rxls_render_wasm_bg.wasm", import.meta.url);
  const tmpUrl = new URL("../pkg/rxls_render_wasm_bg.wasm.opt", import.meta.url);
  await rm(tmpUrl, { force: true });
  const opt = spawnSync(
    wasmOptBin,
    [
      "-Oz",
      "--converge",
      "--strip-debug",
      "--strip-producers",
      "--enable-bulk-memory",
      "--enable-nontrapping-float-to-int",
      "--enable-sign-ext",
      "--enable-mutable-globals",
      "-o",
      "pkg/rxls_render_wasm_bg.wasm.opt",
      "pkg/rxls_render_wasm_bg.wasm"
    ],
    { cwd: root, stdio: "inherit" }
  );
  if (opt.status !== 0) {
    await rm(tmpUrl, { force: true });
    process.exit(opt.status ?? 1);
  }
  await rename(tmpUrl, wasmUrl);
}

function buildRemapRustflags(rustc, workspaceRoot) {
  const flags = [];
  const addPrefix = (source, target) => {
    if (!source) {
      return;
    }
    const normalized = path.resolve(source).replace(/[\\/]+$/, "");
    if (normalized) {
      flags.push(`--remap-path-prefix=${normalized}=${target}`);
    }
  };
  addPrefix(workspaceRoot, "/rxls");
  const cargoHome = process.env.CARGO_HOME || path.join(os.homedir(), ".cargo");
  addPrefix(cargoHome, "/cargo");
  const registrySrc = path.join(cargoHome, "registry", "src");
  addPrefix(registrySrc, "/c");
  try {
    for (const entry of readdirSync(registrySrc, { withFileTypes: true }).sort((a, b) =>
      a.name.localeCompare(b.name)
    )) {
      if (entry.isDirectory()) {
        addPrefix(path.join(registrySrc, entry.name), "/c");
      }
    }
  } catch {
    // Registry source cache may not exist in offline/vendored builds.
  }
  const sysroot = spawnSync(rustc, ["--print", "sysroot"], probeOptions);
  if (sysroot.status === 0 && (sysroot.stdout ?? "").trim() !== "") {
    addPrefix(sysroot.stdout.trim(), "/rustc-sysroot");
  }
  const version = spawnSync(rustc, ["-vV"], probeOptions);
  if (version.status === 0) {
    const commitMatch = /^commit-hash:\s*([0-9a-f]{40})$/m.exec(version.stdout ?? "");
    if (commitMatch) {
      flags.push(`--remap-path-prefix=/rustc/${commitMatch[1]}=/rustc`);
    }
  }
  return flags;
}

function buildCargoEnvironment(baseEnv, cargo, rustc, toolchain, extraFlags) {
  const env = {
    ...baseEnv,
    CARGO: cargo,
    RUSTC: rustc,
    RUSTUP_TOOLCHAIN: toolchain
  };
  if (extraFlags.length === 0) {
    return env;
  }
  let existingEncoded = "";
  let existingPlain = "";
  for (const key of Object.keys(env)) {
    const upper = key.toUpperCase();
    if (upper === "CARGO_ENCODED_RUSTFLAGS") {
      if (env[key]) {
        existingEncoded = env[key];
      }
      delete env[key];
    } else if (upper === "RUSTFLAGS") {
      if (env[key]) {
        existingPlain = env[key];
      }
      delete env[key];
    }
  }
  const encodedParts = [];
  if (existingEncoded) {
    encodedParts.push(...existingEncoded.split("\x1f").filter(Boolean));
  } else if (existingPlain) {
    encodedParts.push(...existingPlain.trim().split(/\s+/).filter(Boolean));
  }
  encodedParts.push(...extraFlags);
  env.CARGO_ENCODED_RUSTFLAGS = encodedParts.join("\x1f");
  return env;
}

function rustupBinary(name, toolchain) {
  const located = spawnSync(
    "rustup",
    ["which", name, "--toolchain", toolchain],
    probeOptions
  );
  if (located.status !== 0 || (located.stdout ?? "").trim() === "") {
    console.error(`Rust ${toolchain} ${name} is unavailable`);
    process.exit(2);
  }
  return located.stdout.trim();
}
