"""Tests for bounded CSV (including sheet_name and A1 cell_range), HTML, Markdown, and reports."""

from __future__ import annotations

import json
from pathlib import Path

import pytest
import rxls


def test_csv_sheet_selection_and_range_options() -> None:
    wb = rxls.create_workbook()
    s1 = wb.add_sheet("Alpha")
    s1.write(0, 0, "ignored")
    s2 = wb.add_sheet("Beta")
    s2.write(0, 0, "name")
    s2.write(0, 1, "input")
    s2.write(2, 0, 'a,"b"')
    s2.write(2, 1, "=1+1")

    reopened = rxls.open(wb.to_xlsx_checked())

    assert reopened.to_csv(1) == reopened.to_csv(sheet_name="Beta")
    assert reopened.to_csv("Beta") == reopened.to_csv(sheet_name="Beta")
    assert reopened.sheet("Beta").to_csv() == reopened.to_csv(sheet_name="Beta")

    # Passing both sheet and sheet_name is rejected cleanly
    with pytest.raises(rxls.RxlsError) as exc_info:
        reopened.to_csv(0, sheet_name="Beta")
    assert exc_info.value.kind == "invalid_argument"

    # A1 rectangular range preserves blank row 1 (index 1)
    rect = reopened.to_csv(sheet_name="Beta", cell_range="A1:B3")
    assert rect == 'name,input\n,\n"a,""b""",=1+1'

    # Escape formula policy + custom delimiter + CRLF + BOM
    escaped = reopened.to_csv(
        sheet_name="Beta",
        cell_range="A1:B3",
        delimiter=";",
        newline="crlf",
        bom=True,
        formula_policy="escape",
    )
    assert escaped == '\ufeffname;input\r\n;\r\n"a,""b""";"\'=1+1"'

    # Invalid A1 range rejected cleanly
    with pytest.raises(rxls.RxlsError) as exc_info:
        reopened.to_csv(sheet_name="Beta", cell_range="B3:A1")
    assert exc_info.value.kind == "invalid_argument"


def test_export_output_limits_enforced(fixtures_dir: Path) -> None:
    wb = rxls.open_path(fixtures_dir / "xlsx" / "reader-structural.xlsx")

    for fn in (
        lambda: wb.to_csv(0, max_output_bytes=2),
        lambda: wb.to_csv(0, cell_range="A1:B2", max_output_bytes=2),
        lambda: wb.to_html(0, max_output_bytes=2),
        lambda: wb.to_markdown(0, max_output_bytes=2),
        lambda: wb.sheet(0).to_csv(max_output_bytes=2),
        lambda: wb.sheet(0).to_html(max_output_bytes=2),
        lambda: wb.sheet(0).to_markdown(max_output_bytes=2),
    ):
        with pytest.raises(rxls.RxlsError) as exc_info:
            fn()
        assert exc_info.value.kind == "output_too_large"
        assert exc_info.value.location == "output"


def test_html_markdown_and_report_parity(fixtures_dir: Path) -> None:
    wb = rxls.open_path(fixtures_dir / "xlsx" / "reader-structural.xlsx")
    html = wb.to_html(0)
    md = wb.to_markdown(0)
    assert html.startswith("<table>")
    assert html == wb.sheet(0).to_html()
    assert md == wb.sheet(0).to_markdown()
    assert len(md) > 0

    raw_json = wb.report_json()
    parsed = wb.report()
    assert parsed == json.loads(raw_json)
    assert parsed["schema_version"] == 2
    assert parsed["format"] == "xlsx"
    assert parsed["stats"]["sheets"] == len(wb.sheet_names())
