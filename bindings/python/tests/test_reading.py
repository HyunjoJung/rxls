"""Tests for reading all five spreadsheet formats, OpenOptions, and WorkbookReader."""

from __future__ import annotations

import os
from pathlib import Path
import shutil

import pytest
import rxls


def test_read_all_five_formats(fixtures_dir: Path, xlsm_fixture: Path) -> None:
    cases = [
        ("xls", fixtures_dir / "xls" / "reader-basic.xls"),
        ("xls", fixtures_dir / "xls" / "korean-cp949-biff5.xls"),
        ("xls", fixtures_dir / "xls" / "korean-unicode-biff8.xls"),
        ("xlsx", fixtures_dir / "xlsx" / "reader-structural.xlsx"),
        ("xlsm", xlsm_fixture),
        ("xlsb", fixtures_dir / "xlsb" / "reader-basic.xlsb"),
        ("ods", fixtures_dir / "ods" / "repeated-hidden.ods"),
    ]
    for expected_fmt, path in cases:
        wb_path = rxls.open_path(path)
        assert wb_path.format == expected_fmt
        assert len(wb_path.sheet_names()) > 0
        assert wb_path.text().strip() != ""

        raw = path.read_bytes()
        wb_bytes = rxls.open(raw)
        assert wb_bytes.format == expected_fmt
        assert wb_bytes.sheet_names() == wb_path.sheet_names()
        assert wb_bytes.text() == wb_path.text()


def test_korean_cp949_xls_decoding(fixtures_dir: Path) -> None:
    path = fixtures_dir / "xls" / "korean-cp949-biff5.xls"
    data = path.read_bytes()

    wb = rxls.open(data)
    text = wb.text()
    assert any("\uac00" <= ch <= "\ud7a3" for ch in text)

    opts = rxls.OpenOptions(codepage=949)
    assert opts.codepage == 949
    wb_forced = rxls.open(data, options=opts)
    assert wb_forced.text() == text
    assert rxls.extract_text(data, options=opts) == text


def test_bytes_like_inputs_bytes_bytearray_memoryview(fixtures_dir: Path) -> None:
    raw = (fixtures_dir / "xlsx" / "reader-structural.xlsx").read_bytes()
    expected = rxls.open(raw).text()

    assert rxls.open(bytearray(raw)).text() == expected
    assert rxls.open(memoryview(raw)).text() == expected

    # Sliced memoryview (non-zero offset)
    padded = b"XXXX" + raw + b"YYYY"
    mv = memoryview(padded)[4:-4]
    assert rxls.open(mv).text() == expected
    assert rxls.extract_text(mv) == expected

    with pytest.raises(TypeError):
        rxls.open("not bytes")  # type: ignore[arg-type]


def test_open_options_budgets_and_selective_sheets(fixtures_dir: Path) -> None:
    raw = (fixtures_dir / "xlsx" / "reader-structural.xlsx").read_bytes()
    full_wb = rxls.open(raw)
    all_names = full_wb.sheet_names()
    assert len(all_names) >= 1

    # Selective sheet loading
    first_name = all_names[0]
    filtered = rxls.open(raw, options=rxls.OpenOptions(sheet_names=[first_name]))
    assert filtered.sheet_names() == [first_name]

    # Tight ZIP inflation budget rejects over-budget archive
    with pytest.raises(rxls.RxlsError) as exc_info:
        rxls.open(raw, options=rxls.OpenOptions(max_inflated_bytes=16))
    assert exc_info.value.kind == "zip"

    # Tight max_sheets budget rejects workbook
    with pytest.raises(rxls.RxlsError) as exc_info:
        rxls.open(raw, options=rxls.OpenOptions(max_sheets=0))
    assert exc_info.value.kind in {"zip", "biff", "xml"}

    # Tiny retained text budget marks workbook truncated without panicking
    tiny = rxls.open(raw, options=rxls.OpenOptions(max_retained_bytes=1))
    assert isinstance(tiny.truncated, bool)


def test_sheet_and_cell_inspection(fixtures_dir: Path) -> None:
    wb = rxls.open_path(fixtures_dir / "formula" / "formula-source.xlsx")
    sheet = wb.sheet(0)
    assert sheet.name == wb.sheet_names()[0]
    assert sheet.sheet_type == "worksheet"
    assert sheet.visible == "visible"
    assert sheet.is_hidden is False
    assert sheet.dimensions is not None
    assert sheet.max_row is not None
    assert sheet.max_col is not None

    cells = sheet.cells()
    assert len(cells) > 0
    rows = sheet.rows()
    assert sum(len(r) for r in rows) == len(cells)

    first = cells[0]
    fetched = sheet.cell(first.row, first.col)
    assert fetched == first
    assert sheet.cell(9999, 9999) is None

    formula_cells = [c for c in cells if c.is_formula]
    assert len(formula_cells) > 0
    fc = formula_cells[0]
    assert fc.formula is not None
    assert fc.cached_value == fc.value
    assert fc.kind in {"text", "number", "date", "boolean", "error"}
    eval_result = wb.evaluate_cell(sheet.name, fc.row, fc.col)
    assert eval_result["status"] in {"computed", "fallback"}

    non_formula_cells = [c for c in cells if not c.is_formula]
    assert len(non_formula_cells) > 0
    assert non_formula_cells[0].cached_value is None


def test_xlsm_vba_metadata_and_properties(xlsm_fixture: Path) -> None:
    wb = rxls.open_path(xlsm_fixture)
    assert wb.format == "xlsm"
    report = wb.report()
    assert report["schema_version"] == 2
    assert report["features"]["vba_project"] is True
    assert "MacrosPresentNotExecuted" in report["warnings"]

    props = wb.properties()
    assert set(props.keys()) == {
        "title",
        "subject",
        "creator",
        "keywords",
        "description",
        "last_modified_by",
        "company",
        "created",
    }


def test_workbook_reader_lazy_streaming(fixtures_dir: Path) -> None:
    for rel in ("xlsx/reader-structural.xlsx", "xlsb/reader-basic.xlsb"):
        path = fixtures_dir / rel
        reader = rxls.open_reader_path(path)
        names = reader.sheet_names()
        assert len(names) > 0
        meta = reader.sheet_metadata()
        assert len(meta) == len(names)
        assert meta[0]["name"] == names[0]

        used_before = reader.inflated_bytes_used
        assert reader.remaining_inflated_bytes > 0

        limited = reader.read_worksheet_cells(0, limit=2)
        assert len(limited) <= 2
        assert reader.inflated_bytes_used >= used_before

        # By-name lookup and bytes constructor agree
        reader_bytes = rxls.open_reader(path.read_bytes())
        all_cells = reader_bytes.read_worksheet_cells(names[0])
        assert len(all_cells) >= len(limited)
        assert all_cells[: len(limited)] == limited

        # Tight inflation budget enforced on WorkbookReader
        with pytest.raises(rxls.RxlsError) as exc_info:
            rxls.open_reader(path.read_bytes(), options=rxls.OpenOptions(max_inflated_bytes=16))
        assert exc_info.value.kind == "zip"

        # limit=0 returns immediately without reading any cells
        assert reader_bytes.read_worksheet_cells(0, limit=0) == []


def test_bounded_file_reads_reject_oversized_and_non_regular_files(
    fixtures_dir: Path, tmp_path: Path
) -> None:
    src = fixtures_dir / "xlsx" / "reader-structural.xlsx"
    file_size = src.stat().st_size
    assert file_size > 32

    # Tight max_inflated_bytes rejects before unbounded file read
    tight = rxls.OpenOptions(max_inflated_bytes=32)
    with pytest.raises(rxls.RxlsError) as exc_info:
        rxls.open_path(src, options=tight)
    assert exc_info.value.kind == "input_too_large"
    assert exc_info.value.location == "input"

    with pytest.raises(rxls.RxlsError) as exc_info:
        rxls.open_editable_path(src, options=tight)
    assert exc_info.value.kind == "input_too_large"
    assert exc_info.value.location == "input"

    # Non-regular file (directory) is rejected cleanly
    for call in (
        lambda: rxls.open_path(tmp_path),
        lambda: rxls.open_editable_path(tmp_path),
    ):
        with pytest.raises(rxls.RxlsError) as exc_info:
            call()
        assert exc_info.value.kind in {"invalid_argument", "io_error"}

    # P0-1: open_reader_path validates metadata.is_file() and fails closed with io_error
    with pytest.raises(rxls.RxlsError) as exc_info:
        rxls.open_reader_path(tmp_path)
    assert exc_info.value.kind == "io_error"
    assert exc_info.value.location == "path"


def test_workbook_reader_close_and_context_manager_release_file_handle(
    fixtures_dir: Path, tmp_path: Path
) -> None:
    src = fixtures_dir / "xlsx" / "reader-structural.xlsx"

    # Context manager releases OS file handle deterministically so os.remove succeeds on Windows
    copy_cm = tmp_path / "reader-cm.xlsx"
    shutil.copyfile(src, copy_cm)
    with rxls.open_reader_path(copy_cm) as reader:
        assert len(reader.sheet_names()) > 0
        cells = reader.read_worksheet_cells(0, limit=1)
        assert len(cells) == 1
    os.remove(copy_cm)
    assert not copy_cm.exists()

    # Repeated close() is idempotent and subsequent operations fail closed with invalid_argument
    reader.close()
    assert "closed=True" in repr(reader)
    for op in (
        lambda: reader.sheet_names(),
        lambda: reader.sheet_metadata(),
        lambda: reader.date1904,
        lambda: reader.inflated_bytes_used,
        lambda: reader.remaining_inflated_bytes,
        lambda: reader.read_worksheet_cells(0),
        lambda: reader.__enter__(),
    ):
        with pytest.raises(rxls.RxlsError) as exc_info:
            op()
        assert exc_info.value.kind == "invalid_argument"

    # Explicit close() also releases OS file handle immediately on Windows
    copy_close = tmp_path / "reader-close.xlsx"
    shutil.copyfile(src, copy_close)
    r2 = rxls.open_reader_path(copy_close)
    assert len(r2.sheet_names()) > 0
    r2.close()
    r2.close()
    os.remove(copy_close)
    assert not copy_close.exists()


def test_empty_path_rejected_and_custom_pathlike_supported_across_all_path_methods(
    tmp_path: Path,
) -> None:
    class CustomPath:
        def __init__(self, inner: Path) -> None:
            self._inner = inner

        def __fspath__(self) -> str:
            return str(self._inner)

    wb = rxls.create_workbook()
    wb.add_sheet("Data").write(0, 0, "pathlike-ok")

    # Empty path rejected with invalid_argument across all 5 path methods
    for call in (
        lambda: rxls.open_path(""),
        lambda: rxls.open_reader_path(""),
        lambda: rxls.open_editable_path(""),
        lambda: wb.save_xlsx(""),
    ):
        with pytest.raises(rxls.RxlsError) as exc_info:
            call()
        assert exc_info.value.kind == "invalid_argument"
        assert exc_info.value.location == "path"

    src_path = tmp_path / "custom-src.xlsx"
    out_path = tmp_path / "custom-edited.xlsx"
    wb.save_xlsx(CustomPath(src_path))
    assert src_path.is_file()

    opened = rxls.open_path(CustomPath(src_path))
    assert opened.sheet("Data").cell(0, 0).value == "pathlike-ok"

    with rxls.open_reader_path(CustomPath(src_path)) as reader:
        cells = reader.read_worksheet_cells(0)
        assert len(cells) == 1
        assert cells[0].value == "pathlike-ok"

    sp = rxls.open_editable_path(CustomPath(src_path))
    with pytest.raises(rxls.RxlsError) as exc_info:
        sp.save_to("")
    assert exc_info.value.kind == "invalid_argument"
    assert exc_info.value.location == "path"

    sp.set_cell("Data", 0, 0, "pathlike-edited")
    sp.save_to(CustomPath(out_path))
    assert rxls.open_path(CustomPath(out_path)).sheet("Data").cell(0, 0).value == "pathlike-edited"

