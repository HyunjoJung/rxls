"""Tests for lossless .xlsx/.xlsm editing, transactions, overwrite guards, and read-only rejection."""

from __future__ import annotations

import gc
from io import BytesIO
import os
from pathlib import Path
import zipfile

import pytest
import rxls


def _zip_parts(payload: bytes) -> dict[str, bytes]:
    with zipfile.ZipFile(BytesIO(payload), "r") as zf:
        return {info.filename: zf.read(info.filename) for info in zf.infolist()}


def test_lossless_xlsx_edit_preserves_untouched_parts_byte_for_byte(
    fixtures_dir: Path, tmp_path: Path
) -> None:
    src = fixtures_dir / "xlsx" / "reader-structural.xlsx"
    original_bytes = src.read_bytes()
    original_parts = _zip_parts(original_bytes)

    sp = rxls.open_editable(original_bytes)
    assert sp.can_edit is True
    assert sp.edit_capability() == "read_write"
    assert sp.read_only_reason is None

    sheet_name = sp.workbook().sheet_names()[0]
    sp.set_cell(sheet_name, 0, 0, "Preserved Edit")
    edited_parts = set(sp.edited_parts())
    assert len(edited_parts) >= 1

    saved_bytes = sp.save()
    saved_parts = _zip_parts(saved_bytes)

    # Every untouched ZIP part must be byte-for-byte identical to the source!
    for name, orig_data in original_parts.items():
        if name in edited_parts or name == "xl/calcChain.xml":
            continue
        assert name in saved_parts, f"missing preserved part {name}"
        assert saved_parts[name] == orig_data, f"untouched part {name} changed"

    reopened = rxls.open(saved_bytes)
    assert reopened.sheet(sheet_name).cell(0, 0).value == "Preserved Edit"

    # Also verify save_to writes identical bytes cleanly
    out_path = tmp_path / "edited.xlsx"
    sp.save_to(out_path)
    assert out_path.read_bytes() == saved_bytes


def test_lossless_xlsm_edit_preserves_vba_project_byte_for_byte(xlsm_fixture: Path) -> None:
    original_bytes = xlsm_fixture.read_bytes()
    original_parts = _zip_parts(original_bytes)
    assert "xl/vbaProject.bin" in original_parts

    sp = rxls.open_editable_path(xlsm_fixture)
    assert sp.format == "xlsm"
    assert sp.can_edit is True

    sheet_name = sp.workbook().sheet_names()[0]
    sp.set_cell(sheet_name, 0, 0, "Macro Workbook Edited")
    saved_bytes = sp.save()
    saved_parts = _zip_parts(saved_bytes)

    assert "xl/vbaProject.bin" in saved_parts
    assert saved_parts["xl/vbaProject.bin"] == original_parts["xl/vbaProject.bin"]

    reopened = rxls.open(saved_bytes)
    assert reopened.report()["features"]["vba_project"] is True
    assert reopened.sheet(sheet_name).cell(0, 0).value == "Macro Workbook Edited"


def test_spreadsheet_edit_operations_and_transactions() -> None:
    wb = rxls.create_workbook()
    s = wb.add_sheet("Data")
    s.write(0, 0, "Item")
    s.write(0, 1, "Qty")
    s.write(1, 0, "Bolt")
    s.write(1, 1, 10)
    s.write_formula(2, 1, "B2*2", cached=20.0)
    base_bytes = wb.to_xlsx_checked()

    sp = rxls.open_editable(base_bytes)

    # Transaction rollback on Python exception restores state and edited_parts
    with pytest.raises(RuntimeError, match="abort"):
        with sp.transaction():
            sp.set_cell("Data", 1, 0, "Temporary")
            assert len(sp.edited_parts()) > 0
            raise RuntimeError("abort")

    assert sp.edited_parts() == []
    assert rxls.open(sp.save()).sheet("Data").cell(1, 0).value == "Bolt"

    # Successful atomic transaction commits multiple edits
    with sp.transaction():
        sp.set_cell_range("Data", 1, 0, [["Nut", 15]])
        sp.set_formula_cached_values([("Data", 2, 1, 30.0)])
        appended_row = sp.append_row("Data", ["Washer", 5])
        assert appended_row == 3
        sp.set_defined_name("TotalQty", "Data!$B$3")
        sp.set_document_properties(title="Inventory", company="Workshop")

    committed = rxls.open(sp.save())
    ds = committed.sheet("Data")
    assert ds.cell(1, 0).value == "Nut"
    assert ds.cell(1, 1).value == pytest.approx(15.0)
    assert ds.cell(2, 1).formula == "B2*2"
    assert ds.cell(2, 1).value == pytest.approx(30.0)
    assert ds.cell(3, 0).value == "Washer"
    assert ds.cell(3, 1).value == pytest.approx(5.0)
    assert ("TotalQty", "Data!$B$3") in committed.defined_names()
    assert committed.properties()["title"] == "Inventory"

    # Nested transactions are rejected cleanly
    with sp.transaction():
        with pytest.raises(rxls.RxlsError) as exc_info:
            with sp.transaction():
                pass
        assert exc_info.value.kind == "invalid_argument"


def test_save_to_refuses_source_overwrite_and_defaults_no_overwrite(tmp_path: Path) -> None:
    wb = rxls.create_workbook()
    wb.add_sheet("S").write(0, 0, "orig")
    src = tmp_path / "source.xlsx"
    wb.save_xlsx(src)

    sp = rxls.open_editable_path(src)
    sp.set_cell("S", 0, 0, "edited")

    # Refuses overwriting source even if overwrite=True!
    for overwrite in (False, True):
        with pytest.raises(rxls.RxlsError) as exc_info:
            sp.save_to(src, overwrite=overwrite)
        assert exc_info.value.kind == "overwrite_refused"
        assert exc_info.value.location == "path"

    # Original file remains untouched on disk
    assert rxls.open_path(src).sheet("S").cell(0, 0).value == "orig"

    # Writing to a new sibling path works; overwriting that non-source path requires overwrite=True
    dest = tmp_path / "copy.xlsx"
    sp.save_to(dest)
    assert rxls.open_path(dest).sheet("S").cell(0, 0).value == "edited"

    with pytest.raises(rxls.RxlsError) as exc_info:
        sp.save_to(dest)
    assert exc_info.value.kind == "overwrite_refused"

    sp.set_cell("S", 0, 0, "edited-v2")
    sp.save_to(dest, overwrite=True)
    assert rxls.open_path(dest).sheet("S").cell(0, 0).value == "edited-v2"


def test_readonly_formats_reject_edits_and_saves(fixtures_dir: Path, tmp_path: Path) -> None:
    cases = [
        (fixtures_dir / "xls" / "reader-basic.xls", "legacy_biff"),
        (fixtures_dir / "xlsb" / "reader-basic.xlsb", "binary_package"),
        (fixtures_dir / "ods" / "repeated-hidden.ods", "open_document"),
    ]
    for path, expected_reason in cases:
        sp = rxls.open_editable_path(path)
        assert sp.can_edit is False
        assert sp.read_only_reason == expected_reason
        assert sp.edit_capability() == f"read_only:{expected_reason}"

        sheet_name = sp.workbook().sheet_names()[0]
        with pytest.raises(rxls.RxlsError) as exc_info:
            sp.set_cell(sheet_name, 0, 0, "nope")
        assert exc_info.value.kind == "read_only"
        assert exc_info.value.location == "edit"
        assert exc_info.value.cause == expected_reason

        with pytest.raises(rxls.RxlsError) as exc_info:
            with sp.transaction():
                pass
        assert exc_info.value.kind == "read_only"

        with pytest.raises(rxls.RxlsError) as exc_info:
            sp.save()
        assert exc_info.value.kind == "read_only"

        with pytest.raises(rxls.RxlsError) as exc_info:
            sp.save_to(tmp_path / f"out-{expected_reason}.xlsx")
        assert exc_info.value.kind == "read_only"


def test_open_editable_path_source_guard_survives_chdir_and_broken_symlink(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    d1 = tmp_path / "dir1"
    d2 = tmp_path / "dir2"
    d1.mkdir()
    d2.mkdir()

    wb = rxls.create_workbook()
    wb.add_sheet("S").write(0, 0, "original")
    src = d1 / "source.xlsx"
    wb.save_xlsx(src)

    # Open via relative path, then chdir away before trying to overwrite absolute source
    monkeypatch.chdir(d1)
    sp = rxls.open_editable_path("source.xlsx")
    sp.set_cell("S", 0, 0, "MUTATED")
    monkeypatch.chdir(d2)

    with pytest.raises(rxls.RxlsError) as exc_info:
        sp.save_to(src, overwrite=True)
    assert exc_info.value.kind == "overwrite_refused"
    assert rxls.open_path(src).sheet("S").cell(0, 0).value == "original"

    # Broken symlink must not be overwritten when overwrite=False
    broken = d2 / "broken.xlsx"
    try:
        os.symlink(d2 / "nonexistent-target.xlsx", broken)
    except OSError:
        return

    with pytest.raises(rxls.RxlsError) as exc_info:
        sp.save_to(broken, overwrite=False)
    assert exc_info.value.kind == "overwrite_refused"

    with pytest.raises(rxls.RxlsError) as exc_info:
        wb.save_xlsx(broken, overwrite=False)
    assert exc_info.value.kind == "overwrite_refused"


def test_set_formula_default_cached_none_and_partial_document_properties() -> None:
    wb = rxls.create_workbook()
    wb.set_properties(title="Initial Title", creator="Alice", company="Acme")
    s = wb.add_sheet("Data")
    s.write(0, 0, 21)
    base = wb.to_xlsx_checked()

    sp = rxls.open_editable(base)
    # B4: cached argument is optional and defaults to None
    sp.set_formula("Data", 0, 1, "A1*2")
    # NB2: updating only title preserves existing creator & company
    sp.set_document_properties(title="Updated Title")

    reopened = rxls.open(sp.save())
    fcell = reopened.sheet("Data").cell(0, 1)
    assert fcell is not None
    assert fcell.is_formula is True
    assert fcell.formula == "A1*2"

    props = reopened.properties()
    assert props["title"] == "Updated Title"
    assert props["creator"] == "Alice"
    assert props["company"] == "Acme"


def test_open_editable_fail_closed_unsupported_options(tmp_path: Path) -> None:
    wb = rxls.create_workbook()
    s = wb.add_sheet("Data")
    for r in range(200):
        s.write(r, 0, f"row-{r}-payload")
    raw = wb.to_xlsx_checked()
    src_path = tmp_path / "opts.xlsx"
    src_path.write_bytes(raw)
    defaults = rxls.OpenOptions()

    # Empty OpenOptions() with no DOM-only fields passed succeeds
    assert rxls.open_editable(raw, options=defaults).can_edit is True
    assert rxls.open_editable_path(src_path, options=defaults).can_edit is True

    # Any explicitly-provided DOM-only option fails closed EVEN when equal to default
    for opts in (
        rxls.OpenOptions(max_retained_bytes=100),
        rxls.OpenOptions(max_retained_bytes=defaults.max_retained_bytes),
        rxls.OpenOptions(max_style_bytes=100),
        rxls.OpenOptions(max_style_bytes=defaults.max_style_bytes),
        rxls.OpenOptions(max_image_bytes=100),
        rxls.OpenOptions(max_image_bytes=defaults.max_image_bytes),
        rxls.OpenOptions(codepage=949),
        rxls.OpenOptions(sheet_names=["Data"]),
        rxls.OpenOptions(max_inflated_bytes=1024 * 1024 * 1024),
        rxls.OpenOptions(max_sheets=5000),
    ):
        for call in (
            lambda o=opts: rxls.open_editable(raw, options=o),
            lambda o=opts: rxls.open_editable_path(src_path, options=o),
        ):
            with pytest.raises(rxls.RxlsError) as exc_info:
                call()
            assert exc_info.value.kind == "invalid_argument"
            assert exc_info.value.location == "options"

    # Tighter max_inflated_bytes and max_sheets are enforced without double parsing
    with pytest.raises(rxls.RxlsError) as exc_info:
        rxls.open_editable(raw, options=rxls.OpenOptions(max_inflated_bytes=16))
    assert exc_info.value.kind in {"input_too_large", "zip"}

    with pytest.raises(rxls.RxlsError) as exc_info:
        rxls.open_editable(raw, options=rxls.OpenOptions(max_sheets=0))
    assert exc_info.value.kind == "zip"


def test_spreadsheet_width_height_validation_and_pre_edit_workbook_snapshot() -> None:
    wb = rxls.create_workbook()
    wb.add_sheet("Data").write(0, 0, "before")
    sp = rxls.open_editable(wb.to_xlsx_checked())

    for bad in (float("nan"), float("inf"), float("-inf"), -0.5, -10.0, 1e308):
        with pytest.raises(rxls.RxlsError) as exc_info:
            sp.set_column_width("Data", 0, bad)
        assert exc_info.value.kind == "invalid_argument"
        assert exc_info.value.location == "edit"

        with pytest.raises(rxls.RxlsError) as exc_info:
            sp.set_row_height("Data", 0, bad)
        assert exc_info.value.kind == "invalid_argument"
        assert exc_info.value.location == "edit"

    sp.set_column_width("Data", 0, 20.0)
    sp.set_row_height("Data", 0, 24.0)
    sp.set_cell("Data", 0, 0, "after")

    # Spreadsheet.workbook() returns the pre-edit snapshot from open time
    assert sp.workbook().sheet("Data").cell(0, 0).value == "before"
    assert rxls.open(sp.save()).sheet("Data").cell(0, 0).value == "after"


def test_transaction_lifecycle_guards_save_reuse_and_drop_rollback(tmp_path: Path) -> None:
    wb = rxls.create_workbook()
    wb.set_properties(title="Before", creator="Owner")
    wb.add_sheet("S").write(0, 0, "v0")
    sp = rxls.open_editable(wb.to_xlsx_checked())

    # NB1: save() and save_to() are refused while a transaction is active
    with sp.transaction():
        sp.set_cell("S", 0, 0, "v1")
        with pytest.raises(rxls.RxlsError) as exc_info:
            sp.save()
        assert exc_info.value.kind == "invalid_argument"
        with pytest.raises(rxls.RxlsError) as exc_info:
            sp.save_to(tmp_path / "dirty.xlsx")
        assert exc_info.value.kind == "invalid_argument"

    assert not (tmp_path / "dirty.xlsx").exists()
    assert rxls.open(sp.save()).sheet("S").cell(0, 0).value == "v1"

    # NB1: single-use transaction cannot be re-entered
    tx = sp.transaction()
    with tx:
        sp.set_cell("S", 0, 0, "v2")
    with pytest.raises(rxls.RxlsError) as exc_info:
        with tx:
            pass
    assert exc_info.value.kind == "invalid_argument"

    # NB1: abandoned transaction rolls back on Drop so Spreadsheet does not stay wedged
    abandoned = sp.transaction()
    abandoned.__enter__()
    sp.set_cell("S", 0, 0, "abandoned-dirty")
    sp.set_document_properties(title="Abandoned")
    del abandoned
    gc.collect()

    reopened = rxls.open(sp.save())
    assert reopened.sheet("S").cell(0, 0).value == "v2"
    assert reopened.properties()["title"] == "Before"
    assert reopened.properties()["creator"] == "Owner"

    # Subsequent transactions work normally after Drop rollback
    with sp.transaction():
        sp.set_cell("S", 0, 0, "v3")
    assert rxls.open(sp.save()).sheet("S").cell(0, 0).value == "v3"

