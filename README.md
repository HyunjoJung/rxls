# rxls

**English** | [한국어](README.ko.md)

**One native Rust toolkit for legacy and modern spreadsheet files.**

Read XLS, XLSX, XLSB, and ODS through one typed model. Create XLSX and modify
XLSX/XLSM while preserving untouched package parts.

[![Crates.io](https://img.shields.io/crates/v/rxls.svg)](https://crates.io/crates/rxls)
[![Docs.rs](https://docs.rs/rxls/badge.svg)](https://docs.rs/rxls)
[![PyPI](https://img.shields.io/pypi/v/rxls-py.svg)](https://pypi.org/project/rxls-py/)
[![npm](https://img.shields.io/npm/v/@rxls/node.svg)](https://www.npmjs.com/package/@rxls/node)
[![Live viewer](https://img.shields.io/badge/live-viewer-176b3a.svg)](https://hyunjojung.github.io/rxls/)
[![CI](https://github.com/HyunjoJung/rxls/actions/workflows/ci.yml/badge.svg)](https://github.com/HyunjoJung/rxls/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![MSRV](https://img.shields.io/badge/MSRV-1.88-orange.svg)

`rxls` is built for applications that encounter spreadsheet files from
different eras and tools. The core library requires no JVM or Apache POI,
performs no Office automation, and spawns no subprocesses. Its parsers use
bounded inputs and typed failures for malformed or unsupported documents.

```sh
cargo add rxls@0.3.1 --features full
```

Want to help? Start with a [good first issue](https://github.com/HyunjoJung/rxls/issues?q=is%3Aissue%20is%3Aopen%20label%3A%22good%20first%20issue%22)
and the [first-contribution guide](CONTRIBUTING.md#your-first-contribution).
See [First successful file operation](docs/first-success.md) for Rust, CLI, Python, Node.js, browser and MCP entry points,
and the [roadmap](ROADMAP.md) for project direction and focused contribution priorities.

## Why rxls

- **One read model.** `Workbook::open` detects XLS, XLSX, XLSB, or ODS and
  exposes the same typed `Cell`, sheet, range, metadata, and export surfaces.
- **Native Rust.** Legacy BIFF and Korean cp949 workbooks are handled in-process
  without a Java runtime, Office installation, or helper executable.
- **Preservation-aware editing.** `Spreadsheet` modifies supported XLSX/XLSM
  structures while retaining untouched declared package parts byte-for-byte,
  including VBA content.

## Format support

| Format | Read | Create | Preserve and edit | Public visible-value check |
|---|:---:|:---:|:---:|---|
| `.xls` (BIFF2–8) | Yes | No | No | 416/416 vs `xlrd` |
| `.xlsx` | Yes | Styled XLSX | Yes | 387/387 vs `openpyxl` |
| `.xlsm` | Yes | No | Yes, including retained VBA | Included in the OOXML result |
| `.xlsb` | Yes | No | No | 18/18 vs `pyxlsb` |
| `.ods` | Yes | No | No | 14/14 vs bounded ODF XML |

Reading all four formats requires `features = ["full"]`. XLS is always
available; XLSX/XLSM is enabled by default. See
[Compatibility](docs/compatibility.md) for the exact format, metadata, feature,
CLI, export, WASM, and local MCP boundaries.

### Common read surfaces

The source format changes the parser, not the application-facing model:

| Need | API |
|---|---|
| Searchable text | `extract_text`, `Workbook::text` |
| Typed coordinates | `Sheet::cell`, `cells`, `dimensions` |
| Rectangular data | `worksheet_range`, row views, relative and absolute used cells |
| Workbook structure | sheet visibility, names, properties, tables, panes, print setup |
| Embedded features | formulas, hyperlinks, comments, validation, charts, and images where available |
| Typed ingestion | optional `serde` rows and `chrono` date/time conversions |

The readers retain number-format metadata for dates, times, percentages, and
custom display formats. Formula cells keep both recoverable source text and the
cached value supplied by the producing application. Legacy workbooks with a
missing or incorrect codepage can use `Workbook::open_with_codepage`.

## Quick start

### Read XLS, XLSX, XLSB, or ODS

```rust
let bytes = std::fs::read("book.xls")?;

// Plain text for search and indexing.
let text = rxls::extract_text(&bytes)?;
println!("{text}");

// Typed cells for structured processing.
let workbook = rxls::Workbook::open(&bytes)?;
for sheet in &workbook.sheets {
    for (_row, _col, cell) in sheet.cells() {
        match cell {
            rxls::Cell::Text(value) => println!("{value}"),
            rxls::Cell::Number(value) => println!("{value}"),
            _ => {}
        }
    }
}
```

`Workbook::open` detects the container from its bytes. The same call works for
every enabled read format.

From a source checkout, run the self-contained [typed-row example](examples/typed_rows.rs)
with `serde` enabled (`xlsx` is enabled by default):

```sh
cargo +1.88.0 run --locked --features serde --example typed_rows
```

### Create a styled XLSX

`Workbook::to_xlsx_checked` creates a new XLSX package from the common model,
including models read with `Workbook::open`. For supported edits to an existing
XLSX/XLSM template, use `Spreadsheet` to retain its existing styles, theme, and
column records.

```rust
use rxls::{CellStyle, HAlign, Workbook};

let mut workbook = Workbook::new();
let sheet = workbook.add_sheet("Operations Report");
let header = CellStyle::new()
    .bold()
    .fill([0xDD, 0xEB, 0xF7])
    .align(HAlign::Center)
    .wrap();

sheet.write_styled(0, 0, "Item", &header);
sheet.write_styled(0, 1, "Amount", &header);
sheet.write_url(1, 0, "https://example.com/report", "July operations");
sheet.write_styled(1, 1, 150_000_000.0, &CellStyle::new().num_fmt("$#,##0"));
sheet.set_col_width(0, 42.0);
sheet.freeze_panes(1, 0);
sheet.autofilter(0, 0, 1, 1);

std::fs::write("report.xlsx", workbook.to_xlsx())?;
```

### Edit an existing XLSX or XLSM

```rust
use rxls::{Cell, Spreadsheet};

let bytes = std::fs::read("book.xlsx")?;
let mut spreadsheet = Spreadsheet::open(&bytes)?;
spreadsheet.set_cell_value(
    "Data",
    0,
    0,
    Cell::Text("Updated through rxls".into()),
)?;
std::fs::write("book-edited.xlsx", spreadsheet.save()?)?;
```

Use the same flow with an XLSM input and output to retain its VBA project. An
incomplete or metadata-lossy OOXML package remains readable but is rejected for
edits that cannot meet the preservation contract.

### Python (`rxls-py`)

Prebuilt `cp39-abi3` wheels on [PyPI](https://pypi.org/project/rxls-py/) install
without a Rust toolchain, JVM, or Office installation (Python 3.9+ on
`manylinux_2_28` x86_64/aarch64, macOS arm64/x86_64, and Windows x64). The
package name is `rxls-py` and the import name is `rxls`:

```sh
pip install rxls-py
```

```python
import rxls

# Author a styled .xlsx workbook.
wb = rxls.create_workbook()
header = rxls.Format(bold=True, color="#FFFFFF", fill="#1F4E78", align="center")
sheet = wb.add_sheet("Summary")
sheet.write(0, 0, "Item", format=header)
sheet.write(0, 1, "Amount", format=header)
sheet.write(1, 0, "Hardware")
sheet.write(1, 1, 1250.5, format=rxls.Format(num_fmt="#,##0.00"))
wb.save_xlsx("report.xlsx")

# Read (.xls, .xlsx, .xlsm, .xlsb, .ods) and export CSV / Markdown.
opened = rxls.open_path("report.xlsx")
print(opened.format, opened.sheet_names())
print(opened.to_csv(0))
print(opened.to_markdown(0))

# Lossless .xlsx / .xlsm editing with atomic rollback.
sp = rxls.open_editable_path("report.xlsx")
with sp.transaction():
    sp.set_cell("Summary", 1, 1, 1500.0)
sp.save_to("report-edited.xlsx")
```

See the [Python bindings guide](bindings/python/README.md) for `OpenOptions`
budgets, lazy `WorkbookReader` streaming, `RxlsError` codes, and source wheel
builds.

### Node.js (`@rxls/node`) and browsers (`rxls-wasm`)

For Node.js 20+ (CommonJS, ESM, and TypeScript), install the native addon from
[npm](https://www.npmjs.com/package/@rxls/node). Prebuilt `@rxls/node-*`
binaries ship for Linux (`linux-x64-gnu`, `linux-arm64-gnu`), macOS
(`darwin-x64`, `darwin-arm64`), and Windows (`win32-x64-msvc`):

```sh
npm install @rxls/node
```

```js
import { createWorkbook, Format, openEditablePath, openPath } from "@rxls/node";

// Author a styled .xlsx workbook.
const wb = createWorkbook();
const header = new Format({ bold: true, color: "#FFFFFF", fill: "#1F4E78", align: "center" });
const sheet = wb.addSheet("Summary");
sheet.write(0, 0, "Item", header);
sheet.write(0, 1, "Amount", header);
sheet.write(1, 0, "Hardware");
sheet.write(1, 1, 1250.5, new Format({ numFmt: "#,##0.00" }));
await wb.saveXlsx("report.xlsx");

// Read (.xls, .xlsx, .xlsm, .xlsb, .ods) and export CSV / Markdown.
const opened = await openPath("report.xlsx");
console.log(opened.format, opened.sheetNames());
console.log(await opened.toCsv({ sheet: 0 }));
console.log(await opened.toMarkdown({ sheet: 0 }));

// Lossless .xlsx / .xlsm editing with atomic rollback.
const sp = await openEditablePath("report.xlsx");
await sp.transaction((tx) => {
  tx.setCell("Summary", 1, 1, 1500.0);
});
await sp.saveTo("report-edited.xlsx");
```

Heavy calls run asynchronously on libuv; bounded `*Sync` variants are also
available. See the [Node.js bindings guide](bindings/node/README.md) for
`OpenOptions`, `WorkbookReader` streaming, `RxlsError`, and source builds.

For browser and WebAssembly runtimes, use the separate read-only WASM package
[`rxls-wasm`](https://www.npmjs.com/package/rxls-wasm)
([WASM package guide](bindings/wasm/npm/README.md)).

## Preservation

Package-preserving editing is intentionally narrower than reading. It covers
XLSX and XLSM cell/formula/range edits, document and sheet metadata, sheet
lifecycle, layout and panes, print areas, merges, legacy notes, hyperlinks,
exact-range data validation, and safe bottom-row resizing of existing tables.

Every mutation checks edit capability before changing package state.
`Spreadsheet::transaction` applies a batch to an isolated clone and commits it
only after serialization succeeds. On error, the workbook, retained package
bytes, and `edited_parts()` remain unchanged.

rxls does not insert or delete rows or columns and does not guess how to repair
unsafe structural dependencies. See the complete
[preservation and editing contract](docs/preservation.md).

## Validation

<!-- public-corpus-summary:en:start -->
**Public corpus (2026-08-22):** 916 files, 870 opened, 46 expected rejections,
0 unexpected failures, and 0 unexpected accepts. Visible-value checks reached
100.000% mean parity or recall across 416 comparable `.xls`, 387
`.xlsx`/`.xlsm`, 18 `.xlsb`, and 14 `.ods` files.
<!-- public-corpus-summary:en:end -->

| Release | Tests | Distribution |
|---|---|---|
| `0.1.3` · MIT · MSRV 1.85 | 1,092 all-target/all-feature tests on the exact release source | [crates.io](https://crates.io/crates/rxls/0.1.3) · [docs.rs](https://docs.rs/rxls/0.1.3/rxls/) · [GitHub Release](https://github.com/HyunjoJung/rxls/releases/tag/v0.1.3) |

The claim is based only on public, reproducible fixtures and corpora. Oracle
versions, input-manifest hashes, expected rejection classes, exact reproduction
commands, release provenance, and the separate rendering evidence are recorded
in [Validation and reproducibility](docs/validation.md).

## Demo and architecture

### Browser viewer

[Open the live rxls viewer](https://hyunjojung.github.io/rxls/) to inspect XLS,
XLSX, XLSM, XLSB, or ODS files without installing rxls. Files are processed in
a bounded WebAssembly worker in the browser and are not uploaded. The viewer
includes project-owned samples, sheet and page modes, zoom, and SVG/PNG export.
For retained XLSX/XLSM packages it can also edit typed cell values, formulas,
and document properties, undo or redo changes, and download a new workbook
while preserving untouched package parts, including VBA. XLS, XLSB, and ODS
remain explicitly read-only.

The source workspace also builds a separately versioned, read-only
[VS Code custom editor](extensions/vscode/README.md). It reuses the same local
worker for XLS, XLSX, XLSM, XLSB, and ODS previews, with sheet/page navigation,
zoom, reload-on-change, and SVG/PNG export. Workbook bytes stay inside the
extension host and its webview worker; the extension has no telemetry or
external network client.

Install rxls Spreadsheet Preview 0.1.0 from the
[Visual Studio Marketplace](https://marketplace.visualstudio.com/items?itemName=HyunjoJung.rxls-spreadsheet-preview)
for VS Code or the
[Open VSX Registry](https://open-vsx.org/extension/HyunjoJung/rxls-spreadsheet-preview)
for compatible clients such as VSCodium. The
[GitHub release](https://github.com/HyunjoJung/rxls/releases/tag/vscode-v0.1.0)
remains the canonical byte-level artifact: it includes the verified VSIX,
matching SHA-256 file, exact source commit, and cross-platform CI evidence.

### Editor embedding (development)

Build the private [editor embed package](packages/editor-embed/README.md) from
current source to place the spreadsheet editor in an application. Each iframe
owns its workbook, drafts, history and worker. The parent API returns XLSX/XLSM
copies for the host application to save.

### Video demos

| English demo | Korean demo |
|---|---|
| [![rxls 0.1.3 English live demo](.github/assets/rxls-demo-thumbnail-en.png)](https://youtu.be/Z7tNhqMdCVU) | [![rxls 0.1.3 Korean live demo](.github/assets/rxls-demo-thumbnail.png)](https://youtu.be/IzmFd_ARh1A) |
| [Watch the 2:53 English demo](https://youtu.be/Z7tNhqMdCVU) | [Watch the 2:54 Korean demo](https://youtu.be/IzmFd_ARh1A) |

The demos use the real `v0.1.3` CLI to read a BIFF5/cp949 workbook and all four
supported read formats, create a styled XLSX report, inspect it in Excel 16, and
reopen it with `openpyxl 3.1.5`.

![rxls architecture: untrusted bytes pass through bounded format parsers into one typed model and public surfaces](.github/assets/rxls-architecture-en.png)

Format-specific parsing ends at one typed workbook model. The library, CLI,
export, diagnostics, editing, WASM, and local MCP surfaces build on that model. See
[Format internals](docs/format-internals.md) for the implementation boundaries.

## Documentation

| Guide | Contents |
|---|---|
| [Compatibility](docs/compatibility.md) | Format, Cargo feature, metadata, export, CLI, WASM, MCP, and VS Code support |
| [Preservation and editing](docs/preservation.md) | XLSX/XLSM edit capability, atomicity, retained parts, and non-goals |
| [Validation and reproducibility](docs/validation.md) | Public corpus, oracles, release evidence, and reproduction commands |
| [Format internals](docs/format-internals.md) | BIFF, codepages, OOXML/ODS parsing, bounds, and failure behavior |
| [Formula support](docs/formulas.md) | Cached formulas, deterministic evaluation, and typed fallback reasons |
| [Python bindings](bindings/python/README.md) | Published `rxls-py` (`import rxls`) wheels, reading, export, authoring, and lossless editing |
| [Node.js native bindings](bindings/node/README.md) | Published `@rxls/node` native addon, async/sync APIs, prebuilt platform packages, and editing |
| [WASM bindings](bindings/wasm/npm/README.md) | Published `rxls-wasm` browser/WebAssembly read-only package |

API documentation is published on [docs.rs](https://docs.rs/rxls). The
[changelog](CHANGELOG.md) records release-level changes.

## Features and status

| Cargo feature | Default | Surface |
|---|:---:|---|
| `cli` | Yes | Builds the `rxls` binary |
| `xlsx` | Yes | XLSX/XLSM reading, XLSX writing, and package-preserving editing |
| `xlsb` | No | XLSB reader; also enables XLSX package support |
| `ods` | No | ODS reader |
| `serde` | No | Typed row deserialization |
| `chrono` | No | Date/time and duration conversions |
| `full` | No | All library format and typed-data features; excludes `cli` |

### Built-in surfaces

- **Reader metadata:** defined names, document properties, visibility,
  hyperlinks, notes, validation, tables, panes, filters, page setup, charts,
  and images use shared typed accessors where the source format exposes them.
- **XLSX authoring:** fonts, fills, borders, number formats, alignment, merged
  ranges, panes, filters, page setup, protection, validation, conditional
  formatting, images, charts, sparklines, tables, rich strings, and notes.
- **Formula handling:** source and cached values are retained. The bounded
  evaluator computes a documented deterministic subset and otherwise returns
  the cached value with a typed `FormulaUnsupportedReason`.
- **Export and diagnostics:** CSV, HTML, and Markdown output sit alongside
  `WorkbookReport` JSON with sheet/cell/formula counts, properties, feature
  inventory, and parse provenance.
- **Portable interfaces:** the native CLI, published Python bindings
  ([`rxls-py`](https://pypi.org/project/rxls-py/) / `import rxls`), published
  Node.js native bindings ([`@rxls/node`](https://www.npmjs.com/package/@rxls/node)
  / `napi-rs`), published browser/WASM adapter
  ([`rxls-wasm`](https://www.npmjs.com/package/rxls-wasm)), source-built local
  stdio MCP server, and read-only VS Code preview expose the same core model.
  MCP sessions are path-scoped, return structured output, and preserve
  XLSX/XLSM package parts; workbook bytes never enter protocol messages or a
  network listener.

```sh
cargo install rxls --version =0.3.1 --locked
rxls info book.xlsx
rxls diagnose book.xlsx
rxls csv book.xlsx --sheet 0 --max-output-bytes 1048576
```

Install the separately versioned language bindings directly from PyPI and npm:

```sh
pip install rxls-py
npm install @rxls/node
npm install rxls-wasm
```

The local stdio MCP server (`bindings/mcp`) is currently unpublished and built
from a source checkout:

```sh
cargo build --release --manifest-path bindings/mcp/Cargo.toml --locked
bindings/mcp/target/release/rxls-mcp --root /path/to/spreadsheets
```

See the [Python bindings guide](bindings/python/README.md),
[Node.js bindings guide](bindings/node/README.md), and
[WASM package guide](bindings/wasm/npm/README.md) for package APIs, resource
budgets, source builds, and error contracts, and the
[MCP server guide](bindings/mcp/README.md) for its nine tools, client
configuration, filesystem boundary, and resource limits.

The native library and CLI in [0.3.1](https://crates.io/crates/rxls/0.3.1)
require Rust 1.88 or newer. On Rust 1.85, pin
[`rxls = "=0.1.4"`](https://crates.io/crates/rxls/0.1.4). The videos and
historical corpus results above describe 0.1.3. See the
[0.3.1 changelog](CHANGELOG.md#031---2027-01-01) and
[compatibility boundaries](docs/compatibility.md#release-and-source-boundaries).
The renderer,
`@rxls/render-worker`, Python bindings (`rxls-py`), Node.js native bindings
(`@rxls/node`), local MCP server, and VS Code preview are separately gated workspace
surfaces and are not part of the published core crate contract.

## Contributing

Examples, documentation, reproducible bug reports, and regression tests are
welcome alongside code changes. Pick a [good first issue](https://github.com/HyunjoJung/rxls/issues?q=is%3Aissue%20is%3Aopen%20label%3A%22good%20first%20issue%22)
or browse [help wanted](https://github.com/HyunjoJung/rxls/issues?q=is%3Aissue%20is%3Aopen%20label%3A%22help%20wanted%22).
The [contribution guide](CONTRIBUTING.md#your-first-contribution) explains setup,
where the code lives, and which focused checks to run for your change. Draft
PRs and questions are welcome; the full release matrix is not required to
request review. See also the
[Code of Conduct](.github/CODE_OF_CONDUCT.md) and
[Security Policy](.github/SECURITY.md).

### Contributors

Thank you to everyone who has contributed to `rxls`:

- [@Runeville](https://github.com/Runeville)
- [@vhmns14](https://github.com/vhmns14)
- [@yungSNAT](https://github.com/yungSNAT)

See the [contributors graph](https://github.com/HyunjoJung/rxls/graphs/contributors)
for the complete list.

## License

Licensed under the [MIT License](LICENSE). Third-party dependency licenses are
listed in [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md). This crate
implements only the publicly documented [MS-XLS], [MS-XLSB], [MS-CFB],
[ECMA-376], and [ODF] specifications and contains no Microsoft source.

Microsoft and Excel are trademarks of the Microsoft group of companies. This
project is not affiliated with, endorsed by, or sponsored by Microsoft.

[MS-XLS]: https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/
[MS-XLSB]: https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xlsb/
[MS-CFB]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-cfb/
[ECMA-376]: https://ecma-international.org/publications-and-standards/standards/ecma-376/
[ODF]: https://docs.oasis-open.org/office/OpenDocument/v1.3/
