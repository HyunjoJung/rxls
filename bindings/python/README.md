# rxls-py

Python bindings for [`rxls`](https://github.com/HyunjoJung/rxls), a native Rust
spreadsheet toolkit.

- **PyPI package:** `rxls-py`
- **Import name:** `import rxls`
- **Python compatibility:** Python 3.9+ (`abi3-py39` wheels)
- **Supported formats:**
  - Read: `.xls` (BIFF8/5/7 including legacy ANSI codepages such as CP949), `.xlsx`, `.xlsm`, `.xlsb`, `.ods`
  - Author: styled `.xlsx`
  - Package-preserving edit: `.xlsx` and `.xlsm` (retains untouched ZIP parts, VBA projects, pivot tables, charts, and comments byte-for-byte)

`rxls-py` is versioned and released independently of the core `rxls` Rust crate
and CLI. Every parsing, export, authoring, editing, and save operation releases
the Python GIL and reports failures as a structured `rxls.RxlsError` without
panicking.

## Installation

Install prebuilt wheels from [PyPI](https://pypi.org/project/rxls-py/)
(Python 3.9+, `cp39-abi3` wheels for `manylinux_2_28` x86_64/aarch64, macOS
arm64/x86_64, and Windows x64):

```console
pip install rxls-py
```

To build a wheel from a source checkout (requires Rust 1.88+ and `maturin`):

```console
python -m pip install maturin
maturin build --manifest-path bindings/python/Cargo.toml --release --locked
python -m pip install target/wheels/rxls_py-*.whl
```

## Quick start

### Read workbooks and export CSV, HTML, or Markdown

```python
import rxls

wb = rxls.open_path("tests/fixtures/xlsx/reader-structural.xlsx")
print(wb.format, wb.sheet_names())

sheet = wb.sheet(0)
for row in sheet.rows():
    print([(cell.row, cell.col, cell.kind, cell.value) for cell in row])

csv_all = wb.to_csv(sheet_name=wb.sheet_names()[0])
csv_slice = wb.to_csv(0, cell_range="A1:C3", formula_policy="escape")
html_table = wb.to_html(0)
md_table = wb.to_markdown(0)
report = wb.report()
```

### Bounded loading and lazy streaming

```python
import rxls

opts = rxls.OpenOptions(
    max_inflated_bytes=64 * 1024 * 1024,
    max_retained_bytes=32 * 1024 * 1024,
    sheet_names=["Summary"],
)
wb = rxls.open_path("report.xlsx", options=opts)

reader = rxls.open_reader_path("large.xlsx")
print(reader.sheet_names())
first_100 = reader.read_worksheet_cells(0, limit=100)
```

### Author styled `.xlsx` workbooks

```python
import rxls

wb = rxls.create_workbook()
wb.set_properties(title="Quarterly Summary", creator="Analytics")

header = rxls.Format(bold=True, color="#FFFFFF", fill="#1F4E78", align="center")
money = rxls.Format(num_fmt="#,##0.00")

sheet = wb.add_sheet("Summary")
sheet.write(0, 0, "Item", format=header)
sheet.write(0, 1, "Amount", format=header)
sheet.write(1, 0, "Hardware")
sheet.write(1, 1, 1250.5, format=money)
sheet.write_formula(2, 1, "SUM(B2:B2)", cached=1250.5, format=money)
sheet.set_column_width(0, 20.0)
sheet.freeze_panes(1, 0)

xlsx_bytes = wb.to_xlsx_checked()
wb.save_xlsx("summary.xlsx")
```

### Lossless `.xlsx` / `.xlsm` editing with atomic transactions

```python
import rxls

sp = rxls.open_editable_path("template.xlsm")
assert sp.can_edit

with sp.transaction():
    sp.set_cell("Data", 1, 0, "Updated")
    sp.set_formula("Data", 1, 1, "SUM(A1:A1)", cached=42.0)

# save() returns bytes; save_to() always refuses to overwrite the original input file.
updated_bytes = sp.save()
sp.save_to("template-updated.xlsm")
```

Read-only formats (`.xls`, `.xlsb`, `.ods`) open with `sp.can_edit == False`
and reject edits or saves with `rxls.RxlsError(kind="read_only")`.

`open_editable()` and `open_editable_path()` accept `OpenOptions` only when
restricting `max_inflated_bytes` or `max_sheets` below the defaults; DOM-only
options (`max_retained_bytes`, `max_style_bytes`, `max_image_bytes`,
`codepage`, `sheet_names`) fail closed with `RxlsError(kind="invalid_argument")`.
`Spreadsheet.set_document_properties(...)` preserves omitted (`None`) fields,
matching `Workbook.set_properties(...)`. Each `Spreadsheet.transaction()`
context manager is single-use, rejects `save()`/`save_to()` while active, and
rolls back automatically if abandoned or exited with an exception.

## Error contract

All parsing, export, authoring, editing, and I/O failures raise
`rxls.RxlsError` with structured attributes aligned with `rxls-wasm`:

- `kind`: stable machine-readable code (for example `"not_ole2"`, `"biff"`, `"zip"`, `"sheet_out_of_range"`, `"output_too_large"`, `"read_only"`, `"overwrite_refused"`)
- `message`: human-readable message
- `location`: component where the error occurred (`"container"`, `"workbook"`, `"xml"`, `"sheet_index"`, `"output"`, `"edit"`, `"write"`, `"path"`)
- `cause`: optional underlying detail string
- `sheet`, `row`, `col`: optional worksheet name and 0-based coordinates

## License

MIT. Third-party Rust dependency notices are generated into
[`THIRD_PARTY_NOTICES.txt`](THIRD_PARTY_NOTICES.txt).
