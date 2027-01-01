"""1:1 parity tests comparing the installed Python wheel against a native Rust oracle."""

from __future__ import annotations

from io import BytesIO
import json
from pathlib import Path
import subprocess
import zipfile

import pytest
import rxls


def _zip_parts(payload: bytes) -> dict[str, bytes]:
    with zipfile.ZipFile(BytesIO(payload), "r") as zf:
        return {info.filename: zf.read(info.filename) for info in zf.infolist()}


@pytest.mark.parametrize(
    ("fixture_id", "fmt", "rel_path"),
    [
        ("xls-basic", "xls", "xls/reader-basic.xls"),
        ("xls-cp949", "xls", "xls/korean-cp949-biff5.xls"),
        ("xlsx-structural", "xlsx", "xlsx/reader-structural.xlsx"),
        ("xlsb-basic", "xlsb", "xlsb/reader-basic.xlsb"),
        ("ods-basic", "ods", "ods/repeated-hidden.ods"),
    ],
)
def test_native_rust_read_export_report_parity(
    fixture_id: str,
    fmt: str,
    rel_path: str,
    fixtures_dir: Path,
    native_parity_bin: Path,
    tmp_path: Path,
) -> None:
    src = fixtures_dir / rel_path
    out_dir = tmp_path / fixture_id
    subprocess.run(
        [str(native_parity_bin), "inspect", str(out_dir), fmt, str(src)],
        check=True,
    )

    wb = rxls.open_path(src)
    assert wb.format == fmt
    assert rxls.extract_text(src.read_bytes()) == (out_dir / "text.txt").read_text(encoding="utf-8")
    assert wb.to_csv(0) == (out_dir / "sheet0.csv").read_text(encoding="utf-8")
    assert wb.to_html(0) == (out_dir / "sheet0.html").read_text(encoding="utf-8")
    assert wb.to_markdown(0) == (out_dir / "sheet0.md").read_text(encoding="utf-8")
    assert json.loads(wb.report_json()) == json.loads(
        (out_dir / "report.json").read_text(encoding="utf-8")
    )


def test_native_rust_xlsm_vba_parity(
    xlsm_fixture: Path, native_parity_bin: Path, tmp_path: Path
) -> None:
    out_dir = tmp_path / "xlsm"
    subprocess.run(
        [str(native_parity_bin), "inspect", str(out_dir), "xlsm", str(xlsm_fixture)],
        check=True,
    )

    wb = rxls.open_path(xlsm_fixture)
    assert wb.format == "xlsm"
    assert rxls.extract_text(xlsm_fixture.read_bytes()) == (out_dir / "text.txt").read_text(
        encoding="utf-8"
    )
    assert wb.to_csv(0) == (out_dir / "sheet0.csv").read_text(encoding="utf-8")
    assert wb.to_html(0) == (out_dir / "sheet0.html").read_text(encoding="utf-8")
    assert wb.to_markdown(0) == (out_dir / "sheet0.md").read_text(encoding="utf-8")
    assert json.loads(wb.report_json()) == json.loads(
        (out_dir / "report.json").read_text(encoding="utf-8")
    )


def test_native_rust_authored_xlsx_parity(
    native_parity_bin: Path, tmp_path: Path
) -> None:
    native_xlsx = tmp_path / "native-authored.xlsx"
    subprocess.run(
        [str(native_parity_bin), "author", str(native_xlsx)],
        check=True,
    )

    wb = rxls.create_workbook()
    wb.set_properties(title="Parity Report", creator="rxls-oracle")
    header = rxls.Format(bold=True, num_fmt="@")
    sheet = wb.add_sheet("Summary")
    sheet.write(0, 0, "Metric", format=header)
    sheet.write(0, 1, "Value", format=header)
    sheet.write(1, 0, "Revenue")
    sheet.write(1, 1, 1250.5)
    sheet.write_formula(2, 1, "B2*2", cached=2501.0)
    sheet.merge(3, 0, 3, 1)
    sheet.write(3, 0, "Merged Note")
    sheet.set_column_width(0, 18.0)
    sheet.set_row_height(0, 22.0)
    sheet.freeze_panes(1, 0)
    sheet.set_autofilter(0, 0, 2, 1)
    py_bytes = wb.to_xlsx_checked()

    native_wb = rxls.open_path(native_xlsx)
    py_wb = rxls.open(py_bytes)

    assert py_wb.text() == native_wb.text()
    assert py_wb.to_csv(0) == native_wb.to_csv(0)
    assert py_wb.to_html(0) == native_wb.to_html(0)
    assert py_wb.to_markdown(0) == native_wb.to_markdown(0)
    assert py_wb.report() == native_wb.report()
    assert py_wb.properties() == native_wb.properties()
    assert _zip_parts(py_bytes) == _zip_parts(native_xlsx.read_bytes())


@pytest.mark.parametrize("kind", ["xlsx", "xlsm"])
def test_native_rust_edit_and_zip_part_byte_parity(
    kind: str,
    fixtures_dir: Path,
    xlsm_fixture: Path,
    native_parity_bin: Path,
    tmp_path: Path,
) -> None:
    src = (
        fixtures_dir / "xlsx" / "reader-structural.xlsx"
        if kind == "xlsx"
        else xlsm_fixture
    )
    original_parts = _zip_parts(src.read_bytes())
    sheet_name = rxls.open_path(src).sheet_names()[0]
    new_value = f"NativeParity-{kind}"

    native_edited = tmp_path / f"native-edited.{kind}"
    subprocess.run(
        [
            str(native_parity_bin),
            "edit-cell",
            str(src),
            sheet_name,
            "0",
            "0",
            new_value,
            str(native_edited),
        ],
        check=True,
    )

    sp = rxls.open_editable_path(src)
    sp.set_cell(sheet_name, 0, 0, new_value)
    py_saved = sp.save()

    native_parts = _zip_parts(native_edited.read_bytes())
    py_parts = _zip_parts(py_saved)

    # Exact byte-for-byte parity across ALL ZIP parts (edited AND untouched)!
    assert set(py_parts.keys()) == set(native_parts.keys())
    for part_name, native_payload in native_parts.items():
        assert py_parts[part_name] == native_payload, f"part {part_name} diverged from native Rust"

    # Untouched parts match original source bytes byte-for-byte as well
    edited_set = set(sp.edited_parts())
    for part_name, orig_payload in original_parts.items():
        if part_name in edited_set or part_name == "xl/calcChain.xml":
            continue
        assert py_parts[part_name] == orig_payload, f"untouched part {part_name} drifted"


def test_native_rust_csv_options_and_cli_range_parity(
    fixtures_dir: Path, native_parity_bin: Path, tmp_path: Path
) -> None:
    src = fixtures_dir / "xlsx" / "reader-structural.xlsx"
    wb = rxls.open_path(src)
    sheet_name = wb.sheet_names()[0]

    native_csv = tmp_path / "native-options.csv"
    subprocess.run(
        [str(native_parity_bin), "csv-sheet-options", str(src), sheet_name, str(native_csv)],
        check=True,
    )
    py_csv = wb.to_csv(
        sheet_name=sheet_name,
        delimiter=";",
        newline="crlf",
        bom=True,
        formula_policy="escape",
    )
    assert py_csv.encode("utf-8") == native_csv.read_bytes()

