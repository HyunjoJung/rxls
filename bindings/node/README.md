# @rxls/node (Node.js)

Native Node.js bindings (`napi-rs`) for [`rxls`](https://github.com/HyunjoJung/rxls),
a native Rust spreadsheet toolkit.

- **npm package:** `@rxls/node`
- **Prebuilt binary packages (`optionalDependencies`):**
  - `@rxls/node-linux-x64-gnu` (Linux x64, glibc >= 2.28)
  - `@rxls/node-linux-arm64-gnu` (Linux arm64, glibc >= 2.28)
  - `@rxls/node-darwin-x64` (macOS x64)
  - `@rxls/node-darwin-arm64` (macOS arm64)
  - `@rxls/node-win32-x64-msvc` (Windows x64)
- **Node.js compatibility:** Node.js 20+ (CommonJS, ESM, and strict TypeScript declarations)
- **Supported formats:**
  - Read: `.xls` (BIFF8/5/7 including legacy ANSI codepages such as CP949), `.xlsx`, `.xlsm`, `.xlsb`, `.ods`
  - Author: styled `.xlsx`
  - Package-preserving edit: `.xlsx` and `.xlsm` (retains untouched ZIP parts, VBA projects, pivot tables, charts, and comments byte-for-byte)

For browser/WebAssembly environments, use [`rxls-wasm`](https://www.npmjs.com/package/rxls-wasm).

`@rxls/node` is versioned and released independently of the core `rxls`
Rust crate and CLI. Heavy operations run asynchronously on Node.js's libuv
threadpool (`AsyncTask`) so the JavaScript event loop stays responsive. Bounded
synchronous `*Sync` variants are also provided with an explicit 32 MiB input
ceiling (`DEFAULT_SYNC_MAX_INPUT_BYTES`). Every failure rejects or throws a
structured `RxlsError` without panicking.

## Installation

Install from [npm](https://www.npmjs.com/package/@rxls/node) (Node.js 20+;
installs the matching `@rxls/node-*` prebuilt platform binary automatically):

```console
npm install @rxls/node
```

To build the native addon from a source checkout (requires Rust 1.88+ and Node.js 20+):

```console
cargo build --manifest-path bindings/node/Cargo.toml --release --locked
```

## Quick start

### Read workbooks and export CSV, HTML, or Markdown (ESM / TypeScript)

```ts
import { openPath, RxlsError } from "@rxls/node";

const wb = await openPath("tests/fixtures/xlsx/reader-structural.xlsx");
console.log(wb.format, wb.sheetNames());

const sheet = wb.sheet(0);
for (const row of sheet.rows()) {
  console.log(row.map((c) => [c.row, c.col, c.kind, c.value]));
}

const csvAll = await wb.toCsv({ sheetName: wb.sheetNames()[0] });
const csvSlice = await wb.toCsv({
  sheet: 0,
  range: "A1:C3",
  formulaPolicy: "escape",
});
const htmlTable = await wb.toHtml({ sheet: 0 });
const mdTable = await wb.toMarkdown({ sheet: 0 });
const report = await wb.report();
```

### Bounded loading and lazy streaming

```ts
import { openPath, openReaderPath } from "@rxls/node";

const wb = await openPath("report.xlsx", {
  maxInflatedBytes: 64 * 1024 * 1024,
  maxRetainedBytes: 32 * 1024 * 1024,
  sheetNames: ["Summary"],
});

const reader = await openReaderPath("large.xlsx");
console.log(reader.sheetNames());
const first100 = await reader.readWorksheetCells({ sheet: 0, limit: 100 });
```

### Author styled `.xlsx` workbooks

```ts
import { createWorkbook, Format } from "@rxls/node";

const wb = createWorkbook();
wb.setProperties({ title: "Quarterly Summary", creator: "Analytics" });

const header = new Format({
  bold: true,
  color: "#FFFFFF",
  fill: "#1F4E78",
  align: "center",
});
const money = new Format({ numFmt: "#,##0.00" });

const sheet = wb.addSheet("Summary");
sheet.write(0, 0, "Item", header);
sheet.write(0, 1, "Amount", header);
sheet.write(1, 0, "Hardware");
sheet.write(1, 1, 1250.5, money);
sheet.writeFormula(2, 1, "SUM(B2:B2)", 1250.5, money);
sheet.setColumnWidth(0, 20.0);
sheet.freezePanes(1, 0);

const xlsxBytes = await wb.toXlsxChecked();
await wb.saveXlsx("summary.xlsx");
```

### Lossless `.xlsx` / `.xlsm` editing with atomic transactions

```ts
import { openEditablePath } from "@rxls/node";

const sp = await openEditablePath("template.xlsm");
if (!sp.canEdit) {
  throw new Error(`Read-only workbook: ${sp.readOnlyReason}`);
}

await sp.transaction(async (tx) => {
  tx.setCell("Data", 1, 0, "Updated");
  tx.setFormula("Data", 1, 1, "SUM(A1:A1)", 42.0);
  tx.setDocumentProperties({ title: "Updated Template" });
});

// save() returns a Buffer; saveTo() always refuses to overwrite the original input file.
const updatedBytes = await sp.save();
await sp.saveTo("template-updated.xlsm");
```

Read-only formats (`.xls`, `.xlsb`, `.ods`) open with `sp.canEdit === false`
and reject edits, transactions, or saves with `RxlsError(kind: "read_only")`.

`openEditable()` and `openEditablePath()` accept `OpenOptions` only when
restricting `maxInflatedBytes` or `maxSheets` below the defaults; DOM-only
options (`maxRetainedBytes`, `maxStyleBytes`, `maxImageBytes`, `codepage`,
`sheetNames`) fail closed with `RxlsError(kind: "invalid_argument")`.
`Spreadsheet.setDocumentProperties(...)` preserves omitted (`undefined`) fields,
matching `Workbook.setProperties(...)`. Active transactions reject `save()` /
`saveTo()`, disallow nested or concurrent transactions, and automatically roll
back if the callback throws or rejects.

### Synchronous APIs

Every top-level read/edit/reader/export/save operation also provides a `*Sync`
variant (`openSync`, `openPathSync`, `extractTextSync`, `openEditableSync`,
`openEditablePathSync`, `openReaderSync`, `openReaderPathSync`, etc.).
Synchronous entry points enforce a documented 32 MiB input ceiling
(`DEFAULT_SYNC_MAX_INPUT_BYTES`) and throw `RxlsError(kind: "input_too_large")`
guiding callers to the async API for larger workbooks.

## Error contract

All parsing, export, authoring, editing, and I/O failures throw or reject with
`RxlsError` (`err instanceof Error && err instanceof RxlsError`) exposing
structured properties aligned with `rxls-wasm` and `rxls-py`:

- `kind`: stable machine-readable code (for example `"not_ole2"`, `"biff"`, `"zip"`, `"sheet_out_of_range"`, `"input_too_large"`, `"output_too_large"`, `"read_only"`, `"overwrite_refused"`, `"invalid_argument"`)
- `message`: human-readable message
- `location`: component where the error occurred (`"container"`, `"workbook"`, `"xml"`, `"sheet_index"`, `"input"`, `"output"`, `"edit"`, `"write"`, `"path"`, `"options"`, `"format"`)
- `cause`: optional underlying detail string (`string | null`)
- `sheet`, `row`, `col`: optional worksheet name and 0-based coordinates (`string | null`, `number | null`)

## License

MIT. Third-party Rust dependency notices are generated into
[`THIRD_PARTY_NOTICES.txt`](THIRD_PARTY_NOTICES.txt).
