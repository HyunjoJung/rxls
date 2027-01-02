# Compatibility

[Back to README](../README.md)

This guide covers the `rxls` **0.3.1** core and CLI, source checkouts and
separately versioned adapters. Reading, authoring and preservation editing
have different format requirements.

## Release and source boundaries

Core 0.3.1 requires Rust 1.88. For a Rust 1.85 project, pin
[`rxls = "=0.1.4"`](https://crates.io/crates/rxls/0.1.4). Use
`cargo install rxls --version =0.1.4 --locked` for that CLI.
WASM and render-worker versions below refer to the 2026-10-13 registry
snapshot; native Python and Node.js bindings are versioned and published
independently.

| Surface | Version | Installation boundary |
|---|---|---|
| Native core and CLI | [0.3.1](https://crates.io/crates/rxls/0.3.1) | `cargo install rxls --version =0.3.1 --locked` with Rust 1.88+ |
| General WASM adapter | [0.1.4](https://www.npmjs.com/package/rxls-wasm/v/0.1.4) | `npm install rxls-wasm@0.1.4`; read-only synchronous Node/browser API |
| Render worker | [0.3.0](https://www.npmjs.com/package/@rxls/render-worker/v/0.3.0) | `npm install @rxls/render-worker@0.3.0`; protocol `rxls.render-worker.v2` |
| Local MCP server | Unpublished | Build `bindings/mcp` from a reviewed source revision; see the [walkthrough](../bindings/mcp/README.md#open-read-edit-and-save-a-copy) |
| Python bindings (`rxls-py`) | [0.1.0](https://pypi.org/project/rxls-py/0.1.0/) | `pip install rxls-py` (`import rxls`, Python 3.9+ `cp39-abi3` wheels); separate PyPI package boundary |
| Node.js native bindings (`@rxls/node`) | [0.1.0](https://www.npmjs.com/package/@rxls/node/v/0.1.0) | `npm install @rxls/node` (Node.js 20+, CJS/ESM/TypeScript, prebuilt `@rxls/node-*` platform packages); separate npm package boundary |
| VS Code preview | [0.1.0](https://github.com/HyunjoJung/rxls/releases/tag/vscode-v0.1.0) | Marketplace, Open VSX, or the checksum-verified release VSIX |

The general WASM API and rendering worker are separate packages. Their
JavaScript entry points do not automatically expose every native Rust method.
Worker clients, runtime modules, and generated WASM must come from the same
package version. See the [installed-consumer checks](validation.md#installed-distribution-snapshot)
for the scope of the registry audit. Historical `0.1.3` evidence retains its
original version and Rust 1.85 baseline.

Installing registry `rxls = "=0.1.3"` does not select the APIs added in 0.1.4.
The batch examples in [Formula support](formulas.md) and
[Preservation and editing](preservation.md) work with 0.1.4 and later.
Their evaluator budgets and edit limits
are separate contracts; successful evaluation is not proof that a cache value
can be written to XLSX.

## Format matrix

| Format | Read | Create | Preserve and edit | Cargo requirement |
|---|:---:|:---:|:---:|---|
| `.xls` (BIFF8/5/7) | Yes | No | No | Always available |
| `.xlsx` | Yes | Yes | Yes | `xlsx`, enabled by default |
| `.xlsm` | Yes | No | Yes, including retained VBA | `xlsx`, enabled by default |
| `.xlsb` | Yes | No | No | `xlsb` |
| `.ods` | Yes | No | No | `ods` |

`Workbook::open` detects the input container from bytes and returns one
`Workbook` model for every enabled read format. `Spreadsheet::open` exposes the
same parsed workbook plus edit capability; XLS, XLSB, and ODS report a typed
read-only reason. An incomplete or metadata-lossy OOXML package may remain
readable while edits are rejected.

## Reading

The common cell model includes text, numbers, Excel date serials, booleans,
errors, and formulas with cached values. Search and indexing callers can use
`extract_text` or `Workbook::to_text`, while structured callers can retain
coordinates, typed cells, dimensions, formulas, and metadata.

Date/time serials and percentages are rendered through retained number-format
metadata. Excel custom formats cover positive/negative/zero/text sections,
conditions and colors, locale and currency markers, grouping and scaling,
fractions, scientific notation, date/time and elapsed tokens, literals,
escapes, and text placeholders. ODS prefers the source display paragraph and
uses typed-value fallbacks when no display paragraph is present.

### Reader-surfaced metadata

| Surface | API | Sources |
|---|---|---|
| Merged ranges | `Sheet::merged_ranges()` | XLS `MERGECELLS`, XLSX `mergeCells` |
| Formula text and cached value | `Cell::Formula` | XLS, XLSX, XLSB, and ODS; source text is best effort |
| Defined names | `Workbook::defined_names()` | Named ranges in all read formats |
| Document properties | `Workbook::properties` | OOXML package properties, XLS OLE properties, ODS `meta.xml` |
| Sheet visibility | `Sheet::is_hidden()` | All read formats |
| Hyperlinks | `Sheet::hyperlinks()` | OOXML relationships, XLSB `BrtHLink`, BIFF `HLINK`, ODS `text:a` |
| Comments and notes | `Sheet::comments()` | OOXML comments, XLSB comment parts, BIFF `Note`/`TxO`, ODS annotations |
| Data validation | `Sheet::data_validations()` | OOXML, XLSB, BIFF, and ODS validation records |
| Tables | `Sheet::tables()` and workbook table lookup helpers | OOXML/XLSB table parts and named ODS database ranges |
| Sheet view and panes | `Sheet::sheet_view()` | OOXML, XLSB, and BIFF view records |
| Autofilter | `Sheet::autofilter_range()` | OOXML, XLSB, BIFF, and ODS filter ranges |
| Page setup | `Sheet::page_setup()` | Print area, repeat rows/columns, orientation, margins, scaling, header, footer |
| Charts | `Sheet::charts()` | Anchored OOXML worksheet charts |
| Images | `Sheet::images()` and `Workbook::pictures()` | OOXML worksheet images and ODS package images |

Reader-populated layout, style, and view data is a documented cross-format
subset. It does not promise that every authoring setter can be reconstructed as
a complete writer template. Read-discovered merges, for example, are tracked
separately from authoring merges so reading never changes write output.

### Range and typed rows

- `worksheet_range` exposes rectangular row views with absolute bounds.
- `Range::used_cells()` returns relative coordinates and
  `Range::used_cells_abs()` retains worksheet coordinates.
- Formula ranges expose rectangular lookup, relative and absolute used-cell
  iteration, and allocation-free `row_views()`.
- Workbook helpers include `worksheet_range_at`, `worksheets`,
  `worksheet_formula`, and `sheets_metadata`.
- The `serde` feature provides typed row deserialization, configurable header
  rows, typed headers, raw `Cell` rows, and numeric deserialization helpers.
- The `chrono` feature converts Excel date/time and duration serials to
  `chrono` types while retaining raw serial access.

Run the self-contained [typed-row example](../examples/typed_rows.rs) from a
source checkout:

```sh
cargo +1.88.0 run --locked --features serde --example typed_rows
```

It writes and reopens an XLSX in memory, maps the header to a named Serde
struct, and propagates both header and row conversion errors. `serde` is
opt-in; `xlsx` is enabled by default. With defaults disabled, use
`--no-default-features --features xlsx,serde`. Expected stdout:

```text
Road: price=125.5, awarded=true
Bridge: price=88, awarded=false
```

Formula re-evaluation is a bounded deterministic subset, not a full Excel
calculation engine. See [Formula support](formulas.md).

## Creating XLSX

`Workbook::new` authors XLSX files without a template. The writer supports:

- fonts, fills, borders, number formats, alignment, wrapping, row heights, and
  column widths;
- merged ranges, frozen panes, autofilters, hyperlinks, rich strings, and
  legacy comments/notes;
- page orientation, margins, print areas, repeating rows/columns, headers, and
  footers;
- sheet and cell protection, tab colors, data validation, and conditional
  formatting;
- PNG/JPEG images, bar/line/pie/scatter charts, sparklines, and worksheet
  tables.

Styles are interned into deduplicated OOXML resource tables. Writer features
are checked by in-tree `openpyxl` gates. Pivot tables, threaded comments, macro
creation, and authoring formats other than XLSX are outside the current scope.

Core 0.2.0 writes equal adjacent column layouts as compact
ranges, including imported full-width formats. Unspecified gaps remain
distinct. This authoring optimization does not rewrite the retained column
intervals of package-preserving `Spreadsheet` edits.

## Export, diagnostics, CLI, WASM, MCP, and VS Code

A sheet or workbook can be exported to CSV, HTML, or Markdown. CSV export has
an explicit formula-text policy for callers that will open output in
spreadsheet software.

### Matching CLI and Rust CSV output

The [runnable CSV example](../examples/csv_export.rs) creates a synthetic XLSX
with worksheet `Data`, text containing a delimiter, quotes and an embedded
newline, and the literal text `=1+1`. Run these commands from the checkout root
with the default `xlsx,cli` features:

```sh
cargo +1.88.0 run --locked --example csv_export
cargo +1.88.0 run --locked --bin rxls -- csv target/csv-recipe/source.xlsx \
  --sheet 0 --formula-injection preserve --max-output-bytes 1024 > target/csv-recipe/preserve.cli.csv
cargo +1.88.0 run --locked --bin rxls -- csv target/csv-recipe/source.xlsx \
  --sheet 0 --formula-injection escape --max-output-bytes 1024 > target/csv-recipe/escape.cli.csv
cargo +1.88.0 run --locked --bin rxls -- csv target/csv-recipe/source.xlsx \
  --sheet 0 --delimiter ';' --newline crlf --bom --formula-injection escape \
  --max-output-bytes 1024 > target/csv-recipe/excel.cli.csv
cmp target/csv-recipe/preserve.rust.csv target/csv-recipe/preserve.cli.csv
cmp target/csv-recipe/escape.rust.csv target/csv-recipe/escape.cli.csv
cmp target/csv-recipe/excel.rust.csv target/csv-recipe/excel.cli.csv
```

`cmp` succeeds silently for each byte-identical pair. The example uses
`export_csv` with these `CsvOptions`; it requires `xlsx` only to generate/read
the sample. With defaults disabled, run it with `--features xlsx`.

| Output | `delimiter` | `newline` | `bom` | `formula_policy` |
| --- | --- | --- | --- | --- |
| `preserve` | `','` | `CsvNewline::Lf` | `false` | `CsvFormulaPolicy::Preserve` |
| `escape` | `','` | `CsvNewline::Lf` | `false` | `CsvFormulaPolicy::Escape` |
| `excel` | `';'` | `CsvNewline::CrLf` | `true` | `CsvFormulaPolicy::Escape` |

All three use `max_output_bytes: 1024`. `CsvOptions::default()` uses comma,
LF, no BOM, `Preserve`, and a 256 MiB output limit. Fields containing the
delimiter, quotes, CR or LF are quoted; embedded quotes are doubled and embedded
newlines are retained. The preserved CLI output is:

```csv
name,note,input
"a,""b""","line1
line2",=1+1
```

`escape` prefixes the last field with an apostrophe, producing `'=1+1`
(serialized as the quoted CSV field `"'=1+1"`).
It also prefixes text beginning with `+`, `-`, `@`, tab, CR or LF. This changes
the exported field text; it is not a universal guarantee about spreadsheet
applications. Preserve is the default. The `excel` variant starts with the
UTF-8 BOM bytes `EF BB BF` and uses CRLF between records; the newline inside
`line1\nline2` remains LF.

The Rust library returns a string **without** a final record separator. The
example explicitly adds the CLI's final LF/CRLF and checks its bytes against
the limit before writing, so the files above match exactly.

To reproduce a byte-limit error:

```sh
if cargo +1.88.0 run --locked --bin rxls -- csv target/csv-recipe/source.xlsx \
  --max-output-bytes 8 > target/csv-recipe/limited.csv; then
  echo 'unexpected export success' >&2
  exit 1
fi
test ! -s target/csv-recipe/limited.csv
```

The CLI reports `CSV output exceeds the configured 8-byte limit` on stderr
and exits with code 65 without partial CSV on stdout. Shell redirection may
still create an empty file. The Rust example checks the corresponding
`CsvExportError::OutputTooLarge { limit: 8 }`; no partial string is returned.

### Selecting a worksheet and a CSV range

Use `--sheet-name` for an exact, case-sensitive match when worksheets may
change order. Use either `--sheet-name` or the zero-based `--sheet` index.
The default is index 0. Chart sheets cannot be exported.

With the workbook from the example above, this exports columns B and C
and includes a blank third row.

```sh
cargo +1.88.0 run --locked --bin rxls -- csv target/csv-recipe/source.xlsx \
  --sheet-name Data --range B1:C3 --max-output-bytes 1024
```

`--range` accepts one cell or an inclusive rectangle within A1:XFD1048576.
The first cell is the top left corner. Empty fields and rows, including
those outside the populated cells, stay in the output. The byte limit
includes the BOM if requested, quoting, delimiters and every record
separator, including the last one. Invalid selections and over-limit
exports write no CSV to stdout. Omit `--range` for the usual whole-sheet
output.

### Other interfaces

`WorkbookReport` provides machine-readable sheet, cell, formula, document
property, feature inventory, and parse-provenance data. The CLI exposes this as
`rxls diagnose` and also provides `info`, `csv`, `compare`, and
`corpus-report`. Successful help and command output use stdout; usage and
operational errors use stderr. Exit classifications and diagnose schema changes
are compatibility-controlled behavior.

The isolated `bindings/wasm` crate exposes the core model through generated Node
and browser entry points, TypeScript declarations, structured `RxlsError`
objects, and a synchronous 32 MiB input limit. It is published as
`rxls-wasm 0.1.4`, separately from the native CLI.

The isolated `bindings/python` crate (`rxls-py`, `import rxls`) exposes reading
across all five formats (`.xls`, `.xlsx`, `.xlsm`, `.xlsb`, `.ods`),
`OpenOptions` resource budgets, lazy `WorkbookReader` streaming, bounded
CSV/HTML/Markdown export (including sheet-name and A1 range selection), styled
`.xlsx` authoring, and lossless `.xlsx`/`.xlsm` editing with atomic
`Spreadsheet.transaction()` rollbacks and source-file overwrite protection. It
targets Python 3.9+ via `abi3-py39` wheels, releases the GIL across heavy
operations, and maps every failure to a structured `RxlsError`. `rxls-py` has an
independent package and release boundary from the core `rxls` Rust crate and CLI.

The isolated `bindings/node` crate (`@rxls/node` on npm with prebuilt platform
optional packages `@rxls/node-linux-x64-gnu`, `@rxls/node-linux-arm64-gnu`,
`@rxls/node-darwin-x64`, `@rxls/node-darwin-arm64`, and
`@rxls/node-win32-x64-msvc`) exposes the same five-format reading,
`OpenOptions` budgets, lazy `WorkbookReader` streaming, bounded
CSV/HTML/Markdown export, styled `.xlsx` authoring, and lossless `.xlsx`/`.xlsm`
editing with atomic `Spreadsheet.transaction()` rollbacks to Node.js 20+ via
CommonJS, ESM, and strict TypeScript declarations. Heavy operations run
asynchronously on Node.js's libuv threadpool (`AsyncTask`) without blocking the
event loop, while bounded `*Sync` variants enforce a 32 MiB input ceiling
(`DEFAULT_SYNC_MAX_INPUT_BYTES`). Linux binaries target glibc 2.28 or newer.
Browser/WebAssembly callers continue to use `rxls-wasm`. `@rxls/node` has
an independent package and release boundary from the core `rxls` Rust crate and
CLI.

The isolated `bindings/mcp` crate exposes nine local stdio tools for opening,
inspecting, reading, exporting, preservation-editing, save-copying, and closing
workbook sessions. It accepts paths rather than workbook bytes, canonicalizes
them below one or more configured roots, and opens no network listener. One
workbook is capped at 32 MiB, four sessions at 128 MiB of current package bytes,
one range at 10,000 cells, one edit batch at 100 cells, and each JSON-RPC line
and structured result at 1 MiB. XLS, XLSB, and ODS are read-only; only retained
XLSX/XLSM sessions with `EditCapability::ReadWrite` can mutate or save. The MCP
crate is currently built from the source workspace and is not independently
published.

The renderer, published `@rxls/render-worker` package, and local MCP server are
separately versioned surfaces. They are not included in the
published core crate and do not extend the read, write, edit, CLI, or core WASM
compatibility claims.
The worker keeps retained workbook bytes inside its dedicated session. For
editable XLSX/XLSM packages it exposes typed cell inspection, cell value or
formula replacement, document-property replacement, undo/redo, and preserved
package serialization. Its history is capped at 20 entries and 32 MiB. XLS,
XLSB, ODS, and metadata-lossy OOXML return stable read-only reasons before any
mutation is attempted. An editable session reserves that full history budget
inside the worker's 128 MiB aggregate open-resource ceiling before it opens.

The [public browser viewer](https://hyunjojung.github.io/rxls/) is built from
that worker and the static `viewer/` application. It provides local file and
project-sample inspection, sheet and page rendering, zoom, SVG/PNG export, and
the bounded XLSX/XLSM edit operations above. Downloads preserve the source
`.xlsm` extension and untouched VBA/package parts. Workbook bytes stay in the
browser session; the viewer remains a separately versioned product surface
rather than part of the core crate's SemVer contract.

The separately packaged `extensions/vscode` custom editor provides read-only
previews for XLS, XLSX, XLSM, XLSB, and ODS through the same worker. It supports
sheet and page navigation, zoom, explicit and file-change reload, and SVG/PNG
export. Inputs are capped at 32 MiB, at most four active previews retain 128 MiB
in aggregate, and export messages are capped at 16 MiB. Workbook bytes remain
inside the extension host and isolated webview worker. The extension opens no
external network connection, collects no telemetry, uses a packaged-resource
CSP, and supports both Restricted Mode and virtual workspaces. It is versioned
and verified independently from the core crate.

## Cargo features

| Feature | Default | Surface |
|---|:---:|---|
| `cli` | Yes | Builds the `rxls` binary |
| `xlsx` | Yes | XLSX/XLSM reading, XLSX writing, package-preserving editing |
| `xlsb` | No | XLSB reader; enables XLSX package support |
| `ods` | No | ODS reader |
| `serde` | No | Typed row deserialization |
| `chrono` | No | Date/time and duration conversions |
| `full` | No | All library format and typed-data features; excludes `cli` |

Features are additive. Use `default-features = false` for an XLS-only library
build or `features = ["full"]` for every reader and typed-data helper. The
minimum supported Rust version for this checkout is 1.88. The previously
published Rust 1.85 artifacts retain their original compiler requirement.

For the API and semantics in this guide, select core 0.3.1. CI and release
verification compare all, default, and no-default feature APIs against
the published 0.1.3 baseline.
Compatible updates may add APIs and `#[non_exhaustive]` variants under the
crate's SemVer policy. Pin an exact version when the dependency graph or
documented behavior must remain exact.
