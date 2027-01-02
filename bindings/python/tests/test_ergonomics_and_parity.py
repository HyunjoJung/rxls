"""Comprehensive tests for 0.2.0 ergonomics, data-pipeline APIs, native dates,
Core 0.3.1 read/edit/eval parity, and source_bytes-free report parity."""

from __future__ import annotations

import datetime
from io import BytesIO
import os
from pathlib import Path
import time
import zipfile

import pytest
import rxls


class _CustomPath:
    def __init__(self, inner: Path) -> None:
        self._inner = inner

    def __fspath__(self) -> str:
        return str(self._inner)


def _make_sample_workbook() -> rxls.Workbook:
    wb = rxls.create_workbook()
    s1 = wb.add_sheet("Sales")
    s1.write(0, 0, "Item")
    s1.write(0, 1, "Qty")
    s1.write(0, 2, "Price")
    s1.write(1, 0, "Apple")
    s1.write(1, 1, 3)
    s1.write(1, 2, 1.5)
    # Row 2 intentionally blank
    s1.write(3, 0, "Banana")
    s1.write(3, 2, 0.75)  # Col 1 intentionally blank

    s2 = wb.add_sheet("Notes")
    s2.write(0, 0, "Hello")
    return wb


# ---------- P1-4: Data-Pipeline APIs ----------


def test_iter_rows_dense_sparse_and_values_only() -> None:
    wb = _make_sample_workbook()
    sheet = wb.sheet("Sales")

    dense_cells = list(sheet.iter_rows())
    assert len(dense_cells) == 4
    assert [len(r) for r in dense_cells] == [3, 3, 3, 3]
    assert dense_cells[0][0] is not None and dense_cells[0][0].value == "Item"
    assert dense_cells[2] == [None, None, None]
    assert dense_cells[3][1] is None
    assert dense_cells[3][2] is not None and dense_cells[3][2].value == 0.75

    dense_vals = list(sheet.iter_rows(values_only=True, dense=True))
    assert dense_vals == [
        ["Item", "Qty", "Price"],
        ["Apple", 3.0, 1.5],
        [None, None, None],
        ["Banana", None, 0.75],
    ]

    sparse_vals = list(sheet.iter_rows(values_only=True, dense=False))
    assert sparse_vals == [
        ["Item", "Qty", "Price"],
        ["Apple", 3.0, 1.5],
        ["Banana", 0.75],
    ]

    sparse_cells = list(sheet.iter_rows(values_only=False, dense=False))
    assert len(sparse_cells) == 3
    assert [[c.value for c in row] for row in sparse_cells] == sparse_vals

    # Bounded sub-window
    sub = list(sheet.iter_rows(min_row=1, max_row=3, min_col=0, max_col=1, values_only=True))
    assert sub == [
        ["Apple", 3.0],
        [None, None],
        ["Banana", None],
    ]

    # Empty sheet
    empty_wb = rxls.create_workbook()
    empty_sheet = empty_wb.add_sheet("Empty")
    assert list(empty_sheet.iter_rows()) == []
    assert list(empty_sheet.iter_rows(values_only=True, dense=False)) == []


def test_iter_rows_validation_and_adversarial_dense_cap() -> None:
    wb = rxls.create_workbook()
    sheet = wb.add_sheet("Huge")
    sheet.write(0, 0, "top-left")
    sheet.write(1_048_575, 16_383, "bottom-right")

    # Adversarial 17-billion-cell dense extraction must fail closed with work_limit_exceeded
    with pytest.raises(rxls.RxlsError) as exc:
        sheet.iter_rows(dense=True, values_only=True)
    assert exc.value.kind == "work_limit_exceeded"

    # Sparse extraction on the exact same sheet succeeds cleanly
    assert list(sheet.iter_rows(dense=False, values_only=True)) == [
        ["top-left"],
        ["bottom-right"],
    ]

    # Inverted or out-of-range bounds fail closed
    with pytest.raises(rxls.RxlsError) as exc_inv:
        sheet.iter_rows(min_row=5, max_row=2)
    assert exc_inv.value.kind == "invalid_argument"

    with pytest.raises(rxls.RxlsError) as exc_neg:
        sheet.iter_rows(min_row=-1)
    assert exc_neg.value.kind == "invalid_argument"

    with pytest.raises(TypeError):
        sheet.iter_rows(min_row=True)  # type: ignore[arg-type]


def test_to_dicts_headers_duplicates_blank_and_validation() -> None:
    wb = rxls.create_workbook()
    sheet = wb.add_sheet("Data")
    # Row 0: preamble
    sheet.write(0, 0, "Report Title")
    # Row 1: headers with duplicates, pre-existing suffix collision, and blank header
    sheet.write(1, 0, "name")
    sheet.write(1, 1, "name")
    sheet.write(1, 2, "name_2")
    # col 3 blank -> col_4
    sheet.write(1, 4, 2025)
    # Row 2: data
    sheet.write(2, 0, "A")
    sheet.write(2, 1, "B")
    sheet.write(2, 2, "C")
    sheet.write(2, 3, "D")
    sheet.write(2, 4, 100)
    # Row 3: blank (skipped)
    # Row 4: sparse data
    sheet.write(4, 0, "E")

    rows_suffix = sheet.to_dicts(header_row=1)
    assert rows_suffix == [
        {"name": "A", "name_2": "B", "name_2_2": "C", "col_4": "D", "2025": 100.0},
        {"name": "E", "name_2": None, "name_2_2": None, "col_4": None, "2025": None},
    ]

    rows_cells = sheet.to_dicts(header_row=1, values_only=False)
    assert len(rows_cells) == 2
    assert isinstance(rows_cells[0]["name"], rxls.Cell)
    assert rows_cells[0]["name"].value == "A"
    assert rows_cells[1]["2025"] is None

    rows_last = sheet.to_dicts(header_row=1, duplicate_headers="last")
    assert rows_last[0]["name"] == "B"
    assert rows_last[0]["name_2"] == "C"

    with pytest.raises(rxls.RxlsError) as exc_dup:
        sheet.to_dicts(header_row=1, duplicate_headers="error")
    assert exc_dup.value.kind == "invalid_argument"

    with pytest.raises(rxls.RxlsError) as exc_pol:
        sheet.to_dicts(duplicate_headers="bogus")  # type: ignore[arg-type]
    assert exc_pol.value.kind == "invalid_argument"

    with pytest.raises(rxls.RxlsError) as exc_neg:
        sheet.to_dicts(header_row=-1)
    assert exc_neg.value.kind == "invalid_argument"

    with pytest.raises(rxls.RxlsError) as exc_bool:
        sheet.to_dicts(header_row=True)  # type: ignore[arg-type]
    assert exc_bool.value.kind == "invalid_argument"


# ---------- P1-5: Pythonic Dunders & A1 Access ----------


def test_workbook_and_sheet_dunders_and_a1_access() -> None:
    wb = _make_sample_workbook()

    assert len(wb) == 2
    assert [s.name for s in wb] == ["Sales", "Notes"]
    assert "Sales" in wb
    assert "Notes" in wb
    assert "Missing" not in wb
    assert 0 not in wb
    assert wb["Sales"].name == "Sales"
    assert wb[0].name == "Sales"
    assert wb[-1].name == "Notes"
    assert wb[-2].name == "Sales"

    with pytest.raises(KeyError):
        _ = wb["Missing"]
    with pytest.raises(IndexError):
        _ = wb[2]
    with pytest.raises(IndexError):
        _ = wb[-3]
    with pytest.raises(TypeError):
        _ = wb[True]  # type: ignore[index]
    with pytest.raises(TypeError):
        _ = wb[False]  # type: ignore[index]

    sheet = wb["Sales"]
    assert len(sheet) == 3  # 3 non-empty rows, matching rows()
    assert len(list(sheet)) == len(sheet) == len(sheet.rows())

    assert sheet["A1"] is not None and sheet["A1"].value == "Item"
    assert sheet["$C$2"] is not None and sheet["$C$2"].value == 1.5
    assert sheet["B4"] is None
    assert sheet[1, 1] is not None and sheet[1, 1].value == 3.0
    assert sheet[2, 0] is None

    grid = sheet["A1:C2"]
    assert len(grid) == 2
    assert [[c.value if c else None for c in row] for row in grid] == [
        ["Item", "Qty", "Price"],
        ["Apple", 3.0, 1.5],
    ]

    # Validation
    for bad in ("", "A0", "XFE1", "B2:A1", "A1:B2:C3"):
        with pytest.raises(rxls.RxlsError) as exc:
            _ = sheet[bad]
        assert exc.value.kind == "invalid_argument"

    with pytest.raises(rxls.RxlsError) as exc_big:
        _ = sheet["A1:XFD1048576"]
    assert exc_big.value.kind == "work_limit_exceeded"

    with pytest.raises(TypeError):
        _ = sheet[True, 0]  # type: ignore[index]
    with pytest.raises(TypeError):
        _ = sheet[0]  # type: ignore[index]


# ---------- P1-6: Native datetime / date I/O & Helpers ----------


def test_native_datetime_helpers_and_roundtrip() -> None:
    dt = datetime.datetime(2024, 3, 15, 12, 30, 0)
    serial_1900 = rxls.datetime_to_excel_serial(dt)
    assert serial_1900 == pytest.approx(45366.520833333336)
    assert rxls.excel_serial_to_datetime(serial_1900) == dt

    serial_1904 = rxls.datetime_to_excel_serial(dt, date1904=True)
    assert serial_1904 == pytest.approx(43904.520833333336)
    assert rxls.excel_serial_to_datetime(serial_1904, date1904=True) == dt

    # 1900 phantom leap day boundary
    assert rxls.datetime_to_excel_serial(datetime.date(1900, 1, 1)) == 1.0
    assert rxls.datetime_to_excel_serial(datetime.date(1900, 2, 28)) == 59.0
    assert rxls.datetime_to_excel_serial(datetime.date(1900, 3, 1)) == 61.0
    assert rxls.excel_serial_to_datetime(61.0) == datetime.datetime(1900, 3, 1, 0, 0, 0)

    # Timezone-aware datetime normalized to UTC
    kst = datetime.timezone(datetime.timedelta(hours=9))
    aware = datetime.datetime(2024, 3, 15, 21, 30, 0, tzinfo=kst)
    assert rxls.datetime_to_excel_serial(aware) == pytest.approx(serial_1900)

    # Out-of-range serial -> None; bool rejected
    assert rxls.excel_serial_to_datetime(float("nan")) is None
    assert rxls.excel_serial_to_datetime(9_999_999.0) is None
    with pytest.raises(TypeError):
        rxls.excel_serial_to_datetime(True)  # type: ignore[arg-type]

    # Sheet.write accepts datetime.datetime AND datetime.date (datetime checked before date!)
    wb = rxls.create_workbook()
    sheet = wb.add_sheet("Dates")
    fmt_dt = rxls.Format(num_fmt="yyyy-mm-dd hh:mm:ss")
    fmt_d = rxls.Format(num_fmt="yyyy-mm-dd")
    sheet.write(0, 0, dt, format=fmt_dt)
    sheet.write(1, 0, datetime.date(2027, 1, 2), format=fmt_d)
    sheet.write(2, 0, "not a date")

    reopened = rxls.open(wb.to_xlsx_checked())
    rs = reopened["Dates"]
    c0 = rs["A1"]
    c1 = rs["A2"]
    c2 = rs["A3"]
    assert c0 is not None and c0.as_datetime() == dt and c0.as_date() == datetime.date(2024, 3, 15)
    assert c1 is not None and c1.as_date() == datetime.date(2027, 1, 2)
    assert c2 is not None and c2.as_datetime() is None and c2.as_date() is None

    # Spreadsheet.set_cell / set_cell_range / append_row accept native datetime/date
    sp = rxls.open_editable(wb.to_xlsx_checked())
    sp.set_cell("Dates", 0, 1, datetime.datetime(2025, 6, 1, 8, 15, 0))
    sp.set_cell_range("Dates", 1, 1, [[datetime.date(2026, 12, 25), None]])
    appended_row = sp.append_row("Dates", [datetime.date(2028, 2, 29), "leap"])
    edited = rxls.open(sp.save())["Dates"]
    assert edited.cell(0, 1) is not None
    assert edited.cell(0, 1).as_datetime() == datetime.datetime(2025, 6, 1, 8, 15, 0)
    assert edited.cell(1, 1) is not None
    assert edited.cell(1, 1).as_date() == datetime.date(2026, 12, 25)
    assert edited.cell(appended_row, 0) is not None
    assert edited.cell(appended_row, 0).as_date() == datetime.date(2028, 2, 29)

    # Test 1904 date system roundtrip across open, write, and Spreadsheet.set_cell
    buf_1904 = BytesIO()
    with zipfile.ZipFile(BytesIO(wb.to_xlsx_checked()), "r") as zin, zipfile.ZipFile(
        buf_1904, "w", zipfile.ZIP_DEFLATED
    ) as zout:
        for info in zin.infolist():
            data = zin.read(info.filename)
            if info.filename == "xl/workbook.xml":
                text = data.decode("utf-8")
                if "<workbookPr" in text:
                    text = text.replace("<workbookPr", '<workbookPr date1904="1"', 1)
                else:
                    text = text.replace("<sheets>", '<workbookPr date1904="1"/><sheets>', 1)
                data = text.encode("utf-8")
            zout.writestr(info, data)
    wb_1904_bytes = buf_1904.getvalue()
    sp_1904 = rxls.open_editable(wb_1904_bytes)
    assert sp_1904.workbook().date1904 is True
    sp_1904.set_cell("Dates", 0, 2, datetime.date(2024, 3, 15))
    reopened_1904 = rxls.open(sp_1904.save())
    assert reopened_1904.date1904 is True
    c_1904 = reopened_1904["Dates"].cell(0, 2)
    assert c_1904 is not None
    assert c_1904.value == pytest.approx(43904.0)
    assert c_1904.as_date() == datetime.date(2024, 3, 15)


# ---------- P1-7: Core 0.3.1 Read / Edit / Eval Parity ----------


def test_extract_text_path_and_sheet_metadata_readers(
    fixtures_dir: Path, tmp_path: Path
) -> None:
    src = fixtures_dir / "xlsx" / "reader-structural.xlsx"
    expected = rxls.extract_text(src.read_bytes())
    assert rxls.extract_text_path(str(src)) == expected
    assert rxls.extract_text_path(src) == expected
    assert rxls.extract_text_path(_CustomPath(src)) == expected

    with pytest.raises(rxls.RxlsError) as exc_dir:
        rxls.extract_text_path(tmp_path)
    assert exc_dir.value.kind in {"invalid_argument", "io_error"}

    # Author a workbook with layout, autofilter, and tab color
    wb = rxls.create_workbook()
    sheet = wb.add_sheet("Styled")
    sheet.write(0, 0, "ColA")
    sheet.write(0, 1, "ColB")
    sheet.write(1, 0, 10)
    sheet.write(1, 1, 20)
    sheet.set_column_width(0, 18.5)
    sheet.set_row_height(0, 24.0)
    sheet.set_autofilter(0, 0, 1, 1)
    sheet.set_tab_color("#1F4E78")

    reopened = rxls.open(wb.to_xlsx_checked())
    rs = reopened["Styled"]
    assert rs.column_widths()[0] == pytest.approx(18.5, rel=1e-2)
    assert rs.row_heights()[0] == pytest.approx(24.0, rel=1e-2)
    assert rs.autofilter_range() == (0, 0, 1, 1)
    assert rs.tab_color() == "#1F4E78"
    assert rs.hidden_rows() == []
    assert rs.hidden_columns() == []

    # Check hidden rows/columns from ODS fixture
    ods_wb = rxls.open_path(fixtures_dir / "ods" / "repeated-hidden.ods")
    assert isinstance(ods_wb[0].hidden_rows(), list)
    assert isinstance(ods_wb[0].hidden_columns(), list)

    # Check table_names & tables on structural fixture
    struct_wb = rxls.open_path(src)
    assert isinstance(struct_wb.table_names(), list)
    for s in struct_wb:
        assert isinstance(s.comments(), list)
        assert isinstance(s.tables(), list)


def test_evaluate_cells_batch_parity(fixtures_dir: Path) -> None:
    wb = rxls.open_path(fixtures_dir / "formula" / "formula-source.xlsx")
    sheet = wb[0]
    formula_cells = [c for c in sheet.cells() if c.is_formula]
    assert len(formula_cells) > 0

    targets = [(sheet.name, c.row, c.col) for c in formula_cells]
    batch = wb.evaluate_cells(targets)
    assert len(batch) == len(targets)
    for (sname, r, col), res in zip(targets, batch):
        assert res == wb.evaluate_cell(sname, r, col)

    with pytest.raises(rxls.RxlsError) as exc:
        wb.evaluate_cells([(sheet.name, 0)])  # type: ignore[list-item]
    assert exc.value.kind == "invalid_argument"


def test_spreadsheet_wave1_lossless_edits_and_rollback(fixtures_dir: Path) -> None:
    # Build base workbook with a table using structural fixture or authored xlsx
    wb = rxls.create_workbook()
    s1 = wb.add_sheet("Main")
    s1.write(0, 0, "Name")
    s1.write(0, 1, "Score")
    s1.write(1, 0, "Alice")
    s1.write(1, 1, 95)
    wb.add_sheet("Target").write(0, 0, "Landing")
    base_bytes = wb.to_xlsx_checked()

    sp = rxls.open_editable(base_bytes)
    sp.set_comment("Main", 0, 0, "Header note", "Reviewer")
    sp.set_external_hyperlink("Main", 1, 0, "https://example.com")
    sp.set_internal_hyperlink("Main", 1, 1, "Target!A1")
    sp.set_sheet_tab_color("Main", "#228B22")
    sp.set_print_area("Main", "A1:B2")
    saved1 = sp.save()

    reopened1 = rxls.open(saved1)
    m1 = reopened1["Main"]
    assert m1.comments() == [{"row": 0, "col": 0, "text": "Header note", "author": "Reviewer"}]
    assert (1, 0, "https://example.com") in m1.hyperlinks()
    assert m1.tab_color() == "#228B22"
    assert reopened1.report()["features"]["page_setup"] == 1
    with zipfile.ZipFile(BytesIO(saved1), "r") as zf:
        wb_xml1 = zf.read("xl/workbook.xml").decode("utf-8")
    assert "_xlnm.Print_Area" in wb_xml1

    # Delete comment, delete hyperlink, clear print area, and verify rollback on error
    sp2 = rxls.open_editable(saved1)
    sp2.delete_comment("Main", 0, 0)
    sp2.delete_hyperlink("Main", 1, 0)
    sp2.set_print_area("Main", None)

    with pytest.raises(RuntimeError):
        with sp2.transaction():
            sp2.set_sheet_tab_color("Main", "#FF0000")
            raise RuntimeError("abort")

    saved2 = sp2.save()
    reopened2 = rxls.open(saved2)
    m2 = reopened2["Main"]
    assert m2.comments() == []
    assert all(url != "https://example.com" for _, _, url in m2.hyperlinks())
    assert m2.tab_color() == "#228B22"  # Rolled back!
    assert reopened2.report()["features"]["page_setup"] == 0
    with zipfile.ZipFile(BytesIO(saved2), "r") as zf:
        wb_xml2 = zf.read("xl/workbook.xml").decode("utf-8")
    assert "_xlnm.Print_Area" not in wb_xml2

    # Test set_table_range unconditionally on reader-structural.xlsx (which contains table1.xml)
    struct_src = fixtures_dir / "xlsx" / "reader-structural.xlsx"
    struct_wb = rxls.open_path(struct_src)
    assert len(struct_wb.table_names()) > 0
    table_hit = None
    for s in struct_wb:
        for t in s.tables():
            table_hit = (s.name, t)
            break
        if table_hit:
            break
    assert table_hit is not None, "expected at least one table in reader-structural.xlsx"
    sheet_name, table = table_hit
    r0, c0, r1, c1 = table["range"]
    sp_tbl = rxls.open_editable_path(struct_src)
    sp_tbl.set_table_range(sheet_name, table["name"], (r0, c0, r1 + 1, c1))
    reopened_tbl = rxls.open(sp_tbl.save())
    updated = next(t for t in reopened_tbl[sheet_name].tables() if t["name"] == table["name"])
    assert updated["range"] == (r0, c0, r1 + 1, c1)

    # Read-only .xls rejects new edit methods
    sp_ro = rxls.open_editable_path(fixtures_dir / "xls" / "reader-basic.xls")
    with pytest.raises(rxls.RxlsError) as exc_ro:
        sp_ro.set_comment(sp_ro.workbook().sheet_names()[0], 0, 0, "nope")
    assert exc_ro.value.kind == "read_only"


# ---------- P1-8: Package inventory without source_bytes retention ----------


def test_xlsm_report_preserves_package_features_without_source_bytes(
    xlsm_fixture: Path,
) -> None:
    wb = rxls.open_path(xlsm_fixture)
    report = wb.report()
    assert report["format"] == "xlsm"
    assert report["features"]["vba_project"] is True
    assert "MacrosPresentNotExecuted" in report["warnings"]

    # After authoring mutation, package inventory is cleared just like before
    wb.add_sheet("Extra").write(0, 0, "mutated")
    mutated_report = wb.report()
    assert mutated_report["features"]["vba_project"] is False
    assert "MacrosPresentNotExecuted" not in mutated_report["warnings"]


# ---------- Round-1 Review Regressions (B2, B3, NB2, NB3, NB4) ----------


def test_duplicate_headers_linear_scaling_and_collision_order() -> None:
    wb = rxls.create_workbook()
    s = wb.add_sheet("Collide")
    for c, h in enumerate(["col", "col_2", "col", "col", "col_2"]):
        s.write(0, c, h)
        s.write(1, c, c)
    assert s.to_dicts() == [{"col": 0.0, "col_2": 1.0, "col_3": 2.0, "col_4": 3.0, "col_2_2": 4.0}]

    # 6,000 identical headers must complete linearly (well under 500ms)
    wb_many = rxls.create_workbook()
    sm = wb_many.add_sheet("ManyDup")
    count = 6000
    for c in range(count):
        sm.write(0, c, "dup")
        sm.write(1, c, c)
    t0 = time.perf_counter()
    rows = sm.to_dicts()
    elapsed = time.perf_counter() - t0
    assert len(rows) == 1
    assert len(rows[0]) == count
    assert rows[0]["dup"] == 0.0
    assert rows[0]["dup_2"] == 1.0
    assert rows[0][f"dup_{count}"] == float(count - 1)
    assert elapsed < 0.5, f"expected linear duplicate header resolution (<0.5s), took {elapsed:.3f}s"


def test_year_10000_rollover_and_huge_int_serial_parity() -> None:
    # B3: midnight rollover past 9999-12-31 must return None consistently
    assert rxls.excel_serial_to_datetime(2958465.999999995, date1904=False) is None
    assert rxls.excel_serial_to_datetime(2957003.999999995, date1904=True) is None

    # NB2: huge integers return None instead of OverflowError
    assert rxls.excel_serial_to_datetime(10**400) is None
    assert rxls.excel_serial_to_datetime(-(10**400)) is None

    wb = rxls.create_workbook()
    s = wb.add_sheet("Rollover")
    s.write_date(0, 0, 2958465.999999995)
    c = s["A1"]
    assert c is not None
    assert c.as_datetime_tuple() is None
    assert c.as_datetime() is None
    assert c.as_date() is None

    # Same in 1904 workbook
    buf_1904 = BytesIO()
    with zipfile.ZipFile(BytesIO(wb.to_xlsx_checked()), "r") as zin, zipfile.ZipFile(
        buf_1904, "w", zipfile.ZIP_DEFLATED
    ) as zout:
        for info in zin.infolist():
            data = zin.read(info.filename)
            if info.filename == "xl/workbook.xml":
                text = data.decode("utf-8")
                text = text.replace("<sheets>", '<workbookPr date1904="1"/><sheets>', 1)
                data = text.encode("utf-8")
            zout.writestr(info, data)
    sp = rxls.open_editable(buf_1904.getvalue())
    sp.set_cell_date("Rollover", 0, 0, 2957003.999999995)
    reopened = rxls.open(sp.save())
    c1904 = reopened["Rollover"]["A1"]
    assert c1904 is not None
    assert c1904.as_datetime_tuple() is None
    assert c1904.as_datetime() is None
    assert c1904.as_date() is None


def test_parse_range_rejects_bytes_and_a1_rejects_control_and_leading_zero() -> None:
    wb = rxls.create_workbook()
    s = wb.add_sheet("Main")
    s.write(0, 0, "ok")

    # NB4: control whitespace and leading-zero row numbers rejected in A1 parsers
    for bad_a1 in ("A1\n", "\tA1", "A1\r\n", "A01", "A01:B2", "A1:B02", "A1:B2\n"):
        with pytest.raises(rxls.RxlsError) as exc:
            _ = s[bad_a1]
        assert exc.value.kind == "invalid_argument"
        with pytest.raises(rxls.RxlsError) as exc_csv:
            s.to_csv(cell_range=bad_a1)
        assert exc_csv.value.kind == "invalid_argument"

    # NB3: bytes / bytearray / memoryview rejected as 4-element range tuples
    sp = rxls.open_editable(wb.to_xlsx_checked())
    for bad_bytes in (b"\x00\x00\x01\x01", bytearray(b"\x00\x00\x01\x01"), memoryview(b"\x00\x00\x01\x01")):
        with pytest.raises(rxls.RxlsError) as exc_pa:
            sp.set_print_area("Main", bad_bytes)  # type: ignore[arg-type]
        assert exc_pa.value.kind == "invalid_argument"
        with pytest.raises(rxls.RxlsError) as exc_tbl:
            sp.set_table_range("Main", "Table1", bad_bytes)  # type: ignore[arg-type]
        assert exc_tbl.value.kind == "invalid_argument"
