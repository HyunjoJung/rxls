# Working on rxls

[CONTRIBUTING.md](CONTRIBUTING.md) has the setup, the focused check for each
area, the full gate, and the ground rules. This file lists only what is easy to
miss. The compiler, linters, and CI report the rest.

## Layout

- The root `Cargo.toml` covers only the core library and CLI. It is not a
  workspace. `render/`, `render/fuzz/`, `render/perf/`, `fuzz/`, and each crate
  under `bindings/` have their own manifest, so pass `--manifest-path`. Most
  also commit their own `Cargo.lock`; a core dependency change can affect them.
- `viewer/` and `extensions/vscode/` are separate npm packages.
- Supported versions live in their source files: `rust-version` in
  `Cargo.toml`, `engines` in each `package.json`, and the pins in
  `.github/workflows/`. Read them there.

## Changing behavior

- Cite the specification section in a comment when implementing a record or
  element: MS-XLS, MS-XLSB, MS-CFB, ECMA-376, or ODF.
- Justify a new dependency in the PR. The default build stays minimal.
- Input is untrusted. Keep depth, count, size, and total-allocation limits on
  read and edit paths, and never panic on malformed input.
- Preflight edits so a failure leaves the package unchanged. Parts an edit does
  not touch must stay byte-for-byte identical.

## Generated files

Never edit generated files by hand. Change the input, then run the script that
owns the file. This includes `THIRD_PARTY_NOTICES.txt` under `bindings/`
(`scripts/render_supply_chain.py`) and `tests/fixtures/` (see its README).
Rendering baselines change only from a reviewed hosted campaign.

## Long-running work

Write logs and results under the ignored `target/` or `local/` directories and
read the tail. Check the process and its exit status before starting it again.

## Publishing

Only maintainers create tags, releases, or package publications. Describe
changes and the checks you ran using the
[pull request template](.github/pull_request_template.md).
