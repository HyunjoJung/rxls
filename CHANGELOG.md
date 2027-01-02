# Changelog

All notable changes to `rxls` are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Python bindings (`bindings/python`, PyPI package `rxls-py`, `import rxls`):
  added a standalone PyO3 + maturin (`abi3-py39`, Python 3.9+) binding crate
  exposing five-format reading (`.xls` including CP949, `.xlsx`, `.xlsm`,
  `.xlsb`, `.ods`), `OpenOptions` budgets, lazy `WorkbookReader` streaming,
  bounded CSV/HTML/Markdown export (including `sheet_name` and A1 `cell_range`),
  styled `.xlsx` authoring, and lossless `.xlsx`/`.xlsm` editing with atomic
  `Spreadsheet.transaction()` rollbacks, source-overwrite guards, GIL release,
  structured `RxlsError` exceptions, PEP 561 `.pyi` stubs, native Rust parity
  tests, and dedicated CI/Trusted Publishing workflows (#245). The core `rxls`
  crate and CLI remain unchanged and free of Python/PyO3 dependencies.
- Node.js native bindings (`bindings/node`, npm package `@rxls/node` with prebuilt
  platform optional packages `@rxls/node-linux-x64-gnu`,
  `@rxls/node-linux-arm64-gnu`, `@rxls/node-darwin-x64`,
  `@rxls/node-darwin-arm64`, `@rxls/node-win32-x64-msvc`): added a standalone
  napi-rs binding crate targeting Node.js 20+ (CommonJS, ESM, and strict
  TypeScript declarations) exposing non-blocking libuv `AsyncTask` APIs and
  32 MiB-bounded `*Sync` APIs across five-format reading (`.xls` including
  CP949, `.xlsx`, `.xlsm`, `.xlsb`, `.ods`), `OpenOptions` budgets, lazy
  `WorkbookReader` streaming, bounded CSV/HTML/Markdown export (including
  `sheetName` and A1 `range`), styled `.xlsx` authoring, lossless
  `.xlsx`/`.xlsm` editing with atomic `Spreadsheet.transaction()` rollbacks,
  source-overwrite and broken-symlink guards, structured `RxlsError` errors,
  native Rust parity tests, Rust-free consumer verification, glibc 2.28 Linux
  builds, and dedicated CI/npm Trusted Publishing (`node-v*`) workflows (#245).
  The core `rxls` crate, CLI, and `rxls-wasm` remain unchanged and free of
  napi-rs dependencies.

## [0.3.1] - 2027-01-01

This patch release covers the native Rust library and CLI, adding CLI worksheet
name and A1 range CSV export, expanding legacy `.xls` (BIFF2–4) and Excel 2007
Beta 2 `.xlsb` format compatibility, delivering two rounds of large-workbook
parsing and `Workbook::text()` optimizations, and strengthening input-limit
bounds. All 0.3.0 public APIs and the Rust 1.88 MSRV remain unchanged.

### Added

- CLI: added worksheet name (`--sheet-name`) and A1 range (`--range`) selection
  to `rxls csv` export, preserving blank rows and fields while preflighting the
  total output size before writing to stdout (#235, thanks to `@yungSNAT`;
  closes #193).
- Format compatibility: added Excel 2007 Beta 2 `.xlsb` (`BrtBundleSh` 12-byte
  header) support across both the DOM (`Workbook`) and streaming
  (`WorkbookReader`) readers, and added bounded BIFF2–4 `.xls` legacy workbook
  support (#240).

### Changed

- Performance & memory: completed two rounds of large-workbook `.xls`, `.xlsx`,
  and `.xlsm` parsing and `Workbook::text()` optimizations, including a flat
  formula AST arena, compiled shared formulas, a bounded non-shared formula
  cache, lazy custom number-format compilation, fast SST decoding, single-pass
  `styles.xml` and worksheet attribute parsing, single-buffer text
  serialization, and a compact `CellEntry` representation, together with
  input-limit hardening (#240, #242).
- Updated `cargo-semver-checks` in CI and release workflows to validate patch
  release compatibility against `0.3.0`.

## [0.3.0] - 2026-12-29

This minor release covers the native Rust library and CLI, adding
caller-configurable loading budgets and selective sheet loading
(`OpenOptions`), lazy workbook metadata inspection and `O(1)`-memory worksheet
cell streaming (`WorkbookReader`, `SheetCellsReader`, `StreamCell`,
`StreamValue`) for `.xlsx` and `.xlsb`, internal worksheet parsing and memory
optimizations, and WASM bundle size reductions. All existing 0.2.x public APIs
and the Rust 1.88 MSRV remain unchanged.

### Added

- Added `OpenOptions` and `Workbook::open_with_options` to configure
  `codepage`, `max_retained_bytes`, `max_inflated_bytes`, `max_style_bytes`,
  `max_image_bytes`, `max_sheets`, and selective `sheet_names` loading across
  `.xls`, `.xlsx`, `.xlsb`, and `.ods` while keeping 0.2.x defaults unchanged.
  Selective sheet loading filters `local_defined_names` to the retained sheets
  so filtered workbooks remain valid for checked `.xlsx` export.
- Added `WorkbookReader`, `SheetCellsReader`, `StreamCell`, and `StreamValue`
  (under the `xlsx` feature, with `.xlsb` support when `xlsb` is enabled) for
  lazy package opening, budget accounting (`inflated_bytes_used`,
  `remaining_inflated_bytes`, `into_inner`), and constant-memory cell streaming
  with on-demand Excel display formatting. Streaming enforces the same ZIP
  entry, cumulative inflation, XML entity-reference, formula-work, and
  text-length budgets as `Workbook::open`; full-entry ZIP CRC-32 verification
  applies when a worksheet is read to EOF (early termination at `</sheetData>`
  or caller drop does not read trailing bytes).

### Changed

- Added a version-pinned Binaryen `wasm-opt -Oz` optimization step to the
  `bindings/render-wasm` build script and release/browser CI workflows, and
  aligned the `bindings/wasm` release profile (`opt-level = "z"`,
  `panic = "abort"`, `strip = "symbols"`) with the browser worker size budget.
- Updated `cargo-semver-checks` in CI and release workflows to validate minor
  release compatibility against `0.2.2`.

## [0.2.2] - 2026-12-26

This release covers the native Rust library and CLI. The public API and the
Rust 1.88 requirement are the same as in 0.2.0 and 0.2.1. The viewer, renderer,
npm packages, VS Code extension and MCP server are not published with it.

### Changed

- Updated the `quick-xml` reader behind the XLSX, XLSB and ODS paths to 0.43.0.
  Duplicate-attribute checks on crafted XML now use randomly keyed hashing, and
  malformed tags no longer yield attributes from inside another quoted value.
  Package edits keep their separately pinned raw XML parser.
- Sheet names with a reference that XML cannot resolve keep that reference as
  written. Before, a reference such as `&nbsp;` or `&#0;` made the whole name
  open as empty, while `&#xFFFE;` and `&#xFFFF;` opened as the characters U+FFFE
  and U+FFFF, which XML does not allow. Edits addressed to such a sheet now reach
  that sheet. In other attributes, `&#xFFFE;` and `&#xFFFF;` are read as U+FFFD,
  and values with other unresolvable references are still ignored.
- Updated `wasm-bindgen` to 0.2.131 and `js-sys` to 0.3.108 for the WASM
  packages, with the matching CLI pins and regenerated notices. Generated
  TypeScript now also accepts `number[]` for byte arguments, which the generated
  JavaScript already did. The render worker package now requires WebAssembly
  reference types, as the core package already does.
- Strengthened workbook-wide resource accounting and input bounds across the
  XLS, XLSX, XLSB and ODS readers, including shared ZIP inflation tracking,
  sheet count and duplicate worksheet-part checks, merged-range and layout-map
  caps, bounded formula decompilation and array-formula tile indexing, and
  OLE2 sector-chain cycle detection.
- Replaced quadratic scans in number-format AM/PM formatting, BIFF hyperlink
  lookups and XLSX conditional-formatting range handling with linear or
  bounded paths.

## [0.2.1] - 2026-12-25

This release covers the native Rust library and CLI. The public API and the
Rust 1.88 requirement are the same as in 0.2.0. The viewer, renderer, npm
packages, VS Code extension and MCP server are not published with it.

### Changed

- Updated `cfb` to 0.17, `encoding_rs` to 0.8.44 and `chrono` to 0.4.46.
- Some damaged `.xls` files that needed container recovery in 0.2.0 may now
  open through the regular container reader. For those files, diagnostics
  report the `Primary` container mode instead of `TolerantCfbDirectoryWalk`.
  Recovery still applies when the regular reader cannot return the workbook.
- Some damaged `.xls` files that cannot be read report a more specific error,
  such as `Error::InvalidCfb` or `Error::Biff` instead of `Error::Cfb`.

## [0.2.0] - 2026-12-13

This release covers the native Rust library and CLI. It requires Rust 1.88.
Applications on Rust 1.85 can keep using `rxls = "=0.1.4"`. The viewer,
renderer, npm packages, VS Code extension and MCP server have separate
distribution schedules.

### Added

- Added `VAlign::Center` as an alias of `VAlign::Middle`. Existing matches
  keep working. XLSX and ODS continue to use their own alignment spellings.
- Added a private editor-embed development package with independent iframe
  instances, bounded load/save/dispose calls, and the viewer's existing editing,
  history and workbook-copy behavior. Builds include matching runtime assets
  and an asset manifest for versioned consumer hosting.
- Added current-source viewer navigation for supported sparse large sheets with
  prepared viewport tiles, bounded caching, and readiness after visible coverage.
  Tiled view retains workbook-copy saves while restricting edits and whole-sheet
  image exports to complete sheet view.
- Added bounded renderer viewport preparation for explicit ranges and sparse
  display Used selections, with compressed hidden/default axes and shared
  automatic-height measurement. Tile queries reuse the source index and clip
  complete text/merge layout on both axes under existing scene/output limits.
  `OwnedPreparedViewport` retains immutable workbook/options snapshots and lends
  tile geometry without repeated preparation; SVG clip IDs use caller namespaces.
- Added separate current-source worker viewport contracts for preparation,
  bounded tile rendering and release, with strict identity/revision validation
  and staged replacement. WASM sessions retain immutable prepared geometry
  and invalidate it atomically after accepted edits or history changes. Existing
  v3 response shapes remain unchanged; matching WASM artifacts are required.
- Added opt-in `workbook_set_cells` MCP recalculation. Supported formula caches
  refresh in one bounded evaluation batch with computed/unchanged/unsupported
  counts and stable reasons; source edits and cache updates commit atomically.

### Changed

- Raised the minimum Rust version from 1.85 to 1.88. The dependency graph
  pins compatible UUID and encoding versions and uses the ZIP 9.7 patch line.
- Updated the general WASM source version to 0.2.0 and the render worker
  source version to 0.4.0 for its breaking response contract. Neither version
  implies an npm publication.
- Updated the XML reader while retaining the pinned raw-XML parser used by
  package-preserving XLSX edits.
- Moved calculation observations into Rust session snapshots. Undo and redo
  restore unknown, observed or stale observations with the workbook. The viewer
  displays the returned state, and the protocol rejects mixed v2/v3 components.

### Fixed

- Corrected scalar type checks: `ISNUMBER` no longer converts numeric text,
  and `ISBLANK` distinguishes absent cells from present empty text or formula
  results. Five IS predicates inspect actual one-cell ranges without coercion;
  real arrays retain `ArraySemantics` even with one stored value.
- Preserved punctuation and doubled quotes inside formula text literals (#135),
  including email, bracket and brace strings. OpenFormula separators/references
  normalize outside quoted text and sheet names; real external/array syntax
  retains its typed fallback and stored cache.
- Recognized the exact case-insensitive `_xlfn.IFNA` function-call spelling
  stored by Excel, using existing IFNA semantics without changing formula source,
  literals, defined names or other future-function support.
- Kept extended worksheet-title properties coherent across package-preserving
  sheet addition, renaming and deletion (#130). Worksheet counts and title
  groups update together, unrelated properties and scalar comments are retained,
  and malformed metadata rejects atomically without an empty-variant panic.
- Corrected decimal steps in `ROUND`, `ROUNDUP`, `ROUNDDOWN` and `TRUNC` (#134),
  including `1.1`, `1.15`, halfway `1.005`, signs and negative precision.
  A bounded 15-significant-digit decimal policy avoids binary scale noise and
  intermediate overflow; unsupported extreme precision still returns `#NUM!`.
- Distinguished literal arguments from single-cell, range and named references
  in formula aggregates (#133). Referenced text/booleans are omitted by numeric
  reducers, invalid direct text returns `#VALUE!`, and `COUNT` ignores errors.
  Conditional and unary results retain their Excel argument-coercion behavior.
- Omitted existing worksheet dimensions after package-preserving value/formula,
  range and nonempty appended-row writes (#132), allowing streaming readers to
  discover added cells. Absent dimensions stay absent; cache-only/clear edits
  and foreign dimension-like XML retain their metadata.
- Normalized XLSX ISO date cells and date formula caches to the workbook's date
  system (#128), preserving calendar values in 1904 rewrites and before March
  1900. Time-only values retain their day fractions in either system.
- Preserved SpreadsheetML ST_Xstring cell text across shared/inline/rich reads,
  authoring, edits and text formula-cache updates (#131). Literal escape-shaped
  strings, carriage returns, encodable controls and cache whitespace retain
  their exact values;
  string length limits and XML output budgets still apply.
- Restored Ctrl/Meta+Shift+Z after the sole edit is undone in the viewer (#137).
  The shortcut checks redo availability while preserving draft/input guards,
  Ctrl/Meta+Y and toolbar history behavior.
- Preserved `.svg` and `.png` suffixes when VS Code export filenames exceed
  120 characters (#136). Export status now reflects accepted bytes, completed
  saves, cancellation and failures; invalid matching API responses reject promptly.
- Coalesced adjacent columns with identical resolved layout into compact XLSX
  intervals (#127), avoiding expansion of a full-width format into 16,384
  singleton records. Width flags, styles, visibility, outline boundaries and
  output budgets retain their existing semantics.
- Kept shared and array formulas intact when replacing or clearing cells (#129).
  Single-cell and range edits now share the whole-group replacement rule;
  incomplete group metadata rejects the edit without changing package bytes.
  Cache-only formula updates still preserve the original formula nodes.
- Preserved multiline text and formula cached values in viewer Cell Options,
  with production-browser download/reopen, reload-cancellation, and XLSM
  preservation coverage.

## [0.1.4] - 2026-09-28

### Added

- Added worker-local, package-preserving XLSX/XLSM browser edits for typed cell
  values, formulas with cached values, and document properties. The public
  viewer exposes bounded undo/redo history and save-as download, reports typed
  read-only reasons for XLS/XLSB/ODS, and verifies a pinned public XLSM
  fixture's untouched VBA and selected package parts byte-for-byte before an
  external `openpyxl` reopen.
- Added single-click in-cell editing and a live formula bar to the viewer,
  backed by bounded cell geometry from the same renderer layout as the SVG.
- Added `Workbook::evaluate_cells` for ordered, non-mutating
  batch evaluation and `Spreadsheet::set_formula_cached_values` for atomic
  cache updates that preserve formula XML. Each accepts at most 10,000 targets;
  cache updates require distinct existing formula cells and separate edit-value
  validation. Reopen saved bytes to refresh the parsed workbook view.
- Added `FormulaUnsupportedReason::TextLimitExceeded`
  (`text_limit_exceeded`): 1 MiB per produced/copied text value and a shared
  8 MiB UTF-8 generation/copy allowance, including intermediates and memo copies.
  Batch evaluation returns an outer error on resource exhaustion, rather than
  partial results. Worker 0.3.0 recalculating edits remain one undoable change;
  unsupported formulas retain their cached values with explicit diagnostics.
- Added a verification-only release pipeline command with exact-main identity
  checks and locally persisted run identities for safe resumption.

### Changed

- Split renderer layout responsibilities and viewer controllers into focused
  modules, and refreshed the viewer ribbon, sheet navigation, and edit controls.
- Made manual Pages verification non-deploying by default and checked exact
  canonical main again immediately before an explicit deployment.
- Aligned release toolchain checks and authenticated the general WASM npm
  package against the canonical core release archive.
- Expanded MCP protocol and VS Code installed, restricted, and virtual-workspace
  regression coverage.
- Separated read-only core release verification from protected publication,
  binding the publishing job to the exact verified artifact and package bytes.
- Updated `cfb` to 0.15.0 and `flate2` to 1.1.10 across the affected dependency
  locks, with regenerated notices for the WASM and MCP distributions.
- Synchronized reviewed CodeQL init/analysis pins and refreshed the Pages
  deployment action. VS Code builds use renderer 0.3.0 and TypeScript 7, with
  manifest and lockfile checks for the bundled renderer.

### Fixed

- Fixed fill-only conditional formatting failing automatic row layout when a
  solid fill has a resolved foreground and an unused automatic background color.
- Fixed default-style columns collapsing to zero width in Excel after
  `Workbook::open` followed by `to_xlsx` (#94). Column records now include
  their inherited width while retaining explicit widths, hidden/grouped
  columns, and default, row, column, and cell formats.
- Kept cached-formula warnings through document-property edits and aligned
  their restoration with undo/redo without carrying them into another workbook.
- Preserved the current print-preview page when applying edits or undo/redo,
  clamping only when refreshed pagination requires it.
- Allowed Tab and Shift+Tab to leave the worksheet at its cell boundaries,
  while retaining a failed edit's draft and keyboard focus for correction.
- Released pending document-property controls even when the workbook changes
  before a request finishes.
- Pinned `encoding_rs` to 0.8.35 so fresh core consumers retain the promised
  Rust 1.85 minimum instead of resolving a release that requires Rust 1.88.
- Kept the general WASM adapter within its existing 2 MiB per-target budget
  with a package-local optimized release profile, without removing exports or
  supported formats or changing native and render-worker build profiles.

## [0.1.3] - 2026-08-22

### Added

- Added deterministic PDF Type0 composite font embedding for verified
  TrueType and CFF faces whose OS/2 permissions explicitly allow installable
  embedding and subsetting. The renderer carries shaped glyph and face
  identities through the scene, subsets each used font program once per
  document, and retains the Type3 outline path as a fail-safe fallback for
  restricted, synthetic, or unsupported faces.
- Added deterministic synthetic-font coverage for the permitted TrueType and
  CFF Type0 paths and the conservative Type3 fallback gate.
- Added checked HTML and Markdown export APIs with typed format, output-size,
  and work-limit errors. Sparse column gaps are encoded without materializing
  worksheet-width rows, while CSV and WASM exports preflight their encoded
  output ceilings before emission.
- Added pinned render and browser dependency locks, reviewed third-party
  notices, complete license-text inputs, and immutable package inspection to
  the render-worker supply-chain evidence.
- Added a hosted crates.io publication dry-run receipt and bound the preserved
  candidate manifest, two-candidate comparison, candidate attestation, and tag
  comparison into the public release manifest.
- Kept a row that is script-mixed only across internally-uniform cells on
  Calc's pattern row height, so a western/Asian or western/complex heading row
  no longer renders 3.34 pt taller than Calc while every other cohort agreed.
  Text that mixes script classes inside one cell, a cell re-resolved by an
  active conditional format, and multi-line runs deliberately keep the
  per-line metric accumulation.
- Ratcheted the hosted OOXML row diagnostic over all 34 cohorts. Automatic
  height previously sat outside the tracked baseline, so an automatic-height
  residual of any size still reported success; an over-threshold residual now
  fails closed.
- Split soft-wrapped PDF `ActualText` spans at asymmetric-size visual line
  breaks, using the bound the layout actually guarantees
  (`baseline_delta >= right.ascent - left.descent`) instead of the larger of
  the two adjacent clusters' nominal heights, which under-split whenever a
  whitespace-free wrap coincided with a rich-text size change. Strongly
  right-to-left pairs keep the original symmetric bound so bidi-reordered
  same-line runs are not split.
- Gave ODS sheets Calc's native 0.5 cm no-information default row height on
  both the single-page and ordinary row paths, which previously disagreed with
  each other and drifted 0.85 pt per undeclared row against the oracle.
- Retained exact integral XLSB font-size provenance, resolved only when the
  binary Fonts, CellStyleXFs, CellXFs, and Styles collections are structurally
  complete and their default font sources agree, and drove renderer axis
  geometry from it.
- Proved the browser render package's typed input/scene/page/output limits,
  tiered cancellation, monotonic progress, and per-page virtualization with
  dedicated tests, including the Rust-boundary input ceiling and a render-time
  limit breach mapping to a typed facade error.

- Added typed, bounded parse provenance for primary and tolerant CFB container
  paths, surfaced consistently through `Workbook`, diagnose JSON, CLI, and WASM.
- Added a deterministic Korean BIFF8 exact-oracle fixture covering an
  SST/CONTINUE compression transition, Unicode sheet/text, numeric adjacency,
  and a cached-string formula, plus malformed CP949 panic-free coverage.
- Added a bounded deterministic Excel custom-number-format engine covering
  section selection, conditions, locale/currency markers, fractions,
  scientific notation, date/time and elapsed tokens, literals, and text
  placeholders across XLS, XLSX, and XLSB display paths.
- Added standalone `rxls-render` with one backend-neutral fixed-point scene,
  deterministic SVG/PDF/PNG replay, authored and single-page pagination,
  verified caller/OFL font packs, CJK/complex-script shaping, rich text,
  cross-format style and conditional-format resolution, images, drawings,
  charts, sparklines, path-free bundle identities, and explicit resource and
  fidelity warnings.
- Added the worker-based `@rxls/render-worker` browser/WASM distribution with
  cancellation, progress, virtual sheet/tile/page output, strict CSP and
  memory limits, installed-package Chromium coverage, immutable package
  inspection, third-party notices, SBOM evidence, and a protected tag-only npm
  publication workflow.
- Added a license-reviewed, semantically deduplicated rendering corpus plus a
  deterministic four-format 800-workbook lattice, pinned LibreOffice/Poppler
  container oracle, multi-metric visual and semantic gates, authored-print
  parity, same-SHA full-campaign comparison, and reviewed per-format/feature
  baseline ratcheting.

### Changed

- Required the public release source to contain exactly one parentless commit,
  and mutation-guarded that invariant in the hosted workflow policy.
- Moved release-source validation ahead of repository scripts and tool setup,
  disabled persisted checkout credentials, and bound candidate downloads to an
  exact workflow run attempt so reruns cannot mix immutable evidence bundles.
- Made CodeQL and the browser renderer unconditional on public `main` pushes,
  so single-root history publication cannot be skipped by GitHub's bounded
  changed-file evaluation; pull requests retain their scoped path filters.
- Aligned the release candidate's Python test environment with CI by installing
  the exact reference-reader and render-harness library versions before the
  canonical 774-test script suite.
- Grouped weekly Dependabot updates across all six independent Cargo manifests
  so shared dependency and lockfile migrations arrive in one reviewable PR.
- Extended public hygiene to exclude local environment files and reject
  registry credentials and internal requirements-document traces in source and
  packaged archives.
- Made public package-preserving edits transactional for cell values, appended
  rows, cleared ranges, defined names, sheet visibility, the active sheet, and
  sheet tab colors. Each edit validates a cloned package and replaces live
  state only after the complete result passes validation.
- Normalized every formula-authoring entry point by removing all leading `=`
  characters, and made checked writes reject formula-valued cached results
  with a typed row-and-column error while retaining unchecked compatibility.
- Bound rendered scene identity and replay metadata to shaped glyph, face, and
  cluster fields. Pagination transforms now move glyph origins and cluster
  metrics together, and merged glyph runs retain their actual cluster index.
- Defaulted cells without an authored vertical alignment to the bottom of their
  row and matched Calc's 1 pt top and bottom in-cell offsets while preserving
  middle alignment and clipping behavior.
- Matched Calc 26.2.3 by suppressing worksheet and authored print gridlines in
  the `SinglePageSheets` fidelity override while continuing to honor source
  print-gridline settings and the caller flag in authored pagination.
- Carried authoritative visual-line and retained-source records from layout
  into SVG and PDF semantic output, keeping wrapped, clipped, bidirectional,
  and repeated-title text in stable source order across paint and clip groups.
- Distinguished exact authored page geometry from Calc's bounded imported-file
  quantization with a 15,000-micropoint acceptance envelope, and extended
  hosted oracle evidence to attest Type0 TrueType, Type0 CFF, and Type3
  fallback inventories together with font embedding, subsetting, Unicode
  extraction, and page geometry.
- Enforced SemVer compatibility across default, no-default, and all-feature API
  surfaces, and expanded lint, test, and package gates across the CLI feature
  combinations and both WASM bindings.
- Made browser-render CI react to changes in the committed full-parity
  baseline, ensuring a baseline update produces fresh same-revision browser
  evidence for the hosted release gates.
- Advanced the stable diagnose JSON contract to schema v2 for the new
  provenance object; schema v1 remains frozen rather than receiving new keys.
- Preserved format-native imported row and column geometry through Calc-style
  cumulative print bounds, while distinguishing XLSX automatic cached rows
  from manual overrides and honoring XLSB `fUnsynced` row-height authority.
- Aligned repeated print-title pagination with Calc for middle title bands,
  protected breaks, sparse pages, title-only boundaries, and single-page
  sheet bounds.
- Retained OOXML chart-space fills, major-gridline presence, and series line
  widths (including visible zero-width hairlines) for consistent SVG, PDF, and
  PNG replay.
- Made ODS General and inherited number-style display resolution typed and
  deterministic, including literal currency/text tokens and repeated cells
  that cross differently formatted columns.
- Hardened PDF Type3 semantic extraction at adjacent-cell, clipping, RTL,
  rotation, and mixed-script boundaries without adding visible paint.
- Matched Calc's printer-path semantic shortening for clipped, unwrapped
  `DrawStrings` cells, including its one-grid-pixel allowance, proportional
  UTF-16 source cutoff, scalar- and shaped-cluster-safe boundary handling, and
  full-source retention at the final sheet output edge without changing
  visible paint.
- Replaced the inferred `SinglePageSheets` gridline-only coordinate transform
  with LibreOffice 26.2.3.2's source-native per-track cell-axis fit. Page and
  drawing geometry retain the original axis while cells, text, borders, and
  gridlines share Calc's 20-twip-padded, independently truncated fit.
- Updated the locked patch dependencies to `serde` 1.0.229 and `thiserror`
  2.0.20, and re-pinned the hosted render-tool identity for Pillow 12.3.0.
- Advanced immutable workflow pins to checkout 7.0.1, setup-python 7.0.0,
  setup-node 7.0.0, and an atomic CodeQL 4.37.8 init/analyze pair, with policy
  tests that reject unreviewed identities or version comments.
- Refreshed the pinned 916-file public-corpus gate to 868 successful opens and
  48 exact expected rejections with zero unexpected failures or accepts. The
  four independent visible-value cohorts remain at 100% over 414 XLS, 387
  OOXML, 18 XLSB, and 14 ODS comparable files.

### Fixed

- Matched Calc's DrawStrings source cutoff for uniform RTL cells, one-sided
  indent margins, and kerning-disabled worksheet widths while retaining full
  source for uniform cells on right-to-left sheets and Calc's sheet-direction-
  specific mixed RTL EditEngine grouping.
- Scoped mixed-script complete-source retention to one visual line and kept
  right-to-left authored-print scalar clipping groups intact across projection.
- Upgraded the pinned `cargo-semver-checks` release to 0.49.0 so hosted Rust
  1.96 rustdoc JSON v60 remains covered by the exact-version SemVer gate.
- Retained OOXML chart theme/default Latin fonts, uniform text styling by
  semantic role, axis roles and visibility, and exact supported plot/legend
  semantics. Unsupported visible chart constructs now fail closed to a typed
  placeholder instead of inheriting an unrelated worksheet font or silently
  approximating the source chart.
- Hardened OOXML relationship selection and theme/chart parsing against
  duplicate identifiers, mismatched relationship types, malformed targets,
  incomplete themes, unsupported markup, and workbook-wide chart resource
  amplification.
- Resolved uniquely matching OOXML package parts across producer-specific ASCII
  case and path-separator variants while rejecting ambiguous case-folded
  matches, restoring Apache POI `49609.xlsx` and calamine `issue_419.xlsx`.
- Classified malformed OOXML package relationships separately from corrupt ZIP
  signatures, excluded exact expected rejections from OOXML parity only when
  the full taxonomy matches, and made the ODS visible-text oracle prefer
  localized display text over boolean metadata.
- Rejected Pie and Doughnut charts whose nonnegative value total is not finite,
  and normalized slice ratios before multiplying by a full turn so valid
  extreme finite values render without intermediate floating-point overflow.
- Evaluated numeric and duplicate conditional-format rules across their full
  authored ranges, including sparse cells beyond the rendered subset.
- Prevented sparse CSV, HTML, Markdown, and WASM exports from performing
  unbounded dense-gap work or allocating output beyond their declared limits;
  legacy string-returning helpers now produce an explicit bounded fallback.
- Hardened PDF syntax attestation to recognize only line-delimited stream
  objects with validated direct lengths and terminators. Binary font and image
  payloads can no longer fabricate, hide, or satisfy textual PDF evidence such
  as `ActualText`.
- Rejected invalid glyph identifiers and conflicting TrueType/CFF font
  programs before Type0 serialization, bounded retained font bytes, generated
  deterministic PDF identifiers, and corrected composite-font width mapping.
- Extended public-hygiene auditing to reject Markdown task-list syntax in
  public release inputs and converted the public contribution prompt to plain
  verification bullets.
- Prevented no-default-feature test runs from executing a stale CLI binary by
  feature-gating the CLI integration target and accepting only Cargo-owned
  executable paths.
- Made the Python release and render evidence harnesses portable across native
  Windows and Linux for UTF-8 subprocess output, path separators, line endings,
  directory durability, file-size capabilities, and privilege-gated symlink
  security cases without weakening the Linux checks.

## [0.1.2] - 2026-07-16

This release combines the remaining correctness, editing, runtime, security,
and release-engineering work into one large release.

### Added

- Completed BIFF/XLSB formula-source recovery, including the audited official
  function table, reference flags, 3D/name/shared/array expressions, and
  explicit `_xlfn.RXLS_PARTIAL(...)` markers for unsupported token sequences.
- Expanded deterministic formula evaluation with range/name/date/coercion
  semantics, shared operation and formula-dependency depth budgets, and
  explicit calculated, cached, unsupported, and error outcomes.
- Added cross-format rich-text, layout, style, Unicode/code-page, and negative
  corpus coverage, including a licensed Korean CP949 BIFF5 fixture.
- Added atomic package-preserving worksheet rename/add/delete, transactions,
  merge and layout editing, legacy-note and hyperlink CRUD, exact-range data
  validations, safe existing-table bottom-row resizing, and atomic filesystem
  save support.
- Added bounded configurable CSV export, stable diagnostic JSON schema and CLI
  exit contracts, plus independent-consumer and LibreOffice smoke gates.
- Added a frozen Rust API inventory, compile-time contract tests, and complete
  read/inspect/evaluate/edit/create/export/diagnose examples.
- Added a publishable WASM/npm package with typed errors, Node and real-browser
  parity smokes, a demo, input limits, and bundle-size budgets.
- Added all-reader and formula fuzzing, ZIP resource limits, dependency/license
  policy, deterministic CycloneDX SBOM generation, and reproducible diagnose
  plus package-edit/save performance evidence with enforced resource budgets.
- Added deterministic release manifests, archive-aware public-hygiene checks,
  a fail-closed two-candidate bundle comparator with same-SHA performance
  reproducibility limits, exact-SHA publication attestations, and
  post-publication crate plus downloaded-WASM Node/browser install/execute,
  docs.rs, asset, and checksum verification.
- Added independent LibreOffice smokes for authored/edited XLSX and
  package-edited XLSM, including exact VBA/content-type preservation and an
  assertion that only the expected `MacrosPresentNotExecuted` warning appears.
- Added immutable GitHub Actions policy enforcement, fixed release and fuzz
  toolchains, and retained exact tool-version evidence.
- Added deterministic, hashed seed corpora and pre-campaign replay for every
  fuzz target, including valid XLSX/XLSM editing seeds.
- Expanded the packed WASM/npm contract across XLS, XLSX, XLSM, XLSB, and ODS
  with native parity, condition-correct Node/browser typings, executed
  TypeScript consumers, and real-browser coverage of the shipped demo.

### Changed

- Synchronized native, WASM, npm, and lockfile identities at 0.1.2 and made
  drift a CI/release failure.
- Consolidated the pinned 916-file corpus baseline at 869 successful opens and
  47 classified rejections, with zero unexpected failures or accepts; parity
  reports now bind the exact manifest digest and installed oracle versions.
- Made output, feature, MSRV, unsupported-input, and SemVer compatibility
  policies explicit and regression-tested.
- Made successful CLI help stdout-only while invalid usage remains stderr-only,
  and added an isolated exact-crate consumer plus `cargo install` smoke for
  pre-publication archives and published registry versions.
- Preserved retained BIFF and XLSB external-name tables and rendered original
  `NameX` names with explicit external-workbook provenance.
- Rejected non-finite or nested formula cell values, oversized/illegal XML
  text, invalid or colliding defined names, and invalid W3CDTF property updates
  before package mutation.

### Security

- Reject unsupported ZIP compression and over-budget entry counts, part sizes,
  aggregate expansion, and names before package parsing.
- Preserve fuzz crash artifacts and add short pull-request and extended
  scheduled fuzz gates for every reader and the formula path.
- Enforce dependency advisory, license, and source policy during CI and release.
- Reject zero-based whole-row references without arithmetic underflow; the
  regression was discovered by the formula decompilation/evaluation fuzzer.

## [0.1.1] - 2026-07-13

### Fixed

- Hardened `.xls` BIFF parsing for OLE2 `Workbook`/`Book` streams that are malformed
  or semantically empty by introducing explicit header/truncation checks.
  Arbitrary bytes no longer parse as a successful (empty) workbook; they now
  return `Error::Biff`, while still allowing valid header-only BIFF payloads to
  round-trip as an empty but typed `Workbook` (and `extract_text` still reports
  `NoText`).
- Added regression tests for malformed `Workbook` streams (empty stream and random
  bytes), unsupported or misplaced `BOF` records, truncated records, unbalanced
  substreams, and valid-header, no-cell BIFF payloads.

## [0.1.0] - 2026-07-11

First public release. `rxls` is a native Rust spreadsheet toolkit with no JVM,
Apache POI, or runtime subprocess dependency.

### Added

- Readers for `.xls` (BIFF8 and BIFF5/7), `.xlsx`, `.xlsb`, and `.ods`, with
  typed cells, formulas and cached values, merged ranges, hyperlinks, comments,
  validation rules, tables, views, page setup, images, charts, defined names,
  document properties, and sheet visibility where the source format exposes them.
- A styled `.xlsx` writer covering formulas, merged cells, rich strings,
  hyperlinks, comments, images, charts, tables, validation, conditional
  formatting, protection, print settings, views, and document properties.
- Package-preserving `.xlsx` and `.xlsm` editing through `Spreadsheet`, with a
  typed `EditCapability` explaining why read-only formats or lossy packages
  cannot be saved.
- A rectangular `Range` API, optional `serde` row deserialization, optional
  `chrono` conversions, and calamine-style workbook convenience methods.
- Bounded deterministic formula evaluation with typed cached-value fallbacks for
  unsupported, volatile, circular, external, or oversized expressions.
- CSV, HTML, and Markdown export, deterministic `WorkbookReport` JSON, and CLI
  commands for extraction, conversion, diagnosis, comparison, and corpus reports.
- A portable `wasm32` adapter plus an isolated `wasm-bindgen` `cdylib` for
  extraction, export, and report generation.
- Reproducible public-corpus and oracle harnesses. The pinned 916-file recipe
  opens 876 inputs with 40 expected rejections and zero unexpected failures;
  comparable files reach 99.520% mean `.xls`, 99.889% mean `.xlsx`/`.xlsm`,
  and 100.000% mean `.xlsb` and `.ods` parity under the documented gates.
- Fuzz targets for parsing, authoring, and package-preserving editing.

### Changed

- The minimum supported Rust version is 1.85 and is enforced across no-default,
  default, and all-feature builds.
- Migrated `cfb` from 0.10 to 0.14 and `quick-xml` from 0.36 to 0.41 after unit,
  MSRV, and full public-corpus regression verification. `zip` remains on the
  compatible 2.x line because 8.x requires Rust 1.88.
- `Cargo.lock` is tracked and CI, packaging, and publication use locked
  dependency resolution.
- CI now covers public hygiene, all feature combinations, strict rustdoc,
  Python harnesses, package verification, `wasm32`, and a pinned parity corpus.
- Tag releases validate `v<package-version>` on `main`, emit checksummed release
  evidence, publish idempotently, and create or update the GitHub release.

### Security

- The crate forbids unsafe Rust and applies bounds, depth, node, part-size,
  recursion, range, and accumulated-text limits to untrusted input.
- Shared-string amplification, malformed CFB stream sizes, ZIP package metadata,
  XML entity references, and XML 1.0 character validity are checked before
  allocation or mutation.
- Edit operations preflight write-side budgets and preserve every untouched
  package part byte-for-byte; a package that cannot be preserved is read-only.
- Public release tooling scans tracked and untracked release inputs, including
  Office package member names and XML, for secrets, local paths, and internal
  project traces.

### Fixed

- Reassembled BIFF `LABEL`, `RSTRING`, cached formula strings, and shared strings
  that span `CONTINUE` records, including per-chunk compression changes.
- Recovered implicit `.xlsx` rows and cells without `r` attributes.
- Prevented nested BIFF chart or pivot substreams from desynchronizing later
  worksheets.
- Bounded shared-string reference amplification and tolerant CFB fallback reads
  that previously could request attacker-controlled allocations.
- Preserved and validated XML character references across strings, formulas,
  comments, metadata, charts, drawings, and editable package parts after the
  `quick-xml` migration.

[Unreleased]: https://github.com/HyunjoJung/rxls/compare/v0.3.1...HEAD
[0.3.1]: https://github.com/HyunjoJung/rxls/releases/tag/v0.3.1
[0.3.0]: https://github.com/HyunjoJung/rxls/releases/tag/v0.3.0
[0.2.2]: https://github.com/HyunjoJung/rxls/releases/tag/v0.2.2
[0.2.1]: https://github.com/HyunjoJung/rxls/releases/tag/v0.2.1
[0.2.0]: https://github.com/HyunjoJung/rxls/releases/tag/v0.2.0
[0.1.4]: https://github.com/HyunjoJung/rxls/releases/tag/v0.1.4
[0.1.3]: https://github.com/HyunjoJung/rxls/releases/tag/v0.1.3
[0.1.2]: https://github.com/HyunjoJung/rxls/releases/tag/v0.1.2
[0.1.1]: https://github.com/HyunjoJung/rxls/releases/tag/v0.1.1
[0.1.0]: https://github.com/HyunjoJung/rxls/releases/tag/v0.1.0
